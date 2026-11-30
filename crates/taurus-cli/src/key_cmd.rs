//! `taurus key` — API keys in the OS credential store.
//!
//! Model providers, web-search backends, speech services and the dictation
//! service all keep their keys here, under separate namespaces, and
//! `--search`, `--speech` or `--dictation` is what picks between them. Without them those keys could only be stored from the
//! desktop app, which would leave the CLI with the worse half of a feature both
//! frontends share.
//!
//! The secret is read from stdin, never from an argument. A key on the command
//! line is visible to every process on the machine through `ps`, and it lands
//! in the shell history of whoever typed it — which is most of what storing it
//! in a keychain was meant to avoid.

use std::io::{IsTerminal, Read};
use std::process::ExitCode;

use clap::Subcommand;
use taurus_host::config::{DictationEngine, SpeechEngine};
use taurus_host::{secrets::KeyStatus, Host};

#[derive(Subcommand)]
pub enum KeyCommand {
    /// Store an API key, read from stdin.
    Set {
        /// Provider id from `providers.json`, a backend id from
        /// `search.json` with `--search`, `elevenlabs` or `openai` with
        /// `--speech`, or `openai` with `--dictation`.
        id: String,
        /// Store this against a web-search backend rather than a provider.
        #[arg(long, conflicts_with_all = ["speech", "dictation"])]
        search: bool,
        /// Store this against a speech service that reads replies aloud.
        #[arg(long, conflicts_with = "dictation")]
        speech: bool,
        /// Store this against the service that transcribes dictation.
        #[arg(long)]
        dictation: bool,
    },
    /// Remove a stored key.
    Clear {
        id: String,
        /// Clear a web-search backend's key rather than a provider's.
        #[arg(long, conflicts_with_all = ["speech", "dictation"])]
        search: bool,
        /// Clear a speech service's key rather than a provider's.
        #[arg(long, conflicts_with = "dictation")]
        speech: bool,
        /// Clear the dictation service's key rather than a provider's.
        #[arg(long)]
        dictation: bool,
    },
    /// Show where every key comes from.
    Status,
}

pub async fn run(host: &Host, command: KeyCommand) -> Result<ExitCode, String> {
    match command {
        KeyCommand::Set {
            id, speech: true, ..
        } => {
            let engine = speech_engine(&id)?;
            let key = read_key()?;
            off_runtime(move || Host::set_speech_key(engine, &key)).await?;
            println!("Stored the key for speech service '{id}'.");
            if let Some((_, KeyStatus::Overridden { variable })) = host
                .speech_key_statuses()
                .await
                .into_iter()
                .find(|(e, _)| *e == engine)
            {
                println!(
                    "Note: ${variable} is set and takes precedence, so this key will not be \
                     used until that variable is unset."
                );
            }
            Ok(ExitCode::SUCCESS)
        }

        KeyCommand::Clear {
            id, speech: true, ..
        } => {
            let engine = speech_engine(&id)?;
            off_runtime(move || Host::clear_speech_key(engine)).await?;
            println!("Removed any stored key for speech service '{id}'.");
            Ok(ExitCode::SUCCESS)
        }

        KeyCommand::Set {
            id,
            dictation: true,
            ..
        } => {
            let engine = dictation_engine(&id)?;
            let key = read_key()?;
            off_runtime(move || Host::set_dictation_key(engine, &key)).await?;
            println!("Stored the key for dictation service '{id}'.");
            if let KeyStatus::Overridden { variable } = host.dictation_key_status().await {
                println!(
                    "Note: ${variable} is set and takes precedence, so this key will not be \
                     used until that variable is unset."
                );
            }
            Ok(ExitCode::SUCCESS)
        }

        KeyCommand::Clear {
            id,
            dictation: true,
            ..
        } => {
            let engine = dictation_engine(&id)?;
            off_runtime(move || Host::clear_dictation_key(engine)).await?;
            println!("Removed any stored key for dictation service '{id}'.");
            Ok(ExitCode::SUCCESS)
        }

        KeyCommand::Set { id, search, .. } => {
            let key = read_key()?;
            let what = if search { "search backend" } else { "provider" };
            if search {
                host.set_search_key(&id, &key).await?;
            } else {
                host.set_provider_key(&id, &key).await?;
            }

            println!("Stored the key for {what} '{id}'.");
            // Saying so at the moment of storing beats letting them discover it
            // through a 401 that names nothing.
            if let KeyStatus::Overridden { variable } = status_of(host, &id, search).await {
                println!(
                    "Note: ${variable} is set and takes precedence, so this key will not be \
                     used until that variable is unset."
                );
            }
            Ok(ExitCode::SUCCESS)
        }

        KeyCommand::Clear { id, search, .. } => {
            if search {
                host.clear_search_key(&id).await?;
            } else {
                host.clear_provider_key(&id).await?;
            }
            println!("Removed any stored key for '{id}'.");
            Ok(ExitCode::SUCCESS)
        }

        KeyCommand::Status => {
            let providers = host.key_statuses().await;
            let backends = host.search_key_statuses();
            let speech: Vec<(String, KeyStatus)> = host
                .speech_key_statuses()
                .await
                .into_iter()
                .map(|(engine, status)| (engine.id().to_string(), status))
                .collect();
            let dictation = vec![(
                DictationEngine::OpenAi.id().to_string(),
                host.dictation_key_status().await,
            )];
            if providers.is_empty() && backends.is_empty() && speech.is_empty() {
                println!("Nothing is configured that takes a key.");
                return Ok(ExitCode::SUCCESS);
            }

            // Labelled by section rather than listed together: the two
            // namespaces allow the same id in both, and an undifferentiated
            // list would show it twice with no way to tell which was which.
            for (heading, statuses) in [
                ("providers", &providers),
                ("search", &backends),
                ("speech", &speech),
                ("dictation", &dictation),
            ] {
                if statuses.is_empty() {
                    continue;
                }
                println!("{heading}:");
                for (id, status) in statuses.iter() {
                    println!("  {:<18} {}", id, describe(status));
                }
            }

            if !Host::keychain_available() {
                println!();
                println!(
                    "This machine has no usable credential store, so keys can only come from \
                     environment variables."
                );
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// The speech service `id` names, of the ones that take a key.
fn speech_engine(id: &str) -> Result<SpeechEngine, String> {
    match id {
        "elevenlabs" => Ok(SpeechEngine::ElevenLabs),
        "openai" => Ok(SpeechEngine::OpenAi),
        "system" => Err("the system voice takes no key".into()),
        other => Err(format!(
            "'{other}' isn't a speech service; the ones that take a key are 'elevenlabs' and \
             'openai'"
        )),
    }
}

/// The dictation service `id` names, of the ones that take a key.
fn dictation_engine(id: &str) -> Result<DictationEngine, String> {
    match id {
        "openai" => Ok(DictationEngine::OpenAi),
        "local" => Err("dictation on this computer takes no key".into()),
        other => Err(format!(
            "'{other}' isn't a dictation service; the one that takes a key is 'openai'"
        )),
    }
}

/// Runs a credential store call on a blocking thread: with a locked keychain
/// it waits on the OS's dialog.
async fn off_runtime(
    call: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    tokio::task::spawn_blocking(call)
        .await
        .map_err(|e| format!("the credential store call failed: {e}"))?
}

fn describe(status: &KeyStatus) -> String {
    match status {
        KeyStatus::Missing => "none".into(),
        KeyStatus::Keychain => "keychain".into(),
        KeyStatus::Environment { variable } => format!("${variable}"),
        KeyStatus::Overridden { variable } => {
            format!("${variable}  (a stored key is being overridden)")
        }
    }
}

async fn status_of(host: &Host, wanted: &str, search: bool) -> KeyStatus {
    let statuses = if search {
        host.search_key_statuses()
    } else {
        host.key_statuses().await
    };
    statuses
        .into_iter()
        .find(|(id, _)| id == wanted)
        .map(|(_, status)| status)
        .unwrap_or(KeyStatus::Missing)
}

/// Reads the key from stdin.
///
/// At a terminal the input is not echoed, so the key does not end up on screen
/// or in a scrollback buffer. Piped input is read whole instead of prompted for,
/// which is what makes `taurus key set openai < key.txt` and a pipe from a
/// password manager work without the prompt landing in the stored value.
fn read_key() -> Result<String, String> {
    let key = if std::io::stdin().is_terminal() {
        rpassword::prompt_password("Key (not echoed): ")
            .map_err(|e| format!("could not read the key: {e}"))?
    } else {
        let mut piped = String::new();
        std::io::stdin()
            .read_to_string(&mut piped)
            .map_err(|e| format!("could not read the key: {e}"))?;
        piped
    };

    let key = key.trim().to_string();
    if key.is_empty() {
        return Err("no key was given".into());
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_speech_service_is_named_the_way_settings_names_it() {
        for engine in [SpeechEngine::ElevenLabs, SpeechEngine::OpenAi] {
            assert_eq!(speech_engine(engine.id()), Ok(engine));
        }
        assert!(speech_engine("system").unwrap_err().contains("no key"));
        assert!(speech_engine("brave").unwrap_err().contains("elevenlabs"));
    }

    #[test]
    fn a_dictation_service_is_named_the_way_settings_names_it() {
        assert_eq!(
            dictation_engine(DictationEngine::OpenAi.id()),
            Ok(DictationEngine::OpenAi)
        );
        assert!(dictation_engine("local").unwrap_err().contains("no key"));
        assert!(dictation_engine("elevenlabs").is_err());
    }
}
