# Roadmap

Where Taurus is, what it is for, and what comes next. Written 1 December 2026,
at v0.4.1.

[Known gaps](known-gaps.md) lists what is missing, one entry at a time. This
page is the level above it: which of those gaps matter, in what order, and
what has to change in the code so that building them doesn't make the project
harder to keep going.

Everything under [Next](#next) and later is a recommendation, not a
commitment. The [open decisions](#open-decisions) at the end are the ones that
would change the plan.

## What Taurus is

Taurus is an agent harness for work on your own machine. You see every change
before it happens, you can undo every change after, and it is cheap enough to
run on a small local model.

Seven rules follow from that. A feature that breaks one of them needs a reason
strong enough to rewrite this section.

1. **One core, and frontends hold no agent logic.** The app, the CLI and the
   editor integration are the same agent. A frontend decides how to ask you
   for permission and where to show things, and nothing else.
2. **One place holds permissions.** `permissions.json` is the only thing that
   widens what a turn may do. Hooks can refuse but not approve. The Unattended
   switch can refuse but not allow. A sub-agent's tool list is a scope, not a
   policy.
3. **Every change is shown, and every change can be undone.** A write is a diff
   before you approve it. A turn can be rewound, including what its commands
   did.
4. **Every byte in the prompt is paid for on every request.** The design
   target is an 8k context window. A feature that costs prompt space on every
   turn has to justify it there.
5. **It reads the configuration you already have and never writes to it.**
6. **A folder you just cloned does not get to configure the agent.**
7. **It says what it doesn't do.** A limit is written down with its reason
   before somebody runs into it.

What Taurus is not, and should not drift into:

- **Not a chat gateway.** Reaching you on twenty messaging platforms is a
  different product. A hook that runs your own script covers notification.
- **Not an agent that rewrites itself unreviewed.** Skills are kept when you
  approve them. Memories are written where you can see them.
- **Not an IDE.** The canvas shows a file and takes light edits. It doesn't
  compete with the editor you already use, and `taurus acp` exists so it
  doesn't have to.
- **Not a host for other agents.**

## Where it is today

Four months of work: 872 commits since 9 August 2026, releases up to v0.4.1, about
180,000 lines of Rust in 25 crates and 90,000 lines of TypeScript.

| Area | What is shipped |
|---|---|
| Core loop | Four provider families. Tool calling for models with no tool API. Plans kept at the tail of the request. Compaction, and relay as an option. |
| Permission and undo | Diff before write. Grants per project or everywhere. Workspace trust with a config scan. Rewind, fork, diff and commit of a single turn. A write deny-list on macOS and Linux. |
| Capabilities | Skills with approval. Memory per workspace. Sub-agents, background delegates, delegates in their own worktree, `/best-of`. Hooks. MCP tools and prompts, with OAuth. Plugins in Claude Code's layout. |
| Working surface | Canvas, terminal dock, notes and sketches, tables, charts and diagrams, question cards, ⌘K search. |
| Data | CSV, TSV, JSON lines and Parquet as tables. Read-only SQL. Recipes. |
| Code search | A local semantic index, embedded in-process or on your own server. |
| Voice | Dictation on your own machine. Replies read aloud. |
| Frontends | Desktop app on three platforms, with its own updater. CLI. ACP for Zed and JetBrains. |
| Unattended | `taurus run` with an explicit policy, JSON output, and questions that don't wait. The Unattended switch in the app. |

Known gaps holds 240 entries: 181 deliberate limits, 44 things not built, 10
built but never run where it matters, and 5 defaults chosen by measurement.

## What makes it hard to sustain

One person wrote nearly all of it. These are the places where that will hurt
first, most serious first.

### 1. The code that drives a turn is written three times

`Host::build_agent` assembles a session in one place. *Running* the turn is not
in one place. The CLI, the ACP server and the app each do their own command
expansion, image attachment, recorder hookup, event draining, and choice
between starting and continuing a turn
(`crates/taurus-cli/src/session.rs`, `crates/taurus-cli/src/acp.rs`,
`src-tauri/src/commands/session.rs`).

The copies have already drifted. ACP can't approve a plan, only the app edits
a plan, and comments exist only in the app. Each of those is a known-gaps
entry whose cause is this one.

It matters now because scheduled jobs would be a fourth copy.

**Change:** move turn driving into `taurus-host` as one function that takes a
small frontend trait (ask for permission, ask a question, receive events,
receive a skill proposal). The three frontends shrink to implementations of
that trait. This is rule 1 finished, and it comes before any new frontend.

### 2. More surface than one person can verify on three platforms

There are 21 feature areas. Ten entries are built and have never been run
where they matter, and most of those are Windows. The Linux half of the write
deny-list has tests and has not been run on Linux. Windows has no write
protection at all. CI runs most crates' tests on Linux only.

**Change:** sort features into three tiers, and let the tier decide how much
verification a feature is owed.

| Tier | Promise | Suggested members |
|---|---|---|
| Core | Works and is tested on all three platforms. A regression blocks a release. | Agent loop, providers, permissions, trust, rewind, run_command, sessions, skills, memory, MCP, the CLI |
| Supported | Works. Platform differences are documented. | Sub-agents and delegates, hooks, plugins, code search, canvas, terminal dock, data, ACP, notes |
| Experimental | May change or go. Not a reason to hold a release. | Voice, sketches, previews, recipes, `/best-of`, relay |

Then spend one release closing the ten unverified entries rather than adding
an area.

### 3. The heaviest dependencies cannot be switched off

DataFusion (about 300 packages), candle (about 160) and OpenTelemetry are
compiled into both binaries whether or not anyone uses them. A cold Windows
release build takes 70 minutes, and the CI timeout has been raised twice.

**Change:** put each behind a cargo feature, on by default in the app. Decide
separately whether the CLI's default build carries them.

**DataFusion itself should stay.** The reasoning:

- It is already contained. One file names it (`taurus-data/src/df.rs`), behind
  a five-method trait that nothing else can see through.
- Recipes commit its SQL dialect into users' repositories. Replacing the engine
  would orphan every recipe anyone has written.
- The alternatives are not lighter where it counts. DuckDB is a C++ build on
  three platforms, in a workspace that has worked to avoid native code. Polars
  is as large and has a weaker SQL story.

What it costs is upkeep. It is pinned at version 55, and it publishes breaking
major versions often. So:

- Upgrade on a fixed schedule, once per Taurus minor release, not when
  something breaks.
- Keep a set of recipe fixtures whose output is checked exactly. That is what
  tells you an upgrade changed the dialect under somebody's committed file.
- Mark recipes as Experimental (see above) until that fixture set exists, so
  the dialect promise isn't made before it can be kept.

### 4. Large files and one very large crate

`taurus-host` is 48,000 lines, a quarter of the Rust. `config.rs` is 4,200
lines, `sessions.rs` 3,800, `plugins.rs` 2,800. In the frontend, one store is
3,700 lines, `App.tsx` is 3,000 and one stylesheet is 9,400.

**Change:** no rewrite. Split a file when the next feature touches it, along
the seam that feature exposes. The first candidates are the ones the roadmap
below will touch anyway: `sessions.rs` (jobs, session search) and the store
(a jobs list).

### 5. 210 app commands, mirrored by hand

Each command in `src-tauri` has a hand-written wrapper in `src/lib/api.ts`.
The payload types are generated; the wrappers are not.

**Change:** generate the wrappers from the same source as the types.

### 6. Things that only happen when someone remembers

- The live checks and the nine-task eval suite need Ollama and run by hand.
  Nothing catches a regression in how a small model behaves, which is the
  thing this project is for.
- The pixel checks are a person looking at PNG diffs.
- Bumping the Windows terminal runtime means editing four hashes. Upgrading
  the vendored whisper bindings is a four-step procedure.
- The minimum Rust version is stated as 1.89 in one place and 1.87 in comments,
  and CI tests neither.
- `ci.yml` uses floating action tags; the release workflow pins commits.

**Change:** a nightly job on a machine with Ollama that runs the eval suite
and records the scores. A minimum-Rust-version job. Pinned actions
everywhere. The rest stay manual and stay documented.

### 7. Components built here instead of imported

The editor, the Mermaid renderer, the syntax highlighter, the language-server
client and the vector store are all Taurus's own. Each was the right call for
size or build simplicity, and each is now something only this project
maintains.

**Change:** freeze their scope. The editor entry in known gaps already names
the trigger: if the missing features drive people away, import an editor. Until
then, folding, multi-cursor, vertical Mermaid layouts and sequence-diagram
frames become limits, not backlog.

### 8. Nothing tells a second contributor how decisions get made

There is no CONTRIBUTING file, no changelog, and no record of decisions
outside module headers. The module headers are good; they are also invisible
to someone deciding whether to contribute.

**Change:** a CONTRIBUTING file that states the seven rules and the tier
table, and a changelog. Keep the rationale in module headers where it is.

## Now: 0.5, the foundation

Nothing new for users except two safety fixes. The point is that everything
after this is cheaper to build.

| Item | Why now | Where |
|---|---|---|
| `ssh`, `docker exec`, `kubectl exec` and `adb shell` are treated as programs that run the rest of their line | A standing grant for `ssh` is today a grant for any command on any host | `taurus-process/src/command_line.rs` |
| Memories are scanned before they are saved | `remember` runs unprompted and its text enters every later system prompt. An unattended run removes the one check there is, which is you seeing it | `taurus-host/src/memory.rs`, reusing the trust scan |
| One turn runner in the host | See 1 above | `taurus-host`, then the three frontends |
| Cargo features for data, local embedding and telemetry export | See 3 above | workspace manifests |
| The tier table, and the ten unverified entries closed or moved | See 2 above | docs, CI |
| Nightly eval, minimum-Rust job, pinned actions | See 6 above | `.github/workflows` |
| A spending cap per conversation and per day | Already in the backlog. It becomes necessary the moment a run is scheduled | `taurus-host/src/usage.rs` |

## Next: 0.6, runs without you

Taurus already has most of an unattended run. What is missing is something to
start it, somewhere to define it, and somewhere for the result to go.

| Item | How it fits | What it needs |
|---|---|---|
| `search_sessions` for the model | A plain text search over transcripts, no model call. Tuesday's run finds what Monday's did | An index over the transcripts that ⌘K already searches |
| The model can correct or remove its own memories | Addresses the stale-memory limit. Shown in the transcript like `remember` | `memory.rs` |
| `taurus job add / list / run / install` | Jobs live in `~/.taurus/jobs`, never in a workspace (rule 6). `install` registers with launchd, a systemd user timer or Task Scheduler, so nothing stays running and the app need not be open | The single turn runner from 0.5. A new CLI command |
| Each job run in its own worktree | The worktree code delegates use. A run never collides with your edits, and the morning is apply or discard | `taurus-host/src/worktree.rs` |
| A list of runs in the app | A job run is an ordinary conversation, labeled, with its diff, Keep and Rewind | The store, the rail |
| A `job_finished` hook | Your script sends the notification. No messaging integrations | `taurus-hooks` |

The permission question for jobs is an [open decision](#open-decisions).

Two existing limits bound this and should be stated with it: a turn dies with
the process, and a job in a worktree needs git.

## Then: 0.7, beyond the workspace

Helping with a home network or a Raspberry Pi means changing other machines.
Rule 3 stops at the workspace today, and this is the largest gap between the
architecture and the plan.

| Item | How it fits | What it needs |
|---|---|---|
| A password prompt the model never sees | An `ssh` or `sudo` prompt hangs today. The secret goes from a password field to the command, never to the transcript | The PTY layer in `taurus-tools`, a new prompt in each frontend |
| A list of machines per workspace | Covered by workspace trust. Grants are per machine and per program, parsed with the same tokenizer | `permission.rs`, `command_line.rs` |
| Remote `read_file` and `edit_file` | A diff before approval, and the original recorded first, so rewind restores it | The largest change. See below |
| Network changes that undo themselves | The remote machine restores the old config unless told not to. Apply, reconnect, verify, then cancel the restore | A skill-level procedure first; a tool if it proves out |
| A starter set of skills | First boot, static address, firewall, common services | `taurus-skills` builtin |

**The architectural gap.** Checkpoints assume a local filesystem
(`taurus-tools/src/checkpoint.rs`, 3,700 lines), and the sweep that catches
what a command changed cannot run on another machine. Two ways to add remote
undo:

- Generalize checkpoints and the sweep over a filesystem trait. Complete, and
  a rewrite of the most delicate code in the project.
- Add a second, small recorder for remote files that covers only declared
  edits. A command run on the remote machine is not swept, and the docs say
  so.

The second is recommended. It keeps the local path untouched, it ships, and
its limit is honest: on a remote machine, undo covers what a tool declared,
not what a command did.

## Later

In rough order of value. None is designed yet.

- **A container backend for commands.** The real answer to the Windows
  sandbox gap, and what makes allowing everything defensible for a job.
- **MCP roots**, then resources. The backlog names roots as the next piece.
- **Profiles.** The layout exists; the switcher does not.
- **A background command with a terminal**, so dev servers keep their color.
- **Embedding on the GPU.** Each backend is its own build and test matrix;
  measure demand first.
- **Canvas edits in the Changes panel and in rewind.** A hole in rule 3 that
  is inside the workspace.
- **Squash when committing several turns.**

## Not planned

Each of these is a reasonable request that the answer to is no, with the rule
it would break.

| Request | Why not |
|---|---|
| Messaging platforms | Not this product. The hook covers it |
| Skills saved without approval | Rule 2 |
| A switch that lets an unattended run do more | Rule 2. Grant it while you are there |
| Hosting other agents over ACP | Not this product |
| A full code editor in the canvas | Not an IDE. Import one if the evidence arrives |
| A plugin marketplace | Unreviewed package names. Revisit with a second maintainer |
| A tokenizer and a price table per model | Upkeep without end. The spending cap can work in tokens |

## What to do with the backlog

Of the 44 backlog entries, a suggested sorting. Known gaps says to do this at
each release; this is that pass.

- **Pulled into this roadmap (9):** the spending cap, spending that never
  reaches the panel, comments in the CLI, plan approval over ACP, plan editing
  in the CLI, forks in their own worktree, the limits on a delegate's copy,
  MCP roots, profiles.
- **Becomes a limit (11):** editor folding and multi-cursor, vertical
  Mermaid layout, sequence-diagram frames, the plugin marketplace, model-run
  recipe steps, incremental recipes, the neural Linux voice, speed and device
  settings for reading aloud, the microphone picker and dictation outside the
  window, canvas split view, dock tabs and splits.
- **Stays in the backlog:** the rest. Small, bounded, and worth taking when
  the file is open anyway.

## Open decisions

1. **What a job may do without asking.** Either a job uses only what
   `permissions.json` already grants, and `taurus job add` offers to make the
   needed grants standing (recommended, rule 2). Or a job file carries its own
   allow list, like a crontab line with `--allow` flags.
2. **Whether the CLI's default build carries DataFusion and candle.** Leaving
   them out makes `cargo install` much faster and means `taurus` built from
   source can't query a CSV until rebuilt with a feature.
3. **Who 0.7 is for.** People comfortable with SSH, or people who have never
   used it. The second moves screenshot-guided help and key setup to the
   front.
4. **Whether the tier table above is right.** Putting voice and recipes in
   Experimental is a statement about what the product is.

## Keeping this page true

- Known gaps stays the record of single items. This page names releases and
  the order between them.
- At each release, move what shipped into [Where it is today](#where-it-is-today),
  and rewrite Now and Next.
- A change to the seven rules is a change to this page first.
