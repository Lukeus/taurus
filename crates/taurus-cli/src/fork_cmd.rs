//! `taurus fork` — trying a turn again, keeping the first attempt.
//!
//! Listing is the default: the questions you asked, numbered. `--question N`
//! starts a new conversation from just before question N, whether it changed
//! files or not, which is what **Edit in a fork** does in the window. `--at N`
//! does the same before turn N as `taurus rewind` numbers turns, counting only
//! the ones that changed files; it came first, and scripts name turns by it.
//! Either way the files go back to how they were at that point. `--switch`
//! puts a conversation's files back after another branch of it took the
//! workspace; `--compare` sets two branches side by side without switching.
//! Forking and switching don't ask first, unlike a rewind, because neither
//! loses anything: whatever is on disk is set aside before it's written over,
//! and a file that can't be set aside is left alone. See `taurus_host::fork`.

use std::process::ExitCode;

use taurus_host::sessions::Question;
use taurus_host::{fork, review, sessions, Comparison, Forked, Host, Restored, TurnChange};

use crate::rewind_cmd::{describe, resolve_turn, wrapped};

/// What `taurus fork` was asked to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Action<'a> {
    List,
    /// Before a question, as the listing numbers them.
    Question {
        number: &'a str,
        resend: bool,
        /// What to ask instead of the forked question.
        ask: Option<&'a str>,
    },
    /// Before a checkpointed turn, as `taurus rewind` numbers them.
    At {
        turn: &'a str,
        resend: bool,
        /// What to ask instead of the forked turn's question.
        ask: Option<&'a str>,
    },
    Switch,
    Compare {
        other: &'a str,
    },
}

impl<'a> Action<'a> {
    /// The action the command line's flags name. Clap has already refused
    /// the combinations that make no sense, so this only picks.
    pub fn from_flags(
        question: Option<&'a str>,
        at: Option<&'a str>,
        resend: bool,
        ask: Option<&'a str>,
        switch: bool,
        compare: Option<&'a str>,
    ) -> Self {
        match (question, at, switch, compare) {
            (Some(number), ..) => Self::Question {
                number,
                resend,
                ask,
            },
            (None, Some(turn), ..) => Self::At { turn, resend, ask },
            (None, None, true, _) => Self::Switch,
            (None, None, false, Some(other)) => Self::Compare { other },
            (None, None, false, None) => Self::List,
        }
    }
}

/// Forks, switches or lists, and says what the next step is.
///
/// Returns the new conversation and the prompt to ask when `--resend` or
/// `--ask` asked for one, so the caller can run that turn with the provider
/// and model it was given.
pub async fn run(
    host: &Host,
    id: Option<&str>,
    action: Action<'_>,
    dry_run: bool,
) -> Result<(ExitCode, Option<(String, String)>), String> {
    let workspace = host.workspace().await;

    let session_id = match id {
        // Checked here, as `--resume` checks it: otherwise an id that names
        // nothing reads as a conversation that changed no files, and exits 0.
        Some(id) if sessions::meta(id).is_none() => {
            return Err(format!(
                "no saved session '{id}'. `taurus sessions` lists them."
            ))
        }
        Some(id) => id.to_string(),
        None if matches!(action, Action::Switch) => {
            return Err(
                "name the conversation to switch to: taurus fork --switch --id <ID>. \
                 `taurus sessions` lists them, and marks the ones whose files are set aside."
                    .into(),
            )
        }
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

    match action {
        Action::List => {
            let turns = store.turns(&session_id)?;
            if let Some(other) = store.away(&session_id)? {
                println!(
                    "Session {session_id}'s files were set aside when {other} took the \
                     workspace.\nPut them back with:  taurus fork --switch --id {session_id}\n"
                );
            }
            let questions = sessions::questions(&session_id)?;
            if !questions.is_empty() {
                let ids = store.turn_ids(&session_id)?;
                print!("{}", list_questions(&session_id, &questions, &ids));
                return Ok((ExitCode::SUCCESS, None));
            }
            // No question has an id to fork before: a conversation recorded
            // before turns had them. Its checkpointed turns are still listed,
            // as they always were, and `--at` says why it can't fork them.
            if turns.is_empty() {
                println!(
                    "Session {session_id} changed no files, so there's no turn to fork before."
                );
                return Ok((ExitCode::SUCCESS, None));
            }
            println!("Turns in session {session_id} you can fork before, newest first:\n");
            for turn in turns.iter().rev() {
                let label = if turn.prompt.is_empty() {
                    "(no prompt recorded)"
                } else {
                    &turn.prompt
                };
                println!("  turn {:<4} {label}", turn.turn);
            }
            println!(
                "\nTry the last one again:   taurus fork --at last\n\
                 Ask it again right away:  taurus fork --at last --resend\n\
                 Ask it differently:       taurus fork --at last --ask \"…\"\n\
                 See what it would change: taurus fork --at last --dry-run"
            );
            Ok((ExitCode::SUCCESS, None))
        }

        Action::Question {
            number,
            resend,
            ask,
        } => {
            let questions = sessions::questions(&session_id)?;
            let question = resolve_question(number, &questions)?;
            let (number, turn) = (question.number, question.turn.clone());
            let changed = store.turns(&session_id)?.len() as u32;
            let forked = {
                let (store, workspace, session_id) =
                    (store.clone(), workspace.clone(), session_id.clone());
                tokio::task::spawn_blocking(move || {
                    fork::fork_before(&store, &workspace, &session_id, &turn, dry_run)
                })
                .await
                .map_err(|e| e.to_string())??
            };
            println!(
                "{}\n",
                headline(&forked, number, changed, &workspace, dry_run)
            );
            // What was typed, as the window puts it back in the box: the
            // transcript's whole first message would bring a hook's notes
            // along, and the hook adds them again when it's asked.
            let ask = ask.or(resend.then_some(question.asked.as_str()));
            Ok(finish(forked, &session_id, false, ask))
        }

        Action::At { turn, resend, ask } => {
            let turns = store.turns(&session_id)?;
            let turn = resolve_turn(turn, &turns)?;
            let forked = {
                let (store, workspace, session_id) =
                    (store.clone(), workspace.clone(), session_id.clone());
                tokio::task::spawn_blocking(move || {
                    fork::fork(&store, &workspace, &session_id, turn, dry_run)
                })
                .await
                .map_err(|e| e.to_string())??
            };

            let verb = if dry_run {
                "Forking would put"
            } else {
                "Forked. Put"
            };
            // The turn the files went back to, which isn't always the one
            // asked for: inside a continued turn, the fork goes back to where
            // its request began.
            println!(
                "{verb} {} back the way it was before turn {}:\n",
                workspace.display(),
                forked.turn
            );
            Ok(finish(forked, &session_id, resend, ask))
        }

        Action::Compare { other } => {
            let compared = {
                let (store, workspace, a, b) = (
                    store.clone(),
                    workspace.clone(),
                    session_id.clone(),
                    other.to_string(),
                );
                tokio::task::spawn_blocking(move || fork::compare(&store, &workspace, &a, &b))
                    .await
                    .map_err(|e| e.to_string())??
            };
            print_comparison(&compared);
            Ok((ExitCode::SUCCESS, None))
        }

        Action::Switch => {
            let switched = {
                let (store, workspace, session_id) =
                    (store.clone(), workspace.clone(), session_id.clone());
                tokio::task::spawn_blocking(move || {
                    fork::switch(&store, &workspace, &session_id, dry_run)
                })
                .await
                .map_err(|e| e.to_string())??
            };
            let verb = if dry_run {
                "Switching would put"
            } else {
                "Put"
            };
            println!(
                "{verb} session {session_id}'s files back in {}:\n",
                workspace.display()
            );
            print_outcomes(&switched.restored);
            if let (Some(from), false) = (&switched.from, dry_run) {
                println!(
                    "\nSession {from}'s files are set aside. Back again with:  \
                     taurus fork --switch --id {from}"
                );
            }
            Ok((exit_code(&switched.restored), None))
        }
    }
}

/// What a fork did, after the line saying where the files went, and what to
/// do next. Returns the exit code, with the new conversation and what to ask
/// in it when that was asked for.
fn finish(
    forked: Forked,
    session_id: &str,
    resend: bool,
    ask: Option<&str>,
) -> (ExitCode, Option<(String, String)>) {
    print_outcomes(&forked.restored);
    for warning in &forked.warnings {
        println!("\n  ! {}", wrapped(warning));
    }
    let Some(new_id) = forked.id else {
        return (ExitCode::SUCCESS, None);
    };
    println!(
        "\nThe new conversation is {new_id}. Session {session_id} is kept as it \
         was, with its files set aside.\n\
         Continue the fork:       taurus repl --resume {new_id}\n\
         Go back to the original: taurus fork --switch --id {session_id}"
    );
    let code = exit_code(&forked.restored);
    let asking = match ask {
        Some(text) => Some(text.to_string()),
        None => resend.then_some(forked.prompt),
    };
    (code, asking.map(|prompt| (new_id, prompt)))
}

/// Where a fork before question `number` put the files, for a conversation
/// with `changed` checkpointed turns.
///
/// A question that changed nothing has no files of its own to go back to, so
/// the fork goes back to before the next turn that did change some, which is
/// what the files were when the question was asked. With no such turn they're
/// already right and stay as they are. Said outright either way, because
/// "before turn 3" when you asked about question 5 reads like a mistake.
fn headline(
    forked: &Forked,
    number: u32,
    changed: u32,
    workspace: &std::path::Path,
    dry_run: bool,
) -> String {
    let workspace = workspace.display();
    match (forked.read_only, forked.turn > changed, dry_run) {
        (false, _, true) => {
            format!(
                "Forking would put {workspace} back the way it was before turn {}:",
                forked.turn
            )
        }
        (false, _, false) => {
            format!(
                "Forked. Put {workspace} back the way it was before turn {}:",
                forked.turn
            )
        }
        (true, false, true) => format!(
            "Question {number} changed no files, so forking would put {workspace} back the way \
             it was before turn {}, the next one that did:",
            forked.turn
        ),
        (true, false, false) => format!(
            "Forked. Question {number} changed no files, so {workspace} is back the way it was \
             before turn {}, the next one that did:",
            forked.turn
        ),
        (true, true, true) => format!(
            "Nothing from question {number} on changed files, so forking would leave \
             {workspace} as it is:"
        ),
        (true, true, false) => format!(
            "Forked. Nothing from question {number} on changed files, so {workspace} is left \
             as it is:"
        ),
    }
}

/// The listing of questions to fork before, newest first, with the turn
/// number `--at` and `taurus rewind` know each by when it changed files.
fn list_questions(session_id: &str, questions: &[Question], ids: &[Option<String>]) -> String {
    let mut out =
        format!("Questions in session {session_id} you can fork before, newest first:\n\n");
    for question in questions.iter().rev() {
        let turns = checkpoints_of(question, ids);
        let label = match turns.as_slice() {
            [] => String::new(),
            [one] => format!("turn {one}"),
            many => format!(
                "turns {}",
                many.iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        out.push_str(&format!(
            "  question {:<4} {label:<9} {}\n",
            question.number,
            first_line(&question.asked)
        ));
    }
    out.push_str(
        "\nTry the last one again:   taurus fork --question last\n\
         Ask it again right away:  taurus fork --question last --resend\n\
         Ask it differently:       taurus fork --question last --ask \"…\"\n\
         See what it would change: taurus fork --question last --dry-run\n",
    );
    if questions
        .iter()
        .any(|question| !checkpoints_of(question, ids).is_empty())
    {
        out.push_str(
            "\nA question that changed files also has a turn number, which is what \
             `taurus rewind` and `taurus fork --at` count.\n",
        );
    }
    out
}

/// The checkpointed turns a question's changes were filed under, as `taurus
/// rewind` numbers them: its own turn's, and any continuation's.
fn checkpoints_of(question: &Question, ids: &[Option<String>]) -> Vec<u32> {
    ids.iter()
        .enumerate()
        .filter(|(_, id)| id.as_ref().is_some_and(|id| question.turns.contains(id)))
        .map(|(at, _)| at as u32 + 1)
        .collect()
}

/// The question `raw` names: its number in the listing, or `last`.
fn resolve_question<'q>(raw: &str, questions: &'q [Question]) -> Result<&'q Question, String> {
    if questions.is_empty() {
        return Err(
            "this conversation has no questions to fork before. One recorded before Taurus \
             named its turns can't be forked; `taurus rewind` still works on it."
                .into(),
        );
    }
    if raw.eq_ignore_ascii_case("last") {
        return Ok(questions.last().expect("checked just above"));
    }
    let number: u32 = raw.parse().map_err(|_| {
        format!("'{raw}' is not a question number. Use one from `taurus fork`, or `last`.")
    })?;
    questions
        .iter()
        .find(|question| question.number == number)
        .ok_or_else(|| {
            format!(
                "there's no question {number}: this conversation asked {}. `taurus fork` \
                 lists them.",
                questions.len()
            )
        })
}

fn print_comparison(compared: &Comparison) {
    println!(
        "Two branches of one conversation. They share {}.\n",
        plural(compared.shared as usize, "question")
    );
    for (mark, side) in [("A", &compared.a), ("B", &compared.b)] {
        let place = if side.on_disk {
            "has the workspace"
        } else {
            "set aside"
        };
        println!("  {mark}  {}  ({place})", side.id);
        if side.asked.is_empty() {
            println!("     Asked nothing since they parted.");
        }
        for asked in &side.asked {
            println!("     asked   {}", first_line(asked));
        }
        for turn in &side.turns {
            let reviewed = side
                .reviews
                .iter()
                .find(|review| review.turn == turn.turn)
                .map(|review| format!(", reviewed by {}", review.model))
                .unwrap_or_default();
            println!(
                "     turn {:<3} {}{reviewed}",
                turn.turn,
                plural(turn.files.len(), "file")
            );
        }
        println!(
            "     spent   {} in / {} out\n",
            side.usage.input_tokens, side.usage.output_tokens
        );
    }

    if compared.files.is_empty() {
        println!("Their files are the same.");
        return;
    }
    let n = compared.files.len();
    println!(
        "{} {}, from A to B:\n",
        plural(n, "file"),
        if n == 1 { "differs" } else { "differ" }
    );
    for change in &compared.files {
        match change {
            TurnChange::Diff { diff } => print!("{}", review::unified(diff)),
            TurnChange::Opaque { path, reason } => println!("--- {path}: {reason}\n"),
        }
    }
    for side in [&compared.a, &compared.b] {
        if !side.on_disk {
            println!(
                "Switch to {}:  taurus fork --switch --id {}",
                side.id, side.id
            );
        }
    }
}

/// "1 file", "3 files".
fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// A question's first line, for a listing.
fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

fn print_outcomes(restored: &[Restored]) {
    if restored.is_empty() {
        println!("  (no files to change)");
    }
    for outcome in restored {
        println!("  {}", describe(outcome));
    }
}

/// Non-zero when a file was left alone, so a script doesn't carry on believing
/// the workspace is where it asked for.
fn exit_code(restored: &[Restored]) -> ExitCode {
    if restored
        .iter()
        .any(|r| matches!(r, Restored::Skipped { .. }))
    {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    /// What a `taurus fork` command line asks for, or why clap refused it.
    fn parsed(args: &[&str]) -> Result<String, String> {
        let cli = crate::Cli::try_parse_from(["taurus", "fork"].iter().chain(args))
            .map_err(|e| e.kind().to_string())?;
        let crate::Command::Fork {
            question,
            at,
            resend,
            ask,
            switch,
            compare,
            ..
        } = cli.command
        else {
            panic!("not parsed as a fork");
        };
        let action = Action::from_flags(
            question.as_deref(),
            at.as_deref(),
            resend,
            ask.as_deref(),
            switch,
            compare.as_deref(),
        );
        Ok(format!("{action:?}"))
    }

    #[test]
    fn a_question_is_named_beside_at_not_with_it() {
        assert_eq!(parsed(&[]).unwrap(), "List");
        assert_eq!(
            parsed(&["--question", "2"]).unwrap(),
            r#"Question { number: "2", resend: false, ask: None }"#
        );
        assert_eq!(
            parsed(&["--question", "last", "--resend"]).unwrap(),
            r#"Question { number: "last", resend: true, ask: None }"#
        );
        assert_eq!(
            parsed(&["--question", "1", "--ask", "try b"]).unwrap(),
            r#"Question { number: "1", resend: false, ask: Some("try b") }"#
        );
        // `--at` is still what it was, so a script that names a turn by it
        // forks the same turn it did.
        assert_eq!(
            parsed(&["--at", "3", "--resend"]).unwrap(),
            r#"At { turn: "3", resend: true, ask: None }"#
        );

        // One fork point at a time, and asking needs one.
        assert!(parsed(&["--question", "1", "--at", "1"]).is_err());
        assert!(parsed(&["--resend"]).is_err());
        assert!(parsed(&["--ask", "again"]).is_err());
        assert!(parsed(&["--question", "1", "--switch"]).is_err());
        assert!(parsed(&["--question", "1", "--compare", "other"]).is_err());
    }

    fn question(number: u32, turns: &[&str], asked: &str) -> Question {
        Question {
            number,
            turn: turns[0].to_string(),
            turns: turns.iter().map(|t| t.to_string()).collect(),
            asked: asked.to_string(),
        }
    }

    #[test]
    fn a_question_is_found_by_its_number_or_as_the_last() {
        let asked = [
            question(1, &["t1"], "make a"),
            question(2, &["t2"], "what does a say?"),
        ];
        assert_eq!(resolve_question("2", &asked).unwrap().turn, "t2");
        assert_eq!(resolve_question("LAST", &asked).unwrap().turn, "t2");
        assert_eq!(resolve_question("1", &asked).unwrap().turn, "t1");

        let missing = resolve_question("3", &asked).unwrap_err();
        assert!(missing.contains("asked 2"), "{missing}");
        let garbled = resolve_question("two", &asked).unwrap_err();
        assert!(garbled.contains("not a question number"), "{garbled}");
        let none = resolve_question("last", &[]).unwrap_err();
        assert!(none.contains("`taurus rewind`"), "{none}");
    }

    #[test]
    fn the_listing_numbers_every_question_and_says_which_changed_files() {
        // Three questions. The second changed nothing; the third ran out of
        // rounds and was continued, and both halves changed files.
        let asked = [
            question(1, &["t1"], "make a"),
            question(2, &["t2"], "what does a say?\nin a sentence"),
            question(3, &["t3", "t4"], "change a"),
        ];
        let ids = [Some("t1".into()), Some("t3".into()), Some("t4".into())];
        let listing = list_questions("s1", &asked, &ids);
        let lines: Vec<&str> = listing.lines().collect();
        assert_eq!(
            lines[2..5],
            [
                "  question 3    turns 2, 3 change a",
                "  question 2              what does a say?",
                "  question 1    turn 1    make a",
            ]
        );
        assert!(listing.contains("taurus fork --question last"), "{listing}");
        assert!(listing.contains("`taurus fork --at`"), "{listing}");

        // A conversation that changed nothing has no turn numbers to explain.
        let listing = list_questions("s1", &asked[..2], &[]);
        assert!(!listing.contains("--at"), "{listing}");
    }
}
