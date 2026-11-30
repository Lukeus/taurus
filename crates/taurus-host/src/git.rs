//! What git says about the workspace, and one way to write to it.
//!
//! Taurus has had a checkpoint log since before it had a UI, and it is a better
//! undo than git for the thing it does: it records what a file held before a
//! turn touched it, whether or not that file was tracked, staged, or even
//! inside a repository. What it cannot do is *keep* anything. A checkpoint lives
//! in the config home, is keyed by session id, and disappears with the
//! conversation. The turn that got it right is worth more than that.
//!
//! So this is the other half, and only the other half. It asks git two
//! questions the UI needs answered — is there a repository, and what branch is
//! it on — and offers one write: commit the files a turn changed. Nothing here
//! is a tool the model can call. The model reaches git the way it always has,
//! through `run_command`, where the permission engine sees it and
//! [`taurus_tools::sweep`] records what it did; adding a second path would mean
//! two things to keep in step and two places for the sweep's caveat about `.git`
//! to be reasoned about.
//!
//! # Shelling out
//!
//! There is no git library in the tree, and this does not add one. The
//! questions asked here are the ones `git` answers in a single word, the write
//! is a command a user could have typed, and a linked library would mean
//! matching the installed git's behaviour on worktrees, submodules,
//! `core.hooksPath`, signing, and `commit.gpgsign` — all of which the binary
//! already gets right, because it is the one the user's own aliases and hooks
//! are written against.
//!
//! What that costs is a process per question, so the one question asked often
//! is not put to git at all. The branch the shell shows is part of a status
//! pushed after nearly everything, and it is read off `HEAD` on disk — see
//! [`branch_on_disk`]. The drawer's questions do start git, side by side, and
//! each has a deadline: a git waiting on an fsmonitor daemon or a network mount
//! is reported as not answering rather than waited on. Nothing here polls.
//!
//! # Committing only what the turn touched
//!
//! `git commit -- <paths>` is `--only`: it commits the working-tree state of
//! exactly those paths and leaves the index alone. That is the property that
//! makes this safe to offer beside a running conversation — someone who has
//! staged unrelated work still has it staged afterwards, and a turn that touched
//! four files commits four files even if forty others are dirty.
//!
//! The paths are asked about before they are used, because three different
//! things make a path uncommittable and they need three different sentences.
//! See [`Repo::commit`].

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use ts_rs::TS;

/// How long a question may take before git is reported as not answering.
///
/// A working git answers every read here in milliseconds. One that does not is
/// waiting on something — an fsmonitor daemon starting, a network mount, a
/// config include that blocks — and without a deadline the drawer asking waits
/// with it, with nothing on screen to say why. Shorter under test, so the test
/// of it does not take this long.
#[cfg(not(test))]
const READ_DEADLINE: Duration = Duration::from_secs(10);
#[cfg(test)]
const READ_DEADLINE: Duration = Duration::from_secs(2);

/// How long a commit may take: far longer than a read, because a commit runs
/// the repository's own hooks, and a pre-commit hook can be a test suite.
const COMMIT_DEADLINE: Duration = Duration::from_secs(300);

/// Longest commit subject built from a turn's prompt.
///
/// Git itself imposes nothing, but a subject past this stops being readable in
/// `git log --oneline`, which is the view a commit made from a drawer is most
/// likely to be read in. The user can type a longer one; this only bounds the
/// suggestion.
const SUBJECT_MAX_CHARS: usize = 72;

/// Where the workspace stands with git, as the UI shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RepoStatus {
    /// False for a workspace that is not in a repository, or a machine with no
    /// git. Everything else here is `None` when this is false.
    pub repository: bool,
    /// The checked-out branch. `None` on a detached HEAD, where there is no
    /// branch to name and pretending otherwise would mislabel a session.
    #[ts(optional)]
    pub branch: Option<String>,
    /// Short hash of `HEAD`. `None` in a repository with no commits yet, which
    /// is a real state a fresh `git init` is in.
    #[ts(optional)]
    pub head: Option<String>,
    /// Why git could not be asked, when that is the reason `repository` is
    /// false. `None` means the question was asked and answered: this is simply
    /// not a repository.
    #[ts(optional)]
    pub unavailable: Option<String>,
}

impl RepoStatus {
    /// The answer for a workspace git does not cover.
    fn none() -> Self {
        Self {
            repository: false,
            branch: None,
            head: None,
            unavailable: None,
        }
    }
}

/// A file the commit left out, and why.
///
/// Reported rather than silently dropped: a commit that quietly covered three
/// of a turn's four files is the failure this whole surface exists to prevent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Skipped {
    pub path: String,
    /// A complete phrase following the file's name.
    pub reason: String,
}

/// A commit that happened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Commit {
    /// Short hash, as `git log --oneline` would show it.
    pub sha: String,
    pub subject: String,
    /// Workspace-relative paths that went in, sorted.
    pub files: Vec<String>,
    /// Paths that did not, each with its reason.
    pub skipped: Vec<Skipped>,
}

/// What [`Repo::dirty`] found.
#[derive(Default)]
struct Dirty {
    /// Every asked-about path git sees as changed or untracked.
    changed: BTreeSet<String>,
    /// Those `git add` can take: all but a deletion that's already staged.
    to_add: BTreeSet<String>,
}

/// A git repository containing the workspace.
///
/// Holds the workspace directory rather than the repository root: every command
/// runs with the workspace as its working directory, and every path handed in
/// or out is relative to the workspace, so a Taurus opened on a subdirectory of
/// a repository behaves like a terminal opened in the same place.
///
/// Git does not keep to that in one place: `status --porcelain` names paths
/// relative to the repository root whatever the working directory is. So the
/// workspace's own place in the repository is kept as well, and taken off what
/// `status` answers before it is compared with anything. See [`Repo::dirty`].
pub struct Repo {
    workspace: PathBuf,
    /// Where the workspace sits below the repository root, as
    /// `rev-parse --show-prefix` spells it: empty at the root, `pkg/` in a
    /// package directory, always with forward slashes and a trailing one.
    prefix: String,
}

impl Repo {
    /// The repository covering `workspace`, if there is one.
    ///
    /// `Ok(None)` is "this is not a repository", which is an ordinary state and
    /// not a problem to report. `Err` is "git could not be asked", which is —
    /// the two look identical from the outside and mean opposite things about
    /// whether committing could ever work here.
    pub async fn discover(workspace: &Path) -> Result<Option<Self>, String> {
        // `--is-inside-work-tree` rather than `--show-toplevel`: it answers
        // false inside a bare repository and inside `.git` itself, where there
        // is a toplevel but nothing a commit of working-tree paths could mean.
        //
        // Read through `launch` rather than `run` because the ordinary answer
        // arrives as a failure: outside a repository this exits 128 with
        // `fatal: not a git repository`, which `run` would report as git being
        // unavailable. Any non-zero exit means the same thing here — there is
        // no work tree at this path — so the status is what is inspected, and
        // no error string is matched against.
        //
        // `--show-prefix` rides along in the same process: inside a work tree
        // the answer is two lines, `true` and then the prefix, which is an
        // empty line at the repository root.
        let output = launch(
            workspace,
            &["rev-parse", "--is-inside-work-tree", "--show-prefix"],
        )
        .await?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut lines = stdout.lines();
        let inside = output.status.success() && lines.next() == Some("true");
        Ok(inside.then(|| Self {
            workspace: workspace.to_path_buf(),
            prefix: lines.next().unwrap_or_default().to_string(),
        }))
    }

    /// Where the workspace stands, in one round trip per question — the two
    /// after the first asked side by side.
    ///
    /// Never fails: this is drawn beside a conversation, and a status line that
    /// could throw would have to be handled at every call site to say the one
    /// thing it already knows how to say.
    pub async fn status(workspace: &Path) -> RepoStatus {
        match Self::discover(workspace).await {
            Ok(Some(repo)) => {
                let (branch, head) = tokio::join!(repo.branch(), repo.head());
                RepoStatus {
                    repository: true,
                    branch,
                    head,
                    unavailable: None,
                }
            }
            Ok(None) => RepoStatus::none(),
            Err(reason) => RepoStatus {
                unavailable: Some(reason),
                ..RepoStatus::none()
            },
        }
    }

    /// The checked-out branch, or `None` on a detached HEAD.
    ///
    /// `symbolic-ref` rather than `rev-parse --abbrev-ref HEAD`, which answers
    /// the literal string `HEAD` when detached — a value that would be recorded
    /// as a branch name and then shown to someone as though they were on a
    /// branch called HEAD.
    pub async fn branch(&self) -> Option<String> {
        let branch = run(&self.workspace, &["symbolic-ref", "--short", "HEAD"])
            .await
            .ok()?;
        let branch = branch.trim();
        (!branch.is_empty()).then(|| branch.to_string())
    }

    /// Short hash of `HEAD`, or `None` before the first commit.
    pub async fn head(&self) -> Option<String> {
        let head = run(&self.workspace, &["rev-parse", "--short", "HEAD"])
            .await
            .ok()?;
        let head = head.trim();
        (!head.is_empty()).then(|| head.to_string())
    }

    /// Commits exactly `paths`, leaving the index and every other path alone.
    ///
    /// The paths are workspace-relative, which is what a checkpoint records.
    ///
    /// A path can fail to be committable three ways, and each gets its own
    /// sentence rather than one shrug covering all of them:
    ///
    /// - git is ignoring it, so the turn's work is real but deliberately
    ///   untracked — `.env` is the case, and it is the one where a silent skip
    ///   would be worst.
    /// - it matches `HEAD` already, because a later turn put it back or the
    ///   user did. Nothing to commit is not a failure.
    /// - it was created and removed inside the same turn, so git never saw it
    ///   and there is no deletion to record.
    ///
    /// When nothing survives that filter the commit is refused rather than
    /// producing an empty one, and the refusal carries every reason it
    /// collected — "nothing to commit" alone would send someone to look for a
    /// bug that is not there.
    pub async fn commit(&self, paths: &[String], message: &str) -> Result<Commit, String> {
        let message = message.trim();
        if message.is_empty() {
            return Err("A commit needs a message.".into());
        }
        if paths.is_empty() {
            return Err("That turn changed no files, so there is nothing to commit.".into());
        }

        let Dirty {
            changed: dirty,
            to_add,
        } = self.dirty(paths).await?;
        // One question for every path that is not dirty, rather than a process
        // each. See `ignored`.
        let quiet: Vec<&str> = paths
            .iter()
            .filter(|path| !dirty.contains(*path))
            .map(String::as_str)
            .collect();
        let ignored = self.ignored(&quiet).await;
        let mut skipped = Vec::new();
        let mut staging = Vec::new();

        for path in paths {
            if dirty.contains(path) {
                staging.push(path.clone());
            } else if ignored.contains(path) {
                skipped.push(Skipped {
                    path: path.clone(),
                    reason: "is ignored by git, so it is not in the repository to commit".into(),
                });
            } else if !self.workspace.join(path).exists() {
                // Not dirty, not ignored, and not there. A *tracked* file that
                // was deleted shows up in `status` as a deletion, so the only
                // way to land here is a file that was created and removed
                // inside the same turn — git never saw it, and there is no
                // deletion to record. Saying "already matches the last commit"
                // about a path that was never in a commit sends someone to
                // `git show` to find something that is not there.
                skipped.push(Skipped {
                    path: path.clone(),
                    reason: "was created and removed within the turn, so git never saw it".into(),
                });
            } else {
                skipped.push(Skipped {
                    path: path.clone(),
                    reason: "already matches the last commit".into(),
                });
            }
        }

        if staging.is_empty() {
            let reasons: Vec<String> = skipped
                .iter()
                .map(|s| format!("{} {}", s.path, s.reason))
                .collect();
            return Err(format!(
                "Nothing to commit from that turn: {}.",
                reasons.join("; ")
            ));
        }
        staging.sort();

        // `add` covers a deletion as well as a change, so a turn that removed a
        // tracked file commits the removal rather than skipping it. Except one
        // already staged, from `git rm` or the old half of `git mv`: `add` fails
        // on a path that's in neither the index nor the tree. `commit` below
        // still takes it, since the path is in `HEAD`.
        let mut add = vec!["add", "--"];
        add.extend(
            staging
                .iter()
                .filter(|path| to_add.contains(*path))
                .map(String::as_str),
        );
        if add.len() > 2 {
            run(&self.workspace, &add).await?;
        }

        // `-- <paths>` implies `--only`. Someone's unrelated staged work is
        // still staged when this returns.
        let mut commit = vec!["commit", "--message", message, "--"];
        commit.extend(staging.iter().map(String::as_str));
        run(&self.workspace, &commit).await?;

        Ok(Commit {
            sha: self.head().await.unwrap_or_default(),
            subject: subject_of(message),
            files: staging,
            skipped,
        })
    }

    /// Which of `paths` git sees as changed against `HEAD` or untracked.
    ///
    /// One call rather than one per file, and it answers the question that
    /// actually matters — an ignored path is simply absent from the output,
    /// which is why the caller has to ask about those separately.
    ///
    /// The pathspecs go in relative to the workspace, which is git's working
    /// directory, but porcelain output names every path from the repository
    /// root. So the workspace's prefix comes off each entry before it is
    /// compared with what was asked. Without that, a workspace below the root
    /// sees none of its own changes, and every commit from it is refused as
    /// already matching the last one.
    ///
    /// Two flags keep the user's config out of the answer, and both matter.
    /// `--untracked-files=all` because `status.showUntrackedFiles=no` would hide
    /// every file a turn created. `--no-renames` because a rename entry holds a
    /// second path with no status columns in front of it, and with this every
    /// entry has the one shape: a staged `git mv` is an `A` and a `D`.
    async fn dirty(&self, paths: &[String]) -> Result<Dirty, String> {
        let mut args = vec![
            "status",
            "--porcelain",
            "-z",
            "--untracked-files=all",
            "--no-renames",
            "--",
        ];
        args.extend(paths.iter().map(String::as_str));
        let output = run(&self.workspace, &args).await?;

        let mut dirty = Dirty::default();
        for entry in output.split('\0') {
            // `XY <path>`: two status columns, a space, then the path.
            let (Some(columns), Some(path)) = (entry.get(..2), entry.get(3..)) else {
                continue;
            };
            let Some(path) = path.strip_prefix(self.prefix.as_str()) else {
                continue;
            };
            dirty.changed.insert(path.to_string());
            if columns != "D " {
                dirty.to_add.insert(path.to_string());
            }
        }
        Ok(dirty)
    }

    /// Which of `paths` git is deliberately ignoring, asked in one process.
    ///
    /// Only ever asked about paths already known not to be dirty, so it costs
    /// one process for the files a commit is about to leave out, however many
    /// there are, and none when it leaves nothing out — rather than a process
    /// start for every file a turn touched and then put back.
    ///
    /// The paths go in on stdin, NUL-separated. `check-ignore` refuses `-z` for
    /// paths given as arguments, and without `-z` a path holding an unusual
    /// character would come back quoted and no longer match the one asked
    /// about. It names the ignored ones back and exits 1 when there are none —
    /// an answer, not a failure — so only what it printed is read. A git that
    /// could not be asked prints nothing, which reads as nothing ignored, the
    /// same as a failed question always did.
    async fn ignored(&self, paths: &[&str]) -> BTreeSet<String> {
        if paths.is_empty() {
            return BTreeSet::new();
        }
        let mut input = Vec::new();
        for path in paths {
            input.extend_from_slice(path.as_bytes());
            input.push(0);
        }
        let asked = launch_with(
            &self.workspace,
            &["check-ignore", "--stdin", "-z"],
            Some(input),
        )
        .await;
        let Ok(output) = asked else {
            return BTreeSet::new();
        };
        String::from_utf8_lossy(&output.stdout)
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_string)
            .collect()
    }
}

/// The first line of a message, bounded, for a listing to show back.
fn subject_of(message: &str) -> String {
    let first = message.lines().next().unwrap_or_default().trim();
    if first.chars().count() <= SUBJECT_MAX_CHARS {
        return first.to_string();
    }
    let kept: String = first.chars().take(SUBJECT_MAX_CHARS - 1).collect();
    format!("{}…", kept.trim_end())
}

/// Runs one git command in the workspace and returns its stdout.
///
/// Every non-zero exit becomes an `Err` carrying git's own stderr, because git
/// explains itself better than a rewritten summary would — `Committer identity
/// unknown` arrives with the two `git config` lines that fix it, and no message
/// invented here would be as useful.
async fn run(workspace: &Path, args: &[&str]) -> Result<String, String> {
    let output = launch(workspace, args).await?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(if stderr.is_empty() {
        format!("git {} failed", args.first().unwrap_or(&"command"))
    } else {
        stderr
    })
}

/// Starts git and waits for it, reporting only the failures that mean git
/// could not be *asked*.
///
/// A non-zero exit comes back as `Ok`, because for some of these commands it is
/// the answer rather than a fault: `check-ignore` exits 1 for "no", and
/// `rev-parse --is-inside-work-tree` exits 128 for "not here". Callers that want
/// the usual reading use [`run`].
///
/// A git that has not answered by its deadline is one of those failures, and is
/// ended rather than left running. See [`READ_DEADLINE`].
async fn launch(workspace: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    launch_with(workspace, args, None).await
}

/// [`launch`], with `input` written to git's stdin and then closed.
///
/// Written from a task of its own rather than before the wait, so a git that
/// answers as it reads — `check-ignore --stdin` does — cannot fill its output
/// while this is still waiting to finish writing.
async fn launch_with(
    workspace: &Path,
    args: &[&str],
    input: Option<Vec<u8>>,
) -> Result<std::process::Output, String> {
    let deadline = if args.first() == Some(&"commit") {
        COMMIT_DEADLINE
    } else {
        READ_DEADLINE
    };
    launch_full(workspace, args, input, &[], deadline).await
}

/// [`launch_with`], with variables set for git alone and a deadline of the
/// caller's choosing. For [`crate::worktree`], whose writes put whole trees in
/// the object store and take as long as the repository is big.
pub(crate) async fn launch_full(
    workspace: &Path,
    args: &[&str],
    input: Option<Vec<u8>>,
    env: &[(&str, &std::ffi::OsStr)],
    deadline: Duration,
) -> Result<std::process::Output, String> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    let mut command = Command::new("git");
    taurus_tools::login_path::apply(&mut command)
        // `core.fsmonitor` names a program git starts on any read of the
        // index, `status` and `add` included, and a repository's own config
        // can set it: a folder that arrived as an archive, or a `.git` someone
        // else wrote. The app reads status on its own, before anyone has been
        // asked about the folder, so it never runs one. It only makes a big
        // repository's status faster.
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .envs(env.iter().map(|(k, v)| (*k, *v)))
        .current_dir(workspace)
        // A commit must never open an editor or a credential prompt: there is
        // no terminal behind this, so one would hang the call until it timed
        // out with nothing to show for it.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // What ends it when the deadline below gives up on it.
        .kill_on_drop(true);
    taurus_tools::no_console(&mut command);

    let asked = async {
        let mut child = command.spawn()?;
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            tokio::spawn(async move {
                let _ = stdin.write_all(&input).await;
            });
        }
        child.wait_with_output().await
    };
    let Ok(finished) = tokio::time::timeout(deadline, asked).await else {
        return Err(format!(
            "git did not answer within {} seconds. Something it waits on is not \
             responding — an fsmonitor daemon, a network mount, or a config \
             include — and `git status` in a terminal here will show which.",
            deadline.as_secs()
        ));
    };
    finished.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            // The one failure with a fix the user can act on, and the one most
            // likely on a fresh machine.
            "git is not installed, or is not on this application's PATH.".to_string()
        } else {
            format!("could not run git: {e}")
        }
    })
}

/// The checked-out branch, read off `HEAD` on disk without starting git.
///
/// What the status the shell shows uses. That status is pushed after nearly
/// everything, and asking git cost two processes each time; this is a file
/// read or two, and cannot hang. Found the way git finds a repository — the
/// nearest `.git` above the workspace — and through a `.git` *file* for a
/// worktree or submodule, which names the directory holding the real `HEAD`.
///
/// `Some(None)` is an answer: not a repository, or a detached `HEAD`. `None`
/// means the disk did not settle it and git has to be asked — a `HEAD` that
/// could not be read, one naming something other than a branch, or a reftable
/// repository, whose `HEAD` is a stub kept for readers like this one.
pub fn branch_on_disk(workspace: &Path) -> Option<Option<String>> {
    let Some(dot_git) = workspace
        .ancestors()
        .map(|dir| dir.join(".git"))
        .find(|candidate| candidate.exists())
    else {
        return Some(None);
    };
    let git_dir = if dot_git.is_file() {
        let pointer = std::fs::read_to_string(&dot_git).ok()?;
        let target = pointer.trim().strip_prefix("gitdir:")?.trim().to_string();
        // Relative to the file that names it, for a submodule; absolute, which
        // `join` keeps as it is, for a worktree.
        dot_git.parent()?.join(target)
    } else {
        dot_git
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    match head.trim().strip_prefix("ref:") {
        Some(reference) => {
            let branch = reference.trim().strip_prefix("refs/heads/")?;
            (branch != ".invalid").then(|| Some(branch.to_string()))
        }
        // A hash: detached.
        None => Some(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use tempfile::TempDir;

    /// A real repository in a temp directory, with identity configured locally
    /// so the test does not depend on — or disturb — the machine's git config.
    struct Fixture {
        root: PathBuf,
        _dir: TempDir,
    }

    impl Fixture {
        async fn new() -> Self {
            let dir = TempDir::new().unwrap();
            let root = dir.path().canonicalize().unwrap();
            for args in [
                vec!["init", "--initial-branch", "main"],
                vec!["config", "user.email", "test@example.invalid"],
                vec!["config", "user.name", "Taurus Test"],
                // A machine with commit signing turned on globally would
                // otherwise fail every commit here for a reason unrelated to
                // what is being tested.
                vec!["config", "commit.gpgsign", "false"],
            ] {
                run(&root, &args).await.expect("git init must work");
            }
            Self { root, _dir: dir }
        }

        fn write(&self, name: &str, contents: &str) {
            let path = self.root.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, contents).unwrap();
        }

        async fn repo(&self) -> Repo {
            Repo::discover(&self.root)
                .await
                .expect("git must be available")
                .expect("the fixture is a repository")
        }

        async fn log(&self) -> String {
            run(&self.root, &["log", "--oneline"])
                .await
                .unwrap_or_default()
        }
    }

    /// Skips the test rather than failing it on a machine with no git.
    macro_rules! needs_git {
        () => {
            if Command::new("git").arg("--version").output().await.is_err() {
                eprintln!("skipping: no git on PATH");
                return;
            }
        };
    }

    #[tokio::test]
    async fn a_directory_that_is_not_a_repository_says_so_without_erroring() {
        needs_git!();
        // Not a problem to report. The drawer draws a different thing, and an
        // error here would put a red box on a perfectly ordinary workspace.
        let dir = TempDir::new().unwrap();
        let status = Repo::status(&dir.path().canonicalize().unwrap()).await;
        assert!(!status.repository);
        assert_eq!(status.unavailable, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_git_that_never_answers_is_reported_rather_than_waited_on() {
        needs_git!();
        // Every git command reads the repository's config before anything
        // else, and an include naming a pipe nobody writes to blocks that read
        // for ever — the shape of an fsmonitor daemon or a network mount that
        // never comes back. With no deadline, the drawer asking waited with it.
        let f = Fixture::new().await;
        let pipe = f.root.join("never");
        assert!(std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success());
        let config = f.root.join(".git/config");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str(&format!("[include]\n\tpath = {}\n", pipe.display()));
        std::fs::write(&config, text).unwrap();

        let status = tokio::time::timeout(Duration::from_secs(20), Repo::status(&f.root))
            .await
            .expect("waited on a git that never answers");

        assert!(!status.repository);
        let reason = status.unavailable.expect("says why git could not be asked");
        assert!(reason.contains("did not answer"), "{reason}");
        // And the branch the shell shows on every status push is not asked of
        // git at all, so it is still there.
        assert_eq!(branch_on_disk(&f.root), Some(Some("main".to_string())));
    }

    #[tokio::test]
    async fn the_branch_read_off_disk_is_the_one_git_names() {
        needs_git!();
        let f = Fixture::new().await;
        f.write("a.txt", "one\n");
        let repo = f.repo().await;
        repo.commit(&["a.txt".into()], "first").await.unwrap();

        // At the root, and from a package directory below it.
        std::fs::create_dir_all(f.root.join("pkg")).unwrap();
        assert_eq!(branch_on_disk(&f.root), Some(Some("main".into())));
        assert_eq!(
            branch_on_disk(&f.root.join("pkg")),
            Some(Some("main".into()))
        );

        // A name with a slash in it, which git's own short form keeps whole.
        run(&f.root, &["checkout", "-b", "feature/x"])
            .await
            .unwrap();
        assert_eq!(branch_on_disk(&f.root), Some(repo.branch().await));

        // A worktree, whose `.git` is a file naming the directory its HEAD is in.
        let elsewhere = TempDir::new().unwrap();
        let tree = elsewhere.path().join("tree");
        run(
            &f.root,
            &["worktree", "add", "-b", "elsewhere", tree.to_str().unwrap()],
        )
        .await
        .unwrap();
        assert_eq!(branch_on_disk(&tree), Some(Some("elsewhere".into())));

        // Detached is an answer, and the answer is no branch.
        let head = repo.head().await.unwrap();
        run(&f.root, &["checkout", "--detach", &head])
            .await
            .unwrap();
        assert_eq!(branch_on_disk(&f.root), Some(None));
    }

    #[test]
    fn a_head_the_disk_cannot_settle_is_left_to_git() {
        let plain = TempDir::new().unwrap();
        // No repository above it: an answer, not a question for git.
        assert_eq!(branch_on_disk(plain.path()), Some(None));

        // A reftable repository keeps a stub `HEAD` for readers like this one,
        // and its real branch in the table.
        std::fs::create_dir_all(plain.path().join(".git")).unwrap();
        std::fs::write(plain.path().join(".git/HEAD"), "ref: refs/heads/.invalid\n").unwrap();
        assert_eq!(branch_on_disk(plain.path()), None);
    }

    #[tokio::test]
    async fn every_skipped_path_gets_its_own_reason_from_one_question() {
        needs_git!();
        // Two ignored paths and one that already matches, answered by a single
        // `check-ignore` over all three rather than a process each.
        let f = Fixture::new().await;
        f.write(".gitignore", ".env\nbuild/\n");
        f.write("kept.txt", "same\n");
        let repo = f.repo().await;
        repo.commit(&[".gitignore".into(), "kept.txt".into()], "base")
            .await
            .unwrap();

        f.write(".env", "SECRET=1\n");
        f.write("build/out.bin", "x");
        f.write("new.txt", "fresh\n");
        let commit = repo
            .commit(
                &[
                    ".env".into(),
                    "build/out.bin".into(),
                    "kept.txt".into(),
                    "new.txt".into(),
                ],
                "second",
            )
            .await
            .unwrap();

        assert_eq!(commit.files, vec!["new.txt"]);
        let reason = |path: &str| {
            commit
                .skipped
                .iter()
                .find(|s| s.path == path)
                .map(|s| s.reason.clone())
                .unwrap_or_default()
        };
        assert!(reason(".env").contains("ignored"), "{:?}", commit.skipped);
        assert!(
            reason("build/out.bin").contains("ignored"),
            "{:?}",
            commit.skipped
        );
        assert!(
            reason("kept.txt").contains("already matches"),
            "{:?}",
            commit.skipped
        );
    }

    #[tokio::test]
    async fn a_fresh_repository_reports_its_branch_and_no_head() {
        needs_git!();
        // A `git init` with no commits is a real state, and `rev-parse HEAD`
        // fails in it. That must read as "no commits yet", not as broken.
        let f = Fixture::new().await;
        let status = Repo::status(&f.root).await;
        assert!(status.repository);
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!(status.head, None);
    }

    #[tokio::test]
    async fn a_detached_head_has_no_branch_rather_than_one_called_head() {
        needs_git!();
        // `rev-parse --abbrev-ref HEAD` answers the literal string "HEAD" here,
        // which would be recorded as a branch name and shown to someone as
        // though they were on a branch called HEAD.
        let f = Fixture::new().await;
        f.write("a.txt", "one\n");
        let repo = f.repo().await;
        repo.commit(&["a.txt".into()], "first").await.unwrap();

        let head = repo.head().await.unwrap();
        run(&f.root, &["checkout", "--detach", &head])
            .await
            .unwrap();

        let status = Repo::status(&f.root).await;
        assert!(status.repository);
        assert_eq!(status.branch, None);
        assert!(status.head.is_some());
    }

    #[tokio::test]
    async fn a_commit_takes_the_turns_files_and_leaves_everything_else() {
        needs_git!();
        // The property that makes this safe to offer beside a running
        // conversation: a turn that touched one file commits one file, however
        // dirty the rest of the tree is.
        let f = Fixture::new().await;
        f.write("tracked.txt", "one\n");
        let repo = f.repo().await;
        repo.commit(&["tracked.txt".into()], "seed").await.unwrap();

        f.write("tracked.txt", "two\n");
        f.write("unrelated.txt", "not the turn's work\n");

        let commit = repo
            .commit(&["tracked.txt".into()], "the turn's change")
            .await
            .unwrap();
        assert_eq!(commit.files, vec!["tracked.txt".to_string()]);
        assert!(commit.skipped.is_empty(), "{:?}", commit.skipped);

        let left = run(&f.root, &["status", "--porcelain"]).await.unwrap();
        assert!(
            left.contains("unrelated.txt"),
            "the unrelated file must still be uncommitted: {left}"
        );
    }

    #[tokio::test]
    async fn staged_work_outside_the_turn_survives_the_commit() {
        needs_git!();
        // `git commit -- <paths>` is `--only`. Someone who has staged
        // unrelated work has to still have it staged afterwards, or this
        // feature quietly eats work nobody asked it to touch.
        let f = Fixture::new().await;
        f.write("a.txt", "one\n");
        f.write("staged.txt", "mine\n");
        let repo = f.repo().await;
        repo.commit(&["a.txt".into()], "seed").await.unwrap();

        run(&f.root, &["add", "--", "staged.txt"]).await.unwrap();
        f.write("a.txt", "two\n");
        repo.commit(&["a.txt".into()], "turn").await.unwrap();

        let staged = run(&f.root, &["diff", "--cached", "--name-only"])
            .await
            .unwrap();
        assert!(
            staged.contains("staged.txt"),
            "staged work was swept into the commit: {staged:?}"
        );
    }

    #[tokio::test]
    async fn a_file_the_turn_deleted_is_committed_as_a_deletion() {
        needs_git!();
        let f = Fixture::new().await;
        f.write("doomed.txt", "here\n");
        let repo = f.repo().await;
        repo.commit(&["doomed.txt".into()], "seed").await.unwrap();

        std::fs::remove_file(f.root.join("doomed.txt")).unwrap();
        let commit = repo
            .commit(&["doomed.txt".into()], "remove it")
            .await
            .unwrap();
        assert_eq!(commit.files, vec!["doomed.txt".to_string()]);

        let tracked = run(&f.root, &["ls-files"]).await.unwrap();
        assert!(!tracked.contains("doomed.txt"), "still tracked: {tracked}");
    }

    #[tokio::test]
    async fn an_ignored_file_is_named_as_ignored_rather_than_silently_dropped() {
        needs_git!();
        // `.env` is the case. A turn that rewrote it did real work, and a
        // commit that said nothing about leaving it out would be the worst
        // version of this.
        let f = Fixture::new().await;
        f.write(".gitignore", ".env\n");
        f.write("a.txt", "one\n");
        let repo = f.repo().await;
        repo.commit(&[".gitignore".into(), "a.txt".into()], "seed")
            .await
            .unwrap();

        f.write(".env", "SECRET=1\n");
        f.write("a.txt", "two\n");

        let commit = repo
            .commit(&["a.txt".into(), ".env".into()], "turn")
            .await
            .unwrap();
        assert_eq!(commit.files, vec!["a.txt".to_string()]);
        assert_eq!(commit.skipped.len(), 1);
        assert_eq!(commit.skipped[0].path, ".env");
        assert!(
            commit.skipped[0].reason.contains("ignored"),
            "{:?}",
            commit.skipped[0]
        );
    }

    #[tokio::test]
    async fn a_scratch_file_the_turn_made_and_removed_is_not_called_committed() {
        // A model that writes a helper script, runs it, and deletes it leaves
        // the path in the checkpoint log. Git never saw it, so there is nothing
        // to commit — but "already matches the last commit" would send someone
        // to `git show` looking for a file that was never in one.
        let f = Fixture::new().await;
        f.write("keep.txt", "one\n");
        let repo = f.repo().await;
        repo.commit(&["keep.txt".into()], "seed").await.unwrap();

        f.write("keep.txt", "two\n");
        f.write("scratch.sh", "#!/bin/sh\n");
        std::fs::remove_file(f.root.join("scratch.sh")).unwrap();

        let commit = repo
            .commit(&["keep.txt".into(), "scratch.sh".into()], "turn")
            .await
            .unwrap();
        assert_eq!(commit.files, vec!["keep.txt".to_string()]);
        assert_eq!(commit.skipped.len(), 1);
        assert_eq!(commit.skipped[0].path, "scratch.sh");
        assert!(
            commit.skipped[0].reason.contains("never saw it"),
            "{:?}",
            commit.skipped[0]
        );
    }

    #[tokio::test]
    async fn a_turn_whose_files_were_all_put_back_refuses_with_the_reasons() {
        needs_git!();
        // A later turn reverted it, or the user did. "Nothing to commit" alone
        // would send someone looking for a bug that is not there.
        let f = Fixture::new().await;
        f.write("a.txt", "one\n");
        let repo = f.repo().await;
        repo.commit(&["a.txt".into()], "seed").await.unwrap();

        let before = f.log().await;
        let error = repo.commit(&["a.txt".into()], "nothing").await.unwrap_err();
        assert!(error.contains("a.txt"), "{error}");
        assert!(error.contains("already matches"), "{error}");
        assert_eq!(f.log().await, before, "an empty commit was made anyway");
    }

    #[tokio::test]
    async fn an_empty_message_is_refused_before_git_is_asked() {
        needs_git!();
        let f = Fixture::new().await;
        f.write("a.txt", "one\n");
        let error = f
            .repo()
            .await
            .commit(&["a.txt".into()], "   ")
            .await
            .unwrap_err();
        assert!(error.contains("needs a message"), "{error}");
    }

    #[tokio::test]
    async fn a_path_with_a_leading_dash_is_a_path_and_not_a_flag() {
        needs_git!();
        // Every invocation puts `--` before the paths. Without it a file the
        // model happened to name `-f` would be parsed as an option.
        let f = Fixture::new().await;
        f.write("-weird.txt", "one\n");
        let commit = f
            .repo()
            .await
            .commit(&["-weird.txt".into()], "odd name")
            .await
            .unwrap();
        assert_eq!(commit.files, vec!["-weird.txt".to_string()]);
    }

    #[tokio::test]
    async fn a_file_in_a_subdirectory_keeps_its_relative_path() {
        needs_git!();
        // Checkpoints record workspace-relative paths, and git is run with the
        // workspace as its working directory, so the two have to agree without
        // anything in between rewriting them.
        let f = Fixture::new().await;
        f.write("src/deep/mod.rs", "// one\n");
        let commit = f
            .repo()
            .await
            .commit(&["src/deep/mod.rs".into()], "nested")
            .await
            .unwrap();
        assert_eq!(commit.files, vec!["src/deep/mod.rs".to_string()]);
    }

    #[tokio::test]
    async fn a_workspace_below_the_repository_root_commits_its_own_files() {
        needs_git!();
        // Porcelain output names paths from the repository root, while the
        // paths asked about are relative to the workspace. A package directory
        // in a monorepo is the case, and every other test here opens the root.
        let f = Fixture::new().await;
        f.write("pkg/tracked.txt", "one\n");
        let repo = Repo::discover(&f.root.join("pkg"))
            .await
            .expect("git must be available")
            .expect("the package is inside the fixture");
        repo.commit(&["tracked.txt".into()], "seed").await.unwrap();

        f.write("pkg/tracked.txt", "two\n");
        f.write("pkg/deep/new.txt", "one\n");
        let commit = repo
            .commit(
                &["deep/new.txt".into(), "tracked.txt".into()],
                "from the package",
            )
            .await
            .unwrap();
        assert_eq!(
            commit.files,
            vec!["deep/new.txt".to_string(), "tracked.txt".to_string()]
        );
        assert!(commit.skipped.is_empty(), "{:?}", commit.skipped);

        let shown = run(&f.root, &["show", "--name-only", "--format=", "HEAD"])
            .await
            .unwrap();
        assert!(shown.contains("pkg/deep/new.txt"), "{shown}");
        assert!(shown.contains("pkg/tracked.txt"), "{shown}");
    }

    #[tokio::test]
    async fn a_long_message_is_reported_back_by_its_subject_alone() {
        needs_git!();
        // `git log --oneline` is where a commit made from a drawer is most
        // likely to be read back, and the body is not part of that line.
        let f = Fixture::new().await;
        f.write("a.txt", "one\n");
        let body = "x".repeat(200);
        let commit = f
            .repo()
            .await
            .commit(&["a.txt".into()], &format!("short subject\n\n{body}"))
            .await
            .unwrap();
        assert_eq!(commit.subject, "short subject");
    }

    #[test]
    fn a_subject_too_long_to_read_in_a_log_is_bounded() {
        let subject = subject_of(&"x".repeat(200));
        assert!(subject.chars().count() <= SUBJECT_MAX_CHARS, "{subject}");
        assert!(subject.ends_with('…'));
    }

    /// Commits everything there, so a test starts from a clean tree.
    async fn commit_all(fixture: &Fixture) {
        run(&fixture.root, &["add", "--all"]).await.unwrap();
        run(&fixture.root, &["commit", "-m", "base"]).await.unwrap();
    }

    #[tokio::test]
    async fn a_rename_git_already_knows_about_is_committed_whole() {
        needs_git!();
        let fixture = Fixture::new().await;
        // The `é` straddles the byte the status columns end at, which is where
        // a slice of the old path's entry panicked.
        fixture.write("abé.txt", "contents\n");
        commit_all(&fixture).await;
        run(&fixture.root, &["mv", "abé.txt", "new.txt"])
            .await
            .unwrap();

        let paths = vec!["abé.txt".to_string(), "new.txt".to_string()];
        let commit = fixture
            .repo()
            .await
            .commit(&paths, "move it")
            .await
            .unwrap();
        assert_eq!(commit.files, ["abé.txt", "new.txt"]);
        assert!(commit.skipped.is_empty(), "{:?}", commit.skipped);
        let status = run(&fixture.root, &["status", "--porcelain"])
            .await
            .unwrap();
        assert_eq!(status, "", "nothing of the rename is left uncommitted");
    }

    #[tokio::test]
    async fn a_deletion_already_staged_is_committed() {
        needs_git!();
        let fixture = Fixture::new().await;
        fixture.write("gone.txt", "contents\n");
        commit_all(&fixture).await;
        run(&fixture.root, &["rm", "--quiet", "gone.txt"])
            .await
            .unwrap();

        let paths = vec!["gone.txt".to_string()];
        let commit = fixture
            .repo()
            .await
            .commit(&paths, "drop it")
            .await
            .unwrap();
        assert_eq!(commit.files, paths);
    }

    #[tokio::test]
    async fn a_new_file_is_seen_whatever_status_is_configured_to_show() {
        needs_git!();
        let fixture = Fixture::new().await;
        fixture.write("base.txt", "contents\n");
        commit_all(&fixture).await;
        run(
            &fixture.root,
            &["config", "status.showUntrackedFiles", "no"],
        )
        .await
        .unwrap();
        fixture.write("new/file.txt", "contents\n");

        let paths = vec!["new/file.txt".to_string()];
        let commit = fixture.repo().await.commit(&paths, "add it").await.unwrap();
        assert_eq!(commit.files, paths);
    }
}
