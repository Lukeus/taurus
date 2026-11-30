//! Transcribing on a service shaped like OpenAI's `/v1/audio/transcriptions`.
//!
//! For a machine too slow for whisper.cpp, or somebody who'd rather use a
//! bigger model than fits on theirs. The recording goes up as a 16-bit WAV in
//! a multipart form, the way OpenAI's own clients send it, and the text comes
//! back as JSON.
//!
//! What's sent is the recording, the model and language settings name, and
//! the same hint whisper.cpp is given here: the workspace's folder name and
//! the names at its top level. Settings says so, because it's still somebody's
//! voice going to a third party.
//!
//! The form is written by hand rather than with reqwest's `multipart` feature.
//! It's four text fields and one file, and the feature would bring in MIME
//! guessing for a type this module already knows.

use std::time::Duration;

use reqwest::{Response, StatusCode};

pub use reqwest::Url;

use crate::capture::Captured;
use crate::resample::WHISPER_RATE;
use crate::VoiceError;

/// How long one dictation may take to go up and come back.
///
/// A five-minute recording is about 10 MB, which on a slow uplink is most of
/// a minute before the service has started on it.
const WITHIN: Duration = Duration::from_secs(180);

/// A service to transcribe on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    /// Up to and including the version, `https://api.openai.com/v1`.
    pub base_url: String,
    pub model: String,
    /// `None` for a local server that takes no key.
    pub key: Option<String>,
    /// The header the key goes in, bare, instead of `Authorization: Bearer`.
    /// The same rule as reading aloud's and a model provider's.
    pub key_header: Option<String>,
}

/// What the request carries besides the recording.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ask<'a> {
    /// A code such as `en`, or `None` to have the service work it out.
    pub language: Option<&'a str>,
    /// The words to spell the way this project does. See
    /// [`crate::hint_for`].
    pub prompt: &'a str,
}

/// Sends `audio` to `service` and returns what it heard, tidied the way
/// whisper.cpp's text is.
pub async fn transcribe(
    http: &reqwest::Client,
    service: &Service,
    audio: &Captured,
    ask: Ask<'_>,
) -> Result<String, VoiceError> {
    // Checked here as well as for whisper.cpp: silence costs a round trip and,
    // from a hosted Whisper, the same confident "Thank you." it gets locally.
    crate::transcribe::check(audio)?;

    let url = join(&service.base_url, &["audio", "transcriptions"])?;
    let boundary = boundary();
    let body = form(&boundary, &service.model, ask, &wav(&audio.samples));
    let mut request = http
        .post(url.clone())
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body);
    if let Some(key) = &service.key {
        request = match service.key_header.as_deref().map(str::trim) {
            None | Some("") => request.bearer_auth(key),
            Some(name) => match sensitive(key) {
                Some(value) => request.header(name, value),
                // Sent without, so it comes back a 401 that says to check
                // the key, rather than failing here over a pasted newline.
                None => request,
            },
        };
    }
    let response = request
        .timeout(WITHIN)
        .send()
        .await
        .map_err(|e| unreachable(&url, &e))?;
    if !response.status().is_success() {
        return Err(refused(&service_name(&url), response).await);
    }
    let plain = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/plain"));
    let body = response.text().await.map_err(|e| unreachable(&url, &e))?;
    let text = heard(&body, plain).ok_or_else(|| {
        VoiceError::Service(format!(
            "{} sent back something Taurus can't read as a transcription: {}",
            service_name(&url),
            preview(&body)
        ))
    })?;
    let text = crate::clean(&text);
    if text.is_empty() {
        return Err(VoiceError::NothingHeard);
    }
    Ok(text)
}

/// The text in a transcription response: `{"text": …}`, which is what's asked
/// for, or the bare body from a server that answers `text/plain` regardless.
fn heard(body: &str, plain: bool) -> Option<String> {
    match serde_json::from_str::<serde_json::Value>(body) {
        Ok(json) => json["text"].as_str().map(str::to_string),
        Err(_) if plain => Some(body.to_string()),
        Err(_) => None,
    }
}

/// 16 kHz mono as a 16-bit PCM WAV file.
///
/// 16-bit because every server reads it, and because whisper hears no
/// difference: its own front end works at that depth.
pub fn wav(samples: &[f32]) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&WHISPER_RATE.to_le_bytes());
    out.extend_from_slice(&(WHISPER_RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// A boundary no recording will contain by chance. The odds of 16-bit audio
/// spelling out this many ASCII letters and digits in a row are nil, and the
/// time in it keeps two requests from sharing one.
fn boundary() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("taurus-dictation-{nanos:032x}")
}

/// The multipart body: the fields OpenAI's endpoint documents, then the file.
fn form(boundary: &str, model: &str, ask: Ask<'_>, wav: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(wav.len() + 1024);
    let mut field = |name: &str, value: &str| {
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    };
    field("model", model);
    field("response_format", "json");
    if let Some(language) = ask.language {
        field("language", language);
    }
    if !ask.prompt.is_empty() {
        field("prompt", ask.prompt);
    }
    out.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; \
             filename=\"dictation.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(wav);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

/// A key as a header value that a debug print shows redacted, or `None` for
/// one no header can carry.
fn sensitive(key: &str) -> Option<reqwest::header::HeaderValue> {
    let mut value = reqwest::header::HeaderValue::from_str(key).ok()?;
    value.set_sensitive(true);
    Some(value)
}

/// `base` with `segments` added to its path, whatever it ended in. A query on
/// the end, such as Azure's `?api-version=`, stays where it is.
fn join(base: &str, segments: &[&str]) -> Result<Url, VoiceError> {
    let mut url = Url::parse(base.trim()).map_err(|e| {
        VoiceError::Service(format!(
            "\"{base}\" isn't a URL Taurus can use ({e}). Fix it in Settings › Voice."
        ))
    })?;
    url.path_segments_mut()
        .map_err(|_| VoiceError::Service(format!("\"{base}\" can't have a path added to it.")))?
        .pop_if_empty()
        .extend(segments);
    Ok(url)
}

/// What to call a service in a message: OpenAI by name, anything else by host.
fn service_name(url: &Url) -> String {
    match url.host_str() {
        Some("api.openai.com") => "OpenAI".to_string(),
        Some(host) => host.to_string(),
        None => url.to_string(),
    }
}

fn unreachable(url: &Url, e: &reqwest::Error) -> VoiceError {
    let host = url.host_str().unwrap_or("the transcription service");
    let what = if e.is_timeout() {
        "it didn't answer in time".to_string()
    } else {
        // The innermost cause says the useful thing: "connection refused".
        let mut cause: &dyn std::error::Error = e;
        while let Some(next) = cause.source() {
            cause = next;
        }
        cause.to_string()
    };
    VoiceError::Service(format!(
        "Couldn't reach {host}: {what}. Check your connection, or the address in Settings › Voice."
    ))
}

/// A refusal as something to do about it.
async fn refused(service: &str, response: Response) -> VoiceError {
    let status = response.status();
    let url = response.url().clone();
    let body = response.text().await.unwrap_or_default();
    let said = said(&body).unwrap_or_else(|| {
        status
            .canonical_reason()
            .unwrap_or("no reason given")
            .to_string()
    });
    VoiceError::Service(match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => format!(
            "{service} didn't accept the API key: {said}. Check the key in Settings › Voice."
        ),
        StatusCode::NOT_FOUND => format!(
            "{url} wasn't found: {said}. Check the address in Settings › Voice; most servers \
             want it to end in /v1."
        ),
        StatusCode::TOO_MANY_REQUESTS => {
            format!("{service} is limiting requests or the account is out of credit: {said}")
        }
        _ => format!("{service} answered {status}: {said}"),
    })
}

/// The message in an error body, from whichever of the usual places it's in.
fn said(body: &str) -> Option<String> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    let found = [
        &json["error"]["message"],
        &json["error"],
        &json["detail"],
        &json["message"],
    ]
    .into_iter()
    .find_map(|v| v.as_str().map(str::to_string));
    found.filter(|s| !s.trim().is_empty())
}

/// The start of a body, for a message about it.
fn preview(body: &str) -> String {
    let body = body.trim();
    if body.is_empty() {
        return "an empty response".to_string();
    }
    let cut: String = body.chars().take(120).collect();
    if cut.len() < body.len() {
        format!("{cut}…")
    } else {
        cut
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Serves one request with `status`, `content_type` and `body`, and
    /// returns the request's bytes.
    async fn serve(
        status: &str,
        content_type: &str,
        body: &str,
    ) -> (String, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let head = format!(
            "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{body}",
            body.len()
        );
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 65536];
            loop {
                let n = socket.read(&mut buf).await.unwrap();
                request.extend_from_slice(&buf[..n]);
                if let Some(head_end) = find(&request, b"\r\n\r\n") {
                    let text = String::from_utf8_lossy(&request[..head_end]).to_string();
                    let length = text
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length: ")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if request.len() >= head_end + 4 + length {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
            request
        });
        (base, handle)
    }

    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    /// A second of a tone loud enough to count as speech.
    fn speech() -> Captured {
        Captured {
            samples: (0..WHISPER_RATE)
                .map(|n| (n as f32 * 0.05).sin() * 0.5)
                .collect(),
            peak: 0.5,
            truncated: false,
        }
    }

    fn service(base_url: String) -> Service {
        Service {
            base_url,
            model: "whisper-1".into(),
            key: Some("sk-test".into()),
            key_header: None,
        }
    }

    #[tokio::test]
    async fn the_recording_goes_up_as_a_wav_in_a_form_and_the_text_comes_back() {
        let (base, server) = serve(
            "200 OK",
            "application/json",
            r#"{"text":" Run the tests [MUSIC] now. "}"#,
        )
        .await;
        let audio = speech();
        let text = transcribe(
            &reqwest::Client::new(),
            &service(format!("{base}/v1")),
            &audio,
            Ask {
                language: Some("de"),
                prompt: "Taurus, taurus-ai-shell.",
            },
        )
        .await
        .unwrap();
        // Tidied the way whisper.cpp's text is.
        assert_eq!(text, "Run the tests now.");

        let request = server.await.unwrap();
        let head_end = find(&request, b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&request[..head_end]).to_ascii_lowercase();
        assert!(head.starts_with("post /v1/audio/transcriptions "), "{head}");
        assert!(head.contains("authorization: bearer sk-test"), "{head}");
        let boundary = head
            .lines()
            .find_map(|l| l.strip_prefix("content-type: multipart/form-data; boundary="))
            .expect("a multipart content type")
            .trim()
            .to_string();

        let body = &request[head_end + 4..];
        let text = String::from_utf8_lossy(body);
        for (name, value) in [
            ("model", "whisper-1"),
            ("response_format", "json"),
            ("language", "de"),
            ("prompt", "Taurus, taurus-ai-shell."),
        ] {
            let part = format!("name=\"{name}\"\r\n\r\n{value}\r\n--{boundary}");
            assert!(text.contains(&part), "no {name} field in {text:.400}");
        }
        assert!(
            text.contains("filename=\"dictation.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF"),
            "{text:.400}"
        );
        assert!(text.ends_with(&format!("\r\n--{boundary}--\r\n")));
        // The whole recording, at two bytes a sample after the header.
        let wav_at = find(body, b"RIFF").unwrap();
        let wav_end = body.len() - format!("\r\n--{boundary}--\r\n").len();
        assert_eq!(wav_end - wav_at, 44 + audio.samples.len() * 2);
    }

    #[tokio::test]
    async fn detecting_the_language_leaves_it_out_and_a_keyless_server_gets_no_header() {
        let (base, server) = serve("200 OK", "application/json", r#"{"text":"Hello."}"#).await;
        let mut keyless = service(format!("{base}/v1/"));
        keyless.key = None;
        let text = transcribe(&reqwest::Client::new(), &keyless, &speech(), Ask::default())
            .await
            .unwrap();
        assert_eq!(text, "Hello.");
        let request = String::from_utf8_lossy(&server.await.unwrap()).to_string();
        assert!(
            request.starts_with("POST /v1/audio/transcriptions "),
            "{request:.200}"
        );
        assert!(!request.contains("name=\"language\""));
        assert!(!request.contains("name=\"prompt\""));
        assert!(!request.to_ascii_lowercase().contains("authorization"));
    }

    #[tokio::test]
    async fn a_gateway_gets_its_header_and_keeps_its_api_version() {
        let (base, server) = serve("200 OK", "application/json", r#"{"text":"Hi."}"#).await;
        let gateway = Service {
            base_url: format!("{base}/openai/deployments/whisper?api-version=2024-06-01"),
            model: "whisper".into(),
            key: Some("sub-key".into()),
            key_header: Some(" api-key ".into()),
        };
        transcribe(&reqwest::Client::new(), &gateway, &speech(), Ask::default())
            .await
            .unwrap();
        let request = String::from_utf8_lossy(&server.await.unwrap()).to_ascii_lowercase();
        assert!(
            request.starts_with(
                "post /openai/deployments/whisper/audio/transcriptions?api-version=2024-06-01 "
            ),
            "{request:.200}"
        );
        assert!(request.contains("api-key: sub-key\r\n"), "{request:.400}");
        assert!(!request.contains("authorization"));
    }

    #[tokio::test]
    async fn a_server_that_answers_in_plain_text_is_read_too() {
        let (base, _server) = serve("200 OK", "text/plain; charset=utf-8", "Plain words.\n").await;
        let text = transcribe(
            &reqwest::Client::new(),
            &service(base),
            &speech(),
            Ask::default(),
        )
        .await
        .unwrap();
        assert_eq!(text, "Plain words.");
    }

    #[tokio::test]
    async fn an_answer_without_text_says_what_came_back() {
        let (base, _server) = serve("200 OK", "application/json", r#"{"segments":[]}"#).await;
        let err = transcribe(
            &reqwest::Client::new(),
            &service(base),
            &speech(),
            Ask::default(),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("can't read as a transcription"), "{err}");
        assert!(err.contains(r#"{"segments":[]}"#), "{err}");
    }

    #[tokio::test]
    async fn an_empty_transcription_is_nothing_heard() {
        let (base, _server) = serve(
            "200 OK",
            "application/json",
            r#"{"text":" [BLANK_AUDIO] "}"#,
        )
        .await;
        let err = transcribe(
            &reqwest::Client::new(),
            &service(base),
            &speech(),
            Ask::default(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, VoiceError::NothingHeard), "{err}");
    }

    #[tokio::test]
    async fn a_refused_key_says_where_to_fix_it() {
        let (base, _server) = serve(
            "401 Unauthorized",
            "application/json",
            r#"{"error":{"message":"Incorrect API key provided"}}"#,
        )
        .await;
        let err = transcribe(
            &reqwest::Client::new(),
            &service(base),
            &speech(),
            Ask::default(),
        )
        .await
        .unwrap_err()
        .to_string();
        assert_eq!(
            err,
            "127.0.0.1 didn't accept the API key: Incorrect API key provided. Check the key in \
             Settings › Voice."
        );
    }

    #[tokio::test]
    async fn silence_is_never_sent() {
        // Nothing is listening: a request would fail as unreachable instead.
        let quiet = Captured {
            samples: vec![0.001; WHISPER_RATE as usize],
            peak: 0.001,
            truncated: false,
        };
        let err = transcribe(
            &reqwest::Client::new(),
            &service("http://127.0.0.1:9/v1".into()),
            &quiet,
            Ask::default(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, VoiceError::NothingHeard), "{err}");
    }

    #[tokio::test]
    async fn nobody_listening_is_said_plainly() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        drop(listener);
        let err = transcribe(
            &reqwest::Client::new(),
            &service(base),
            &speech(),
            Ask::default(),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.starts_with("Couldn't reach 127.0.0.1:"), "{err}");
    }

    #[test]
    fn the_wav_header_describes_16_khz_mono() {
        let bytes = wav(&[0.0, 1.0, -1.0]);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 36 + 6);
        assert_eq!(&bytes[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes([bytes[22], bytes[23]]), 1, "mono");
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            WHISPER_RATE
        );
        assert_eq!(u16::from_le_bytes([bytes[34], bytes[35]]), 16, "bits");
        assert_eq!(&bytes[36..40], b"data");
        let samples: Vec<i16> = bytes[44..]
            .chunks(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        assert_eq!(samples, [0, i16::MAX, -i16::MAX]);
    }
}
