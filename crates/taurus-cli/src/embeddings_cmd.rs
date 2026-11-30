//! `taurus embeddings` — the embedding models Taurus runs itself.
//!
//! Without this, only the app's Settings › Search could fetch one, so a
//! machine with only the CLI could never turn built-in search on. The
//! download is the host's, the same call the app makes, so the files land in
//! the same folder and are checked the same way.

use std::io::{IsTerminal, Write};
use std::process::ExitCode;

use clap::Subcommand;
use taurus_host::Host;
use tokio_util::sync::CancellationToken;

#[derive(Subcommand)]
pub enum EmbeddingsCommand {
    /// List the models Taurus can run itself, and which are downloaded.
    List,
    /// Download one, checking every file against its pinned SHA-256.
    ///
    /// With no model named, downloads the one semantic search is set to run
    /// here, or the default if it isn't set to one.
    Download {
        /// A model from `taurus embeddings list`.
        model: Option<String>,
        /// Also set semantic search to run this model, as choosing it under
        /// Settings › Search does.
        #[arg(long = "use")]
        use_it: bool,
    },
    /// Delete a downloaded model's files.
    Delete {
        /// A model from `taurus embeddings list`.
        model: String,
    },
}

pub async fn run(host: &Host, command: EmbeddingsCommand) -> Result<ExitCode, String> {
    match command {
        EmbeddingsCommand::List => {
            for model in host.builtin_embedding_models().await {
                let state = match (model.installed, model.chosen) {
                    (true, true) => "in use",
                    (true, false) => "downloaded",
                    // Search is set to it and is off until it's fetched,
                    // which is the line worth reading.
                    (false, true) => "chosen, not downloaded",
                    (false, false) => "",
                };
                println!(
                    "{:<24} {:>7}  {:<11} {:<22} {}",
                    model.spec.id,
                    megabytes(model.spec.bytes()),
                    model.spec.license,
                    state,
                    model.spec.summary
                );
            }
            println!(
                "\nKept in {}",
                host.local_embeddings().files().dir().display()
            );
            Ok(ExitCode::SUCCESS)
        }

        EmbeddingsCommand::Download { model, use_it } => {
            let spec = host
                .builtin_embedding_model(model.as_deref())
                .await
                .map_err(|e| e.to_string())?;

            if host.local_embeddings().files().installed(spec) {
                println!("{} is already downloaded.", spec.id);
            } else {
                let cancel = CancellationToken::new();
                // Stopped rather than killed, so the half-written file is
                // removed instead of left beside the model.
                let on_interrupt = cancel.clone();
                let watcher = tokio::spawn(async move {
                    if tokio::signal::ctrl_c().await.is_ok() {
                        on_interrupt.cancel();
                    }
                });
                let progress = Progress::new(spec.id, std::io::stderr().is_terminal());
                let result = host
                    .download_embedding_model(spec, &cancel, |done, total| {
                        progress.report(done, total)
                    })
                    .await;
                watcher.abort();
                progress.finish();
                result.map_err(|e| e.to_string())?;
                println!(
                    "Downloaded {} to {}.",
                    spec.id,
                    host.local_embeddings().files().path(spec).display()
                );
            }

            let chosen = host
                .builtin_embedding_models()
                .await
                .into_iter()
                .any(|m| m.chosen && m.spec.id == spec.id);
            if chosen {
                println!("Semantic search runs on it.");
            } else if use_it {
                host.use_builtin_embedding_model(spec).await?;
                println!("Semantic search is now set to run {} here.", spec.id);
            } else {
                println!(
                    "Semantic search isn't set to it. To set it: taurus embeddings download {} --use",
                    spec.id
                );
            }
            Ok(ExitCode::SUCCESS)
        }

        EmbeddingsCommand::Delete { model } => {
            let spec = host
                .builtin_embedding_model(Some(&model))
                .await
                .map_err(|e| e.to_string())?;
            if !host.local_embeddings().files().installed(spec) {
                println!("{} isn't downloaded.", spec.id);
                return Ok(ExitCode::SUCCESS);
            }
            host.delete_embedding_model(spec).await?;
            println!("Deleted {}.", spec.id);
            if host
                .builtin_embedding_models()
                .await
                .iter()
                .any(|m| m.chosen && m.spec.id == spec.id)
            {
                println!(
                    "Semantic search is still set to it, so it's off until it's downloaded again."
                );
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// Progress on stderr, so stdout carries only the result.
///
/// At a terminal it's one line rewritten in place. Piped, a rewritten line is
/// a run of carriage returns in a log, so it's a plain line at each tenth.
struct Progress {
    model: &'static str,
    terminal: bool,
    /// The last tenth printed when piped. Atomic only because the download
    /// future must be `Send` and the callback is `Fn`.
    tenth: std::sync::atomic::AtomicU64,
}

impl Progress {
    fn new(model: &'static str, terminal: bool) -> Self {
        Self {
            model,
            terminal,
            tenth: std::sync::atomic::AtomicU64::new(u64::MAX),
        }
    }

    fn report(&self, done: u64, total: u64) {
        let line = progress_line(self.model, done, total);
        let mut err = std::io::stderr().lock();
        if self.terminal {
            // Padded so a shorter line covers the end of a longer one.
            let _ = write!(err, "\r{line:<60}");
            let _ = err.flush();
        } else {
            let tenth = tenth(done, total);
            let last = self.tenth.swap(tenth, std::sync::atomic::Ordering::Relaxed);
            if last != tenth {
                let _ = writeln!(err, "{line}");
            }
        }
    }

    /// Ends the line being rewritten, so what follows starts on its own.
    fn finish(&self) {
        if self.terminal {
            eprintln!();
        }
    }
}

/// How many whole tenths of the download are done.
fn tenth(done: u64, total: u64) -> u64 {
    (done.min(total) * 10).checked_div(total).unwrap_or(0)
}

fn progress_line(model: &str, done: u64, total: u64) -> String {
    let percent = (done.min(total) * 100).checked_div(total).unwrap_or(0);
    format!(
        "Downloading {model}: {} of {} ({percent}%)",
        megabytes(done),
        megabytes(total)
    )
}

/// Bytes as whole megabytes, the way Settings › Search shows a download.
fn megabytes(bytes: u64) -> String {
    format!("{} MB", (bytes + 500_000) / 1_000_000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        command: EmbeddingsCommand,
    }

    fn other_name(command: &EmbeddingsCommand) -> &'static str {
        match command {
            EmbeddingsCommand::List => "list",
            EmbeddingsCommand::Download { .. } => "download",
            EmbeddingsCommand::Delete { .. } => "delete",
        }
    }

    #[test]
    fn download_takes_an_optional_model_and_use() {
        let parsed = Cli::try_parse_from(["embeddings", "download"]).unwrap();
        assert!(matches!(
            parsed.command,
            EmbeddingsCommand::Download {
                model: None,
                use_it: false
            }
        ));
        let parsed =
            Cli::try_parse_from(["embeddings", "download", "nomic-embed-text-v1.5", "--use"])
                .unwrap();
        match parsed.command {
            EmbeddingsCommand::Download { model, use_it } => {
                assert_eq!(model.as_deref(), Some("nomic-embed-text-v1.5"));
                assert!(use_it);
            }
            other => panic!("parsed as something else: {}", other_name(&other)),
        }
        assert!(matches!(
            Cli::try_parse_from(["embeddings", "list"]).unwrap().command,
            EmbeddingsCommand::List
        ));
        // Deleting has to name what it deletes.
        assert!(Cli::try_parse_from(["embeddings", "delete"]).is_err());
        assert!(matches!(
            Cli::try_parse_from(["embeddings", "delete", "CodeRankEmbed"]).unwrap().command,
            EmbeddingsCommand::Delete { model } if model == "CodeRankEmbed"
        ));
    }

    #[test]
    fn the_progress_line_reads_as_the_app_shows_it() {
        assert_eq!(
            progress_line("CodeRankEmbed", 273_825_671, 547_651_342),
            "Downloading CodeRankEmbed: 274 MB of 548 MB (50%)"
        );
        assert_eq!(
            progress_line("CodeRankEmbed", 0, 0),
            "Downloading CodeRankEmbed: 0 MB of 0 MB (0%)"
        );
    }

    #[test]
    fn piped_progress_moves_a_tenth_at_a_time() {
        assert_eq!(tenth(0, 1_000), 0);
        assert_eq!(tenth(99, 1_000), 0);
        assert_eq!(tenth(100, 1_000), 1);
        assert_eq!(tenth(1_000, 1_000), 10);
        // A callback past the end, or before the size is known, stays in range.
        assert_eq!(tenth(2_000, 1_000), 10);
        assert_eq!(tenth(5, 0), 0);
    }
}
