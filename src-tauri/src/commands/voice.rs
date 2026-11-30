//! The composer's mic: speech models, recording, and transcription.
//!
//! By default all of it is on this machine, and the one thing here that
//! reaches the network is [`voice_download`], which the window only calls
//! after asking. The other is [`voice_stop`] once somebody has picked a
//! transcription service in Settings › Voice. See `taurus_voice` for what each
//! piece does.

use super::*;

use taurus_host::config::{DictationEngine, DictationSettings};
use taurus_voice::VoiceError;

/// Where a model download is filed in [`AppState::stoppable`].
const VOICE_DOWNLOAD: &str = "voice-download";

/// One speech model, as Settings and the mic's first-use prompt show it.
#[derive(Serialize, TS)]
#[ts(export)]
pub struct VoiceModel {
    pub id: String,
    pub summary: String,
    #[ts(type = "number")]
    pub bytes: u64,
    pub english_only: bool,
    pub installed: bool,
}

/// A language the multilingual models can be told to expect.
#[derive(Serialize, TS)]
#[ts(export)]
pub struct VoiceLanguage {
    pub code: String,
    pub name: String,
}

/// What the mic needs to know before it's pressed.
#[derive(Serialize, TS)]
#[ts(export)]
pub struct VoiceStatus {
    /// The model settings name. Always one of `models`: a name the app
    /// doesn't know is refused when it's saved, and a hand-edited one falls
    /// back to the default here so the mic still has something to offer.
    pub model: String,
    pub models: Vec<VoiceModel>,
    /// The language settings name, as a code, or `auto`. Like `model`, a
    /// hand-edited one the app doesn't know comes back as `auto`.
    pub language: String,
    /// Every language there is to choose, by name. `auto` isn't one of them.
    pub languages: Vec<VoiceLanguage>,
    /// The default input device, or `None` when there isn't one or the
    /// system's audio service didn't answer in time.
    #[ts(optional)]
    pub microphone: Option<String>,
    /// Where downloaded models are kept, for Settings to show.
    pub folder: String,
    /// What the mic's recordings are transcribed with. A service needs no
    /// model downloaded, so the mic doesn't offer one.
    pub dictation: DictationEngine,
}

/// What Settings › Voice needs to draw the transcription service's fields.
///
/// Apart from [`VoiceStatus`], which the mic reads on every press: the key's
/// status is a read of the credential store, and that belongs to opening
/// Settings, not to talking.
#[derive(Serialize, TS)]
#[ts(export)]
pub struct DictationStatus {
    pub settings: DictationSettings,
    pub key_status: KeyStatus,
}

/// How far a download is.
#[derive(Clone, Serialize, TS)]
#[ts(export)]
pub struct VoiceDownload {
    #[ts(type = "number")]
    pub done: u64,
    #[ts(type = "number")]
    pub total: u64,
}

fn text(e: VoiceError) -> String {
    e.to_string()
}

/// The model settings name, or the default when that name isn't one the app
/// knows. See [`VoiceStatus::model`].
async fn chosen_model(state: &AppState) -> &'static taurus_voice::ModelSpec {
    let named = state.host.settings().await.voice_model;
    taurus_voice::spec(&named).unwrap_or_else(|_| {
        tracing::warn!(model = %named, "settings name an unknown voice model; using the default");
        taurus_voice::spec(taurus_voice::DEFAULT_MODEL).expect("the default is in the catalog")
    })
}

/// The language settings name, or `auto` when it isn't one whisper.cpp knows.
/// See [`VoiceStatus::language`].
async fn chosen_language(state: &AppState) -> &'static str {
    let named = state.host.settings().await.voice_language;
    taurus_voice::language(&named).unwrap_or_else(|_| {
        tracing::warn!(language = %named, "settings name an unknown voice language; detecting it");
        taurus_voice::AUTO
    })
}

#[tauri::command]
pub async fn voice_status(state: State<'_, Arc<AppState>>) -> CmdResult<VoiceStatus> {
    let chosen = chosen_model(&state).await;
    let language = chosen_language(&state).await;
    let voice = state.voice.clone();
    let models = taurus_voice::MODELS
        .iter()
        .map(|m| VoiceModel {
            id: m.id.to_string(),
            summary: m.summary.to_string(),
            bytes: m.bytes,
            english_only: m.english_only,
            installed: voice.models().installed(m),
        })
        .collect();
    // Asking for the device name goes through the platform's audio service,
    // which can hang (see `taurus_voice::capture`'s open timeout). A status
    // that never returns would take Settings down with it, so this one gives
    // up and reports no microphone.
    let microphone = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        tokio::task::spawn_blocking(taurus_voice::input_device_name),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .flatten();
    Ok(VoiceStatus {
        model: chosen.id.to_string(),
        models,
        language: language.to_string(),
        languages: taurus_voice::languages()
            .into_iter()
            .map(|l| VoiceLanguage {
                code: l.code.to_string(),
                name: l.name,
            })
            .collect(),
        microphone,
        folder: voice.models().dir().display().to_string(),
        dictation: state.host.settings().await.dictation.engine,
    })
}

#[tauri::command]
pub async fn dictation_status(state: State<'_, Arc<AppState>>) -> CmdResult<DictationStatus> {
    Ok(DictationStatus {
        settings: state.host.settings().await.dictation,
        key_status: state.host.dictation_key_status().await,
    })
}

#[tauri::command]
pub async fn save_dictation_settings(
    state: State<'_, Arc<AppState>>,
    settings: DictationSettings,
) -> CmdResult<()> {
    let settings = tidy(settings)?;
    state.host.set_dictation(settings).await?;
    emit_status(&state).await;
    Ok(())
}

/// Trims what was typed, puts back the defaults for what was emptied, and
/// refuses an address that isn't one. The same rules as reading aloud's.
fn tidy(mut settings: DictationSettings) -> CmdResult<DictationSettings> {
    let defaults = DictationSettings::default().openai;
    let trimmed = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty());
    let openai = &mut settings.openai;
    openai.base_url = trimmed(&openai.base_url).unwrap_or(defaults.base_url);
    openai.model = trimmed(&openai.model).unwrap_or(defaults.model);
    openai.api_key_env = openai.api_key_env.as_deref().and_then(trimmed);
    openai.api_key_header = openai.api_key_header.as_deref().and_then(trimmed);
    match taurus_voice::remote::Url::parse(&openai.base_url) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => {}
        _ => {
            return Err(format!(
                "\"{}\" isn't an address Taurus can send dictation to. It should look like \
                 https://api.openai.com/v1 or http://localhost:8000/v1.",
                openai.base_url
            ))
        }
    }
    Ok(settings)
}

#[tauri::command]
pub async fn set_dictation_key(key: String) -> CmdResult<()> {
    off_runtime(move || Host::set_dictation_key(DictationEngine::OpenAi, key.trim())).await
}

#[tauri::command]
pub async fn clear_dictation_key() -> CmdResult<()> {
    off_runtime(|| Host::clear_dictation_key(DictationEngine::OpenAi)).await
}

#[tauri::command]
pub async fn set_voice_model(state: State<'_, Arc<AppState>>, model: String) -> CmdResult<()> {
    let spec = taurus_voice::spec(&model).map_err(text)?;
    state.host.set_voice_model(spec.id).await?;
    emit_status(&state).await;
    Ok(())
}

#[tauri::command]
pub async fn set_voice_language(
    state: State<'_, Arc<AppState>>,
    language: String,
) -> CmdResult<()> {
    let code = taurus_voice::language(&language).map_err(text)?;
    state.host.set_voice_language(code).await?;
    emit_status(&state).await;
    Ok(())
}

/// Downloads a speech model, reporting progress, and resolves once it's
/// checked and in place.
#[tauri::command]
pub async fn voice_download(
    state: State<'_, Arc<AppState>>,
    model: String,
    on_progress: Channel<VoiceDownload>,
) -> CmdResult<()> {
    let spec = taurus_voice::spec(&model).map_err(text)?;
    // One at a time. A second press replaces the first, which is what the
    // picker wants if somebody changes their mind mid-download.
    let running = state.stoppable.start(VOICE_DOWNLOAD);
    info!(model = spec.id, "downloading a speech model");
    let result = state
        .voice
        .models()
        .download(spec, &running.cancel, |done, total| {
            // A closed channel means the prompt went away. The download is
            // still worth finishing; it's what the next press needs.
            let _ = on_progress.send(VoiceDownload { done, total });
        })
        .await;
    match result {
        Ok(()) => {
            info!(model = spec.id, "speech model downloaded and verified");
            Ok(())
        }
        Err(e) => {
            if !matches!(e, VoiceError::Canceled) {
                error!(model = spec.id, error = %e, "speech model download failed");
            }
            Err(text(e))
        }
    }
}

#[tauri::command]
pub fn stop_voice_download(state: State<'_, Arc<AppState>>) {
    state.stoppable.stop(VOICE_DOWNLOAD);
}

#[tauri::command]
pub async fn delete_voice_model(state: State<'_, Arc<AppState>>, model: String) -> CmdResult<()> {
    let spec = taurus_voice::spec(&model).map_err(text)?;
    let voice = state.voice.clone();
    off_runtime(move || voice.models().delete(spec).map_err(text)).await
}

/// Opens the microphone. `on_level` gets the input level, 0 to 1, about
/// twenty times a second until [`voice_stop`] or [`voice_cancel`].
///
/// Refuses before opening anything when the model isn't downloaded, so a
/// press never records something there's no way to transcribe. A service
/// needs no model, so that's only checked when transcribing here.
#[tauri::command]
pub async fn voice_start(state: State<'_, Arc<AppState>>, on_level: Channel<f32>) -> CmdResult<()> {
    if state.host.settings().await.dictation.engine == DictationEngine::Local {
        let spec = chosen_model(&state).await;
        state.voice.models().ready(spec).map_err(text)?;
    }
    let voice = state.voice.clone();
    // Off the runtime: opening a device is normally instant but can block for
    // as long as the platform's audio service does, up to the capture's own
    // timeout.
    off_runtime(move || {
        voice
            .start(move |level| {
                let _ = on_level.send(level);
            })
            .map_err(text)
    })
    .await?;
    info!("listening");
    Ok(())
}

/// Closes the microphone and returns what was said.
#[tauri::command]
pub async fn voice_stop(state: State<'_, Arc<AppState>>) -> CmdResult<String> {
    let dictation = state.host.settings().await.dictation;
    if dictation.engine == DictationEngine::OpenAi {
        return transcribe_on_service(&state, dictation).await;
    }
    let spec = chosen_model(&state).await;
    let language = chosen_language(&state).await;
    let workspace = state.host.workspace().await;
    let abort = Arc::new(AtomicBool::new(false));
    *state.voice_abort.lock().unwrap_or_else(|e| e.into_inner()) = Arc::clone(&abort);
    let voice = state.voice.clone();
    off_runtime(move || {
        let audio = voice.stop().map_err(text)?;
        if audio.truncated {
            tracing::warn!("dictation ran past the recording limit; its end was dropped");
        }
        let hint = hint(&workspace);
        let started = std::time::Instant::now();
        let heard = voice.transcribe(spec.id, language, &audio, &hint, abort);
        info!(
            seconds = audio.seconds(),
            language,
            took_ms = started.elapsed().as_millis() as u64,
            ok = heard.is_ok(),
            "transcribed a dictation"
        );
        heard.map_err(text)
    })
    .await
}

/// [`voice_stop`] for a transcription service: the recording goes up, and the
/// text comes back.
async fn transcribe_on_service(
    state: &AppState,
    dictation: DictationSettings,
) -> CmdResult<String> {
    let language = chosen_language(state).await;
    let workspace = state.host.workspace().await;
    let abort = Arc::new(AtomicBool::new(false));
    *state.voice_abort.lock().unwrap_or_else(|e| e.into_inner()) = Arc::clone(&abort);
    let voice = state.voice.clone();
    let openai = dictation.openai;
    let variable = openai.api_key_env.clone();
    // Off the runtime, both: closing the capture thread waits for it, and
    // the key is a read of the credential store, which can wait on a dialog.
    let (audio, key) = off_runtime(move || {
        let audio = voice.stop().map_err(text)?;
        let key = Host::dictation_key(DictationEngine::OpenAi, variable.as_deref());
        Ok((audio, key))
    })
    .await?;
    if audio.truncated {
        tracing::warn!("dictation ran past the recording limit; its end was dropped");
    }
    let service = taurus_voice::remote::Service {
        base_url: openai.base_url,
        model: openai.model,
        key,
        key_header: openai.api_key_header,
    };
    let hint = hint(&workspace);
    let started = std::time::Instant::now();
    // Escape sets the flag, as it does for whisper.cpp; here it drops the
    // request rather than waiting for the service to finish.
    let heard = tokio::select! {
        heard = state.voice.transcribe_on(&service, language, &audio, &hint) => heard,
        () = aborted(&abort) => Err(VoiceError::Canceled),
    };
    info!(
        seconds = audio.seconds(),
        language,
        took_ms = started.elapsed().as_millis() as u64,
        ok = heard.is_ok(),
        "transcribed a dictation on a service"
    );
    heard.map_err(text)
}

/// Resolves once `flag` is set. Polled, because the flag is shared with
/// whisper.cpp's abort callback, which can only read an atomic.
async fn aborted(flag: &AtomicBool) {
    while !flag.load(Ordering::Relaxed) {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Closes the microphone and drops what it heard, or stops a transcription
/// that's under way. Safe to call when neither is happening.
#[tauri::command]
pub fn voice_cancel(state: State<'_, Arc<AppState>>) {
    state.voice.cancel();
    state
        .voice_abort
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .store(true, Ordering::Relaxed);
}

/// The words to prime the model with for this workspace: its name and what's
/// at its top level. See `taurus_voice::hint_for`.
fn hint(workspace: &std::path::Path) -> String {
    let name = workspace
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut names: Vec<String> = std::fs::read_dir(workspace)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.len() <= 40)
                .collect()
        })
        .unwrap_or_default();
    // Sorted so the same folder always primes the same way.
    names.sort();
    taurus_voice::hint_for(&name, names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_default_is_the_catalog_default() {
        // Two crates name the default, and neither depends on the other.
        assert_eq!(
            taurus_host::config::DEFAULT_VOICE_MODEL,
            taurus_voice::DEFAULT_MODEL
        );
    }

    #[test]
    fn a_dictation_address_is_tidied_and_one_that_is_not_one_is_refused() {
        let mut settings = DictationSettings::default();
        settings.openai.base_url = "  ".into();
        settings.openai.model = " whisper-large-v3 ".into();
        settings.openai.api_key_env = Some(" ".into());
        let tidied = tidy(settings).unwrap();
        assert_eq!(tidied.openai.base_url, "https://api.openai.com/v1");
        assert_eq!(tidied.openai.model, "whisper-large-v3");
        assert_eq!(tidied.openai.api_key_env, None);

        let mut settings = DictationSettings::default();
        settings.openai.base_url = "localhost:8000".into();
        let err = tidy(settings).unwrap_err();
        assert!(err.contains("\"localhost:8000\""), "{err}");
    }

    #[test]
    fn the_hint_names_the_workspace_and_its_top_level() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("taurus-ai-shell");
        std::fs::create_dir_all(ws.join("crates")).unwrap();
        std::fs::write(ws.join("README.md"), "").unwrap();
        std::fs::write(ws.join(".gitignore"), "").unwrap();
        assert_eq!(hint(&ws), "Taurus, taurus-ai-shell, README.md, crates.");
    }
}
