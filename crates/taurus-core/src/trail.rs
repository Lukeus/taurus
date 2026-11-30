//! What a compaction summary carries that the model isn't asked to write.
//!
//! A summary is the model's account of the history it replaces, and most of
//! that is judgment: what was settled, what is left. Two parts are not. Which
//! files were read and changed is a fact the transcript and the checkpoint log
//! already hold, and the user's request is text the harness already has. Asked
//! for either, a model paraphrases: Factory measured every summarizer it tried
//! at 2.2–2.5 out of 5 on remembering which files were touched, against 3.4–3.7
//! on everything else, and a request reduced to "one sentence" loses whichever
//! clause the model judged incidental. So both are written here, exactly, and
//! put beside the model's part.
//!
//! The lists ride on the summary itself, under headings this module both writes
//! and reads back. A conversation compacted twice summarizes the first summary
//! along with everything after it, and the files that summary named would
//! otherwise survive only if the model copied them across.

use taurus_provider::Message;

/// What every summary message opens with.
pub(crate) const SUMMARY_PREFIX: &str = "Summary of the earlier conversation:";

const REQUEST_HEADING: &str = "The request this turn is answering, as the user wrote it:";
const CHANGED_HEADING: &str = "Files changed (recorded by the harness):";
const READ_HEADING: &str = "Files read (recorded by the harness):";

/// The most of each list a summary carries, newest kept.
///
/// A summary is paid for on every later request. Forty paths is a few hundred
/// tokens, and a turn that has changed more than forty files has a checkpoint
/// log and a Changes drawer that hold the rest.
const MAX_LISTED: usize = 40;

/// How much of the request is kept word for word, in characters.
///
/// The relay brief's cap, for the relay brief's reason: past this it's a
/// pasted document rather than a request, and the start of it says what to do
/// with the rest.
const REQUEST_CHARS: usize = 4_000;

/// The files a stretch of history read and changed, oldest first.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct FileTrail {
    changed: Vec<String>,
    read: Vec<String>,
}

/// How [`FileTrail::gather`] tells what a call did.
pub(crate) struct Judge<'a> {
    /// Whether a tool only reads.
    pub reads: &'a dyn Fn(&str) -> bool,
    /// Whether a tool writes the file its `path` names.
    pub writes: &'a dyn Fn(&str) -> bool,
    /// Whether a path is a file rather than a directory, so a `grep` over
    /// `src` isn't listed as reading it.
    pub is_file: &'a dyn Fn(&str) -> bool,
}

impl FileTrail {
    /// From the messages a compaction is about to replace — including any
    /// earlier summary among them — and the files the checkpoint log saw this
    /// turn change, which catches what a command wrote as well as the tools.
    pub fn gather(messages: &[Message], judge: &Judge<'_>, changed_by_turn: &[String]) -> Self {
        let mut trail = Self::default();
        for message in messages {
            let text = message.text();
            if text.starts_with(SUMMARY_PREFIX) {
                for path in listed_under(&text, CHANGED_HEADING) {
                    trail.changed_file(path);
                }
                for path in listed_under(&text, READ_HEADING) {
                    trail.read_file(path);
                }
            }
            for (_, name, input) in message.tool_uses() {
                let Some(path) = input.get("path").and_then(|p| p.as_str()) else {
                    continue;
                };
                let path = path.trim().trim_start_matches("./");
                if path.is_empty() {
                    continue;
                }
                if (judge.writes)(name) {
                    trail.changed_file(path);
                } else if (judge.reads)(name) && (judge.is_file)(path) {
                    trail.read_file(path);
                }
            }
        }
        for path in changed_by_turn {
            trail.changed_file(path);
        }
        trail
    }

    fn changed_file(&mut self, path: &str) {
        self.read.retain(|p| p != path);
        self.changed.retain(|p| p != path);
        self.changed.push(path.to_string());
    }

    /// A file already changed stays listed as changed: that it was also read
    /// is implied, and "read" next to it would suggest it's as it was.
    fn read_file(&mut self, path: &str) {
        if self.changed.iter().any(|p| p == path) {
            return;
        }
        self.read.retain(|p| p != path);
        self.read.push(path.to_string());
    }

    /// The two lists, as the summary carries them. Empty when there's
    /// nothing in either.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for (heading, paths) in [(CHANGED_HEADING, &self.changed), (READ_HEADING, &self.read)] {
            if paths.is_empty() {
                continue;
            }
            out.push_str("\n\n");
            out.push_str(heading);
            let skipped = paths.len().saturating_sub(MAX_LISTED);
            for path in &paths[skipped..] {
                out.push_str("\n- ");
                out.push_str(path);
            }
            if skipped > 0 {
                out.push_str(&format!("\n- …and {skipped} earlier"));
            }
        }
        out
    }
}

/// The paths listed under `heading` in a summary this module wrote.
fn listed_under<'a>(text: &'a str, heading: &str) -> Vec<&'a str> {
    let Some(at) = text.find(heading) else {
        return Vec::new();
    };
    text[at + heading.len()..]
        .lines()
        .skip(1)
        .map_while(|line| line.strip_prefix("- "))
        // The "…and N earlier" line names no file.
        .filter(|path| !path.starts_with('…'))
        .collect()
}

/// The request, word for word, when the messages about to be replaced hold
/// it — which they do only once a long turn has outgrown its window. Until
/// then the request is still in the history, and repeating it would be noise.
pub(crate) fn request_section(request: Option<&str>, replaced: &[Message]) -> String {
    let Some(request) = request.map(str::trim).filter(|r| !r.is_empty()) else {
        return String::new();
    };
    if !replaced.iter().any(|m| m.text().contains(request)) {
        return String::new();
    }
    let kept: String = request.chars().take(REQUEST_CHARS).collect();
    let cut = if kept.len() < request.len() {
        "\n[…the rest of the request was longer than a summary carries]"
    } else {
        ""
    };
    format!("{REQUEST_HEADING}\n\n{kept}{cut}\n\n")
}

/// Whether the history being summarized opens with an earlier summary, so the
/// model is asked to bring it up to date rather than to start over.
pub(crate) fn updates_a_summary(replaced: &[Message]) -> bool {
    replaced
        .first()
        .is_some_and(|m| m.text().starts_with(SUMMARY_PREFIX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use taurus_provider::{ContentBlock, Role};

    fn call(name: &str, path: &str) -> Message {
        Message::new(
            Role::Assistant,
            vec![ContentBlock::tool_use(
                format!("{name}-{path}"),
                name,
                serde_json::json!({ "path": path }),
            )],
        )
    }

    fn judge_with<R>(run: impl FnOnce(&Judge<'_>) -> R) -> R {
        let reads = |name: &str| matches!(name, "read_file" | "grep");
        let writes = |name: &str| matches!(name, "edit_file" | "write_file");
        let is_file = |path: &str| path.contains('.');
        run(&Judge {
            reads: &reads,
            writes: &writes,
            is_file: &is_file,
        })
    }

    #[test]
    fn calls_are_sorted_into_read_and_changed() {
        let trail = judge_with(|judge| {
            FileTrail::gather(
                &[
                    call("read_file", "src/a.rs"),
                    call("read_file", "./src/b.rs"),
                    call("edit_file", "src/a.rs"),
                    call("grep", "src"),
                    call("run_command", "ignored.rs"),
                ],
                judge,
                &[],
            )
        });
        assert_eq!(trail.changed, ["src/a.rs"]);
        assert_eq!(trail.read, ["src/b.rs"]);
    }

    #[test]
    fn what_a_command_changed_comes_from_the_checkpoint_log() {
        let trail = judge_with(|judge| {
            FileTrail::gather(
                &[call("read_file", "Cargo.lock")],
                judge,
                &["Cargo.lock".into()],
            )
        });
        assert_eq!(trail.changed, ["Cargo.lock"]);
        assert!(trail.read.is_empty());
    }

    #[test]
    fn an_earlier_summary_s_lists_carry_forward() {
        let first = judge_with(|judge| {
            FileTrail::gather(
                &[
                    call("edit_file", "src/old.rs"),
                    call("read_file", "README.md"),
                ],
                judge,
                &[],
            )
        });
        let summary = Message::user(format!(
            "{SUMMARY_PREFIX}\n\nGoal: something{}",
            first.render()
        ));
        let second = judge_with(|judge| {
            FileTrail::gather(&[summary, call("edit_file", "src/new.rs")], judge, &[])
        });
        assert_eq!(second.changed, ["src/old.rs", "src/new.rs"]);
        assert_eq!(second.read, ["README.md"]);
    }

    #[test]
    fn a_long_list_keeps_its_newest_and_says_what_went() {
        let calls: Vec<Message> = (0..45)
            .map(|n| call("edit_file", &format!("f{n}.rs")))
            .collect();
        let trail = judge_with(|judge| FileTrail::gather(&calls, judge, &[]));
        let rendered = trail.render();
        assert!(rendered.contains("- f44.rs"), "{rendered}");
        assert!(!rendered.contains("- f4.rs\n"), "{rendered}");
        assert!(rendered.contains("…and 5 earlier"), "{rendered}");
        // And reading it back doesn't take the note for a file.
        assert!(!listed_under(&rendered, CHANGED_HEADING)
            .iter()
            .any(|p| p.contains("earlier")));
    }

    #[test]
    fn nothing_recorded_renders_nothing() {
        assert_eq!(FileTrail::default().render(), "");
    }

    #[test]
    fn the_request_is_kept_only_once_it_would_be_lost() {
        let asked = Message::user("Rename calc_total to order_total everywhere.");
        let request = Some("Rename calc_total to order_total everywhere.");
        let kept = request_section(request, std::slice::from_ref(&asked));
        assert!(
            kept.contains("Rename calc_total to order_total everywhere."),
            "{kept}"
        );
        assert_eq!(
            request_section(request, &[Message::user("something else")]),
            ""
        );
        assert_eq!(request_section(None, &[asked]), "");
    }

    #[test]
    fn a_pasted_document_is_cut_and_says_so() {
        let long = "x".repeat(REQUEST_CHARS + 10);
        let kept = request_section(Some(&long), &[Message::user(long.clone())]);
        assert!(kept.contains("longer than a summary carries"), "{kept}");
    }

    #[test]
    fn a_history_opening_with_a_summary_is_an_update() {
        assert!(updates_a_summary(&[Message::user(format!(
            "{SUMMARY_PREFIX}\n\nGoal: g"
        ))]));
        assert!(!updates_a_summary(&[Message::user("hello")]));
        assert!(!updates_a_summary(&[]));
    }
}
