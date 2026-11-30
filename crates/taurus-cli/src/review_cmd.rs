//! `taurus review` — reading a turn back to an agent that did not write it.
//!
//! Listing is the default here for the reason it is in `taurus rewind`: naming
//! no turn is a question, and a command that starts a model round trip because
//! somebody left an argument off is a command that surprises people. So a bare
//! `taurus review` prints what there is to review, and `--turn` runs one.
//!
//! What it prints is the reviewer's own words plus two facts that are not in
//! them: which model produced it, and which of the turn's files it did not see.
//! A review that covered four of six files and did not say so reads as a clean
//! bill of health for all six.
//!
//! See [`taurus_host::review`] for what the reviewer is given and, more to the
//! point, what it is deliberately not.

use std::process::ExitCode;

use taurus_host::{sessions, Checkpoint, Host};
use tokio_util::sync::CancellationToken;

pub async fn run(
    host: &Host,
    session: Option<&str>,
    turn: Option<u32>,
    again: bool,
    provider: Option<&str>,
    model: Option<&str>,
) -> Result<ExitCode, String> {
    let workspace = host.workspace().await;

    let session_id = match session {
        Some(id) => id.to_string(),
        None => {
            sessions::latest(&workspace)
                .ok_or_else(|| {
                    format!(
                        "no saved sessions for {}. Start one with `taurus repl`.",
                        workspace.display()
                    )
                })?
                .id
        }
    };
    // The conversation's own folder: its checkpoints are kept under it, and
    // it's the tree they describe. A conversation from another workspace, named
    // by id, otherwise found no checkpoints, or put files back in this one.
    let workspace = sessions::workspace_of(&session_id).unwrap_or(workspace);
    let store = host.checkpoints_for(&workspace);

    let turns = store.turns(&session_id)?;
    if turns.is_empty() {
        println!("Session {session_id} changed no files, so there is nothing to review.");
        return Ok(ExitCode::SUCCESS);
    }

    let Some(turn) = turn else {
        list(&turns, &session_id);
        return Ok(ExitCode::SUCCESS);
    };

    // The same two a turn is run on, resolved the same way — a review that
    // quietly used something else would be a bill nobody authorised. `--provider`
    // and `--model` override it here exactly as they do for `taurus run`, which
    // is what makes "review it with the big model" expressible without moving
    // the conversation onto one.
    //
    // The review route applies only when neither is given: a flag on this
    // command is a decision about this review, and a standing setting
    // shouldn't overrule it.
    let named = provider.is_some() || model.is_some();
    host.require_provider(provider).await?;
    let (provider_id, model) = host.resolve_model(provider, model).await?;
    let provider = host.provider(&provider_id).await?;
    let (provider, model) = if named {
        (provider, model)
    } else {
        host.routed(taurus_host::RouteJob::Review, provider, &model)
            .await
    };

    // Said before the wait rather than after it. On a local model this takes
    // minutes, and a command that prints nothing for that long looks hung.
    eprintln!("Reviewing turn {turn} with {model}, from a context that did not write it…");

    let report = host
        .review_turn(
            provider,
            &model,
            &session_id,
            turn,
            again,
            CancellationToken::new(),
        )
        .await?;

    println!();
    println!("{}", report.text.trim());
    println!();
    println!(
        "— {} file{} reviewed by {}, without the conversation that produced {}{}.",
        report.files,
        if report.files == 1 { "" } else { "s" },
        report.model,
        if report.files == 1 { "it" } else { "them" },
        if report.read_claims {
            ", checking what the turn claimed against what it ran"
        } else {
            ""
        }
    );
    if report.cached {
        // A review already made of this same question, not a new one.
        println!(
            "  This is the review made {} of the same diff and claims. `--again` asks again.",
            ago(report.at)
        );
    }
    if !report.omitted.is_empty() {
        // Last, so it is the thing still on screen. This is the sentence that
        // stops the review above being read as covering the whole turn.
        println!();
        println!(
            "  ! Not shown to the reviewer, so nothing above covers {}:",
            if report.omitted.len() == 1 {
                "it"
            } else {
                "them"
            }
        );
        for path in &report.omitted {
            println!("      {path}");
        }
    }

    Ok(ExitCode::SUCCESS)
}

/// What there is to review, newest last so the last line is the likely answer.
fn list(turns: &[Checkpoint], session_id: &str) {
    println!("Session {session_id}:");
    for checkpoint in turns {
        println!(
            "  {:>3}  {} file{}  {}",
            checkpoint.turn,
            checkpoint.files.len(),
            if checkpoint.files.len() == 1 {
                " "
            } else {
                "s"
            },
            checkpoint.prompt
        );
    }
    println!();
    println!("Review one with: taurus review --turn <n>");
}

/// "3 minutes ago", roughly, for a Unix time in the past.
fn ago(at: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(at);
    let secs = now.saturating_sub(at);
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} minutes ago", secs / 60),
        3600..=86_399 => format!("{} hours ago", secs / 3600),
        _ => format!("{} days ago", secs / 86_400),
    }
}
