# Capabilities

<sub>[← Taurus AI Shell](../README.md)</sub>

What the agent can reach for, and what it writes down. All of it works the
same in the desktop app and the CLI, because none of it lives in a frontend.
See [How it is put together](../README.md#how-it-is-put-together).

## Instructions

A skill is a procedure the model loads when it needs one. Instructions are the
opposite: a short standing brief for every turn, covering your project's
conventions, how you want work done, and what not to touch.

Like the skill library, Taurus reads the files you already have instead of
asking for a seventh copy. Seven locations, lowest precedence first:

```
~/.agents/AGENTS.md         <workspace>/AGENTS.md
~/.claude/CLAUDE.md         <workspace>/CLAUDE.md
~/.taurus/TAURUS.md         <workspace>/.taurus/TAURUS.md
                            <workspace>/.github/copilot-instructions.md
```

GitHub Copilot's repository brief is exactly this: one file, whole workspace,
every turn. There's no personal counterpart to read. Copilot keeps your
standing rules in the scoped files below, not in a single file.

The project files sit at the repository root, not in a dotdir, because that's
where a repo's brief lives: `AGENTS.md` beside the README. Looking anywhere
else would find nothing in the projects this is for.

**They accumulate rather than shadow.** That's the one deliberate difference
from skills. Two skills named `deploy` are rival answers to one question, so
the project's wins. But "I prefer terse commit messages" and "this repo pins
its toolchain" are both true at once, and dropping either would be a silent
loss.

Each file is labeled in the prompt with its source, so the model can tell a
personal preference from a project requirement. Where they disagree, the
section says the project's wins.

Two files with identical bytes are read once. `CLAUDE.md` symlinked to
`AGENTS.md` is the common setup, and a rule the model sees twice gets weighted
twice.

**Copilot's scoped instructions are read, with their scope stated.** A
`*.instructions.md` file under `.github/instructions` or
`~/.copilot/instructions` declares an `applyTo` glob. Copilot attaches it when
it's about to touch a matching file. Taurus has no such moment: it builds the
brief once per turn, before anyone knows which files the turn will read. So
the glob goes into the prompt as a sentence, and the model applies it when it
applies:

```
## rust.instructions.md (project, applies to files matching `**/*.rs`)

Never use unwrap in library code.
```

That's weaker than Copilot's rule and stronger than dropping the file, and
those are the only other two options. Both folders are searched recursively.
The frontmatter is stripped, not read aloud.

A file with **no `applyTo` is not carried**, and the Skills drawer says so.
Copilot doesn't apply those automatically either. They're for pulling into a
request by hand. Carrying one into every turn would mean Taurus claiming
something about the file that the tool it was written for doesn't. Give it
`applyTo: "**"` to make it a standing brief.

A directory of these can grow without anyone noticing, so the total is
budgeted. Past 24 KB across all briefs, the drawer says so. Every byte is paid
on every request of every turn.

**`@path` imports are resolved**, one level deep. Claude Code's format lets a
file be a list of pointers, and real ones are. A global `CLAUDE.md` whose
entire content is `@RTK.md` would otherwise read as a single meaningless line.

A line counts as an import only when the whole line is `@` followed by a path.
So `Ask @alice before releasing` is prose and stays prose. An import of a
missing file is reported, not passed through, because a pointer at nothing
tells the model less than nothing. Inside a code fence a line is always text,
so a `@dataclass` in an example stays in the example. A bare word with no `.`
or `/`, like `@alice` alone on a line, is an import only if that file exists.

A project's file can only import from inside its workspace, checked after
symlinks resolve. One that leaves is reported and not read. The same goes for
the brief itself: a project's `CLAUDE.md` can link to its `AGENTS.md`, but one
that links outside the workspace is reported and not read. Your own files in
your home folder can import from, and link to, anywhere you can read.

A file longer than 12 KB is cut on a line boundary, and both the prompt and
the Skills drawer say so. Without the cap, a checked-in handbook could spend an
8k model's whole context before it read a line of code.

Each file in the Skills drawer's **Instructions** list has an **Open** button
that puts it in the canvas beside the conversation. If you have no
`TAURUS.md`, the list offers to start one, for this project
(`.taurus/TAURUS.md`) or for every project (`~/.taurus/TAURUS.md`). It starts
empty, because a starter paragraph you forgot to delete would be paid for on
every request.

**An edit lands on your next message.** Taurus re-reads the brief at the
start of every turn, along with any file it imports, which is often where the
whole brief lives. So you can edit `AGENTS.md` with a conversation open and it
just works.

It doesn't *watch* the files. A watcher fires whenever your editor saves,
which is often mid-turn, and a turn has to finish on the brief it started
with. Waiting for the next turn gets you the same change one message later,
without swapping anything out from under running work.

The check costs a `stat` per file, and Taurus only re-reads a file that moved.
When nothing changed, which is the usual case, that's a few microseconds per
message. It compares length and modification time, the same test the sweep
uses on the workspace, and it has the same blind spot: a rewrite to the same
length within one filesystem tick isn't noticed until the next change.

The brief goes directly after the harness's own rules and before the skill
catalog. That order is deliberate. A brief saying "ask before touching the
database" argues with "keep going until the task is done", and a small model
settles a contradiction by recency. So the brief comes second, where it wins.

## Memory

Instructions are what you tell it. Memory is what it tells the next
conversation.

A session ends where it ends. You can reopen the transcript from disk, but the
next conversation starts with none of it. So next morning you'd start by
explaining, again, what you were doing and how far it got. Nothing tells it
the auth refactor is half applied, or that the flaky test was traced to a
clock and not to the code.

So the model can write a memory with `remember` when it works out something that
outlives the conversation:

- work left half-done, and where it stopped
- a decision, and the reason for it
- a dead end worth not repeating

Memories are kept per workspace. They're read into the system prompt of every
later conversation there, newest first, under a heading that says what they
are. The heading also says they were true when written, not necessarily now.

```
~/.taurus/memory/<workspace>/notes.jsonl
```

The file sits beside the transcripts and checkpoints, keyed the same way, for
the same reason. A memory is prose about the contents of your project, and a
file in the project gets committed. It's one JSON object per line and meant to
be readable. A line you write yourself, without the `id` the model's own memories
carry, loads like any other.

**Nothing is written behind your back, and nothing is written *for* you.** A
memory isn't a proposal you approve, the way a skill is. You'd learn to dismiss
a dialog on something written this often. Instead it happens where you can
see it:

- The call appears in the transcript as it's made, marked as a memory rather
  than folded in with the reads.
- Every memory is listed in the **Memory** drawer with the conversation it came
  from and a button to forget it.

The same list is `taurus memory list`, and the same button is
`taurus memory forget <id>`.

**You can write one too, and change any of them.** The drawer has a box for a
memory of your own, and every memory has an **Edit** button. A memory of yours is
carried into every later conversation here exactly as the model's are, so a
fact like "staging has the migration, production doesn't" is said once rather
than at the top of every conversation. It's marked **by you**, because the
model's memories are the ones worth checking. An edit keeps the memory's place in
the order: it's still as old as when it was first written, so changing an old
memory can't push a newer one out of the prompt.

```bash
taurus memory add "Staging has the 0042 migration; production doesn't."
taurus memory edit 7bd2 "Staging and production both have the 0042 migration."
```

The same 2 KB limit applies to yours.

![The Memory drawer: a memory you wrote, marked by you, above two the model
wrote, each with Edit and Forget](screenshots/memory.png)

Memories are capped at 2 KB. A longer one is refused, not truncated, because a
memory cut off mid-sentence still reads like a fact. The prompt carries the
newest twelve under a 4 KB ceiling, and the file keeps the newest 200. That's
the same bargain the standing brief makes, for the same reason: these bytes
are paid on every request of every turn.

A conversation is never handed its own memories. They're already in its
transcript. Repeating them under a heading that says they came from an earlier
conversation would mean the harness telling the model something untrue.

## Skills

A skill is a `SKILL.md` with YAML frontmatter plus optional bundled scripts, in
the format defined by the [Agent Skills specification](https://agentskills.io/specification).
Taurus reads the shared locations as well as its own, so a skill another
client installed works here without copying. Eight directories, lowest
precedence first:

```
~/.agents/skills            <workspace>/.agents/skills
~/.claude/skills            <workspace>/.claude/skills
~/.copilot/skills           <workspace>/.github/skills
~/.taurus/skills            <workspace>/.taurus/skills
```

GitHub Copilot reads the same specification, so its skills already work in
Taurus. The whole cost is that row. It's the one origin whose two directories
have different names. A repository's Copilot customizations live in the
folder GitHub already reads, not a dotdir of Copilot's own. So the drawer tags
a project skill `.github` and a personal one `.copilot`.

A project skill shadows a personal one of the same name. Within either tier, a
`.taurus` skill shadows a borrowed one, so you can override a skill you didn't
write without editing it. The drawer tags each row with where it came from,
and a shadowed skill is logged, not silently dropped.

Only one line per skill goes into the system prompt: its `when_to_use` if it
has one, or a condensed `description` if not, as with every skill written for
another client. The procedure itself loads on demand through the `load_skill`
tool. That's what makes a fifty-skill library affordable on a model with an 8k
context window.

A long skill loads a section at a time. Past about 12,000 characters, about
3,000 tokens, `load_skill` answers with the skill's opening and a list of its
headings with their sizes. The model then asks for the section it needs by
heading, or for `all`. The header, the scripts and the skill's directory come
with every section, so its relative paths still resolve. Headings inside fenced
code blocks don't count. A skill below that length loads whole, as before, and
running a skill as a slash command always sends all of it.

`when_to_use` is an optional Taurus field, read from the top level or from
under `metadata`. It's worth writing for skills you keep here. The specification's `description` does two jobs at once: what the
skill does, and when to use it. When the whole context is 8k, 200 characters
aimed at the decision beat 1024 aimed at a catalog listing.

Loading is lenient, because a skill you already have is more useful read than
refused. A name in the wrong case, a name that disagrees with its directory, a
value with an unquoted colon: each one is repaired or tolerated, and the skill
loads. The problem is reported on the skill's row in the drawer and by
`taurus skills check`. Only an empty description, or YAML that no quoting can
rescue, stops a skill loading.

Skills Taurus writes itself are held to the strict rules. A proposal that
would only load thanks to leniency is rejected, not written.

You can also run any skill directly as a slash command, like
`/speckit-specify add a dark mode toggle`, in the app and in `taurus run`. The
harness fills the skill's `$ARGUMENTS` placeholder with the rest of the line
and hands the model the procedure instead of the command. A skill with no
placeholder gets the text appended under a heading, so it isn't lost.
Sub-agents share the same `/` namespace. See
[Slash commands](#slash-commands).

Two frontmatter flags decide how a skill can be reached:

- `disable-model-invocation: true` keeps a skill out of the prompt catalog and
  out of `load_skill`'s reach. You still run it by name, as a slash command.
  Use it for procedures that should run when a person asks and not before.
- `user-invocable: false` does the reverse.

Both are optional, and both default to available.

A skill's `scripts/`, `references/`, and `assets/` are listed when the skill is
opened, and read only if the procedure calls for one. That's the third tier of
progressive disclosure. Scripts left in `scripts/` without being declared in
the frontmatter are picked up by extension, so a skill written for another
client is runnable, not just readable. For the same reason, read-only tools
may reach into the directories of loaded skills. Writes stay inside the
workspace.

The agent proposes new skills through `propose_skill`. Every proposal is
validated before it reaches a review card:

- kebab-case name
- non-empty trigger under 200 characters
- no near-duplicate of an existing skill
- no destructive script patterns
- every script under `scripts/`, with an extension that says what runs it.
  A bare `extract.py` is put in `scripts/` for you.
- every reference under `references/` and every asset under `assets/`
- everything the procedure uses is in the proposal

That last one is what keeps a skill working once it leaves the conversation
that wrote it. A procedure that names `scripts/extract.py` or
`references/FORMAT.md` has to include that file with its contents. One that
runs a script from somewhere else, like a helper the model wrote into your
workspace while it worked, is refused. The refusal tells the model to bundle
that script under `scripts/`. The one exception is a file your project tracks
in git, which a project skill may lean on.

**Edit…** on the card opens the proposal in the skill editor, to change the
name, the trigger line or the procedure before saving it. Whatever you change
is checked again on the way out, because a hand-edited name or trigger line
hasn't been. The scripts and files the model bundled come along unchanged.

What gets written is a skill any client can read, and that the
specification's `skills-ref validate` accepts. The frontmatter is only
`name`, `description` and `metadata`, with the trigger line under `metadata`.
The scripts are listed in the procedure under a **Scripts** heading, by the
paths they're saved at. Each script and file sits where the specification
puts it.

Nothing touches disk until you approve it. Approving reloads the catalog, so
the skill is usable in the session that wrote it.

**You can write one yourself.** **New skill** in the Skills drawer opens an
editor with four fields: the name, a one-sentence description, the trigger
line, and the procedure. Describe what you want and **Generate** drafts all
four with the conversation's model. Every field stays editable, and nothing
is saved until you press Save. Each rule the loader enforces shows in the form
before you save: kebab-case, the 200-character trigger line. A skill is saved
into this project's `.taurus/skills`, your `~/.taurus/skills`, or a plugin you
made. It goes through the same checks and the same writer as an approved
proposal, so it's a skill any client can read. A name already in use is
refused rather than overwritten.

![The skill editor: a description to draft from, then the name, description,
trigger line and procedure, and where to save it](screenshots/skill-editor.png)

The editor makes new skills. It doesn't change one already on disk. **Open**
on a skill's card puts its `SKILL.md` in the canvas instead, where you edit
the whole file. That's deliberate: a skill's frontmatter can carry keys this
form doesn't know, like `license`, `allowed-tools`, or whatever another client
added. A form that rebuilt the file from four fields would delete them on
every save. Scripts and reference files go beside `SKILL.md` once it exists.

What a card offers depends on where the skill lives:

| Where it lives | Open | Copy to mine | Delete |
|---|---|---|---|
| A `.taurus/skills` folder | yes | no | yes |
| Another tool's folder (`.claude`, `.agents`, Copilot's) | yes | yes | no |
| A plugin you made | yes | no | yes |
| A plugin you installed from somewhere | no | yes | no |

Taurus deletes only what it wrote. A skill in `.claude/skills` belongs to
Claude Code as much as to Taurus, so its card offers a copy into the
`.taurus/skills` of the same tier, which shadows the original without
touching it. An installed plugin's files are replaced on its next update, so
an edit there would be lost later. Its skill is copied under its own name
instead: `engineering:code-review` becomes `code-review`, which is yours.

The canvas opens files in the workspace, so the personal tier needed a way in.
It can also open the files the library drawers list from your home directory:
your skill and agent folders, Claude's and Copilot's personal ones, your
personal instructions files, and plugins you made. Nothing else outside the
workspace opens there, and the model's tools reach no further than before.

![The Skills drawer: a project skill with Open and Delete, a skill from
.claude with Open and Copy to mine, and an installed plugin's skill with only
Copy to mine](screenshots/skills.png)

**A new or edited skill is available on your next message.** The eight
directories are checked at the start of each turn and rescanned only when
something in them moved. Drop a skill into `.taurus/skills`, or have another
client install one into a shared directory, and your next message can use it
without a reload.

Coming back to the window rescans too. That's the case that matters most:
most skills arrive by writing one in an editor and switching back.
Opening the Skills drawer also rescans, so the drawer and the rail's count
never show the startup catalog.

The catalog is frozen *within* a turn, like the sub-agent roster and for the
same reason. A turn has to run against the library it started with, so it
can't see a skill saved while it's running. The check itself is a `stat` per
skill. It saves parsing every `SKILL.md` in the library, which is why it's
worth asking first.

Scripts declare a logical interpreter (`python3`, `node`, `bash`, …), resolved
per platform at load time. If it can't be found, the skill is marked degraded
and the model is told to follow the written steps instead. A Python-dependent
skill doesn't hard-fail on a Windows machine.

## Sub-agents

A turn can hand a self-contained job to a sub-agent. The sub-agent gets its
own conversation, its own context window, and a narrower set of tools. The
parent sees only the child's conclusion, so a search that reads thirty files
costs it one paragraph.

Three ship with the harness. The parent picks one by answering a question
about its own task before it delegates:

| Agent | Use it when | Scoped to |
| --- | --- | --- |
| `explorer` | The answer is in the code and only needs reading. | `read_file`, `list_dir`, `glob`, `grep`, `load_skill` |
| `worker` | You can dictate the edit exactly. | Whatever the main agent has |
| `coder` | Someone has to look at the code and decide. | The file tools, `grep`/`glob`, `run_command`, `load_skill` |

`coder` is the one that checks its own work. It's told to read around the
change before writing it, then build it or run the tests and report what it
ran. That's also why it's scoped to a named list instead of inheriting. An
agent that advertises "builds or tests it" but quietly also holds a web client
and your MCP servers is advertising something else. The model reaches any of
them through `spawn_subagent`.

`coder` and `worker` overlap at the edges, because real tasks do. What keeps
them apart is who decides. Hand `worker` a decision it wasn't given and it's
told to stop and say what's missing, not guess.

Two delegations in one round run side by side only if neither agent can
write. `explorer` can't, so two searches run together. `coder` and `worker`
can, so each runs on its own: two agents editing one working tree at once
would each write over files the other is halfway through. Your own agents are
judged by the tools they name. An agent with no `tools:` key inherits
everything the parent has, writers included, so it runs on its own too.

A delegate's tool calls meet the same `pre_tool_use` and `post_tool_use` hooks
as the parent's, so it can't route around a guard. It doesn't fire
`user_prompt_submit` or `stop`: a delegation is one call inside your turn,
not a turn of its own.

### How a delegate reports back

A delegate ends by calling `finish`, a tool only delegates have. It says one
of three things:

- `done`, with what it found or changed.
- `blocked`, with who has to act (`waiting_on`: the agent that called it, or
  you) and the one thing they have to do (`needs`). A blocked report missing
  either is refused, and the delegate is asked again. A stop that names
  nobody reaches nobody.
- `failed`, with why it can't be done.

The files a report lists aren't the delegate's account of them. They're the
files the harness saw it change: every named write that worked, and
everything a command's sweep caught. A file the parent already touched
earlier in the turn is still listed if the delegate changed it too.

Two things keep a small model on this path. Calling `finish` ends the
delegate's turn, so it doesn't spend a round trip on a closing paragraph
nobody reads. And a delegate that tries to stop in prose is asked, once, to
call it. On `qwen3.5:9b`, that ask took reports from 7 of 9 delegations to
14 of 15, and the one miss was Ollama failing to parse the model's own tool
call. The ask comes after the verify nudge, so a delegate that reports `done`
on work it never ran is asked to check it first, and reports again.

When there's no report because it ignored the ask, ran out of rounds, or you
pressed Stop, the harness builds one: `unreported` with its last message,
`failed` with why it stopped, or `cancelled`. The parent reads a status
either way, never prose passed off as a report.

The card shows the status where the tick would be: Done, Needs you, Blocked,
Failed, Stopped, or No report. A delegate blocked on you also puts what it
needs on the card itself, and the CLI prints that one as a warning. A
reopened conversation keeps the status, because it's the first line of the
result the transcript holds.

To measure it on your own machine, run
`cargo run -p taurus-host --example delegate -- <model> [runs]`. It counts
how often a model calls `finish`, and runs the background case below.

### Delegating in the background

A delegation normally holds the turn until the child reports. With
`background: true`, the call returns at once and the parent keeps working.
The report arrives on its own when the child finishes, and it's delivered
once:

- If the parent is mid-turn, the report rides along with its next round's
  tool results.
- If the parent tries to finish while a background delegate is still out,
  the turn waits for it and hands the report over first, so the answer is
  written from it. A turn never ends with a report it hasn't read.

There's nothing to poll and nothing to check. The parent is told it can't
read the report sooner and shouldn't ask.

An agent that only reads, like `explorer`, runs in the background as it is.
One that can write, like `coder`, gets its own copy of the workspace for it,
so it isn't editing your files while the parent does: see
[Delegates that write, side by side](#delegates-that-write-side-by-side). Where
it can't have a copy, the call is refused with the reason.

Background work belongs to the turn that started it. Stop reaches it. A
turn that ends any other way (an error, the iteration ceiling, a stall)
stops its background work and waits up to ten seconds for it to wind down,
so nothing outlives the turn it was started in.

The card stays live, with the child's latest calls under it, until the report
arrives. Then it shows the report's status like any other delegation. In a
reopened conversation, the delivered report is back on its card, not drawn
as a message you sent. The CLI prints a line when a background report lands.

On `ornith-1.5:9b`, a parent asked to start an explorer in the background
and read a file meanwhile did both and answered from the report in 3 of 3
turns. On `qwen3.5:9b` it was 2 of 3: the third died on Ollama failing to
parse the model's tool call, and it ended at once instead of waiting on the
delegate.

### How many run at once

One message runs two delegates at a time by default, background and
foreground together. A third doesn't get refused. Its card says it's waiting
for a slot, and it starts when one of the others finishes.

Two suits a local model, where every delegate streams from the same GPU and
a third mostly slows the other two down. A hosted model doesn't have that
limit, so raise it there. Set **Agents at once** in Settings, or
`max_concurrent_agents` in `settings.json`, anywhere from 1 to 8. Put it in a
project's `.taurus/settings.json` to raise it for that project only. The
next message you send uses the new number.

The limit applies to each message separately. Two conversations working at
the same time can each run their own delegates.

### Delegates that write, side by side

Two delegates that write can't share a folder: each would edit files the other
is halfway through. So a writer runs on its own in the workspace unless it asks
for `isolate`, and then it gets a copy of the workspace to itself, a git
worktree, and can run beside the others. `background` asks for the same thing.

The copy starts from your workspace as it is right now, not from a commit.
Uncommitted edits, new files and the parent's own changes from earlier in the
turn are all in it. Your staged work stays staged; the copy is made without
touching your index. Files git ignores aren't copied, apart from the ones a
`.worktreeinclude` at the top of the repository lists (it's the same file and
format Claude Code reads, so `.env` is usually the one to put in it). Nothing
is copied over a file that's there or through a link.

While it works, it's held to the copy:

- File tools resolve every path against the copy, and refuse anything outside it.
- Its commands run there. A command a standing grant lets through runs under the
  write deny-list (see [safety](safety.md#permissions)),
  which for a copy also covers your workspace, apart from the repository's git
  directory that the copy's commits go into. A command somebody approves runs
  without the list, as it always does.
- It only gets tools that work where they're told: the built-ins, and tools
  that only read. An MCP server that writes, or a skill's script, works
  wherever it was set up, so it's left out, and the card says which ones were.
  `search_code` is left out too, because it refreshes the index kept for your
  folder.

When it stops, what it changed is kept as a commit in your repository under
`refs/taurus/delegates/<run>`, and the copy is removed. Nothing in your
workspace has changed. The card says **Kept in its own copy**, lists the
files, and has two buttons:

- **Apply to workspace** checks every file against your workspace as it is now.
  A file you haven't touched since the delegate started takes its version. One
  you've both changed is merged if the changes don't overlap. If any file can't
  be applied, nothing is: the card lists which ones and why, and your files are
  exactly as they were. No conflict markers are ever written into them. A git
  hook or setting, or a Taurus setting, is never applied for you, because a
  delegate could otherwise use Apply to hand itself what it was refused.
  Applying is one change in the undo history, so rewinding the turn takes it
  back out.
- **Discard** lets the work go.

The model can apply too, with `apply_delegate`, which is asked about like any
other write. That's how one message can run three coders at once and then
bring the results together. In the CLI, `taurus delegates` lists what's
waiting, and `taurus delegates --apply <run>` applies one after showing what
it would do.

Some repositories don't get a copy, and their writers run alone in the
workspace instead, with a note on the card saying why:

- a folder that isn't in a git repository
- a repository with submodules, which git only partly supports in a worktree
- a repository whose `.gitattributes` names a filter, Git LFS included, because
  a copy made without running it would hold pointer files

Copies live in `~/.taurus-worktrees`, outside both your workspace and
`~/.taurus`. Each one is a commit before anything is removed, and it's
removed with plain `git worktree remove`, never forced. If Taurus quits while a
delegate is working, the next start saves what that delegate had changed and
removes the copy. Settings › General lists any work still waiting, so none of
it piles up out of sight.

`cargo run -p taurus-host --example parallel_writers -- <model> [runs]` runs
two writers at once on a live model, and then a turn that applies them. On
`qwen3.6:27b`, two coders each asked to change a different file overlapped by
85–90% of their running time, changed the right file in their own copies, and
left the workspace untouched. Asked to run both at once and then apply them,
the parent did both in 2 of 2 turns.

### One task on several models

Which model is good at *this* task is a question nobody answers well in
advance, and with a provider-agnostic harness it's one you can just try:

```
/best-of ollama/qwen3:8b ollama/gemma3:27b anthropic/claude-sonnet-5-5 -- add a --json flag to the export command
```

Two to six models, then `--`, then the task. A model is named
`provider/model`, using the provider's id from `providers.json`, or as a bare
model on the conversation's own provider. A name whose first part isn't a
configured provider is read as one model, so `meta-llama/Llama-3.3-70B` on an
OpenAI-compatible server still means that model.

It isn't a separate machine. It's the parts above, put together:

1. One `coder` per model, in the background, each with `model` set and each
   in its own copy of the workspace, all with the same task. They run as many
   at once as [How many run at once](#how-many-run-at-once) allows, and the
   rest queue.
2. When every report is in, `compare_delegates` reads what each one *kept*,
   as a diff per run, so the comparison is of the work and not of the reports.
   It's read-only, and it never runs the repository's own diff program
   (`diff.external`, a textconv filter), because showing a diff shouldn't run
   anything.
3. The answer is a table (model, files changed, whether it built and tested,
   what it got wrong) and a recommendation. Nothing is applied. Each run is a
   **Kept in its own copy** card, and **Apply to workspace** on the one you
   want is the choice.

![Three coders kept in their own copies of the workspace, each with Apply to
workspace, and the model's table comparing what each one changed](screenshots/best-of.png)

Each report says which model it ran on, so a card you come back to later
still says which was which.

The model can do this without the command too. `spawn_subagent` takes a
`model`, so "try that on the big model as well" is something it can act on.
The model named in a delegation comes before the agent's own route, which
comes before the conversation's model.

A skill or agent you've named `best-of` keeps the name. The command is
Taurus's own and comes last.

### Watching delegates work

The transcript keeps a delegation as one call and its report. To see what a
delegate is doing while it does it, open **Agent activity**. It's in ⌘K, and
in the top bar as "2 agents working" while any are. Each delegation card also
has **Watch it work**, which opens the panel on that delegate.

![Agent activity: three delegates under one question, two running side by
side, one opened to its calls and what it's saying](screenshots/activity.png)

The panel sits in the column Changes and the canvas use. It's a tree: each
question you asked is the root, with the delegates started while answering it
under it. Each delegate shows:

- how it stands: waiting for a slot, running, done, blocked, failed, or
  stopped
- its model, the round it's on out of its own limit, its clock, how many calls
  it has made, and what it cost
- the call it's in the middle of

The delegates of one question share a timeline, so two that ran side by side
have bars that overlap. A faint stretch before a bar is time spent waiting for
one of the two slots.

Open a delegate and you get every call it made, with how each came out and how
long it took, what it's writing as it streams, and its reasoning, folded. Its
report goes at the top once it has one. **Read its whole transcript** opens the
transcript drawer, which follows a delegate that's still running.

The card itself shows the delegate's round, its clock, and its last four calls
with a mark for each.

A window that opens a conversation mid-turn still gets the whole turn's
delegates, including a background one started rounds ago. A conversation you
reopen later is read back from each delegate's transcript, without the timing
of each call (see [Known gaps](known-gaps.md)). The CLI prints each
call a delegate makes under its card, as it did before, and notes a delegate
waiting for a slot.

You can add your own. An agent is a markdown file in `~/.taurus/agents` or
`<workspace>/.taurus/agents`. The file name is the agent's name, and the body
below the frontmatter is its system prompt:

```markdown
---
name: reviewer
description: Reviews a diff for correctness bugs. Use after a change is written.
tools: [read_file, grep, glob]
max_iterations: 20
model: qwen3:32b        # optional; defaults to the session's model
provider: ollama        # optional; defaults to the session's provider
---

You are a review sub-agent. Read the diff you were given and report only
defects you can point at a specific line for. You cannot ask questions.
Be brief; the agent that called you sees only your reply.
```

Agents are read from six directories, the same shape the skill library
uses. The borrowed locations come first, Taurus's own last:

```
~/.claude/agents/<name>.md           <workspace>/.claude/agents/<name>.md
~/.copilot/agents/<name>.agent.md    <workspace>/.github/agents/<name>.agent.md
~/.taurus/agents/<name>.md           <workspace>/.taurus/agents/<name>.md
```

The first two rows are Claude's and GitHub Copilot's, read for the same reason
as `.claude/skills`. Their agents have the same shape as a Taurus agent:
frontmatter, plus a markdown body that's the system prompt. So reading them
costs directories, not a second parser.

Copilot's doubled extension is understood: `reviewer.agent.md` is the agent
`reviewer`, not one called `reviewer.agent`. Frontmatter keys Taurus doesn't
have are ignored, not honored. A `tools:` list in their spelling is read as
Taurus's tools: `Read, Glob, Grep` is `read_file`, `glob` and `grep`, and
Copilot's `view` is `read_file` and `list_dir`. A name with no Taurus
equivalent (`Task`, `TodoWrite`) is reported on the agent's row, and the agent
runs with the rest.

A project agent shadows a personal one of the same name, and either shadows a
built-in. So an `explorer.md` of your own replaces the shipped explorer
instead of sitting beside it. Within a tier, yours wins over a borrowed one.
That's how you override an agent you didn't write without editing it. The
drawer says so on the row when that happens.

**A borrowed file is read and never written.** If you retune `max_iterations`
on a Copilot agent, Taurus saves its own copy beside it that shadows the
original, exactly as editing a built-in does. The field tells you this before
you touch it.

That isn't tidiness. The file is usually committed, Copilot still reads it,
and its frontmatter carries keys Taurus has never heard of. Taurus rewrites a
file from the fields it knows, so editing one in place would silently delete
every `handoffs:` and `hooks:` in it.

The copy lands in the same tier as the file it overrides. A user-tier copy of
a project-tier agent would sit underneath the thing it was meant to replace.

**A new or edited agent is available on your next message.** The directories
are checked at the start of each turn and rescanned only when something in
them moved. So you can write `reviewer.md` in an editor and delegate to it in
your next message, without a reload or a trip to the drawer.

The roster is still frozen *within* a turn, so a turn can't see a file saved
while it's running. That's deliberate. A turn has to delegate against the set
of agents it started with, and a file watcher couldn't promise that. The
drawer's **Rescan** is still there for when you want it now, not on the next
message.

The `/` command menu is the one surface that can't rescan on its own. It's
redrawn on every keystroke, and taking config locks there is how a reload
ends up deadlocking against your typing. It lists what the last scan found,
but it re-reads that list whenever the number of skills or agents changes. So
any rescan refreshes it: coming back to the window, finishing a message, or
opening either drawer. Typing the full name works straight away regardless,
because that path resolves against a fresh roster.

`max_iterations:` is how many model/tool round trips this agent gets before
it's stopped, between 1 and 200. You can change it on the agent's card in the
Agents drawer as well as in the file. The card edit rewrites the file in
place, so `model:` and anything else you set by hand survives.

A built-in has no file to write, so editing its limit saves a copy you own
into `~/.taurus/agents` that shadows the built-in. The card says so before you
change it. The conversation that delegates has its own ceiling, a separate
number in Settings › Behavior. See
[the iteration ceiling](working-with-it.md#when-a-turn-stops).

`tools:` is **enforced**. It's exactly the set the child is offered. A skill's
`allowed_tools`, by contrast, is advisory. Leave the key out to inherit
everything the main agent has.

It narrows what the agent is *offered*, never what it's *permitted*. Every
call the child makes still meets the same permission gate as the parent's. If
every tool an agent names turns out to be unavailable here, the agent is
refused instead of run unscoped, because an empty list would otherwise mean
"everything".

`model:` runs one agent somewhere else: a bigger model for review, a smaller
one for search. If it names a provider that isn't configured on this machine,
or one with no key, the agent is degraded instead of failing to load. It runs
on its [route](configuration.md#sending-jobs-to-other-models) if you've set
one, or the session's model if not, and both the drawer and `taurus agents
check` say so. That way a repo can ship an agent naming a cloud model without
breaking for a contributor who only runs Ollama.

An agent whose file names no model runs on its route too. Settings › Routing
sets one for every sub-agent, or for one by name, without touching the file.

A sub-agent can't delegate further. Its registry has no `spawn_subagent` in
it, so the depth cap is structural, not a counter the model could talk its way
past.

Every delegate keeps its own transcript, written as it runs, in a directory
named for the conversation that spawned it:

```text
~/.taurus/sessions/<workspace>/<id>.jsonl                    the conversation
~/.taurus/sessions/<workspace>/<id>/subagents/agent-*.jsonl  what it delegated
```

The parent's transcript still records a delegation as what it is: one call,
one paragraph back. The reading, the dead ends and the reasoning behind that
paragraph stay somewhere you can find them. A delegate isn't a conversation
somebody had, so it never appears in the session list. Deleting a
conversation deletes its delegates with it.

In the app, the delegation's row opens it in a drawer beside the
conversation. That works while the call is running, which is when a stuck
delegation is worth checking, and afterwards, when the paragraph it returned
is thinner than you expected. It opens read-only. A delegate's conversation
happened inside somebody else's turn, so there's nothing there to continue.

```bash
taurus agents list          # the roster, what each is scoped to, what it costs
taurus agents check         # non-zero if an agent will not load or cannot run as written
taurus sessions --agents ID # what one conversation delegated, and where it was written
```

**New agent** in the Agents drawer opens an editor: the name, the
description, the tools it may use, its iteration limit, and its system prompt.
**Generate** drafts them from a sentence, and every field stays editable. It
saves into this project's `.taurus/agents`, your `~/.taurus/agents`, or a
plugin you made, and refuses a name already there.

**Edit** on an agent's card opens its file in the canvas, where `model:`,
`provider:` and anything else you set by hand stay as they are. When the
agent can't be changed where it is, Edit writes a copy of your own first and
opens that. That happens for a built-in, which has no file, for an agent in
another tool's folder, and for an installed plugin's agent. The copy goes into
the `.taurus/agents` of the same tier, so it shadows the original. The card's
hint says which will happen before you click. **Delete** is offered only for a
file Taurus owns. Deleting a copy that shadowed a built-in brings the built-in
back.

![The Agents drawer: a built-in whose Edit writes a copy, a project agent
with Edit and Delete, and an installed plugin's agent](screenshots/agents.png)

You can also write agents in a text editor, as you can skills. The drawer
rescans on open, so editing a file and reopening shows what's actually on
disk.

The agent can also write one for you. `propose_agent` is the twin of
`propose_skill`, gated by its own setting. A skill is a procedure the model
follows, and an agent is a worker it hands a task to. Wanting one is no reason
to want the other.

A proposal is validated before it reaches a review card:

- kebab-case name
- a description under 200 characters
- a system prompt long enough to be worth a file
- no near-duplicate of an agent already on the roster
- no tool this session doesn't have

Nothing touches disk until you approve it. **Edit…** on the card opens the
proposal in the agent editor, so it's validated again on the way out, because
a hand-edited name or tool list hasn't been checked.

The risk stays bounded because a proposed agent can't reach past the session
that wrote it:

- `tools:` only ever narrows.
- A name outside the session's registry is refused, not saved and degraded.
- Every call the child makes still meets the parent's permission gate.
- The child has no `spawn_subagent`, so it can't propose or spawn more agents.

`model:` and `provider:` aren't proposable at all. Which model a delegate runs
on is a cost decision on a provider you pay for, and it's the one field with
no bearing on what the agent can do. An approved agent runs on its route, or
the session's model if it has none. To pin it to one model, edit the file,
where the decision is yours and visible.

Approving rescans the roster instead of reloading everything, so saving an
agent doesn't restart every MCP server. Saving a server works the same way. It
reconnects the servers and rescans the roster only when the set of tools
those servers offer actually changed, which is the one way a server can
affect an agent.

A new agent isn't usable in the turn that proposed it, because a turn's roster
is frozen when it starts. The tool result tells the model, so it doesn't spend
a round trip finding out.

## Slash commands

One `/` namespace covers both libraries, in the app and in `taurus run` alike:

```
/speckit-specify add a dark mode toggle    # runs that skill's procedure
/reviewer check the auth module            # hands the job to that sub-agent
/ops:deploy staging                        # a plugin's skill, named under it
/github:review-pr 123                      # an MCP server's prompt
```

The composer completes as you type `/` and tags each row **skill**,
**agent** or **prompt**, because they do different things with the rest of the
line:

- A skill's procedure replaces your message.
- An agent's name becomes an instruction to delegate. The turn calls
  `spawn_subagent` with the line as the task, and what comes back is the
  child's conclusion, not the thirty files it read.

Delegation stays a tool call, not a separate code path. So a command runs
exactly the agent the model would have run on its own, with the same tool
scoping, the same permission gate, and the same depth cap.

`/explorer` with nothing after it points the agent at what the conversation
has already established. That's what "now do that part with the explorer"
means. Both built-ins are reachable this way on a machine with no agents
directory.

A connected MCP server's prompts are commands too, named
`/server:prompt` in lowercase with hyphens, so a server's `review_pr` is
`/github:review-pr`. Running one asks the server for the prompt and sends what
it returns as your message. Arguments go after the name. Either give them as
`name=value` pairs (quote a value with spaces), or as plain words, which fill
the arguments in the order the server lists them, with the last one taking the
rest of the line. A prompt missing a required argument tells you its usage
instead of being sent. Only the text of what a prompt returns is sent. An image
or embedded resource in it is named in place, not attached. Prompts come after
everything else in the namespace, so a skill, agent or plugin command with the
same name runs instead.

One command is Taurus's own: `/best-of`, tagged **builtin**, which runs a task
on several models at once. See
[One task on several models](#one-task-on-several-models). It comes after
both libraries, so a skill or agent with its name runs instead.

If a skill and an agent share a name, the command runs the skill. That isn't a
judgment about which is more useful. A command that quietly starts doing
something else is worse than a name that's awkward to reach. Rename one of
the two if you want both. A model-only skill (`user-invocable: false`) doesn't
reserve its name, so an agent behind one is still reachable.

If nothing matches a name, you get told instead of it being sent, along with
the near misses from both rosters. Turning `spawn_subagent` off in
`disabled_tools` takes agents out of the menu. Typing one anyway tells you
that, not "no such command".

Ordinary text that starts with a slash is never treated as a command, so
`/usr/bin/env is portable` is sent as written. A command has to name a skill
or an agent, start with a letter, and be followed by a space or nothing.

## The canvas

Ask to see a file and it opens in an editor beside the conversation:

> open the readme

> show me where the retry logic is in `crates/taurus-host/src/host.rs`

The second one opens on the passage, not at the top. The model passes the
lines it means, and the editor scrolls there and selects them. It's the
difference between being handed a file and being pointed at something in it.

The transcript keeps a card for every file that was opened. Click one to open
it again. The card holds a path and nothing else, so a conversation from last
month opens today's version of the file. That's the version worth looking at,
because you usually go back to check whether what was said is still true.

### It is a split, not a screen

The conversation stays where it is. That's the whole point: you put a file on
screen to talk about it while it's there. Drag the edge to give either side
more room. Close it with the ✕ and the conversation takes the width back.

When the file needs more room than the conversation does:

- **Widen it:** press the arrows in the file's header, or double-click the edge
  (Enter does the same once the edge has focus). The editor takes everything
  except the 320px the conversation always keeps. Press again to go back to the
  width you had.
- **Put the sidebar away:** ⌘B on a Mac (Ctrl+B elsewhere), or the panel
  button at the left of the top bar. It stays hidden until you bring it back,
  across restarts too. Every conversation and panel is still a ⌘K away.

![The sidebar put away and the editor widened, with the conversation kept
beside it](screenshots/canvas-wide.png)

Markdown opens on its rendered preview, with a **Source** switch for the
asterisks. Source files open as source, colored by the same tokenizer the
transcript uses.

### Several files at once

Open a second file and it gets a tab beside the first. Each tab keeps its own
typing, scroll position and undo. A file behind another tab still saves itself
and still reloads when a turn writes it (anything else that writes it shows up
when you bring the tab forward), and its tab says if something's wrong,
with `•` while a save is pending and `!` for a conflict or a file that's gone.

- **Close one:** press its ✕, middle-click it, press Delete on the tab, or press
  Escape in the file. Closing the last one gives the conversation its width back.
- **Move between them:** click, or use the arrow keys once a tab has focus.
- **When the model opens a file:** it comes to the front, unless you're typing in
  the canvas. Then its tab appears beside yours and you stay where you are.

Only the file on screen goes with your message. "This" means what you're looking
at, not a tab behind it.

The row holds 12 files. Past that, the least recently used one closes, as long as
everything in it is saved. Each workspace has its own set of tabs, and they come
back when you return to it, in the same window or after a restart, with the same
one in front. They're kept on this machine, not in the project. A file that was
deleted while Taurus was closed just doesn't come back, instead of opening as a
tab that says it's gone.

### Finding in a file

Press ⌘F (Ctrl+F on Windows and Linux) with the file focused. Every match is
highlighted and the box shows `3 of 12`. Enter goes to the next one, Shift-Enter
to the previous one, and so do F3 and Shift-F3 (⌘G and ⇧⌘G work on a Mac too).
Escape closes the box and selects the match you stopped on.

Case only matters once your search has a capital in it, so `retry` finds `Retry`
but `Retry` doesn't find `retry`. If a word is selected when you press ⌘F, that's
what gets searched for. Searching a Markdown preview switches it to source.

Three toggles sit beside the box. **Aa** makes case always matter. **W** finds
whole words only. **.\*** reads your search as a regular expression. From the
keyboard they're ⌥⌘C, ⌥⌘W and ⌥⌘R (Alt+C, Alt+W and Alt+R on Windows and Linux).
A regular expression ignores case unless **Aa** is on, and the box says so when
your pattern doesn't parse.

To replace, press ⌥⌘F (Ctrl+H on Windows and Linux), or the ▸ at the start of
the box. Type the replacement in the second box. Enter replaces the current
match and moves to the next one. ⌘Enter (Ctrl+Enter) or **All** replaces every
match, and the box says how many. ⌘Z takes back one replace, and it takes back a
whole **All** in one step. With **.\*** on, `$1` in the replacement is the
first group, `$<name>` a named one, `$&` the whole match and `$$` a dollar sign.

To go to a line, press Control+G, or type a colon and a number in the box, like
`:120`, then Enter.

Your matches aren't sent to the model while the box is open. Only the match you
stop on is selected, and a selection goes with your next message.

### Going to a file

Press ⌘P (Ctrl+P on Windows and Linux), or choose **File › Go to File…** on
macOS or **Go to file** in the command palette, and type part of a name. Letters only have to appear in order, so `cnvslt` finds
`CanvasSlot.tsx`. A match in the filename beats one in a folder, and typing a `/`
lets you match across folders, like `src/comp/can`. With nothing typed, the files
you already have open come first.

Enter opens the file in a tab. If Changes or Agent activity has the column, it
gives way. The list follows the same rules as the `grep` and `glob` tools: hidden
files are in, `.git` and anything in `.gitignore` are out.

### Following a link

A link to a file opens it in a tab, wherever the link is: in an answer, in a
README previewed in the canvas, in Changes or an agent's report. Hover one to
see where it goes.

- **Relative links** are read from the folder of the file they're in, so
  `./configuration.md` in `docs/README.md` opens `docs/configuration.md`. In an
  answer, they're read from the workspace root.
- **Lines** come from `#L42` or `#L42-L51`, the form editors and code hosts
  write, or from `:42` on the end of the path, the form compilers print. The
  file opens with those lines selected.
- **Headings:** a link that's only `#some-heading` scrolls to that heading on the
  same page.
- **Everything with a scheme** (`https:`, `mailto:`) opens in your browser, as
  before.

The model is told about the first form, so an answer that points at code can
link straight to it: `[retry.rs](src/retry.rs#L40-L52)`.

### Asking about a passage

Select some text and **Ask about this** appears. It puts the start of a
sentence in the message box, `About lines 40–58 of host.rs: `, and leaves the
rest to you. Nothing is sent until you send it.

The selection goes with that message. The model is told which file was open,
which lines were highlighted, and what they said. On screen, "tighten this"
and "does this handle the empty case?" are complete questions. The selection
keeps them complete for the model, where a bare transcript wouldn't. Without a
selection, the model is told the file is open and to read it before answering
anything about its contents.

The chip above the message box shows this. It names the file and the lines
while you type, because context you can't see is behavior you can't explain.

### Typing in it

In code, Tab indents and Shift-Tab outdents, using whichever indent the file
already uses. With lines selected, both work on all of them. Enter keeps the
current indent, and goes one level deeper after an opening bracket. To leave the
editor from the keyboard, press Escape and then Tab.

The editor takes edits and saves them itself about a second after you stop
typing. There's no ⌘S and nothing to remember. That's not a convenience. The
whole argument for the canvas is that you and Taurus are looking at the same
file, and an unsaved buffer breaks that silently. You'd ask about the
paragraph on screen and get an answer about the one on disk.

The header says **Unsaved** while a save is pending and **Saving…** while it
runs. Silence means it's written. **Not saved** means the write failed. Its
tip says why, and your next keystroke tries again. **Gone from disk** means
a turn deleted or moved the file while it was open. The editor keeps showing
what the file last held.

### When you both write at once

Taurus edits files too, and neither of you waits for the other.

- If Taurus writes the file you have open and you haven't typed anything, the
  editor takes the new version and tints what changed for a second. You watch
  it edit your document.
- If you *have* typed something, nothing is taken. A bar appears saying the
  file changed while you were typing, with **Keep mine** and **Take theirs**.
  Your version stays in the editor either way.

The same goes for anything else that writes the file: a build, a formatter, a
sync client, another editor. Taurus watches the files you have open, so a
change shows up a moment after it lands, with the window in front or not. It
also looks again whenever you come back to the window, bring a tab forward, or
a command in the terminal dock finishes. A tab behind another catches up when
you bring it forward.

A save never overwrites something it hasn't seen. The editor holds the
fingerprint of the file as it read it, and a save that doesn't match is
refused. So the race is closed at the write, not papered over in the UI. While
a conflict is open, Taurus is told the file on disk isn't what's on screen, so
it can't answer confidently from the wrong version.

CRLF files stay CRLF. A browser reports its editor's contents with LF endings
whatever went in. Without this, a three-line edit would land as a diff
touching every line in the file.

### Previewing a page

A dev server's page opens as a canvas tab, beside the files. It's the page
itself, live: you can click, type and scroll in it, and it resizes with the
column like any other tab.

There are three ways to open one:

- **Preview** on a background command's tab in the terminal dock, once the
  command has printed the address it's serving.
- **Preview a local server** in ⌘K, which opens the newest address a running
  command is serving, or `http://localhost:5173/` if none is.
- **`open_preview`**, a tool the model has in the app. It opens only an
  address a background command in this workspace is serving, so a model can't
  point the tab at some other service on your machine.

The tab has an address bar for other pages on the same machine, a reload
button, and **Fill**, **Phone** (390px) and **Tablet** (820px) widths. The
footer counts what the page logged as errors and warnings; click it for the
list. The camera button takes a picture of the tab.

The model can look at the page too, with **`look_at_preview`**. It brings the
preview to the front first, so what the model sees is what you see, then hands
it a picture of the tab, or, with `mode: outline`, the page as text: headings,
links and where they go, form fields and their labels, buttons. Either way it
gets what the page logged since its last look. A model that can't read images
can still use the outline. A look can ask for a width, and the tab switches
to it.

`check_command` tells the model when a server is up. Its reply ends with
`[taurus] serving http://localhost:5173/` once the command has printed that
address, and a check that's waiting for the command returns then, instead of
waiting out a server that was never going to exit.

Both tools are desktop-only. The CLI has no canvas to put a page in. What the
page can and can't reach is in
[A previewed page](safety.md#a-previewed-page).

### What it does not do yet

It opens text (source, Markdown, config) up to 4 MB. There's no folding, and
one cursor. A file changed outside a turn, like a `git checkout` in the dock, is
noticed when you save, not when it happens. See `docs/known-gaps.md`.

## Notes

Markdown files you write yourself, and sketches beside them, in two notebooks
with a pane of their own.

```
.taurus/notes/           project notes, committed with the repository
~/.taurus/notes/         global notes, yours across every project
```

A note is a file and nothing else: no frontmatter, no index, no format only
this app reads. The name in the list is the filename, so the two can't drift.
A note you add by hand in an editor shows up in the pane with no import step.

Nothing merges between the notebooks. Two notes with the same name in the two
scopes are two notes. Config merges, with the workspace layer winning, but
there's no sensible way to merge prose.

**Write** is the source and **Read** is what it renders as. That includes a
```` ```mermaid ```` fence, which the app's own diagram engines draw instead
of the Mermaid library. Editing saves itself a moment after you stop typing
and never overwrites a version it hasn't seen. If a turn writes the same note
while you're typing in it, both versions stay on screen and neither is
chosen. That's the canvas's rule, with the canvas's implementation.

Find works in a note exactly as it does in [a canvas file](#finding-in-a-file):
⌘F, the same box and toggles, ⌥⌘F to replace, and Control+G for a line.
Pressing it in **Read** switches you to **Write**, since the box searches the
source.

The search box over the list finds a note by its name, its text, or its
diagrams: a `mermaid` block's source and the words on an embedded sketch. A
sketch is found by the words on it. Names narrow the list on every key, and
the files are read once typing pauses, with the line each was found on shown
under its name.

A **sketch** is an Excalidraw drawing: a `.excalidraw` file in the same
notebook, under the same rules, opened full-pane in the editor. A note draws
one in Read with a Markdown image line, `![caption](<Name.excalidraw>)`. That's
also what **Copy embed** gives you.

The model reaches a note with `read_note`, by notebook and name, not by path.
A global note is outside the workspace, and `read_file` won't go above the
root. Nothing else is reachable through `read_note`. The model has two more
tools:

- `write_note` writes a note. It's a write like any other: asked first, with
  the diff, and rewindable for a project note.
- `open_note` shows you a note as a card you open yourself.

The model can't see a sketch. What reaches it is the text written on the
sketches a note embeds.

These are separate from [Memory](#memory) above, and the difference is worth
keeping straight:

- Memory is written by the model, capped at a couple of sentences, and read
  into every later conversation's prompt.
- A note is written by you, is as long as you like, and costs nothing until
  you ask about it.

## Terminal

<kbd>Ctrl</kbd>+<kbd>`</kbd> opens a shell at the bottom of the window, in the
folder the window is pointed at. It's your own shell (`$SHELL` on macOS and
Linux), started the way any other terminal starts one. So it reads the rc file
you already have. Your aliases, prompt and completions are all there, because
none of it is reimplemented here.

On Windows it opens PowerShell, the way Windows Terminal does:

- PowerShell 7 if you have it
- otherwise the Windows PowerShell that ships in the box
- `cmd.exe` only where neither is on the PATH

The banner is suppressed. That's the one difference from Windows Terminal,
which has a full screen to spend on three lines of copyright. This dock
doesn't.

There's a real pseudo-terminal underneath and a real emulator on top.
Together they make it a terminal and not a log with colors in it. `vim`
opens. `htop` redraws. `less` pages. A progress bar overwrites its own line
instead of printing a hundred of them. Resizing the pane tells the shell its
new geometry, so a full-screen program reflows with it instead of drawing at
the size it started at.

**Settings › Terminal** picks a different shell, by name or full path, for the
next one you open. It's read from your own settings only. A project can't name
the program that runs when you open a terminal. The same tab sets the font and
its size, which apply to the shell that's open. A font you name goes in front
of the app's own, so the icons a prompt draws still come from the app's font
when yours doesn't have them.

### The commands the model started

![The terminal dock with three tabs — the shell, a `cargo test --workspace`
that exited 101, and a `pnpm dev --host` still running — showing the failing
test's output](screenshots/background.png)

A background command gets a tab beside the shell. `run_command` with
`background: true` hands the model a number and keeps printing into a buffer
between turns. By the time anything arrives, the card for the call that
started it is closed. Without the tab, the model could read a build you
couldn't see.

The tab strip only appears when there's a background command to show. The
rail's **Terminal** row shows a count while any are running, so you find out
about a build started behind a closed dock.

Each tab shows:

- the command
- how it's doing, in the same words `check_command` gives the model
- a **Stop** button while it's still going

A finished one is marked as well as colored: `✓` clean, `!` a non-zero exit,
`–` stopped. So the strip reads on a projector, and for someone who can't tell
the two colors apart.

These tabs are read-only by design, not a half-built feature. A background
command runs with pipes and no pseudo-terminal, so there's nothing to type
into and nothing addressing a screen by coordinate. What it printed is text,
wrapped instead of scrolled sideways. Escape sequences from a command that
colors anyway are stripped on the way in. The pane follows the output down
until you scroll up, and picks the tail back up when you scroll to the bottom.

The pane and the model read the same buffer but keep separate places in it.
Opening a tab doesn't take lines out of the model's next `check_command`, and
a check doesn't blank the tab. See
[Commands that keep running](safety.md#commands-that-keep-running). Anything
the buffer has dropped is gone from both. The pane marks where with a
bracketed line at the actual gap, not a note off to one side.

The dock is desktop-only on purpose. `taurus` on the command line is already
in a terminal, and a second one inside it would be a worse version of the one
it's running in.

Closing the dock ends the shell, the same as closing a terminal window
anywhere else. So does closing the app. That's worth stating, because a shell
started under a pty isn't in the app's process tree in any way the operating
system would clean up on its own.

### The commands you ran

![The terminal dock after a failed test run: a red mark in the margin beside
the `cargo test` line, a tick on the scrollbar, and the command in a strip
under the tabs with its exit code, its time and an Ask about this
button](screenshots/terminal-blocks.png)

A terminal's output is one stream. The prompt, what you typed, what the
command printed and the next prompt all arrive as the same bytes, and nothing
in them says where one command stops and the next begins. So Taurus starts
your shell with a few hooks that say so. They print invisible marks around
each command, the `OSC 133` convention iTerm2, kitty, WezTerm and VS Code all
use. Taurus reads them and keeps each command as a block: what you typed,
how it exited, how long it took, the folder it ran in, and what it printed.

What that gets you:

- **A mark beside each command**, in the margin next to the line you typed
  it on. Green passed, red failed, blue is still running. A failure also
  leaves a tick on the scrollbar, so a red build an hour of scrollback ago
  can still be found by eye.
- **The last command in a strip under the tabs**, with its exit code and
  time. Click a mark
  to put that command there instead. <kbd>⌘</kbd>+<kbd>↑</kbd> and
  <kbd>⌘</kbd>+<kbd>↓</kbd> step between commands (<kbd>Ctrl</kbd>+
  <kbd>Shift</kbd>+<kbd>↑</kbd>/<kbd>↓</kbd> on Windows and Linux).
- **Ask about this**, beside the command in that strip. It puts a draft in the
  composer: the command and the end of its output, quoted, with "What went
  wrong?" after a failure. It's a draft, not a send, so you can say what you
  actually want to know. The message carries its own evidence, so it still
  makes sense in the transcript a week later.
- **`read_terminal`**, a tool the model always has in the app. With the dock
  closed it says so, and it stays in the tool list either way, so opening the
  dock doesn't cost a hosted backend's prompt cache. "Why did that fail?"
  typed under a red build is a complete question now. The model
  lists your recent commands with the end of each one's output, and reads any
  one of them whole. See
  [What you run in the dock, the model can read](safety.md#permissions).

The hooks run after your own startup files, and they don't edit any of them.
For zsh, Taurus points `ZDOTDIR` at a folder whose `.zshenv`, `.zprofile`,
`.zshrc` and `.zlogin` each run yours and then hand back, and `ZDOTDIR` is put
back how it was found once startup is done. For bash, Taurus's file is passed
as `--init-file` and reads the files bash would have read. Either way it's
still a login shell, as it was before, so the `PATH` your profile sets is
still set. The hooks only print. Your prompt, your aliases and your own
`precmd` and `PROMPT_COMMAND` all still run.

A command typed with a leading space in bash, with `HISTCONTROL=ignorespace`
set, is still a block, but without its command line. A leading space is how
people say "don't keep this", so Taurus doesn't.

A full-screen program (`vim`, `less`, `htop`) is a block with an exit status
and no output. What it drew was a screen, and as text it's fragments that
would read like output and mean nothing. Very long output keeps its end, the
last 256 KB, and says how much went. The dock remembers your last 100
commands.

zsh and bash are integrated. fish, PowerShell and `cmd.exe` start exactly as
before, with no marks, so the dock works but has no blocks.
**Mark each command** in Settings › Terminal turns the hooks
off for the next shell you open. Two things still aren't wired: what you run
isn't checkpointed the way the agent's own commands are, and the agent's own
`run_command` calls don't appear in the pane. Both are written down in
[Known gaps](known-gaps.md).
