//! A small task suite, graded on outcomes, for telling whether a harness
//! change helped.
//!
//! ```sh
//! # Grade every task's seed and reference solution. No model, no network.
//! cargo run -p taurus-host --example evals -- --check
//!
//! # Run the suite: three trials of every task on a local model.
//! cargo run -p taurus-host --example evals -- --model ornith-1.5:9b
//!
//! # A hosted model, its key read from the environment (never the keychain).
//! ANTHROPIC_API_KEY=… cargo run -p taurus-host --example evals -- \
//!     --provider anthropic --model claude-sonnet-5-5 --trials 5
//!
//! # Two result files side by side: before and after a change.
//! cargo run -p taurus-host --example evals -- --compare before.jsonl after.jsonl
//! ```
//!
//! # Why it exists
//!
//! The relay comparison in `docs/known-gaps.md` is two runs of one task, and
//! says itself that's too few to call. Every harness change since has been
//! argued from a transcript or two. A suite of tasks each graded pass or fail,
//! run several times, is the smallest thing that turns "this nudge seems to
//! help" into a number that can go down.
//!
//! # What a task is
//!
//! A folder under `examples/evals/tasks/`:
//!
//! - `task.json`: `prompt`, `about` (what the task is there to catch), and
//!   optionally `max_iterations`.
//! - `workspace/`: the files the model starts with.
//! - `grade/`: copied over the workspace after the turn, then `check.sh` is
//!   run there. Exit 0 is a pass. A last line `score: N/M` adds partial
//!   credit. Because it is copied in *after*, it can restore tests the model
//!   was told not to touch and hold tests the model never saw.
//! - `solution/`: a reference answer laid over the seed, so `--check` can
//!   prove the grader passes something and fails the untouched seed.
//!
//! The grader is also given two files the runner writes: `.eval-reply.txt`,
//! the model's last reply, for tasks graded on an answer; and
//! `.eval-changed.txt`, the files the checkpoint log saw change, one a line.
//!
//! # What it records
//!
//! One JSON line per trial, appended to `--out` (by default a new file under
//! `target/evals/`), carrying the commit it was run from so results from
//! different builds don't get mixed up. The summary reports pass@1 (the
//! share of trials that passed) and pass^k (the share of tasks that passed
//! every trial), because a change that makes a model right more often and a
//! change that makes it reliably right are different claims.
//!
//! Each trial runs through the same `Agent` the app builds: the real system
//! prompt, the plan tool, checkpoints, the verify nudge. Every permission is
//! granted, and everything is written inside temporary directories.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use taurus_core::{Agent, AgentConfig, ContextStrategy, Session, UiEvent};
use taurus_provider::{Message, Provider, Role};
use taurus_tools::builtin::plan::UpdatePlan;
use taurus_tools::{
    AllowAll, CheckpointStore, PermissionEngine, PlanBoard, ToolContext, ToolRegistry,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

type Error = Box<dyn std::error::Error>;

/// A trial that runs out of rounds has failed, but this is generous enough
/// that one which does has really stopped making progress.
const DEFAULT_MAX_ITERATIONS: u32 = 30;

const REPLY_FILE: &str = ".eval-reply.txt";
const CHANGED_FILE: &str = ".eval-changed.txt";

#[derive(Deserialize)]
struct TaskFile {
    prompt: String,
    about: String,
    #[serde(default)]
    max_iterations: Option<u32>,
}

struct Task {
    name: String,
    dir: PathBuf,
    spec: TaskFile,
}

/// One trial, as written to the results file.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Record {
    harness: String,
    task: String,
    trial: u32,
    provider: String,
    model: String,
    strategy: String,
    passed: bool,
    score: Option<(u32, u32)>,
    ended: String,
    rounds: u32,
    tool_calls: u32,
    tool_failures: u32,
    /// Messages the harness wrote into the turn after the request: nudges,
    /// a stall notice, the ceiling's request for a summary.
    harness_notes: u32,
    trims: u32,
    summaries: u32,
    legs: u32,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    seconds: f64,
    /// Seconds since the epoch, when the trial finished.
    at: u64,
}

struct Options {
    provider: String,
    model: Option<String>,
    base_url: Option<String>,
    trials: u32,
    window: Option<u32>,
    strategy: ContextStrategy,
    max_iterations: Option<u32>,
    tasks: Vec<String>,
    out: Option<PathBuf>,
    /// Print a line for every request: what the harness estimated it at, and
    /// what the backend counted. See [`Logged`].
    requests: bool,
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/evals/tasks");

    if args.first().map(String::as_str) == Some("--compare") {
        let [_, before, after] = args.as_slice() else {
            return Err("--compare takes two result files".into());
        };
        return compare(Path::new(before), Path::new(after));
    }

    let mut options = Options {
        provider: "ollama".into(),
        model: None,
        base_url: None,
        trials: 3,
        window: None,
        strategy: ContextStrategy::Compact,
        max_iterations: None,
        tasks: Vec::new(),
        out: None,
        requests: false,
    };
    let mut check = false;
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--check" => check = true,
            "--requests" => options.requests = true,
            "--provider" => options.provider = value()?,
            "--model" => options.model = Some(value()?),
            "--base-url" => options.base_url = Some(value()?),
            "--trials" => options.trials = value()?.parse()?,
            "--window" => options.window = Some(value()?.parse()?),
            "--max-iterations" => options.max_iterations = Some(value()?.parse()?),
            "--task" => options.tasks.push(value()?),
            "--out" => options.out = Some(value()?.into()),
            "--strategy" => {
                options.strategy = match value()?.as_str() {
                    "compact" => ContextStrategy::Compact,
                    "relay" => ContextStrategy::Relay,
                    other => return Err(format!("unknown strategy {other}").into()),
                }
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
    }

    let tasks: Vec<Task> = load_tasks(&root)?
        .into_iter()
        .filter(|t| options.tasks.is_empty() || options.tasks.iter().any(|f| t.name.contains(f)))
        .collect();
    if tasks.is_empty() {
        return Err("no task matches".into());
    }

    if check {
        return check_graders(&tasks).await;
    }
    run_suite(&tasks, &options).await
}

fn load_tasks(root: &Path) -> Result<Vec<Task>, Error> {
    let mut tasks = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let dir = entry?.path();
        let spec = dir.join("task.json");
        if !spec.is_file() {
            continue;
        }
        let spec: TaskFile = serde_json::from_str(&std::fs::read_to_string(&spec)?)
            .map_err(|e| format!("{}: {e}", spec.display()))?;
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        tasks.push(Task { name, dir, spec });
    }
    tasks.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(tasks)
}

/// Every grader must fail its untouched seed and pass its reference
/// solution. A grader that passes the seed measures nothing; one that fails
/// the solution fails every model, and either looks like a harness result.
async fn check_graders(tasks: &[Task]) -> Result<(), Error> {
    let mut bad = 0;
    for task in tasks {
        let seed = grade_fixture(task, false).await?;
        let solved = grade_fixture(task, true).await?;
        let ok = !seed.passed && solved.passed;
        if !ok {
            bad += 1;
        }
        println!(
            "{:<14} seed {:<4} solution {:<4} {}",
            task.name,
            if seed.passed { "PASS" } else { "fail" },
            if solved.passed { "pass" } else { "FAIL" },
            if ok { "ok" } else { "<- grader is wrong" }
        );
        if !solved.passed {
            println!("{}", indent(&solved.output));
        }
    }
    if bad > 0 {
        return Err(format!("{bad} task(s) have a grader that measures nothing").into());
    }
    Ok(())
}

async fn grade_fixture(task: &Task, solved: bool) -> Result<Graded, Error> {
    let dir = tempfile::tempdir()?;
    copy_tree(&task.dir.join("workspace"), dir.path())?;
    if solved {
        copy_tree(&task.dir.join("solution"), dir.path())?;
    }
    let reply = std::fs::read_to_string(dir.path().join(REPLY_FILE)).unwrap_or_default();
    grade(task, dir.path(), &reply, &[]).await
}

struct Graded {
    passed: bool,
    score: Option<(u32, u32)>,
    output: String,
}

async fn grade(
    task: &Task,
    workspace: &Path,
    reply: &str,
    changed: &[String],
) -> Result<Graded, Error> {
    std::fs::write(workspace.join(REPLY_FILE), reply)?;
    std::fs::write(workspace.join(CHANGED_FILE), changed.join("\n"))?;
    copy_tree(&task.dir.join("grade"), workspace)?;
    let output = tokio::process::Command::new("sh")
        .arg("check.sh")
        .current_dir(workspace)
        .output()
        .await?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(Graded {
        passed: output.status.success(),
        score: parse_score(&text),
        output: text,
    })
}

/// The last `score: N/M` line a grader printed.
fn parse_score(text: &str) -> Option<(u32, u32)> {
    text.lines().rev().find_map(|line| {
        let (n, m) = line.trim().strip_prefix("score:")?.trim().split_once('/')?;
        Some((n.trim().parse().ok()?, m.trim().parse().ok()?))
    })
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    if !from.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            std::fs::create_dir_all(&target)?;
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn provider_for(options: &Options) -> Result<(Arc<dyn Provider>, String), Error> {
    // From the environment and nowhere else: the keychain can stop a run on
    // a dialog nobody is watching for.
    let key = |var: &str| -> Result<Option<String>, Error> {
        match std::env::var(var) {
            Ok(key) if !key.is_empty() => Ok(Some(key)),
            _ => Err(format!("set {var} to run against {}", options.provider).into()),
        }
    };
    let base = |default: &str| options.base_url.clone().unwrap_or_else(|| default.into());
    Ok(match options.provider.as_str() {
        "ollama" => {
            use taurus_provider_ollama::{OllamaProvider, DEFAULT_BASE_URL};
            let provider =
                OllamaProvider::new(base(DEFAULT_BASE_URL)).with_context_limit(options.window);
            let model = options
                .model
                .clone()
                .unwrap_or_else(|| "ornith-1.5:9b".into());
            (Arc::new(provider), model)
        }
        "anthropic" => {
            use taurus_provider_anthropic::{AnthropicProvider, DEFAULT_BASE_URL};
            let provider = AnthropicProvider::new(
                "anthropic",
                base(DEFAULT_BASE_URL),
                key("ANTHROPIC_API_KEY")?,
            );
            (
                Arc::new(provider),
                options.model.clone().ok_or("--model is required")?,
            )
        }
        "openai" => {
            use taurus_provider_openai::{OpenAiCapabilities, OpenAiProvider};
            let provider = OpenAiProvider::new(
                "openai",
                base("https://api.openai.com"),
                key("OPENAI_API_KEY")?,
                OpenAiCapabilities::default(),
            );
            (
                Arc::new(provider),
                options.model.clone().ok_or("--model is required")?,
            )
        }
        "gemini" => {
            use taurus_provider_gemini::{GeminiProvider, DEFAULT_BASE_URL};
            let provider =
                GeminiProvider::new("gemini", base(DEFAULT_BASE_URL), key("GEMINI_API_KEY")?);
            (
                Arc::new(provider),
                options.model.clone().ok_or("--model is required")?,
            )
        }
        other => return Err(format!("unknown provider {other}").into()),
    })
}

async fn run_suite(tasks: &[Task], options: &Options) -> Result<(), Error> {
    let (provider, model) = provider_for(options)?;
    let caps = provider.capabilities(&model).await?;
    let harness = harness_version().await;
    let out = match &options.out {
        Some(path) => path.clone(),
        None => {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/evals");
            std::fs::create_dir_all(&dir)?;
            dir.join(format!(
                "{}-{}-{}.jsonl",
                now(),
                options.provider,
                model.replace(['/', ':'], "_")
            ))
        }
    };
    println!(
        "{} tasks × {} trials on {}/{model} (window {}), harness {harness}\nwriting {}\n",
        tasks.len(),
        options.trials,
        options.provider,
        caps.context_length,
        out.display()
    );

    let mut records = Vec::new();
    // Trials on the outside, so a machine that warms up or slows down over a
    // long run spreads that across every task rather than the last ones.
    for trial in 1..=options.trials {
        for task in tasks {
            println!("── {} (trial {trial}) ──", task.name);
            if trial == 1 {
                println!("  {}", task.spec.about);
            }
            let record = match once(task, trial, provider.clone(), &model, options, &harness).await
            {
                Ok(record) => record,
                Err(error) => {
                    // A trial the runner couldn't finish is not a model's
                    // failure, so it isn't recorded as one.
                    println!("  [runner error] {error}\n");
                    continue;
                }
            };
            print_row(&record);
            append(&out, &record)?;
            records.push(record);
        }
    }
    println!();
    summarize(&records);
    Ok(())
}

async fn once(
    task: &Task,
    trial: u32,
    provider: Arc<dyn Provider>,
    model: &str,
    options: &Options,
    harness: &str,
) -> Result<Record, Error> {
    let dir = tempfile::tempdir()?;
    let workspace = dir.path().canonicalize()?;
    copy_tree(&task.dir.join("workspace"), &workspace)?;
    let logs = tempfile::tempdir()?;

    let permissions = Arc::new(PermissionEngine::new(
        &workspace,
        workspace.join(".taurus"),
        Box::new(AllowAll),
    ));
    let recorder =
        CheckpointStore::new(logs.path()).begin_turn("eval", &workspace, &task.spec.prompt);
    let plan = PlanBoard::new();
    let mut registry = ToolRegistry::with_builtins();
    registry.register(Arc::new(UpdatePlan::new(plan.clone())));
    let max_iterations = options
        .max_iterations
        .or(task.spec.max_iterations)
        .unwrap_or(DEFAULT_MAX_ITERATIONS);
    let asked: Arc<dyn Provider> = if options.requests {
        Arc::new(Logged(provider.clone()))
    } else {
        provider.clone()
    };
    let agent = Agent::new(
        asked,
        registry,
        ToolContext::new(workspace.clone(), permissions, CancellationToken::new())
            .with_checkpoints(recorder.clone()),
        AgentConfig {
            system_prompt: taurus_host::prompt::build(
                &workspace, None, None, None, None, false, false,
            ),
            max_iterations,
            context_strategy: options.strategy,
            ..Default::default()
        },
    )
    .with_plan(plan);

    let (tx, mut rx) = mpsc::channel(1024);
    let show_requests = options.requests;
    let counter = tokio::spawn(async move {
        let mut r = Record::default();
        while let Some(event) = rx.recv().await {
            match event {
                UiEvent::IterationStarted { iteration } => r.rounds = iteration,
                UiEvent::ToolCallStarted { name, .. } => {
                    r.tool_calls += 1;
                    print!("{name} ");
                }
                UiEvent::ToolCallFinished { ok, .. } if !ok => r.tool_failures += 1,
                UiEvent::ContextTrimmed { .. } => r.trims += 1,
                UiEvent::Compacted { .. } => {
                    r.summaries += 1;
                    print!("[summarized] ");
                }
                UiEvent::Relayed { .. } => {
                    r.legs += 1;
                    print!("[handed over] ");
                }
                UiEvent::Error { message } => print!("\n  [error] {message}\n  "),
                UiEvent::ContextUsed { used, budget, .. } if show_requests => {
                    print!("\n    estimate {used} of {budget} budget; ");
                }
                _ => {}
            }
            use std::io::Write;
            let _ = std::io::stdout().flush();
        }
        r
    });

    let started = Instant::now();
    let mut session = Session::new(model);
    let outcome = agent
        .run_turn(&mut session, Message::user(task.spec.prompt.clone()), tx)
        .await;
    let seconds = started.elapsed().as_secs_f64();
    drop(agent);
    let mut record = counter.await?;
    println!();

    let reply = last_reply(&session);
    let changed = recorder.changed_paths().await;
    let graded = grade(task, &workspace, &reply, &changed).await?;
    if !graded.passed {
        println!("{}", indent(graded.output.trim_end()));
    }

    record.harness = harness.into();
    record.task = task.name.clone();
    record.trial = trial;
    record.provider = provider.id().into();
    record.model = model.into();
    record.strategy = match options.strategy {
        ContextStrategy::Compact => "compact",
        ContextStrategy::Relay => "relay",
    }
    .into();
    record.passed = graded.passed;
    record.score = graded.score;
    record.ended = match &outcome {
        Ok(done) => format!("{:?}", done.stop_reason),
        Err(error) => error.kind().to_string(),
    };
    record.harness_notes = harness_notes(&session);
    record.input_tokens = session.usage.input_tokens as u64;
    record.output_tokens = session.usage.output_tokens as u64;
    record.cache_read_tokens = session.usage.cache_read_input_tokens.unwrap_or(0) as u64;
    record.seconds = seconds;
    record.at = now();
    Ok(record)
}

/// The text of the last assistant message that had any.
fn last_reply(session: &Session) -> String {
    session
        .messages
        .iter()
        .rev()
        .filter(|m| m.role == Role::Assistant)
        .map(|m| m.text())
        .find(|t| !t.trim().is_empty())
        .unwrap_or_default()
}

/// What the harness said into the turn: user-role messages after the request
/// that are only text (a nudge, the ceiling's request for a summary), plus
/// the `[taurus]` notes it appends beside a round's results (the stall
/// warning, the repeated-read note), which share a message with tool output
/// and would otherwise go uncounted.
fn harness_notes(session: &Session) -> u32 {
    use taurus_provider::ContentBlock;
    let user = session
        .messages
        .iter()
        .filter(|m| m.role == Role::User)
        .skip(1);
    user.map(|m| {
        if m.content
            .iter()
            .all(|b| matches!(b, ContentBlock::Text { .. }))
        {
            1
        } else {
            m.content
                .iter()
                .filter(
                    |b| matches!(b, ContentBlock::Text { text } if text.starts_with("[taurus]")),
                )
                .count() as u32
        }
    })
    .sum()
}

async fn harness_version() -> String {
    let git = |args: &'static [&'static str]| async move {
        tokio::process::Command::new("git")
            .args(args)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .await
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let commit = git(&["rev-parse", "--short", "HEAD"])
        .await
        .unwrap_or_else(|| "unknown".into());
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"])
        .await
        .is_some_and(|s| !s.is_empty());
    if dirty {
        format!("{commit}+dirty")
    } else {
        commit
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn append(path: &Path, record: &Record) -> Result<(), Error> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{}", serde_json::to_string(record)?)?;
    Ok(())
}

fn indent(text: &str) -> String {
    text.lines()
        .map(|l| format!("    | {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn print_row(r: &Record) {
    let score = r
        .score
        .map(|(n, m)| format!(" ({n}/{m})"))
        .unwrap_or_default();
    println!(
        "{}{score}: ended {}, {} rounds, {} calls ({} failed), {} notes, {} summaries, {} legs, \
         {} in / {} out tokens ({} cached), {:.0}s\n",
        if r.passed { "PASS" } else { "FAIL" },
        r.ended,
        r.rounds,
        r.tool_calls,
        r.tool_failures,
        r.harness_notes,
        r.summaries,
        r.legs,
        r.input_tokens,
        r.output_tokens,
        r.cache_read_tokens,
        r.seconds
    );
}

/// Per task, and over the whole run.
#[derive(Default, Debug, PartialEq)]
struct Tally {
    trials: u32,
    passed: u32,
    rounds: f64,
    input_tokens: f64,
    seconds: f64,
}

impl Tally {
    fn add(&mut self, r: &Record) {
        self.trials += 1;
        self.passed += u32::from(r.passed);
        self.rounds += f64::from(r.rounds);
        self.input_tokens += r.input_tokens as f64;
        self.seconds += r.seconds;
    }

    fn rate(&self) -> f64 {
        if self.trials == 0 {
            0.0
        } else {
            f64::from(self.passed) / f64::from(self.trials)
        }
    }

    fn mean(&self, total: f64) -> f64 {
        if self.trials == 0 {
            0.0
        } else {
            total / f64::from(self.trials)
        }
    }
}

fn tally(records: &[Record]) -> BTreeMap<String, Tally> {
    let mut by_task: BTreeMap<String, Tally> = BTreeMap::new();
    for r in records {
        by_task.entry(r.task.clone()).or_default().add(r);
    }
    by_task
}

fn summarize(records: &[Record]) {
    let by_task = tally(records);
    println!(
        "{:<14} {:>7} {:>7} {:>11} {:>8}",
        "task", "passed", "rounds", "in tokens", "seconds"
    );
    for (task, t) in &by_task {
        println!(
            "{task:<14} {:>4}/{:<2} {:>7.1} {:>11.0} {:>8.0}",
            t.passed,
            t.trials,
            t.mean(t.rounds),
            t.mean(t.input_tokens),
            t.mean(t.seconds)
        );
    }
    let mut all = Tally::default();
    records.iter().for_each(|r| all.add(r));
    let every = by_task.values().filter(|t| t.passed == t.trials).count();
    println!(
        "\npass@1 {:.0}% ({}/{} trials); pass^k {}/{} tasks passed every trial",
        all.rate() * 100.0,
        all.passed,
        all.trials,
        every,
        by_task.len()
    );
}

fn read_records(path: &Path) -> Result<Vec<Record>, Error> {
    std::fs::read_to_string(path)?
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).map_err(|e| format!("{}: {e}", path.display()).into()))
        .collect()
}

fn compare(before: &Path, after: &Path) -> Result<(), Error> {
    let (a, b) = (read_records(before)?, read_records(after)?);
    let describe = |records: &[Record]| {
        let mut harness: Vec<&str> = records.iter().map(|r| r.harness.as_str()).collect();
        let mut models: Vec<String> = records
            .iter()
            .map(|r| format!("{}/{}", r.provider, r.model))
            .collect();
        harness.dedup();
        models.dedup();
        format!("{} on {}", harness.join(","), models.join(","))
    };
    println!("before: {}\nafter:  {}\n", describe(&a), describe(&b));
    let (ta, tb) = (tally(&a), tally(&b));
    println!(
        "{:<14} {:>9} {:>9} {:>8} {:>13}",
        "task", "before", "after", "Δ pass", "Δ in tokens"
    );
    let names: std::collections::BTreeSet<&String> = ta.keys().chain(tb.keys()).collect();
    for name in names {
        let empty = Tally::default();
        let (x, y) = (
            ta.get(name).unwrap_or(&empty),
            tb.get(name).unwrap_or(&empty),
        );
        println!(
            "{name:<14} {:>6}/{:<2} {:>6}/{:<2} {:>+7.0}% {:>+12.0}%",
            x.passed,
            x.trials,
            y.passed,
            y.trials,
            (y.rate() - x.rate()) * 100.0,
            percent_change(x.mean(x.input_tokens), y.mean(y.input_tokens)),
        );
    }
    let (mut x, mut y) = (Tally::default(), Tally::default());
    a.iter().for_each(|r| x.add(r));
    b.iter().for_each(|r| y.add(r));
    println!(
        "\npass@1 {:.0}% -> {:.0}% over {} and {} trials",
        x.rate() * 100.0,
        y.rate() * 100.0,
        x.trials,
        y.trials
    );
    if x.trials.min(y.trials) < 15 {
        println!(
            "fewer than 15 trials on a side: a few points either way is within what reruns of \
             the same build vary by"
        );
    }
    Ok(())
}

fn percent_change(from: f64, to: f64) -> f64 {
    if from == 0.0 {
        0.0
    } else {
        (to - from) / from * 100.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(task: &str, passed: bool, input_tokens: u64) -> Record {
        Record {
            task: task.into(),
            passed,
            input_tokens,
            ..Default::default()
        }
    }

    #[test]
    fn a_score_is_the_last_one_printed() {
        assert_eq!(
            parse_score("score: 1/2\nnoise\nscore: 24/25\n"),
            Some((24, 25))
        );
        assert_eq!(parse_score("  score:  3 / 4 "), Some((3, 4)));
        assert_eq!(parse_score("OK"), None);
        assert_eq!(parse_score("score: a/4"), None);
    }

    #[test]
    fn trials_are_tallied_per_task() {
        let by_task = tally(&[
            record("a", true, 100),
            record("a", false, 300),
            record("b", true, 50),
        ]);
        assert_eq!(by_task["a"].passed, 1);
        assert_eq!(by_task["a"].trials, 2);
        assert_eq!(by_task["a"].mean(by_task["a"].input_tokens), 200.0);
        assert_eq!(by_task["b"].rate(), 1.0);
    }

    #[test]
    fn an_empty_tally_divides_by_nothing() {
        let empty = Tally::default();
        assert_eq!(empty.rate(), 0.0);
        assert_eq!(empty.mean(10.0), 0.0);
        assert_eq!(percent_change(0.0, 5.0), 0.0);
    }

    #[test]
    fn a_record_survives_the_results_file() {
        let mut r = record("paging", true, 1234);
        r.score = Some((3, 4));
        let line = serde_json::to_string(&r).unwrap();
        let back: Record = serde_json::from_str(&line).unwrap();
        assert_eq!(back.task, "paging");
        assert_eq!(back.score, Some((3, 4)));
    }

    #[test]
    fn every_task_in_the_suite_loads() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/evals/tasks");
        let tasks = load_tasks(&root).unwrap();
        assert!(tasks.len() >= 6, "{}", tasks.len());
        for task in &tasks {
            assert!(task.dir.join("grade/check.sh").is_file(), "{}", task.name);
            assert!(task.dir.join("solution").is_dir(), "{}", task.name);
            assert!(!task.spec.prompt.trim().is_empty(), "{}", task.name);
        }
    }
}

/// A provider that says what each request came to, for `--requests`.
///
/// The question it answers is whether the harness's estimate of a request
/// matches what the backend counted. Compaction acts on the estimate, so an
/// estimate that runs low lets a request through that fills the window, and
/// the reply is cut off with nothing seeming wrong: no trim, no summary. The
/// line printed beside it carries the estimate `ContextUsed` reported for the
/// same request, then this: the request's size in characters over four (the
/// raw estimate, before calibration), what the backend counted, the output,
/// how much of it was reasoning, and why it stopped.
struct Logged(Arc<dyn Provider>);

#[async_trait::async_trait]
impl Provider for Logged {
    fn id(&self) -> &str {
        self.0.id()
    }

    async fn models(&self) -> taurus_provider::Result<Vec<taurus_provider::ModelInfo>> {
        self.0.models().await
    }

    async fn capabilities(
        &self,
        model: &str,
    ) -> taurus_provider::Result<taurus_provider::Capabilities> {
        self.0.capabilities(model).await
    }

    async fn stream(
        &self,
        request: taurus_provider::ChatRequest,
        tx: mpsc::Sender<taurus_provider::StreamEvent>,
        cancel: CancellationToken,
    ) -> taurus_provider::Result<taurus_provider::StopReason> {
        use taurus_provider::StreamEvent;
        let raw = serde_json::to_string(&request).map_or(0, |json| json.len() / 4);
        let (inner_tx, mut inner_rx) = mpsc::channel(256);
        let forward = tokio::spawn(async move {
            let (mut text, mut thinking, mut usage) = (0usize, 0usize, None);
            while let Some(event) = inner_rx.recv().await {
                match &event {
                    StreamEvent::TextDelta { text: t } => text += t.len(),
                    StreamEvent::ThinkingDelta { text: t } => thinking += t.len(),
                    StreamEvent::Usage { usage: u } => usage = Some(*u),
                    _ => {}
                }
                if tx.send(event).await.is_err() {
                    break;
                }
            }
            (text, thinking, usage)
        });
        let stopped = self.0.stream(request, inner_tx, cancel).await;
        let (text, thinking, usage) = forward.await.unwrap_or_default();
        let (input, output) = usage.map_or((0, 0), |u| (u.input_tokens, u.output_tokens));
        print!(
            "request ~{raw} raw, counted {input} in / {output} out ({text} chars of text, \
             {thinking} of reasoning), {stopped:?}\n    "
        );
        stopped
    }
}
