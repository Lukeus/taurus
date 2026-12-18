# Known gaps

<sub>[← Taurus AI Shell](../README.md)</sub>

What Taurus doesn't do, written down so you can read it before you run into
it. Each entry says what's missing and what covering it would cost.

The list grows, but that isn't debt piling up. An entry gets added when a
feature ships and someone writes down where it stops, so a longer list mostly
means more features, honestly described. What keeps it from becoming a
catch-all is the label each entry starts with, which says what would take it
off the list.

## How this list works

| Label | What it means | How it leaves the list |
|---|---|---|
| `limit` | A trade made on purpose. The entry says what it costs and why it's worth paying. | It doesn't, unless the decision changes. Then it becomes `backlog`. |
| `backlog` | Something specific isn't built, and the entry names it. | The pull request that builds it deletes the entry, or rewrites what's left. |
| `unverified` | It's built, but hasn't run where it matters: a platform, a real file, a person listening. The entry names the missing run. | Somebody does that run. If it held, the entry goes. If it didn't, it becomes `backlog`. |
| `measured` | A default chosen by a measurement. The entry gives the numbers and the command that produced them. | Re-running the command on a bigger sample, and changing the default or not on the result. |

To see the backlog alone:

```sh
grep -n '^- `backlog`' docs/known-gaps.md
```

### Adding an entry

- Add it in the pull request that ships the feature, under that feature's
  section.
- Give it exactly one label. An entry that needs two is two entries.
- The bold title states the gap as a fact, in one sentence. Other pages and
  code comments point here by title, so search for one before rewording it.
- A `backlog` entry names the missing piece concretely enough that someone
  could open a pull request for it: "WebView2's `CapturePreview`, behind
  `taurus-webshot`", not "this could be better".
- An `unverified` entry names the machine, the input or the person the run
  needs. A `measured` entry names its command and the date it ran.
- A cause several features share is written once, in one entry, and the
  others name that entry instead of restating it.
- Point at another entry by its title, never by "above" or "below". Sections
  get reordered.
- Something that works and is only being explained belongs on its feature's
  page, not here. If nothing is missing, it isn't a gap.

### Closing an entry

- Closing a `backlog` or `unverified` entry is part of the pull request that
  does the work. One that builds the thing and leaves its entry isn't
  finished.
- Delete the entry rather than marking it done. Git keeps the history. If part
  of the gap survives, rewrite the entry to what's left, with the label that
  fits what's left.
- Search `docs/`, `src/` and `crates/` for the title first, and fix what cites
  it.

### Keeping the backlog honest

At each release, read the `backlog` entries. One nobody means to build becomes
a `limit`, with the reason. That keeps the backlog to things somebody would
accept a pull request for, and the `limit`s to decisions somebody made.

`pnpm test` fails on an entry without a label
([scripts/known-gaps.test.mjs](../scripts/known-gaps.test.mjs)).

## Configuration and trust

- `backlog` **There's one profile, and nothing switches between them.** Profiles are
  laid out to be several, each in its own folder under `~/.taurus/profiles`,
  but only `default` exists and Settings has no switcher. A profile holds your
  name and your [saved credentials](configuration.md#saved-credentials), and
  each profile's credentials get keychain entries of their own. Provider keys
  and MCP sign-ins aren't part of a profile yet. They belong to the machine,
  and switching would leave them where they are. See
  [Your profile](configuration.md#your-profile).
- `limit` **Trust is per folder, and it's answered once.** A workspace you've vouched
  for stays vouched for. So a `git pull` that adds a server to
  `.taurus/mcp.json` is read on the next turn without asking again.

  The fix would be fingerprinting the config and asking again whenever it
  changes. That sounds strictly better and isn't. The file changes on
  ordinary branch switches, and a prompt that shows up on most
  `git checkout`s gets clicked through, including the one time it matters. So
  the decision on offer is "this project may configure Taurus", the same unit
  an editor's workspace trust uses. Read honestly, it's trust in the
  project's maintainers, not in a particular revision. `taurus trust --revoke`
  and the Settings row withdraw it. See
  [Trusting a workspace](safety.md#trusting-a-workspace).
- `limit` **Trusting a workspace is about its config, not about its code.** The gate
  decides whether a folder's `.taurus` may configure the harness. It says
  nothing about what running the project's build script does, and it can't.
  Once you ask an agent to work in a repository, the repository's own code is
  what you asked it to run. Commands still go through the permission prompt,
  which is where that decision is really made. An untrusted workspace isn't a
  sandbox, and nothing here calls it one.

  The banner reads those config files and names anything in them worth
  looking at. That narrows the gap but doesn't close it: a finding is
  something to read, and *no* findings isn't a clean bill of health. The rules
  are deliberately quiet. A zero-width joiner is how a family emoji is built,
  and a `data:` image is a long run of base64, so neither fires. Quiet rules
  miss things by construction, and a technique nobody wrote a rule for
  arrives unflagged. See
  [Trusting a workspace](safety.md#trusting-a-workspace).
- `limit` **The config scan reads the first 64 KB of at most 64 files.** It runs
  inside the same `pending` call the desktop app makes on every refresh and
  the CLI makes once per command. So it's capped three ways: files opened,
  bytes per file, and findings reported. A payload past any of those isn't
  seen. Raising the caps is three numbers. They're where they are because the
  alternative is reading an unbounded tree on every `taurus run`, on a path
  whose whole job is to print one line and get out of the way. The scan never
  runs at all on a workspace with no config of its own, which is most of
  them.
- `limit` **Nothing re-reads trust between turns on its own.** The desktop app asks
  the backend for it when it refreshes, and the CLI asks once per command. A
  workspace that gains its first `.taurus/mcp.json` while the window is open
  raises its banner at the next refresh, not the moment the file lands.
  That's the same turn-boundary rule the rest of the config follows, and
  there's no watcher here for the same reason. See
  [Trusting a workspace](configuration.md#trusting-a-workspace).
- `limit` **An instructions file is read at turn boundaries, not watched.**
  `AGENTS.md` and everything it imports are re-read at the start of each
  turn, so an edit lands on your next message, not the next reload. It isn't
  *watched*, and that won't change. A watcher fires whenever your editor
  saves, which is often mid-turn, and a turn has to finish on the brief it
  started with.

  That leaves a one-turn delay and one narrow blind spot. The freshness check
  compares length and modification time, so a rewrite to the same length
  within one filesystem tick waits for the next change. The sweep makes the
  same comparison, and closing it takes the same fix: reading every file on
  every message, which is what the check exists to avoid. See
  [Instructions](capabilities.md#instructions).
- `limit` **Reading another client's directories is not the same as being that
  client.** Taurus reads Claude's and GitHub Copilot's skills, sub-agents, and
  standing instructions, because it already understands all three formats. It
  doesn't behave like those clients.

  Copilot's scoped `*.instructions.md` files declare an `applyTo` glob and
  are attached when Copilot is about to touch a matching file. Taurus
  assembles a brief once per turn, before it knows what the turn will touch.
  So it carries the glob into the prompt as a sentence and leaves the model
  to apply it. That's a weaker guarantee than Copilot's, and the file says so
  plainly instead of acting as if it were the same.

  Frontmatter keys these tools have and Taurus doesn't (`handoffs`, `hooks`,
  `user-invocable`) are ignored, not honored. That's why a borrowed file is
  never rewritten in place. `.claude/rules`, Claude's spelling of the same
  scoped instructions, is the one directory in this family Taurus doesn't
  read. See [Instructions](capabilities.md#instructions).
- `limit` **A PATH read again only reaches programs started afterwards.** Taurus asks
  your login shell for its PATH at startup (on Windows, the registry),
  because a window launched from the Dock or Start inherits the launcher's
  PATH, not yours. **Reconnect** in the MCP
  panel asks again, so a server installed since (`npm i -g` in a terminal
  beside the app) is found without a restart.

  Anything already running keeps the PATH it started with: a shell open in a
  terminal tab, a background command, a connected server Reconnect didn't
  restart. And it only ever adds. A directory you removed from your profile
  stays searched until you restart Taurus. Dropping it would take a program
  away from something that found it a minute ago.

  It's held by Taurus and handed to each program it starts, not written into
  its own environment. Changing a process's environment while other threads
  are reading it is a data race on unix, so that's done exactly once, before
  anything else starts. The MCP panel shows which directories it's searching,
  so you don't have to guess.
- `limit` **Config is re-read at turn boundaries, and nothing is watched.**
  Instructions, sub-agents, skills, and hooks are all fingerprinted (a `stat`
  of the files behind each) and re-read at the start of a turn when the
  fingerprint changed. So an edit lands on your next message, not the next
  launch. Coming back to the window runs the same check too.

  There's deliberately no file watcher. A watcher fires whenever your editor
  saves, which is often mid-turn, and a turn has to finish on the brief and
  the roster it started with. The costs are a one-turn delay at worst, and
  the same same-length-same-tick blind spot every fingerprint here has.

  Plugins are on it through their hooks. A plugin you add, remove, or switch
  on or off, a file its manifest names showing up, and a project you trust
  all land on your next message.

  The provider list is on it too: a hand edit to either `providers.json`
  reaches the next message, and since it can change which tools there are,
  it re-reads everything above in one go. The rest of `settings.json` *isn't*
  on this path. You edit it in the app most of the time, not in a file, and
  it's re-read when you save it there. A hand edit to it while the app is
  open is the case that waits.
- `limit` **Unattended only ever refuses.** A conversation set to run without you
  refuses anything that would have asked, and there's no way to say "allow this
  much while I'm gone". That's deliberate: a switch that could widen what a
  turn may do would be a second permission surface, trusted as much as
  `permissions.json` and kept in step with it by hand. The way to let a long
  run do more is to grant it while you're there, and the switch offers to:
  what this conversation allowed once is listed as you set it, and one press
  makes those standing in the workspace's own `permissions.json`. That's the
  same file, not a second surface. The cost that's left is that the first
  time a run needs something it has never asked for, it gets a refusal and
  you find out in the morning. A prompt already on screen when you flip the
  switch is refused, not offered: it was never answered, so there's nothing
  to make standing.
- `limit` **The permission gate reads shell syntax, not programs.** It splits a line
  at the operators that start another command and keys each part by its
  program's name, which is what lets one grant cover `cd x && cargo test`. It
  knows the handful of programs whose whole job is to run the rest of the line
  (`sh -c`, `sudo`, `xargs`, `python3 -c`, `powershell -Command`, `find -exec`),
  and nothing about
  the rest. `make`, `npm run`, `cargo run` and a `git` alias all run what the
  project says, and a grant for one of them is a grant for that. A heredoc is
  never covered either, because the body of `python3 <<EOF` is a script, and
  neither is a line it can't fully read. It reads what's on the line, and a grant
  still reaches what the line doesn't show: a script or a Makefile writing
  `.git/hooks/x`, a path held in a variable or built at run time, a patch given
  to `git apply`, `awk` piping to a command in a variable, an `awk` or `sed`
  program in a file, and programs whose arguments run things that it doesn't
  know about (`tar --to-command`, `rsync -e`, `vim -c`, `rg --pre`). `git -C x`
  still reads the settings in `x`. See
  [Permissions](safety.md#permissions) for what it does catch. A command under
  a grant is also looked at afterwards, which repairs a small set of files after
  the fact, and what ran before the look has run. It also runs under a write
  deny-list on macOS and on Linux with `bwrap`, which isn't a full sandbox: reads
  and the network are open, anything off the list is writable, and on Linux a
  listed path that doesn't exist yet isn't protected. There's nothing on Windows.
  The Linux half has its tests in place and hasn't been run on Linux by us. The
  alternative is a shell parser, and a parser that is wrong lets something
  through, where a tokenizer that gives up asks. See
  [Permissions](safety.md#permissions).
- `limit` **Only the hook managers it names are protected.** pre-commit's,
  lefthook's and overcommit's files at the top of the working tree count, as
  `.git/hooks` does, so a `write_file` grant can't change what the next commit
  runs through them. Another tool that reads its own file and runs what it
  says isn't on the list. Each name added widens what an ordinary edit gets
  asked about, so a name goes on when a tool is common enough to be worth
  that.
- `limit` **A skill script's grant is asked again after any edit to its skill.** It's
  pinned to what the whole skill folder holds, `SKILL.md` included, because a
  script reads what's beside it. So fixing a typo in a skill's instructions
  asks about its scripts once more. Pinning to only the files a script reads
  would need knowing what it reads, which nothing here can.

## Context, cost and traces

- `limit` **What a message costs is estimated at four characters a token, then
  corrected by a single ratio.** The fixed part of a request — the system
  prompt, the tool schemas, the envelope — is estimated directly from the text
  it's made of. A response reports the whole prompt's size, so taking the
  fixed part off it leaves what the messages really cost, and the ratio
  between that and the estimate for the same messages is how far four
  characters a token is off on this conversation's mix of prose, code, and
  JSON. Every later estimate is scaled by it, including estimates of *part* of
  the history.

  What's left is that it's one ratio for a whole session. A conversation whose
  last turn was minified JSON and whose next one is prose gets the JSON's
  correction applied to the prose. It lags by a request. It's drawn from the
  difference between two requests where it can be, so the fixed part's own
  error cancels, and until there are two it needs messages at least as large
  as the fixed part before it means anything. The two have to be a quarter of
  the messages' room apart (between 256 and 2,000 estimated tokens), so on a
  small window the first correction waits for a read or two, and a turn that
  fills the window in its first large read is measured too late. It's held between one and three
  times so a stale reading can't run away with the budget.
  Closing the rest takes one of two things: a tokenizer per model in the
  harness, kept in step with every backend forever, or a count-tokens round
  trip before each request, which is the cost the estimate exists to avoid.
  The threshold covers what's left, and the meter above the composer shows you
  when it's wrong. When it's wrong enough that the backend refuses a request
  as too long, the round compacts to what the backend counted and sends it
  again, once. That refusal is recognized by its wording, since no two
  backends share a code for it, so one worded some other way still ends the
  turn with the backend's own message.
- `limit` **Summaries stay on the conversation's model.** Sub-agents, reviews and
  drafts can each be [routed](configuration.md#sending-jobs-to-other-models)
  to another model; compaction summaries and relay notes can't. That's on
  purpose: they read the conversation's prompt cache, and on a hosted model a
  cheaper model reading it uncached usually costs more. A local model in front
  of a hosted one is the case it doesn't serve.
- `limit` **A route is checked, not tried.** Settings looks for a configured provider
  and, where the backend needs one, a stored key. An Ollama that isn't
  running, or a model nobody pulled, passes that check, and the job fails
  when it runs instead of falling back to the conversation's model. Telling
  those apart from a real failure halfway through a job would take a probe
  per route at every reload, which is a network call the window would wait on.
- `limit` **Nothing picks a model for you.** Routes are per kind of job, set by hand.
  Nothing reads a message, judges how hard it is, and moves the conversation
  to a bigger or smaller model, because the move would cost the prompt cache
  and any reasoning the old backend kept to itself.
- `backlog` **Nothing caps what a conversation spends.** There's no price table, no
  cost estimate, and no limit per conversation or per day. The ceilings are
  the iteration ceiling, the two-at-a-time limit on sub-agents, and the
  working context. The Context panel shows tokens billed, read from cache, and
  written to it, not money. A cost figure needs a price per model kept
  current, and that's the part that isn't built.
- `backlog` **Some spending never reaches the Context panel.** Compaction, relay notes,
  and sub-agents are counted in the conversation that caused them. Reviews,
  agent drafts, embeddings, and reranking aren't in any transcript, so they
  aren't in any total. A delegate still running when its turn is stopped
  counts only what it spent before the turn stops waiting for it. A request
  stopped or broken off partway is counted for what the backend reported
  before it ended: on Anthropic, which reports a request's input as its stream
  opens, that's the input; elsewhere it's usually nothing.
- `limit` **A round's results can still outgrow a tiny window.** Each call's answer
  is held to a share of the window, and when a round's own results still
  don't fit beside the system prompt and the tools, the largest are cut to the
  room that's left, keeping their start, with a note telling the model to ask
  for less. Each keeps at least 400 characters, so a round of many calls on a
  window too small for even that is reported as not fitting rather than cut to
  nothing.
- `limit` **Only MCP tools load on demand, and only on a window they'd crowd.** Under
  `defer_tools: auto` an MCP server's tools wait behind `load_tools` when
  together they'd take more than a tenth of the window, and are otherwise sent
  whole, unless **Compact schemas** is on in the MCP panel, which keeps their
  shape and drops most of their prose. Built-in tools always go out, including
  the data and notebook tools a workspace may never use. Nothing filters tools
  by relevance. Settings › Tools is where you drop one. The tool list also
  changes when an MCP server connects or drops, or a deferred tool is loaded.
  Tools come first in a request, so the next request after that misses a
  hosted backend's prompt cache entirely.
- `limit` **A usage account can't split deferred tools without the model's window.**
  The Context panel and `taurus usage` ask the backend for it. When it can't
  be reached, every tool is counted as sent, which is what a turn that never
  learns its window does too, so the figure is high rather than wrong about
  what would be sent.
- `limit` **A cache entry on Anthropic lasts five minutes.** Taurus asks for the
  default lifetime. A pause longer than that between messages means the next
  one writes the conversation into the cache again, at a quarter over the
  normal input price. An hour-long lifetime costs twice the normal price to
  write, and isn't offered.
- `limit` **Trimming, compaction or a changed prompt drops earlier Anthropic reasoning.**
  Anthropic's newer models check each signed thinking block against everything
  sent before it. Fable 5.2 refuses one whose history changed, and Opus,
  Sonnet and Haiku 5.5 may. So when Taurus shortens an old tool result, it lets
  go of the signatures from that message on. It does the same for the kept
  tail when it summarizes, and for the whole history when the system prompt or
  the tool set changes. The text stays on screen. The model answers without
  that reasoning, and the cached prefix is written again from the first
  dropped block. Server-side context editing would keep the reasoning, and
  isn't used.
- `limit` **A resumed Anthropic conversation is refused once.** The transcript holds
  the whole history as it happened. A conversation that was trimmed, or had a
  plan, was sent a shorter history than the one that's reopened. On the
  newer models the first request after reopening is a 400, and Taurus sends
  it again without the old signatures. That costs one refused request and the
  earlier reasoning.
- `backlog` **Loading a tool on demand drops Anthropic reasoning.** A `load_tools`
  call or an MCP server connecting mid-conversation changes the tool set,
  which counts as an edit (see "Trimming, compaction or a changed prompt drops
  earlier Anthropic reasoning"). Sending deferred tools to Anthropic with
  `defer_loading: true` from the first request would keep the set fixed.
- `unverified` **Anthropic's history check hasn't run against Taurus.** The handling
  above is tested against a scripted backend. The missing run is a multi-turn
  coding session on `claude-fable-5-2` with a plan, a trim and a compaction,
  sent with the `thinking-binding-controls-2026-08-01` beta and
  `prefix_mismatch_behavior: "drop_block"`. Every response's
  `input_transformations` should be empty.
- `limit` **The Traces panel covers one run of the app, and nothing else.** The spans
  it draws live in a ring in that process. Quitting forgets them. A
  `taurus run` in the terminal is a different process and never shows up in
  the window. And once the ring is full, the oldest go. The panel says how
  many it's forgotten, so it never looks like it covers a longer period than
  it does. But "everything since launch" is the widest question it can
  answer. Anything longer than a session is what an OTLP endpoint is for. The
  two aren't alternatives: the same spans go to both.
- `limit` **Traces go out over HTTP, and only over HTTP.** OTLP has a gRPC transport
  too, and Taurus speaks only the `http/protobuf` one. Every collector worth
  naming accepts it, so the gap is smaller than it sounds. But a setup
  standardized on gRPC needs a collector in front. And the port is the other
  one (4318, not 4317), which is the mistake everybody makes once.
- `limit` **A trace says which tools ran, not what they were called with.** Tool spans
  leave out arguments even when content capture is on. Arguments are the one
  place a path, a URL, or a command line would end up on a dashboard with no
  way to notice. Closing it means deciding what an argument may contain,
  which is the same unanswerable question redaction always is.
- `limit` **Cache and reasoning tokens are only as good as the backend's report.**
  Anthropic reports cache reads and writes. OpenAI-compatible servers report
  cached prompt tokens and reasoning tokens when they have them. Gemini
  reports cached content and thoughts. Ollama reports prompt-cache reuse
  from 0.40 on and nothing for reasoning, and a compatible gateway may
  report a subset or nothing. Absent is recorded as
  absent, not zero. But that means a dashboard comparing two backends is
  comparing what each chose to say.
- `limit` **Reasoning tokens are inside the output count, not beside it.** Every
  backend that reports both counts reasoning within `output_tokens`, so
  adding the two double-counts. The field stays because it's the only way to
  see that a turn spent its budget thinking instead of answering.
- `limit` **What a tool cost in the Context panel is apportioned, not measured.** The
  provider reports one number for a whole request and never says which part
  of the prompt was whose. So every figure there except the billed row is the
  harness's own four-characters-a-token estimate. It's the same estimate the
  compaction threshold runs on, with the same limits. It's accurate enough to
  rank tools against each other, which is what the panel is for, but it isn't
  a bill. The two exact numbers are what the provider reported in and out.
  See [The context window](working-with-it.md#the-context-window).
- `limit` **The panel accounts for tokens, not money.** No provider's prices are in
  here and none are fetched, so nothing multiplies the billed tokens by a
  rate. Adding it means a price table per provider per model that somebody
  has to keep current. A table six months stale reporting dollars to two
  decimal places is worse than no dollars at all.

## Model replies, tools and images

- `limit` **Prose followed by a fenced call is still prose.** A reply that is only a
  call, in JSON, a fence or a template prefix, is read as one. So is a
  `<tool_call>` block anywhere. "I'll read it now" followed by a fenced call
  isn't: catching that would mean holding back every code block in every
  answer until the reply ends, to see whether anything followed it. See
  [Calls written as text](working-with-it.md#calls-written-as-text).
- `limit` **A reply that opens like a call doesn't stream.** It's held until it ends,
  so it can be read as calls or let through as text. An answer that is JSON
  appears all at once. The hold gives up at 64 KB and streams the rest as
  text, so a leaked `write_file` with a larger file in it stays text.
- `limit` **A hosted model's JSON answer can become a call.** The guard runs whenever
  a request offers tools, not only on local models. A reply that is exactly
  `{"name": <an offered tool>, "arguments": {...}}` runs as that call, through
  the same permission gate as any other. Restricting it to local backends
  would leave out the OpenAI-compatible servers most local models are reached
  through.
- `limit` **Repaired arguments aren't marked.** A call whose JSON needed a trailing
  comma removed runs as if it had been written correctly, and only the log
  says otherwise. Nothing is added by a repair, so what runs is what the model
  wrote, minus the characters JSON doesn't allow.
- `limit` **Stall detection needs an exact repeat.** Alternating between two dead ends
  is caught, but the calls have to match argument for argument. Say a model
  asks the same unanswerable question three slightly different ways, like
  reading a missing file by three spellings of its path. It's making no more
  progress than one asking identically, and nothing here notices. Catching it
  would mean deciding when two calls are *near* enough to be the same
  mistake. That's a guess, and the iteration ceiling makes it unnecessary. See
  [When a turn stops](working-with-it.md#when-a-turn-stops).
- `limit` **The *model* can't produce an image.** A tool can hand one back, but the
  model only reads pictures. It can't draw or edit one. So a turn best
  answered with a diagram answers in prose or uses `show_chart`. Closing that
  means image *generation*, which only some backends offer, and none the
  same way.
- `backlog` **Only the preview makes an image of its own.** `look_at_preview`
  photographs the preview pane, and `read_file` hands back a picture that's
  already on disk. MCP servers return their own: a browser driver's
  screenshot, a renderer's output. A built-in that rasterizes a PDF page or
  captures a window is a tool nobody has written here, not a limit on what a
  tool may return.
- `limit` **Only Anthropic carries a tool's image inside the result.** OpenAI's
  `role: "tool"`, Gemini's `functionResponse`, and Ollama's tool message are
  text. On those three, the picture moves to just after the round's results,
  with a marker line where it was and a note naming the call. It arrives in
  order and attributed, but as a separate part of the conversation, not part of the
  answer. A model that weighs a tool result differently from a user message
  will weigh it differently. That's what the wire formats allow. Closing it
  needs those APIs to change, not this one.
- `limit` **A tool's image is budgeted at a flat estimate, like a pasted one.** 1,000
  tokens, whatever its dimensions. The real cost has nothing to do with the
  length of its base64, and each provider prices it differently. So the
  number the compaction trigger reads is approximate exactly where the stakes
  are highest. A turn that returned four screenshots may have less room left
  than the counter says.
- `limit` **Trimming an old tool result drops its picture.** That's deliberate. The
  point of shortening an old result is to reclaim the window, and the image
  is the most expensive thing in it. But a screenshot from earlier in a long
  conversation disappears from the model's view while its caption stays, and
  nothing says which it was.
- `limit` **An attached image isn't in the checkpoint log.** It goes into the
  transcript, so it survives and redraws. It isn't a file in the workspace,
  so a rewind neither restores nor reports it. That's correct, since there's
  nothing to put back. But a conversation's disk footprint grows somewhere
  the **Changes** drawer doesn't account for.
- `limit` **`fetch_url` reads the HTML it's served.** No JavaScript runs, so a page
  that renders its content client-side comes back near-empty. Closing this
  means shipping a browser engine, so it's a limit, not a to-do.
- `limit` **`fetch_url`'s address check doesn't survive a proxy.** Loopback and
  private-network addresses are refused. The check runs inside the client
  that connects, so a name can't answer publicly for the check and privately
  for the connection. An HTTP proxy resolves the name at its end, though, so
  a request routed through one reaches a destination Taurus never sees.
  Taurus configures no proxy, but reqwest reads `HTTP_PROXY` and the system
  settings, and refusing to work behind a corporate proxy would cost more
  than this buys. `"allow_private_hosts": true` in `search.json` turns the
  check off deliberately.

## Running commands

- `unverified` **A pty on Windows depends on a runtime fetched at build time.** The Windows
  bundle ships Microsoft's redistributable ConPTY next to the executable:
  `conpty.dll` and a headless `OpenConsole.exe`. The system's own console host
  shows a window when the process asking for it has none, and a release build
  has none. `portable-pty` prefers a sideloaded `conpty.dll`, so those two
  files are the whole fix.

  The cost: 2.2 MB in the installer, a network fetch during a Windows build,
  and a hash-pinned version somebody has to bump. A machine without the files
  still runs every command. The pty falls back to pipes and the result says
  so, but you lose the terminal behavior the call asked for. The app logs at
  startup whether it found the runtime, and that's the only signal. If it's
  packaged wrongly, everything works except for a window that only a Windows
  user on an installed build can see. See
  [Running commands](safety.md#running-commands).
- `limit` **A background command's tab is polled, not pushed.** The dock holds one tab
  per command (see [Terminal](capabilities.md#terminal)). While a command's
  tab is on screen, it asks four times a second instead of being told when a
  line arrives. That's a decision, not a stub. The alternative is a
  subscription per job, with a lifetime to get right at both ends, over a
  buffer that's the record anyway. A missed message there would cost nothing
  a later read doesn't repair.

  Polling costs a quarter second of latency on a line, plus a steady trickle
  of IPC calls: one a second with the dock open on the shell tab, and one
  every two seconds with the dock shut while a turn or a command is still
  running. A window with the dock shut and nothing running makes none.
- `limit` **What a background command printed is capped at 256 KB.** The buffer is the
  whole record. The tab draws from it and `check_command` reads it, so a build
  that printed more than that has lost its beginning from both. The pane says
  so where the gap is instead of skipping over it. A long test run fits
  comfortably; `cargo build -vv` on a cold cache doesn't. Raising it is one
  number. It isn't higher because the buffer is held per command for as long
  as the command is kept: the eight that may run at once, and the sixteen
  newest that have finished. An older finished command is forgotten, output
  and all, once what it changed has been recorded. Asking for it by number
  says so.
- `limit` **A background command's tab can't be typed into.** It's text, not a
  terminal. That follows from *A background command has no pseudo-terminal*:
  there's no pseudo-terminal behind it, so there's nothing to type into and
  nothing drawing a screen. You can't answer a program that stops to ask a
  question. All you can do is stop it.
- `backlog` **A background command has no pseudo-terminal.** `pty: true` and
  `background: true` together are refused, instead of silently doing one of
  them. The pty path runs a command to completion behind a blocking read.
  Handing back a handle instead would mean a second implementation of the
  drain and the stop, per platform. So a dev server that colors its output
  loses the color. A program that refuses to start outside a terminal can't
  be backgrounded at all. You have to run it in the foreground, where the
  timeout applies again.
- `limit` **A pty command's stdout and stderr can't be told apart.** A terminal has
  one stream, so `pty: true` gives up the `[stderr]` split the piped path
  reports. That's the format, not the implementation, and it's why the pty is
  opt-in and not the default. On both paths, output streams to the transcript
  as it's produced. It's batched every 100ms and kept as a bounded
  scrollback. If the UI falls behind, lines are dropped from the *display*
  instead of stalling the child. The model always gets the complete output.
  Only what you're watching scroll past can skip.
- `limit` **A pty command answers prompts it was given, not prompts it wasn't.**
  `stdin` is written up front and closed, so a program that asks something
  unexpected still waits for the timeout. A real back-and-forth would mean
  keeping the turn open on a running child and deciding what the model may
  type into it. That's a bigger surface than this opens.
- `limit` **Warnings are matched by their headline, which is not the same as by their
  lint.** Two hundred sites of one clippy lint print the same headline and
  collapse to one body. Two hundred `unused variable` warnings each name a
  different variable, so each is its own headline and none collapse. That's
  the weaker half of the feature. It's a limit of the text, not the code:
  rustc prints the `#[warn(...)]` note that names the lint only on the lint's
  first occurrence.

  `--message-format=json` would close it, but the model would have to ask
  for it. Rewriting a command line to add a flag isn't the same as shortening
  its output, and it fails differently: the command that ran wouldn't be the
  command you approved. See
  [Output too big to hand over](safety.md#output-too-big-to-hand-over).
- `backlog` **The test filter knows libtest and `go test -v`, and nothing else.**
  It recognizes the format `cargo test` prints, which covers a Rust workspace
  and a test binary run directly, and Go's verbose one, checked against real
  output from go 1.27. `cargo nextest`, `jest` and `pytest` all announce
  themselves differently. Their output is collapsed only where it repeats
  itself, which for a passing suite is never. Each would be a small filter
  beside the existing ones. They aren't written because none of them is
  installed on the machine these were written on, and a pattern nobody has run
  against what it matches is a guess. See
  [Output too big to hand over](safety.md#output-too-big-to-hand-over).
- `limit` **Only repetition that is literally consecutive is collapsed.** The pass
  runs on output large enough to be worth it: 16 KB on a 200,000-token model,
  and a share of the window on any other. A line printed three or more times
  in a row becomes one copy and a count. That covers most of a chatty build,
  and a server printing one failure line over and over. It doesn't cover most
  real server logs. Two alternating messages, like a retry and the
  timestamped line after it, are never adjacent, so nothing collapses.

  Closing that means matching lines that are merely similar, a different kind
  of claim. A count of identical lines is a fact; a count of lines that
  looked alike is a judgment the model can't check.

  None of this applies to `check_command` either. A background command's
  readers keep byte cursors into a shared buffer, and shortening the text
  those cursors count would move the model's place and the window's apart.
  See [Output too big to hand over](safety.md#output-too-big-to-hand-over).
- `limit` **A cut command's output can be swept away while the transcript still points
  at it.** When a stream outruns what the model's window has room for, the
  whole of it is written to `~/.taurus/output/<workspace-key>/`, and the gap
  in the result names the file. So the middle of a long build is a
  `read_file` away, not a re-run. But twenty streams are kept per workspace,
  oldest out first, and each keeps at most 128 MB, with a line at its end
  saying the rest wasn't kept. A message from earlier in a long session can name a file
  a later command has displaced, and a conversation reopened weeks later
  usually finds nothing there. The model is told the file is missing instead
  of being shown the wrong one, which is the important half.

  Closing the rest means either keeping build logs indefinitely or pruning
  against the transcripts that reference them. That's a second index, of the
  kind [Sessions](../crates/taurus-host/src/sessions.rs) deliberately doesn't
  keep. Size isn't the other half: `read_file` windows around the offset it's
  given, so a spilled stream opens at any line however large the file. See
  [Output too big to hand over](safety.md#output-too-big-to-hand-over).
- `limit` **Ending a child reaches its whole tree — everything that stayed inside
  it.** A hook that hits its timeout, a command that's Stopped or times out,
  a skill's script, and a stdio MCP server are all usually a shell, an
  interpreter or a launcher. Killing the child alone would reach `/bin/sh`,
  `cmd.exe` or `npx` and leave the linter, the build or the server running
  while the app reported it stopped. So each starts as a tree
  (`taurus_process::Tree`). A foreground command's tree is also ended when its
  own shell exits, so what it forked can't write after the look at the
  protected files. An MCP server's tree is ended when its connection is
  dropped, from a destructor, so a disconnect or a quit doesn't leave the
  server under an `npx` running.

  On Unix that's a process group of its own, ended with
  `kill -KILL -- -<pgid>`. On Windows it's a Job Object: the child starts
  suspended and goes into the job before it runs, and every process it starts
  after that is in the job, however its parents come and go. Both are tested
  against a real tree on every platform in CI. That includes a grandchild
  whose parent has already exited, the shape an npm `.cmd` shim leaves every
  time. The cost on Unix is a fork of `kill`: on a path where something has
  already hung or been stopped by hand, and once at the end of every
  foreground command. On Windows it's a snapshot of the system's threads each
  time a tree starts, to let the suspended child go, and a wait that's polled:
  every few milliseconds at first, backing off to a tenth of a second. The
  wait is polled because the job can only be ended through the child, and
  quitting has to reach it from outside the task waiting on it. A Windows job
  doesn't end when the app does, since `process-wrap` 9.1 never asks for one
  that ends with its last handle, so quitting ends each one by hand.

  The Unix spelling is a scar twice over. Without the `--`, procps reads
  `-123` as a signal, not a pid, and signals *the caller's* group: eleven of
  twelve kills on Ubuntu left the tree running and killed Taurus instead. And
  a pid past `i32::MAX` negates to `-1`, which on Linux means every process
  the user owns. It took out three CI runners from inside a test written to
  prove the opposite.

  A kill that can't be carried out says so on the hook's own refusal, not in
  a log nobody reads. What escapes is a process that leaves on purpose. On
  Unix that's one that starts a session or group of its own (`setsid`, a
  daemon's double fork). On Windows it's anything started outside the tree
  on the child's behalf, such as a scheduled task or a service. Nothing short
  of a container catches those, and a hook or command that does it means to
  leave something running.
- `limit` **A foreground command's Ctrl-C goes through Taurus.** A foreground
  `run_command` is a process group of its own, like a background one, so a
  terminal's Ctrl-C reaches Taurus and not the command. The CLI turns it into
  canceling the turn, which ends the tree. If Taurus itself is gone first,
  killed outright or its terminal closed, nothing ends the tree, and the
  command runs on until it finishes. A program that opens `/dev/tty` itself
  (an `ssh` password prompt, `gpg`'s pinentry) isn't in the terminal's
  foreground group either, so it stops at its first read until the timeout
  ends it, instead of taking keystrokes meant for Taurus. Something the
  command meant to leave running (`server &`) is ended with it; `background:
  true` is the way to keep one. A child that calls `setsid` leaves the group,
  and only a sandbox follows it, which on macOS and Linux it does.

## The terminal dock

- `backlog` **Only zsh and bash mark their commands.** The dock's blocks, the
  **Ask about this** button and `read_terminal` all come from shell integration:
  hooks that mark where each command starts and ends. They're written for zsh
  and bash. fish has its own event hooks and PowerShell can wrap its prompt
  function, and both are the next shells to write. Neither is here yet,
  because a script that hasn't been run in the shell it's for isn't one to
  ship. `cmd.exe` has no hook to hang anything on. In all three the dock is
  the terminal it was before: it works, and has no blocks. bash older than
  4.4 (macOS ships 3.2) marks commands through a `DEBUG` trap, and leaves
  them unmarked if you already have a `DEBUG` trap of your own rather than
  replace it. See [The commands you ran](capabilities.md#the-commands-you-ran).
- `limit` **An `ssh` session in the dock is one long command.** The marks come from
  the shell Taurus started. A shell on another machine wasn't started with
  the hooks, so everything you do there lands in the block for `ssh` itself,
  and `read_terminal` sees it as that one command's output. Covering it would
  mean installing the hooks on the far side, which isn't Taurus's machine to
  change.
- `backlog` **The agent's own commands aren't drawn in the dock.** Its `run_command`
  calls appear in the transcript, and a background one gets a tab, but a
  foreground one isn't drawn in the dock beside yours. The boundaries this
  needed exist now. What's left is a read-only block for each call that
  can't be confused with your own prompt. It's agreed and not built:
  mirrored, not run in your shell, because the agent's path needs a stable
  folder and output it can capture exactly.
- `limit` **Without WebGL, a box-drawn frame in the terminal has gaps.** The dock draws
  with WebGL, which draws box characters itself so they join up. If WebGL isn't
  available, or its context is lost, the dock falls back to xterm's default
  renderer for the rest of that shell's life. That renderer takes those
  characters from a font, and they don't reach across rows. Everything else in
  the pane still works.
- `limit` **What you run in the terminal is outside the undo history.** Every command
  the *agent* runs is bracketed by a sweep of the workspace, so a rewind can
  put back anything it changed. A command you type in the dock isn't. The
  shell runs it directly and nothing reads the workspace before or after, so
  a `sed -i` there is invisible to the Changes panel and to every checkpoint.
  The dock doesn't pretend otherwise. It's a terminal, and a terminal has
  never had an undo. But the two halves of the window keep different
  promises. The command boundaries this would need exist now (see
  [The commands you ran](capabilities.md#the-commands-you-ran)). What stops
  it is the cost: a read of the workspace before and after every command you
  type, including the hundred `ls` and `git status` that change nothing. See
  [Rewinding a turn](safety.md#rewinding-a-turn).
- `backlog` **One shell, and it ends when the dock does.** There are no tabs and no
  splits. Hiding the pane isn't hiding it: closing the dock ends the shell,
  the same as closing a terminal window. So a long `cargo build` started
  there doesn't survive ⌃`, and there's no second pane to run something else
  in while it works. Both are worth having and neither is written. A shell
  that outlived the pane would also need somewhere for its output to go while
  nothing is watching, which is a scrollback the backend would have to keep.
- `limit` **A prompt's icons need a font this app can't ship.** Powerline separators
  and the git glyphs a modern prompt draws come from the private-use area,
  and the app's own mono has nothing there. The dock names the Nerd Fonts
  people actually install and falls back through them. A machine with any of
  them renders the prompt correctly. A machine with none shows those glyphs
  as empty boxes, with the text around them intact. Bundling one would be
  tens of megabytes for a decoration. A Nerd Font you've installed under a
  name the dock doesn't know goes in **Settings › Terminal**, which tries it
  first and keeps the rest of the list behind it.
- `unverified` **On Windows the dock holds a console window open for as long as it is open.**
  It's *A pty on Windows depends on a runtime fetched at build time*, seen
  for longer. A release build has no console
  of its own, so a pty opened without the sideloaded runtime creates one. A
  tool call shows it for the length of a command; the dock shows it for the
  length of the session. The fix is the same: the two files the Windows
  bundle ships beside the executable. The startup log line saying whether
  they were found is the only warning you get.

## Rewinding and changes

- `backlog` **A command still running when a turn ends is in no turn's changed-file
  list.** Its pre-image is held from when it starts and compared when it
  exits, so nothing is lost: the changes land in whichever turn is running at
  the next tool call after it finishes. But a rewind offered mid-build can't
  include what the build hasn't written yet, and the list you read before
  deciding says nothing about the command about to add to it. Covering it
  means a changed-file list that grows as you read it: a UI question, not a
  recording one.
- `limit` **A file a background command and another call both changed belongs to the
  other call.** The command's comparison runs from its start to its exit, so
  it sees every edit made in that time. Edits other calls record stay with
  their own turns instead of being recorded again with the command's older
  pre-image. The cost is the command's own change to such a file. Undoing the
  command's turn doesn't touch it. Undoing the other call's turn restores the
  file as it stood then, the command's change so far included.
- `limit` **A rewind does not cover ignored directories.** A file an ignore rule
  excludes by name is covered. Anything under a directory an ignore rule
  excludes isn't, so a command that rewrites something in `target/` or
  `node_modules/` is neither listed nor restorable. Widening it would mean
  indexing those before every command, which isn't affordable, and a rewind
  deleting build output, which nobody wants. See
  [Rewinding a turn](safety.md#rewinding-a-turn).
- `limit` **A rewind reports git state, it does not put it back.** `.git` is left out
  of the walk. So undoing a turn that ran `git checkout` or
  `git reset --hard` restores the file contents but leaves `HEAD` and the
  index where the command moved them. You get a tree that matches neither
  commit. Covering it properly means snapshotting the object store, which is
  a feature of its own.

  What you do get is the warning at the right time. The sweep writes the fact
  into the checkpoint log, and the rewind plan repeats it beside the file
  list. So you hear about it when you reach for undo, not only when the
  command ran. Staging isn't reported. See
  [Rewinding a turn](safety.md#rewinding-a-turn) for why the index is
  deliberately not watched.
- `limit` **A change that moves neither length nor timestamp is invisible.** The same
  walk compares size and modification time, which is what `make` and `rsync`
  have always compared. On a filesystem with nanosecond timestamps, defeating
  it takes deliberate effort. On one with coarse timestamps, a command that
  rewrites a file to the same length within the same tick would slip through.
  Closing it means reading every file twice per command.

  Every command after the first in a workspace reuses what the previous one
  read, keyed on the same length and modification time. The host keeps that
  cache across turns, so a workspace is read once, not before every command.
  Same comparison, same blind spot, but it reaches one case further. A sweep
  alone would only fail to *notice* an invisible change; a reused read can
  also carry the wrong pre-image. If a file is rewritten to the same length
  and timestamp between two commands, and a later command in the same turn
  changes it visibly, a rewind puts back the version from before the
  invisible edit.

  It's bounded at both ends. It takes a deliberate same-length, same-tick
  rewrite in the window between two commands. And a file the turn already
  recorded is unaffected, because a turn keeps its first pre-image. The fix
  is the same: read every file twice, in the same place.
- `backlog` **Large and binary files are only restorable where they can be cloned.** On
  APFS, Btrfs and XFS, a file a sweep can't hold in memory (over 1 MB, not
  text, or past 64 MB in all) is cloned before each command and comes back on
  a rewind. Elsewhere it's reported, not restored: a workspace on another
  volume from `~/.taurus`, ext4, NTFS, and every Windows machine for now. The
  library's ReFS path is self-described as untested and has an open zero-fill
  bug, which is what made pnpm turn cloning off on Windows. See
  [Rewinding a turn](safety.md#rewinding-a-turn).

  The first command in a large workspace pays for cloning everything it can't
  hold: about 0.9 s on a 21,000-file repository and 1.5 s on a 32,000-file one,
  once per workspace while the app is open. Kept clones are counted at full
  length against the 20 GB cap, though one may still share blocks with the file
  it came from, so the cap can refuse a clone that would have cost less. And
  the diff view doesn't show a cloned file's changes, only that it changed.
- `limit` **A watched sweep trusts the watcher between checks.** In a git repository a
  file watcher tells the sweep what changed, and every sixteenth answer is
  checked against a full walk. A miss switches the watcher off for good. But
  a miss in one of the fifteen commands before that check is already in those
  turns' records: a file the watcher never reported has no pre-image, so a
  rewind of that turn leaves it as the command left it. On macOS this rests on
  FSEvents delivering events in order, which Apple doesn't strictly promise.
  The tests haven't caught it out of order, and the cookie wait plus the
  periodic check are what stand between that and a wrong turn. See
  [Rewinding a turn](safety.md#rewinding-a-turn).

  Windows, folders that aren't git repositories, and network or FUSE mounts
  don't get a watcher and walk every time. A watched command still does work
  that grows with the number of files (sorting and hashing every path, not
  reading them), about 70 ms on a 21,000-file repository. And on a development
  machine whose `target/` holds hundreds of thousands of files, a debug build
  can take seconds to start its macOS watcher. That happens in the background
  and doesn't delay a command, but it does make the watcher tests slow locally.
- `limit` **A diff is shown for `write_file` and `edit_file` and nothing else.** A
  command line has no before-and-after to compute, which is exactly why
  `run_command` is swept afterwards instead of predicted. So the most
  consequential writes in a session, the ones a script made, are approved on
  the command line alone. You can at least *read* them afterwards. The
  **Changes** drawer diffs what the sweep recorded, so you can inspect a
  `sed -i` across a dozen files line by line once it's happened. That's
  review after the fact, not before it.
- `limit` **A turn's diff attributes a hand edit to the wrong turn.** What a turn
  changed is computed as its own pre-image against the next recorded
  pre-image of the same file. That's exact for anything Taurus did and
  silently wrong for anything you did in between: your edit shows up in the
  later turn's diff. Closing it means post-images, a second copy of every
  file written per turn, to attribute a case the rewind already warns about
  in the same words. See [Keeping a turn](safety.md#keeping-a-turn).
- `backlog` **Committing a turn does not offer to squash.** The checkpoint log records
  which turns are in `HEAD`. So committing turn 5 while turn 4 is uncommitted
  warns you first. The warning is sharper when the two share a file, because
  `git commit -- <paths>` takes what those paths hold now and would carry
  turn 4's edits in under turn 5's message. What's missing is the other half:
  nothing offers to commit a run of turns as one. That isn't a record shape.
  It's a second commit path with its own message editor and its own failure
  modes, and it isn't built. See
  [Committing a turn](safety.md#committing-a-turn).
- `limit` **A committed turn can still be rewound, deliberately.** Rewinding past a
  turn you committed restores the files and leaves the commit in place, so
  the tree doesn't match it. That won't change: it's your tree, and there are
  good reasons to want the files back anyway. The rewind plan names the
  commit and what to do about it (`git revert`, `git reset`) before you press
  anything, so you don't find out afterwards. The one thing it won't do is
  refuse. A rewind that second-guessed you would be a worse tool than one
  that tells you.
- `limit` **A branch is warned about, not enforced.** A conversation started on
  `feat/x` and resumed on `main` is labeled in the rail. Each of its turns
  records the branch it began on, and a rewind that would write those
  pre-images over a different tree says so beside the plan. It doesn't
  refuse, and its file references still point where they pointed. Refusing
  isn't built and probably shouldn't be: a rewind onto another branch is
  occasionally exactly what someone means, and the warning is what separates
  that from an accident.

## Reviews and comments

- `limit` **A review reads the code and not the intent.** **Review this turn** hands a
  diff to an agent that has none of the conversation. That's the only way the
  exercise means anything, and it's also the whole limitation. The reviewer
  can't know what was asked for, so it will call a deliberate choice a
  defect: a function left unused on purpose, an error swallowed because the
  caller handles it, a simplification you asked for by name. Its brief tells
  it to say "if this was intended, ignore me" instead of asserting. That
  softens the wording, not the fact. Covering it means giving the reviewer
  the request back, which gives it the context that wrote the code, and then
  there'd be no point running it. What it does get is what the turn
  *claimed*, checked against what the turn actually ran, which catches the
  other half of it: "the tests pass" beside a test run that failed. See
  [Reading it back](safety.md#reading-it-back-to-somebody-who-did-not-write-it).
- `limit` **A review reads; it does not run.** Its tool list is `explorer`'s: no
  build, no tests, no reproducing anything. It's shown the results of the
  commands the turn ran, and told not to claim anything past them, but that's
  a prompt, not a guarantee. What stops it *changing*
  anything is structural, not an instruction. The scope holds no writing
  tool, and the context carries no checkpoint recorder, so there's nothing to
  record a write into.
- `backlog` **Comments are only in the app.** On a line of a turn's diff, or on a step
  of a plan waiting for approval. The CLI and `taurus acp` have no way to
  leave one. An editor speaking ACP has its own review UI, and a `/comment`
  command for the REPL is the missing piece there. A step comment is anchored
  by the step's text, since steps have no ids, so it still names the step
  after the model rewrites the plan around it, and names nothing if the step
  is reworded. See [Commenting on a turn](safety.md#commenting-on-a-turn).
- `limit` **A rewind from the CLI leaves the app's comments waiting.** Rewinding in
  the Changes drawer drops the comments on the turns it undid. Comments live
  in the window, so `taurus rewind` can't reach them, and an open window keeps
  them until you take them back with ✕. They quote the line they're about, so
  the model can at least tell the line is gone.
- `backlog` **A turn that changed nothing can't be reviewed.** Reviews hang off the
  Changes drawer, which lists the turns that changed files, so a turn that
  only *said* something ("I couldn't, because…", "it's already correct") has
  nowhere to be reviewed from, though its claims are exactly what a review
  now checks. Reaching one needs an entry point on the conversation itself,
  not the drawer.
- `limit` **A review sees at most 24 KB of diff, and at most 160 lines of any one
  file.** The per-file cap is `FileDiff`'s own. The total is the reviewer's,
  and it keeps whole files instead of cutting one mid-hunk, because a diff
  that stops in the middle reads as a change that ends there. Everything left
  out is named in the report, not dropped. A single file over the cap is
  still reviewed whole, because refusing the largest turn means refusing the
  one most worth reviewing. A turn past both caps gets a partial review that
  says which parts it covers.
- `limit` **A review costs a model round trip, on your own provider.** It's a button
  that takes a minute on a local model. Asking again about the same diff,
  claims, and model returns the review already made, and says when; **Review
  again** (`--again` in the CLI) pays for a new one. It's deliberately not a
  roster line the model can
  reach. A `reviewer` sub-agent would add a line to every request's
  spawn-tool description, charging every conversation for a button pressed
  once an hour. The trade is that the model can't decide to review something
  on its own. Only you can.
- `limit` **A finding is found by its shape.** The reviewer is asked to number its
  findings, and the drawer cuts the review at its top-level list items. A
  model that answers in paragraphs gets one **Fork with this review** for the
  whole of it, and one that puts two findings in one item gets one button for
  both. Each list item in the claims section gets a button too, which is what
  you want for a contradicted claim and harmless for a supported one.

## Conversations, turns and forks

- `limit` **A record written straight onto a torn line stays lost.** Taurus now starts
  a new line after a tear, so this can't happen again. But a transcript an older
  build appended to may already hold a torn fragment and a whole record on one
  line, and that line is dropped on load like any other it can't parse. Getting
  the record back would mean guessing where the fragment stops, and nothing does.
- `backlog` **A conversation open in two places is saved by the first one to write.**
  When the CLI resumes a conversation the app has open, or two windows hold
  one, each appends from where it loaded. So a transcript with lines a window
  didn't write is left to whoever wrote them, and that window stops saving to
  it rather than splicing two continuations into one history that loads as
  neither. What it says after that is in the window and not on disk, and the
  only sign is a line in the log. Reopening the conversation picks up the
  saved half. Saving it as a conversation of its own instead would keep both,
  and it's a change to how a log is named.
- `limit` **A turn dies with the process.** It survives everything inside the window —
  a reload, a switch to another conversation, the conversation being closed —
  because the turn belongs to the conversation rather than to the call that
  started it. It does not survive the app going away. Quitting, a crash, or a
  machine going to sleep stops it where it is.

  What that costs is small and said out loud. A round's calls are written down
  before they run, so reopening the conversation shows which ones were running,
  marked "outcome unknown", and offers **Continue**. Nothing is replayed: a
  `write_file` that landed or didn't is a change only the files can confirm,
  so the model is told to check before doing it again. See
  [Picking up a turn Taurus stopped in](working-with-it.md#picking-up-a-turn-taurus-stopped-in).

  Three things are still lost. Whatever a `run_command` changed while it ran
  isn't in the checkpoint log, because the sweep that records it happens when
  the command finishes. Background delegates die with the turn, and their
  reports with them. One working in its own copy keeps its work: the next start
  saves what it had changed as a run to apply or discard, but the report it
  would have written is gone. And the turn doesn't pick itself up: continuing is always
  a click, because a conversation reopened days later is one to read before
  anything runs in it again.
- `limit` **What a turn kept for a window that wasn't watching is capped.** Reopening a
  conversation mid-turn reads the transcript, which is complete to the last
  recorded round, and the harness replays the round in progress on top of it.
  That replay is held in memory and capped at 256 KB of text.

  A round that says more than that — a reasoning model thinking at length, a
  tool returning something large — loses its oldest part, and a window
  attaching afterwards says so where the gap is instead of quietly beginning
  mid-sentence. Reopening again once the round is recorded reads all of it from
  the transcript. The cap only ever costs what is on screen, never the record.
- `limit` **Searching a conversation reads every transcript, every time.** There's no
  index. What makes that affordable is the file's shape, not a structure kept
  beside it. A transcript is JSONL, so if its bytes don't hold the query, it
  can't hold it once parsed either. A conversation that doesn't match costs
  one read and nothing else. Measured on sixty-one real conversations across
  every workspace, a whole-history search is about 110ms. That's why the
  palette debounces instead of searching per keystroke, and why its two local
  groups answer first while this one fills in underneath. It grows linearly
  with how much you've said. An index would need a rule for when to rebuild
  it, and a stale index that quietly stops finding last Tuesday is worse
  than a search that takes a tenth of a second. See
  [Finding a conversation](working-with-it.md#finding-a-conversation).
- `limit` **The search is literal, and it doesn't read tool calls.** No regex, no
  fuzzy matching, no stemming: `banner` doesn't find `banners`. It reads
  prose only: what you typed and what the model wrote back, not a tool's
  arguments or its results. That last part is a decision, not an omission,
  and it's what makes the results usable. Tool results are file contents and
  build logs, so including them would match nearly every conversation for
  nearly every query. The cost is real, though. Something that only ever
  appeared in a file the agent read isn't findable here. For that, `grep`
  over `~/.taurus/sessions` is the honest answer.
- `limit` **A search hit is found again by text, not by position.** The search
  reports which message matched. The app throws that away and looks for the
  words again in what's on screen. The two don't count the same things (a
  turn folds a prompt, an answer and a run of tool calls into one card), and
  looking again is simpler and also right for a conversation compacted since.
  The cost is the case where the hit was summarized away: the conversation
  opens, nothing is marked, and nothing says why. It also marks the *first*
  turn holding the words, not the one the search found. The two differ when a
  conversation says the same thing twice.
- `limit` **One message can be typed ahead, not a list of them.** Press Enter during a
  turn and the message is held and sent when that turn finishes. A second one
  typed ahead replaces the first instead of joining a queue. That's a
  decision. The composer is one box, with no way to see three pending
  messages, reorder them, or edit the second one. A queue would be state the
  app holds and you can't inspect. The cost is that a real list of
  follow-ups has to be sent one at a time.
- `limit` **"Edit" on a question re-asks it; it does not rewind the conversation.**
  The button puts a sent message back in the composer. The original stays in
  the transcript, along with whatever it produced. A true edit would mean
  truncating the conversation at that turn: dropping the later messages from
  the transcript on disk and from the model's next request. That's a
  different feature with a different failure mode, where a mis-click
  discards an hour of work. What's here instead is a fork: **Edit in a fork**
  beside **Edit**, and **Fork here** on a turn in the Changes panel, start a
  new conversation from before the question, with it back in the composer, and
  keep the original whole. See [Forking a turn](safety.md#forking-a-turn).
- `limit` **A conversation recorded before turns had ids can't be forked.** Its
  checkpoints can't be matched to its transcript, so there's no telling where
  to cut the copy. `taurus fork` says so, and `taurus rewind` still works on
  it.
- `backlog` **Two branches of a conversation can't both have the workspace.** A folder
  has one copy of each file, so a fork sets the original's files aside and
  switching swaps them. Working on two attempts at once would need a second
  copy of the folder. Delegates that write now get one (a git worktree), but a
  fork doesn't use it yet, so running several models from one fork point side
  by side isn't possible: each is its own fork, tried one at a time.
- `limit` **A comparison counts tokens, not money.** What a branch spent is the
  difference between two running totals in its transcript, so it's tokens in
  and out. Pricing differs by provider and isn't recorded with them, and a
  branch that changed model partway has no single price to apply.
- `limit` **A comparison's reviews are the ones already made.** It lists which of a
  branch's turns have a kept review, and doesn't run one. A turn changed by
  hand after its review was made still shows that review.
- `limit` **Ignored directories and `.git` are shared between branches.** A switch
  puts back what the branches' turns recorded, which is everything a rewind
  covers and nothing it doesn't. A `target/` built on one branch is still
  there after switching to the other, and a commit one branch made stays in
  `HEAD`. Run the build again, and see the warnings the plan gives for
  commits.
- `limit` **A "try again" is a resend, not a resume.** The harness can't pick a turn
  up partway, so retrying a turn that died runs it from the top. If the turn
  had already written files before it broke, those writes stay. Both turns
  are in the checkpoint log and either can be rewound. That's the honest
  arrangement, not the convenient one: folding them together would leave a
  rewind that undoes twice as much as its label says. A turn Taurus itself stopped in
  (a quit or a crash, not an error) is the one case that is resumed: see
  *A turn dies with the process*.

## Plans and memory

- `limit` **Nothing makes a model write a note.** `remember` is offered and the prompt
  says when to use it, and that's as far as the harness's leverage goes: the
  same limit `update_plan` has, for the same reason. A model that finishes a
  long piece of work and just answers leaves nothing behind, and the next
  conversation starts blank. Forcing a note every turn would spend an
  iteration on the many turns with nothing worth carrying, and fill the
  drawer with notes nobody needed.
- `limit` **A note isn't checked against the workspace it describes.** It says what
  was true when it was written, and nothing revisits it. A note about a
  branch that has since merged, or a file since deleted, goes into every
  later conversation just as confidently as one that's still true. The prompt
  says so plainly, which puts the judgment on the model, where it has to be.
  The Memory drawer is where you remove a stale one. Expiring notes
  automatically would need a model of what each note is *about*, which is a
  bigger claim than a line of prose supports.
- `measured` **Relaying a long turn is off by default, because it isn't proven yet.**
  `context_strategy: relay` hands a turn that outgrows its window to a fresh
  context with a brief, instead of summarizing. It was measured on one long
  task (`cargo run -p taurus-host --example relay`: eight Python functions,
  25 tests) on `ornith-1.5:9b` at a 20k window, two runs per strategy,
  alternating:

  | strategy | tests passing | rounds | summaries | handovers | input tokens | time   |
  |----------|---------------|--------|-----------|-----------|--------------|--------|
  | compact  | 18, 20        | 53, 60 | 9, 2      | 0, 0      | 499,882 mean | 43 min |
  | relay    | 21, 21        | 60, 58 | 0, 0      | 3, 6      | 594,425 mean | 48 min |

  Relay passed more tests on both runs, and it spent about a fifth more input
  tokens and a tenth more time doing it. No run under either strategy
  finished the task. Two runs each is too few to call the difference, so
  it stays a switch. One of the nine handovers went out without notes,
  which is the fallback doing its job. Three more limits:
  - At a 12k window, this model ends on `MaxTokens` in its second round under
    either strategy, before the window fills once, so the comparison needs
    about 20k.
  - The 50%-of-window threshold for an early handover is a starting value.
    The live check doesn't separate early handovers from full-window ones,
    so this measurement can't tune it.
  - The notes request, like the compaction summary, sits outside the turn's
    token accounting, so neither row's input tokens include it. A handover
    drops earlier turns of the conversation too. The model's notes carry
    what matters from them, and a continued turn's brief can't repeat the
    original request, because that turn's message is the harness's own
    "carry on" prompt.
- `limit` **Nothing makes a model plan.** `update_plan` is offered and the prompt says
  when to use it, and that's as far as the harness's leverage goes. On a
  five-step mechanical task, neither `qwen3.6:27b` nor `qwen3.5:9b` called it
  unprompted. Both just did the work. So the feature earns its keep on long,
  exploratory turns where drift really happens, and on models that follow the
  instruction. Forcing a plan on every multi-step request would spend an
  iteration and a card on turns that never needed one.
- `limit` **A plan can still end in progress — but not silently.** A model that
  finishes the work and goes straight to its answer can leave a step reading
  `[>]` that's actually complete. The pinned panel keeps that stale version
  where you can't miss it. The harness can't decide a plan is finished, so it
  does the one thing it can. When the model tries to end the turn with steps
  open, it's asked once to send the list back closed, and the turn continues.
  That's the same lever as the verify nudge, with the same limit. A model
  that answers without calling `update_plan` gets to stop, and the panel
  clears on the next request.
- `limit` **A plan is rebuilt from the transcript, not saved on its own.** The board
  is held per conversation in memory. Reopening a conversation, after a
  restart too, replays the model's accepted `update_plan` calls and your edits
  in the order they happened, and puts the result back on the board. A call
  the harness refused is skipped, because it never reached the board either.
  There's no separate plan file that could disagree with the calls that made
  it.
- `limit` **An edit is by step text, not by step.** Steps have no ids, so rewording
  one is the old text removed and the new text added, and that's what the
  model is told. An edit made in the middle of a round is placed just before
  that round's messages when the conversation is reopened, because the round
  isn't on disk yet when you save. And if the model rewrites the plan while
  you're editing, your edit isn't merged into the new list. You start again
  from the current one.
- `backlog` **ACP can't approve a plan.** In an editor, Plan is a session mode,
  and the editor's picker is the whole interface: there's no Approve, and no comments on steps, so
  approving is switching back to Default and asking for the work in the next
  prompt. Taurus doesn't announce a mode change of its own, because it never
  makes one. See [Plan first](working-with-it.md#plan-first).
- `limit` **A mode switched in an editor mid-turn is saved only when the turn
  ends.** Over ACP the transcript belongs to the running turn, so a switch
  to or from Plan made during one is written down once it finishes. A
  process that dies before then reopens the conversation in the mode it
  was in when the turn started.
- `limit` **A planning turn can't run commands, read-only ones included.** `git log`
  or `cargo metadata` would often help a plan, and `explorer` goes without
  them for the same reason: a command can't be classified as harmless with
  the confidence this needs. An MCP tool is out too, because MCP tools are
  marked as running programs whatever they actually do.
- `backlog` **Only the desktop app edits a plan.** The CLI has no way to make an edit.
  It does honor edits made in the app when it resumes the conversation, since
  it rebuilds the plan from the same transcript.
- `limit` **Whether a carried plan still applies is the model's call.** The harness
  clears a finished plan and labels an unfinished one as belonging to an
  earlier message. It can't tell whether a follow-up continues the task or
  changes the subject. So a model that ignores the label works the old
  checklist against the new request.

## Sub-agents and delegates

- `backlog` **A delegate's copy of the workspace has limits.**
  - It needs git. A folder outside a repository, a repository with
    submodules, and one whose `.gitattributes` names a filter (Git LFS
    included) don't get a copy, and their writers run one at a time in the
    workspace.
  - A command somebody approves runs without the write deny-list, in a copy as
    anywhere, so an approved `cp` can still write into your workspace. A
    command a standing grant covers can't, on macOS and Linux. Windows has no
    deny-list at all, so there, only the file tools hold a delegate to its
    copy. The Linux side hasn't been run on a real Linux machine by us.
  - A copy starts without the build artifacts and dependencies your folder
    has (`node_modules`, `target/`), unless `.worktreeinclude` lists them. A
    delegate that has to build pays for the first build again. There's no
    setup step that runs in a new copy yet.
  - Two delegates editing the same file in their own copies each apply
    cleanly only if the second merges with the first. When they overlap, the
    second is refused with the file named, and it has to be redone or applied
    by hand.
- `limit` **A sub-agent's answer is summarized, not streamed.** In the transcript, that
  is. The parent asked for a conclusion, and inlining a second conversation
  into the transcript is what delegation exists to avoid. Everything else
  streams to **Agent activity**: the delegate's calls, its prose, and its
  reasoning, as it works (see
  [Watching delegates work](capabilities.md#watching-delegates-work)). The
  card shows its round and its last few calls.

  A conversation you reopen is read back from each delegate's own
  transcript when you open the panel: its rounds, its calls and how they came
  out, and what it wrote. Two things aren't in a transcript, so they aren't
  there: how long each call took, and what the delegate spent. Its bar on the
  timeline runs from when its transcript was started to when it was last
  written. A delegate recorded by an older build, which didn't note the call
  that started it, shows only its report.

  You can still read it afterwards. Every delegate keeps its own transcript
  beside its parent's, written as it runs. The delegation card opens it in a
  drawer while the call is running or long after it's finished.
  `taurus sessions --agents <ID>` lists them in the CLI. The CLI prints where
  they are instead of rendering one, because the terminal has no second pane
  for a conversation inside a conversation.

  A reopened conversation's cards open their transcripts too. Each delegate
  records the call that started it, and reopening matches them back up. A
  delegate recorded by an older build didn't keep that, so its card has
  nothing to open. Its file is still there, and `--agents` still lists it.
- `limit` **A custom agent's roster is frozen for the turn, on purpose.** The set of
  sub-agents is snapshotted when a turn starts, so an agent file saved
  mid-turn isn't visible until the next one. That's all. The directories are
  checked at every turn boundary and rescanned when anything in them changed,
  so a new agent is available on your next message, without a reload or a
  trip to the drawer. The freeze is the feature: a turn has to delegate
  against the roster it started with. That's why there's no file watcher
  here, and it isn't a missing piece. The blind spot in *A change that moves
  neither length nor timestamp is invisible* applies to this check too.

  One surface lags on purpose: the `/` command *menu* lists the last scan. It
  redraws on every keystroke, and taking config locks there is how a reload
  deadlocks against typing. Typing the name in full works immediately. The
  menu re-reads itself whenever a rescan changes how many skills or agents
  there are: when a message finishes, when a drawer opens, or when you come
  back to the window. See [Sub-agents](capabilities.md#sub-agents).
- `limit` **A proposed agent's system prompt is reviewed by eye, and nothing else.**
  `propose_agent` checks the shape: the name, the description, the tool
  scope, and whether it duplicates an existing agent. But the prompt itself is
  prose, and it will steer a delegate on every future turn. `propose_skill`
  has the same exposure and the same answer. The card shows the prompt in
  full, unelided and editable, and nothing is written until you approve it.
  Nothing checks what it says. See [Sub-agents](capabilities.md#sub-agents).
- `limit` **An agent's tools narrow what it's offered, not what it may do.** Every
  call a child makes goes through the same permission engine as the parent's,
  so `tools:` is a scope, not a sandbox. A per-agent permission policy would
  be a second thing to keep in step with the first, and there isn't one.
- `limit` **`/best-of` compares what was kept, not how it was got.** The diffs are
  read, and each report says whether its delegate built and tested. Nothing
  runs the tests again in each copy before the comparison, because the copies
  are gone by then: each is a commit once its delegate stops. A run worth
  trusting more than its report says can be applied and tested, and rewound.
- `limit` **The models in a `/best-of` share the machine.** On one local GPU, two
  local models run one after the other at best, and a run's time says more
  about the queue than the model. Mixing one local model with hosted ones is
  where it pays.
- `limit` **A `/best-of` run's model name isn't checked until it starts.** The
  provider is: a provider with no key, or a name within two letters of a
  configured provider's id (`anthropc/…`), is refused before any copy of the
  workspace is made. A typo in the model itself fails that one delegate, with
  the backend's own error on its card, because only the backend knows which
  models it has. A prefix nowhere near a provider's id is read as part of a
  model name on the conversation's provider, for the reason
  [One task on several models](capabilities.md#one-task-on-several-models)
  gives.
- `limit` **The comparison is the conversation's model's judgment.** The table and the
  recommendation are written by whichever model the conversation is on,
  reading diffs that may come from models stronger than it. The diffs are
  there to check it against, and the choice is still a button you press.

## Hooks, plugins and skills

- `limit` **A hook can refuse a tool call but can't approve one.** There's no `allow`
  verdict, so a hook can't skip a permission prompt the way hooks in some
  other harnesses can. That rules out "approve every `git status` for me", and
  the trade is deliberate. A hook that could approve would make `hooks.json` a
  second permission surface, trusted exactly as much as `permissions.json` and
  kept in step with it. As it is, adding hooks to a machine can only shrink
  what it will do, and that's what lets Taurus honor a project's hook file
  at all. This covers the narrowing use: "never let it force-push". See
  [Hooks](configuration.md#hooks).
- `limit` **A hook that can't run blocks the call.** A missing program, a crash, or a
  timeout denies the call on the two events where there's still something to
  deny. So a typo in `hooks.json` stops every call it matches until you fix
  it, and a syntax error or a bad entry in that file, or in a plugin's hooks
  file, stops every call and prompt. That's intended, not an oversight: a guard that treats its own breakage
  as approval stops guarding at the one moment it matters. But it does mean a
  hook can break a working setup, which a purely observational one couldn't.
  `taurus hooks check` names the entry and the field. Settings › Hooks has a
  button beside the problem that opens the file in the canvas, and so does the
  refused message, unless the file belongs to a plugin.
- `limit` **Hooks aren't told about a delegate's turn boundaries.** A sub-agent's tool
  calls go through the same `pre_tool_use` and `post_tool_use` hooks as the
  parent's. The context is shared, which stops a delegate routing around a
  guard. `user_prompt_submit` and `stop` fire for the conversation, not once
  per child. From the outside a delegation is one tool call, and firing "the
  turn ended" four times for one turn would break any `stop` hook that
  counts. A review of a turn is treated the same way. Covering it properly
  needs an event pair of its own, and nothing needs one yet.
- `backlog` **Plugins come from a folder or a git URL, not a marketplace.** There's no
  catalog to browse, and Claude Code's `marketplace.json` is only read to say
  what's in it. A plugin in a subfolder of a repository is added by its GitHub
  or GitLab `…/tree/<ref>/<path>` address, whose ref has to be one segment;
  Claude Code's npm and archive sources aren't fetched. See
  [Plugins](configuration.md#plugins).
- `limit` **Hooks from other agents run with Taurus's rules, not theirs.** A Claude
  Code, Codex or Copilot hook that breaks on a tool call refuses the call,
  where its own agent would carry on. `allow` permits nothing, `ask` refuses,
  and a `Stop` hook can't keep a turn going. Background hooks and events
  Taurus doesn't have (`SessionStart`, `PreCompact`, `SubagentStop` and the
  rest) are listed on the plugin and don't run. A post-tool hook isn't told
  the tool's result, only that it succeeded or failed. See
  [Hooks from Claude Code, Codex and Copilot](configuration.md#hooks-from-claude-code-codex-and-copilot).
- `limit` **Only a plugin's hooks are translated.** A project's
  `.claude/settings.json`, `.codex/hooks.json` or `.github/hooks/` isn't read.
  Each would be another tool's config starting to run programs in Taurus, so
  it would need its own switch and its own line in the trust prompt.
- `unverified` **Copilot's own hook format has run only against fixtures.** No Copilot
  plugin with hooks was at hand to run, so its `toolArgs` names (`path`,
  `old_str`, `new_str`, `file_text`) follow Copilot's documentation. Claude
  Code's format, which Copilot also reads, has run against real Claude Code
  and Codex plugins.
- `limit` **Parts of a Claude Code plugin have nothing here to run them.** Its LSP
  servers (Taurus runs its own, from `lsp` in settings), output styles, workflows, themes, monitors, UI `modules`, `bin/` on `PATH`, a
  plugin's own settings, `userConfig` and dependencies. Each is listed on the
  plugin by name, with why. A plugin's `commands/` aren't on that list: each
  file in them runs as a one-file skill named `plugin:file`, the way Claude
  Code folded its commands into skills.
- `limit` **An installed plugin's skills and agents aren't edited in place.** Their
  files are replaced on the next `update`, so an edit would be lost later. The
  drawers copy one into your own folder under its own name instead. A plugin
  you made has no source and nothing updates it, so its parts are edited in
  place.
- `limit` **The skill editor makes new skills. It doesn't change existing ones.** A
  skill is changed by opening its `SKILL.md` in the canvas, because a form
  would drop frontmatter keys it doesn't model. For the same reason the editor
  writes no scripts or reference files: those are added beside `SKILL.md`
  after it's saved.
- `limit` **Taurus doesn't delete another tool's skills or agents.** A file in
  `.claude`, `.agents` or Copilot's folders can be opened and copied from the
  drawers, but deleting it is left to you, where it lives.

## MCP servers

- `limit` **A plugin's OAuth client is signed in without a secret.** Taurus uses
  the `clientId` and `callbackPort` a plugin's server names, as Claude Code
  does. Claude Code keeps the client's secret in its own keychain rather than
  in the plugin, so there's nothing in the plugin for Taurus to read. A server
  whose client needs a secret is added to your own `mcp.json` with
  `oauth.clientSecret`. See [Signing in](configuration.md#signing-in).
- `unverified` **A named authorization server has run only against a mock server.**
  `oauth.authServerMetadataUrl` and `oauth.scopes` are read, and the tests
  sign in through a loopback stand-in that publishes its metadata somewhere
  discovery wouldn't look. The run it needs: a real server that can't be
  discovered from, signed in once and then reconnected after its token
  expires, so the refresh goes through the named document too. See
  [Signing in](configuration.md#signing-in).
- `unverified` **The fixed `localhost` callback has run only against a mock server.**
  A client the entry names is sent back to `http://localhost:<port>/callback`,
  which is what Claude Code registers, while Taurus listens on 127.0.0.1
  only. A browser that resolves `localhost` to `::1` first should fall back.
  The run it needs: a real plugin server with a fixed `callbackPort`, signed
  in from Chrome, Safari and Firefox.
- `limit` **The agent won't install an MCP server for you.** `draft_mcp_server` hands
  back an entry, and adding it is up to you, in the MCP panel or in the file.
  The command line is all a review could show, and it doesn't say what the
  program does. So this is a limit, not a to-do. The catalog behind
  **Browse servers** answers the same argument from the other end. The review
  happens once, in a commit, against the source. A person can do that
  properly; a model emitting a package name at runtime can't. See
  [MCP servers](configuration.md#mcp-servers).
- `limit` **A switched-off server's cost is only as fresh as the last time it ran.**
  The panel prices it from what it listed when it last connected, and says
  when that was. A server that has never run here, or whose command or URL has
  changed since, shows nothing, because the only other way to know is to start
  it. A server whose tool list changed without its entry changing, such as an
  `npx` package that updated, is priced from the old list until it runs again.
  The panel's figures are estimates at four characters a token, like every
  other token count outside the **Billed** row. `taurus mcp cost` measures the
  real figure for one running server by asking the backend, and spends a few
  small requests doing it. See
  [The MCP panel](configuration.md#the-mcp-panel).
- `backlog` **Taurus speaks the tools and prompts halves of MCP and none of the rest.**
  A server's tools are found, namespaced and offered to the model, and its
  prompts are slash commands. Its *resources* and *roots* aren't asked for.
  Nothing listens for `notifications/tools/list_changed` or
  `notifications/prompts/list_changed`, so a server that gains a tool or a
  prompt mid-session isn't noticed until the next Reconnect. The two requests
  a server can make of the client, *sampling* and *elicitation*, go
  unanswered. So does a prompt that asks for more input before it answers,
  which fails and says why. Only the text of a prompt is sent: an image or
  resource in it is named, not attached. Roots are the one worth having next,
  because a filesystem server told once where it may look beats one told
  again on every call.
- `limit` **A server that dies stays down until you press Reconnect.** The first
  call that finds it gone marks it red in the panel and takes its tools out
  of the model's list, as a disconnect would. A turn already under way keeps
  the tools it started with, and a call to one says the server isn't running
  and Reconnect is the fix. Taurus doesn't restart it automatically. A
  server that dies on startup would restart in a loop, and nobody has
  written a policy for when a crash is worth retrying.
- `limit` **A server that hangs isn't marked dead, only the call is.** The line is
  drawn at the transport. A closed pipe or a dropped connection means the
  server is gone, and the panel says so. A server that ignores a request for
  two minutes may well answer the next one, so its card is left alone and
  only the call fails. That's a judgment, and it can be wrong in one
  direction: the panel can look healthier than the server is.
- `limit` **A token for a project's own program is stored in plain text.** A saved
  credential never reaches a stdio server defined in a project's `mcp.json`,
  by design, so a token typed for one is written into that file as typed, and
  the catalog asks you to confirm first. Everywhere else, a typed token goes
  to the keychain. The way to keep one out of a project file is to define the
  server in your own `~/.taurus/mcp.json`, or name a `${VAR}`. See
  [Saved credentials](configuration.md#saved-credentials).
- `backlog` **A sign-in needs the authorization server to register Taurus on the spot.**
  OAuth works through dynamic client registration (RFC 7591): Taurus asks the
  authorization server for a client id when you press Sign in. The current
  specification prefers a Client ID Metadata Document instead, which is an
  HTTPS URL the authorization server fetches to learn about the client. A
  desktop application has nowhere to host one, so that route is closed until
  Taurus has a published document to point at. A server that offers neither
  takes a client id issued through its developer console as `oauth.clientId`
  in `mcp.json`. If it also issues a plain token, the HTTP form takes it.
- `limit` **Signing out is local.** It removes Taurus's copy of the tokens from the
  keychain. The grant itself lives at the authorization server. It stays
  there until you remove the application in that provider's own settings,
  the only place it can be revoked. The panel says this instead of implying a
  revocation it can't perform.
- `backlog` **Scope step-up isn't wired to anything.** When a server answers a tool call
  with `insufficient_scope`, that error surfaces as the call failing. The
  library underneath supports re-authorizing for a wider scope. What's
  missing is the decision it needs: asking somebody mid-turn to widen a grant
  is a permission prompt of its own, and it isn't built.
- `limit` **The catalog is a snapshot, and it's small on purpose.** Around a dozen
  entries, shipped in the binary, all first-party: the MCP project's own
  reference servers, plus GitHub's and Brave's. Nothing third-party is
  listed, because a third-party package name is exactly what
  `draft_mcp_server` refuses to ask anybody to approve. It goes out of date
  between releases, and the panel says when it was last checked. It can't
  break a working setup: an install copies the entry into `mcp.json`, and the
  catalog never reads it again. A registry search would fix the staleness
  and bring back the unreviewed-package problem. If one is added, it'll be
  marked as such and land in the manual form, not the guided one.

## Language-server checks

- `limit` **Only the file tools' writes are checked.** A `sed -i`, a formatter or a
  script the model ran changes files no language server is asked about, and
  so does a canvas edit. The model hears about those when it builds.
- `limit` **A check is of one file, after one write.** What the server says about the
  file just written is reported. An edit that breaks a *different* file, by
  renaming a function its callers still use, is only caught when one of those
  callers is written or the build runs. The server knows about the callers
  that are open, and may have published about them, but only the file just
  written is reported, so one edit's result doesn't list another file's
  older problems.
- `limit` **A server that publishes in stages may be caught partway.** After the
  first answer about a file, a check waits 400 ms for a later one, because
  several servers report syntax first and types second. rust-analyzer's
  `cargo check` pass usually takes longer than that, so what's reported is
  rust-analyzer's own analysis, which misses some errors only the compiler
  finds, borrow checking among them.
- `limit` **A delegate in its own copy of the workspace isn't checked.** Its writes
  land outside the folder the servers were started in, and checking them
  against the original project would report the original's state. They're
  left unchecked rather than checked wrongly.
- `limit` **One check at a time per server.** Two writes to Rust files at once wait
  for each other, because two checks would each wait out the other's answers.
  The wait counts against the same `timeout_ms`, so a write queued behind
  others gets whatever time is left, and no answer if none is.
- `limit` **A server that exits stays gone until the next reload.** Its first failure
  is reported to the model, once. It isn't restarted on its own, so a server
  that crashes on startup doesn't crash again on every edit. Switching folders,
  changing a setting, or trusting the workspace starts it over.

## Editors over ACP

- `limit` **The editor's MCP servers aren't started.** An editor can hand an agent MCP
  servers of its own in `session/new`. Taurus uses the ones in its own config
  and ignores those, rather than starting programs an editor named without
  them going through Taurus's trust prompt.
- `limit` **`ask_user` has nobody to ask in an editor.** ACP's way of asking a
  structured question is an optional capability few editors have, so a
  question the model asks there is answered "decide for yourself", as it is in
  a piped `taurus run`.
- `limit` **One folder at a time per `taurus acp`.** One host has one workspace.
  Sessions in different folders each run in their own, but not at the same
  time: a turn in a second folder waits until the turns in the first have
  ended, and the workspace is switched only then, so no running turn has its
  folder changed under it. Editors start one agent process per window, which
  is usually one folder anyway.
- `limit` **An editor that quits stops what it started.** Running turns are canceled,
  a permission question still waiting is answered no, and anything that
  hasn't stopped ten seconds later is dropped where it is. A command a turn
  left running in the background is stopped with it.
- `unverified` **Pasted images, the plan and reopening a conversation haven't been tried in a real editor.**
  `taurus acp` accepts ACP image blocks, sends each accepted `update_plan`
  list as a `plan` update, and answers `session/load` by replaying the
  conversation, tested against a scripted editor only. It needs a run in Zed
  with a vision model: paste a screenshot, and watch the plan view fill and
  clear across two turns, then restart Zed and reopen the thread from its
  history, checking the earlier messages, tool cards and plan come back and
  the next message carries on from them.
- `limit` **Taurus doesn't host other agents.** It's an ACP agent, not an ACP client,
  so it can't run Claude Code, Codex or Goose inside its own window with its
  own undo record. That's the other half of the protocol, and the larger one.

## Code search

- `limit` **A search during a long first index answers from part of it.** Past ten
  seconds `search_code` stops waiting and searches the files embedded so far,
  newest first, and says so under the results. That keeps the turn moving,
  but an answer in a file the index hasn't reached yet is a miss, and the
  model only has the note to tell it so. A search that joins a long refresh
  already running doesn't see files written after that refresh's scan until
  it finishes. The ten seconds, the 256-passage line for "won't finish in
  time", and the newest-first order are judgment calls, not measured against
  how people actually ask.
- `limit` **The index doesn't notice a file that changed without moving.** It compares
  length and modification time, like the sweep, and it's blind in the same
  place. A rewrite to the same length within one filesystem tick is
  invisible, and the stale chunk stays until something else about the file
  changes.
- `limit` **Semantic search is only as good as what ranks it.** `search_code` ranks by
  cosine similarity, and optionally by a reranking model over the top thirty
  of those. There's no keyword fallback and no blend with grep. A query that
  lands badly returns three confident near-misses. The tool says they're
  leads, not answers, and that's all it can do about it. Where you know the
  literal text, grep is exact and this is only close.
- `backlog` **Built-in search embeds on the CPU.**
  The models Taurus runs itself (**On this computer**) go through candle,
  which is pure Rust and builds on all three platforms. It has no GPU path
  here. The first index of this repository took about 29 minutes on an M4
  Max, against 9 through Ollama on the GPU. Closing it means candle's Metal
  and CUDA back ends, each its own build and test matrix, or onnxruntime,
  which ships as a C++ prebuilt with no build for Intel macOS.
- `measured` **Built-in search embeds on half the cores on Windows and Linux.**
  `embedding_threads` (0, meaning half, by default) sizes a rayon pool that
  candle's `gemm` multiplies run in. Candle's own element-wise pool stays at
  the physical core count, and on macOS Accelerate does the multiplies
  outside the pool on about one core, so the setting does nothing there.
  `TAURUS_EMBED_THREADS=n cargo test --release -p taurus-embed -- --ignored
  time_a_fixed_batch` (256 passages) on an 18-core M5 Max built without
  Accelerate, 2026-11-30, two runs each: all 18 threads took 57–74 s and
  425–435 s of CPU; 9 took 49–76 s and 288–355 s; 4 took 77–128 s. Wanted:
  a run on real Windows and Linux hardware on a quiet machine.
- `limit` **The rules for what isn't embedded only see names and first lines.** A
  vendored library copied into a folder with an ordinary name, like
  `src/lib/jquery.js` unminified, gets embedded; `.taurus/index-ignore` is
  the way to say so. A generated file is caught only by a marker in its first
  five lines, or Go's in its first forty, because a file that merely
  mentions a marker further down isn't generated. And as with git, a `!`
  line can't bring back one file inside a folder that's left out: `!vendor/`
  then `vendor/big/` is how to keep part of it.
- `limit` **Stopping a built-in index finishes the batch in flight.** Stop is raced
  against each request, so the index stops at once. But the embedding thread
  can't be interrupted mid-batch, so the CPU stays busy for the few seconds
  that batch takes.
- `backlog` **Reranking needs a second server, and most backends can't be it.** The
  `/rerank` route is Cohere's shape, not OpenAI's, and OpenAI has none to
  imitate. So it's served by llama.cpp started with `--reranking`, by
  text-embeddings-inference, by the hosted rerankers, and by almost nothing
  else. Ollama, where most local setups embed, has no such route at all.
  That's why `rerank_provider` is a setting separate from the embedding
  provider. The built-in engine embeds but can't rerank either, so with
  **On this computer** the reranker has to be one of your providers. Closing
  this properly means running a reranking model in-process too: the
  embedding half of that exists now, in `taurus-embed`.
- `limit` **A reranked score can't be compared to anything but its own result set.**
  Voyage and Cohere normalize to 0–1. llama.cpp returns the cross-encoder's
  raw logit, where negative values are ordinary. Taurus orders by it and never
  filters on it. It labels the column `relevance`, not `similarity`, so
  nobody reads the number as a cosine. But there's no way to make one
  backend's 0.82 mean the same as another's, and no threshold below which a
  result is known to be worthless.
- `measured` **Chunking for the index is a line window, and structure-aware chunking was
  tried and lost.** Forty lines with ten of overlap, in every language. The
  obvious improvement is to cut where a definition starts. The obvious
  objection is a grammar per language, a silent fallback for the ones you
  lack, and confident nonsense on a file half understood. That objection
  doesn't apply to reading *layout*, though. In every language a person
  writes by hand, a non-blank line at zero indent, after a blank line or
  after the close of what came before, starts a new top-level thing. Snapping
  a cut to the nearest one within twelve lines needs no grammar and has no
  second code path.

  It was built that way, and measured. On this repository, with fifteen
  questions and `nomic-embed-text`, line windows scored MRR 0.668 and put the
  answering file first 53% of the time. Structure-snapped cuts scored 0.598
  and 40%. Adding an embedded heading (the file's path and the definitions
  the chunk sits inside) scored 0.565 and 40%. Restoring the overlap that
  snapping drops recovered nothing (0.577), which rules out the obvious
  confound. The numbers are deterministic and reproduced exactly across runs.

  So it isn't shipped. If anybody wants to try again, `git show` on the
  commit before the one that reverted it is the implementation.

  What the measurement does **not** settle: fifteen questions is a small
  sample, one embedding model is one embedding model, and the corpus is Rust
  and TypeScript. A model that reads code structurally, or a workspace in a
  language where indentation carries more, could land differently. One thing
  it didn't isolate: snapping produces 13% fewer passages (4025 against
  4610). A corpus with more passages gives every file more chances to be the
  best match for something. The overlap control lengthened chunks instead of
  adding them, so that axis is untested.

  `cargo run -p taurus-index --example retrieval` is the gate, and re-running
  it is all it costs to argue with any of this. It has to be run the way that
  comparison was, though: scoring both things against one corpus in one
  process. The corpus is the working tree, and editing a doc page between two
  runs was measured moving MRR by 0.03. That's the size of the differences it
  exists to detect.
- `measured` **Reranking is off by default, because it measured worse.** The plan that
  added `rerank_model` said to beat cosine before turning it on by default.
  The retrieval harness (see *Chunking for the index is a line window*) now
  scores both orders in one run when
  `RERANK_URL` is set. On this repository, with `nomic-embed-text` embeddings
  and `bge-reranker-v2-m3` on llama.cpp, reranking lost:

  | | MRR | hit@1 | hit@5 |
  |---|---|---|---|
  | cosine (the default) | 0.540 | 33% | 80% |
  | reranked shortlist of 30 | 0.506 | 33% | 67% |

  It helped where the question was abstract ("deciding whether a cloned
  repository may configure the agent" went from 22nd to 10th). It hurt where
  the answer is one part of a large file ("shortening the older messages"
  went from 10th to 24th, in `agent.rs`). A cross-encoder judges the passage
  it's shown, and the best passage of a big file is often not the one that
  says what the file is for.

  This is the same small sample as the chunking result: fifteen questions,
  one embedding model, one reranker. A different reranker, or a workspace
  that isn't Rust and TypeScript, could land differently. So the setting
  stays, and the default stays empty. Run the harness with your own reranker
  before trusting it.
- `measured` **Built-in search defaults to CodeRankEmbed, because it measured best.**
  Measured 2026-11-07 with the retrieval gate on this repository: 17,275
  passages, every engine scored against the same corpus in one run, with each
  model's task prefixes. Times are an M4 Max; Ollama ran on the GPU, the
  in-process models on the CPU.

  | | MRR | hit@1 | hit@5 | first index |
  |---|---|---|---|---|
  | Ollama `nomic-embed-text`, no prefixes (as shipped before) | 0.426 | 20% | 80% | 524 s |
  | Ollama `nomic-embed-text`, prefixed | 0.535 | 33% | 80% | 570 s |
  | bge-small-en-v1.5, in-process | 0.428 | 27% | 67% | 836 s |
  | snowflake-arctic-embed-s, in-process | 0.394 | 20% | 73% | 794 s |
  | nomic-embed-text-v1.5, in-process | 0.535 | 33% | 80% | 1,781 s |
  | CodeRankEmbed, in-process | 0.752 | 67% | 80% | 1,757 s |

  The two small models weren't shipped. They're a quarter the download and
  no better than what search already had. In-process nomic matched Ollama's
  exactly, which is the check that candle computes the same network.

  It's the same small sample as the chunking and reranking results: fifteen
  questions, Rust and TypeScript, one machine. One question moves hit@1 by seven points, so
  MRR is the number to read. A workspace in another language could land
  differently, and re-running the gate is how to find out.

## Previews

- `backlog` **A preview picture is macOS only.** `look_at_preview` photographs the
  app's own webview cropped to the tab, through WebKit's snapshot API. On
  Windows and Linux the picture fails and the model has only the outline
  mode. Covering it means WebView2's `CapturePreview` and WebKitGTK's
  snapshot call, each behind the same `taurus-webshot` crate.
- `backlog` **A preview can't open an `https` dev server with a self-signed
  certificate.** The window's content policy allows `https://localhost`, but
  the webview refuses a certificate it doesn't trust and the tab stays blank.
  Vite's `basicSsl` and similar plugins make exactly that kind of
  certificate. Covering it means trusting a loopback certificate for the
  preview frame only, which needs care not to trust it anywhere else.
- `limit` **A preview can't open an IPv6 address.** A content policy has no way to
  name `[::1]`, so the tab refuses it. A server that prints `[::1]` or `[::]`
  is reported as `localhost`, which reaches it.
- `limit` **A preview tab isn't kept between launches.** The server that served it
  ended with the session that started it, and the address may belong to
  something else by the next launch.

## The canvas and editor

- `backlog` **The canvas shows one file at a time.** Files open in tabs, but there's no
  split inside the canvas, so comparing two side by side is still the terminal
  dock's job.
- `limit` **Only a link is a link.** A path written as plain text or in backticks,
  like `src/retry.rs:40`, isn't clickable; only a Markdown link opens the canvas.
  Turning every path-shaped word into a link would also catch ones that aren't
  paths. A link to a folder, or to a file outside the workspace, opens a tab
  that says it can't be read, because the canvas only opens workspace files.
- `limit` **The file finder lists at most 50,000 files.** The list crosses to the
  frontend as one message, so the walk stops at that count or after 5 seconds,
  and the finder says when it did. It matches names, not contents, and it only
  looks in the workspace. Personal skills and agents open from their drawers.
- `backlog` **A canvas edit is invisible to the Changes panel and to rewind.** The
  drawer shows what this *conversation* changed and the way back from it.
  Your own typing is neither, so git is the undo that covers it. A rewind
  does warn you now: each turn writes down a mark of the files it changed
  when it ends, and the plan names any file that no longer matches, before
  you press the button. What's missing is the other half: a canvas save
  recorded as a change of its own, listed in the drawer with a diff and
  undoable apart from the turns. That's a recorder for saves, and a place
  in the log for changes no turn made. See
  [What a rewind cannot put back](safety.md#what-a-rewind-cannot-put-back).
- `limit` **Typing the canvas couldn't save lasts only as long as the window.** Closing
  a file during a conflict or after a failed save keeps your text and brings it
  back when you reopen the file, but it's held in memory. Closing the window
  loses it.
- `unverified` **A file changed outside a turn is noticed through a folder watch
  that has only run on macOS.** Each file open in the canvas has its folder
  watched (`taurus_watch::Files`), and a change reloads the tab the way
  returning to the window does: a clean buffer takes it, unsaved typing gets
  the conflict bar, and the canvas's own saves change nothing. The folder is
  watched rather than the file so an editor that saves by renaming a
  temporary file over the original is still heard, which matters most on
  Linux. That case, and Windows, need a run: open a file in the canvas, save
  it from Vim and from a sync client, and see the tab update without leaving
  the window. A tab behind another still waits until it's brought forward.
- `limit` **Colors can be wrong in a file over 1 MB.** Up to that size the editor reads
  the whole file for every edit, so a comment or string that opens above the
  screen colors correctly. A larger file would lag on each keystroke (about 130 ms
  at 4 MB), so it's colored from the top of the screen. A long comment you've
  scrolled into can show the wrong way round. The text itself is never affected.
- `limit` **Languages are colored, not understood.** C and C++, C#, Java, Kotlin, Swift,
  Ruby, PHP, Lua, CSS, HTML and XML, SQL, Dockerfiles, Makefiles and config files
  join the earlier set, but the coloring is a shared scanner, not a parser. HTML
  gets comments and attribute values and not its tags, and a Lua `--[[` block
  comment colors only its first line.
- `backlog` **The editor folds nothing and has one cursor.** No code folding, no multiple
  cursors, no bracket matching. Each is a feature in its own right. Find and
  replace, with regular expressions, is built, and a pattern runs in the window
  as you type, so one that backtracks badly on a large file stalls the window
  until it finishes. The canvas
  shares its painted-textarea approach with the query box, so each would have to
  be built, not configured. That's the honest cost of not carrying a quarter of a
  megabyte of editor. If this list becomes the reason people don't use it, that's
  the evidence for importing an editor instead of growing this one.
- `limit` **Source view doesn't wrap, so long prose lines scroll sideways.** A
  paragraph written as one long line runs off the right edge of the editor
  instead of folding. That's a decision, not an omission, and it was made by
  photographing the alternative. A wrapped line takes more than one row, and
  a gutter has one number per row. With wrapping on, the numbers walked off
  their own lines at the first long paragraph, with 4 pointing at the second
  half of line 3.

  A wrong line number is worse than a long line, because everything else here
  speaks in line numbers. The model points with them, the selection reports
  in them, and the chip on the composer repeats them. Markdown you want to
  read has the preview, which wraps and is the mode built for reading. Fixing
  it properly means measuring every line's height. That gives up both the
  windowed painting and the arithmetic that makes the caret cheap.
- `limit` **Coloring code is a scanner, not a parser.** One walk serves every
  language, parameterized by how a comment opens, which delimiters quote a
  string, and which words are the vocabulary. That's enough to be right about
  ordinary code, but not about all of it. A construct it misreads is colored
  wrongly instead of reported, because nothing here could report it. It
  knows Rust, TypeScript and JavaScript, Python, Go, shell, SQL, JSON, YAML,
  TOML, C and C++, C#, Java, Kotlin, Swift, Ruby, PHP, Lua, CSS, HTML and
  XML, Dockerfiles, Makefiles, config files and Markdown. Everything else
  renders plain with its label intact. Growing the list is a `Grammar` each.
  HTML is where the scanner stops being enough: it colors comments and
  attribute values and leaves the tags alone, because a word-oriented
  scanner can't tell where a tag ends. Coloring tags would take a second,
  markup-aware scanner.
- `limit` **An intra-line diff mark is a trim, not a diff.** The common words at each
  end of a replaced line come off, and whatever's left in the middle is
  marked. That's one region per line by construction. So a line with two
  separate small edits is marked from the first to the last, including the
  unchanged text between them. Two cases decline outright instead of
  guessing. One is a line rewritten end to end, where marking almost all of
  it would look like a finding. The other is a run of removals answered by a
  run of additions of a different length, where pairing by position would
  mark the difference between unrelated lines. In all three cases the
  line-level `+` and `−` are still exactly right, which is why declining is
  affordable.

## Notes and sketches

- `limit` **A Mermaid fence draws two diagram types, and names the rest.** A
  ```` ```mermaid ```` block draws when it's a `flowchart`/`graph` or a
  `sequenceDiagram`. `classDiagram`, `stateDiagram`, `erDiagram`, `gantt`,
  `pie`, `mindmap`, `gitGraph` and the rest show as source, with a sentence
  naming what stopped them. That's the price of drawing these with the app's
  own two diagram engines instead of the Mermaid library (see
  [Notes](working-with-it.md#notes)), and it's the whole price.

  The library is 80 MB unpacked across d3, three cytoscape packages, katex
  and marked. It themes itself, loads its own fonts, and generates element ids
  per render that every screenshot would have to tolerate. The engines used
  instead already draw `show_flow` and `show_sequence`, in the app's palette,
  under tests that need no browser. If the named-and-refused list is what
  stops people using notes for diagrams, that's the evidence for drawing
  fences with the library instead of growing the reader.
- `limit` **The Mermaid library ships anyway, inside the sketch editor.** Excalidraw's
  own **Mermaid to Excalidraw** tool, which turns a diagram into shapes you
  can draw over, needs it and imports it lazily. It's 3.3 MB of the app's
  8.6 MB, measured by building with and without it, and it loads only if you
  use that tool. It can't be taken out cleanly. The tool's menu entry has no
  option to hide it and shares its only stable hook with the web-embed tool
  beside it, so removing the library would leave an entry that fails when
  chosen. A fence in a note is still drawn by the app's own engines. This
  changes the download size, not how a note looks.
- `backlog` **Every Mermaid diagram is laid out left to right.** `graph TD`, `TB`, `BT`
  and `RL` are read and drawn as `LR`, with a line under the picture saying
  so. Direction in Mermaid is presentational: the same nodes, arrows and
  labels either way. So this re-orients without losing anything. But `TD` is
  the most common thing people type, and the picture isn't the shape they
  drew. Stages as rows would be a second geometry for the layout engine, with
  its own routing for all four kinds of edge, not a flag on the existing one.
- `limit` **Thick and dotted links draw as ordinary lines.** `==>` and `-.->`
  are read, labels and all, and drawn as the same solid line as `-->`. Node
  shapes and the `--o`, `--x` and `---` ends are drawn as written. The line
  style says nothing a reader of the picture needs that the label doesn't, and
  a second and third stroke style would compete with the dash that marks a loop.
- `backlog` **A `Note over` or a block frame in a sequence diagram is dropped.** The
  messages inside a `loop`, `alt`, `opt` or `par` still draw, in order. The
  frame around them and its label don't, and the diagram says how many it
  left out. Activation bars are ignored silently. `show_sequence` already
  holds that a picture somebody reads once carries two kinds of arrow, not
  four.
- `limit` **Notes are files, so two people editing one is git's problem.** A note
  saves itself and refuses to overwrite a version it hasn't seen. That covers
  the case this app can see: you and a running turn. Two checkouts, or two
  windows on the same folder, meet in the file and get reconciled the way any
  other file in the repository does.
- `limit` **A version kept for a note you left lasts as long as the window.** Say you
  leave a note while it shows two versions, or while its last save is refused
  or fails. Your version is kept in memory, and the note is marked in the
  list until you open it again. Close the window first and it's lost. Writing
  it to disk instead would make a second copy of every contested note,
  somewhere nobody looks, outliving the question it was kept for.
- `limit` **A sketch's view stays on the machine you left it on.** Its zoom and
  scroll are kept in the app's own storage, not in the `.excalidraw` file, so
  the same sketch opens centered on another machine or after a fresh install.
  Saving the view in the file would make every pan a change to a committed
  file, and a conflict for two people looking at different parts of it.
- `limit` **A note links only within its own notebook.** A project note can't link to
  a global one, or the other way round: the link is a path to a file beside
  the note, and the two notebooks are different folders.
- `limit` **Chinese, Japanese and Korean text in a sketch isn't handwritten.**
  Excalidraw draws those scripts in Xiaolai, a 12 MB face. That's more than
  every other font, script and stylesheet in the app put together. It's left
  out, so that text draws in the system's own face instead. It still saves,
  exports and embeds.
- `limit` **A library from the public site can't be added with one click.**
  **Browse libraries** opens libraries.excalidraw.com in your browser, and
  its **Add to Excalidraw** button returns to excalidraw.com, not to the app,
  which has no address a browser can hand a library to. Download the library
  instead and put it at `~/.taurus/sketch-library.excalidrawlib`, which
  replaces what's there rather than merging with it.
- `limit` **A sketch has no export.** Excalidraw's Save to disk, Open and Export image
  are turned off. The file is the sketch, and a second way to save it would
  bypass the rule that no save overwrites a version it hasn't seen. Copy as
  PNG from a selection's context menu is Excalidraw's own and still there.
- `limit` **Renaming a sketch leaves the notes that embed it pointing at the old
  name.** The embed says the sketch isn't there, and the fix is one line in
  the note. Rewriting other notes to follow the rename would mean the app
  editing prose somebody else wrote.
- `limit` **The model can't see a sketch.** There's no picture of one to give it, only
  the scene. What reaches it is the text written on the sketch, through
  `read_note`, whether it's open on screen or embedded in a note. A sketch
  with no words on it tells the model only that it's there.
- `limit` **A global note written by the model can't be rewound.** It's outside every
  workspace, so the checkpoint recorder has nothing to copy it into. The
  permission prompt shows the diff, and that's all the safety there is.
- `limit` **Excalidraw roughly quadruples the download.** Without sketches, the app
  measured 1.8 MB without source maps. With them it's 8.6 MB. None of it is
  in the chunk that starts the app, which grew by 5 KB. All of it is fetched
  from disk the first time you open a sketch, not before. Of the increase,
  3.3 MB is the Mermaid library (see *The Mermaid library ships anyway,
  inside the sketch editor*), 1.7 MB is Excalidraw's font
  subsetting, 1.2 MB is the editor, and 0.4 MB is its fonts. Its fifty-two
  unused translations are replaced with empty modules at build time.

## Data

- `limit` **A query answers thirty rows, and that is a context limit rather than a
  reading one.** The model reads `query_data` results, and every row is paid
  for again on each later request of the turn. So the tool is shaped for
  aggregating. A query that wants a thousand rows should be writing a file.
  The pane has the same cap even though nothing there pays for context.
  That's the cost of one guarantee instead of two. The pane and the model go
  through the same call, and the alternative is a second limit that can be
  got wrong on its own. A result that hit the cap says so.
- `limit` **A refused query is refused by plan shape, not by intent.** `query_data`
  plans every statement and rejects it if the plan does anything but read.
  The match over plan kinds is written out in full, so a future DataFusion
  release that adds a writing statement fails to compile instead of being
  waved through. That doesn't cover a read that's merely *expensive*: a cross
  join over two million-row files is a legal SELECT. There's a 512 MB ceiling
  per query, so one of those fails instead of taking the app with it, and the
  tool is cancellable. But nothing estimates a query before running it.
- `backlog` **A recipe transforms; nothing here judges.** A recipe is a chain of SQL
  steps, so it can clean, filter, join, derive, and rank: anything SQL can
  express. It can't do anything that needs a *model*, like classifying a free
  text column into a taxonomy, extracting fields from a description, or
  embedding a column for a recommender. For anyone building a dataset for an
  agent, those are the whole reason the feature exists, and none of them is
  written. They need a different shape from a SQL step, because a judgment
  over a million rows is a bill. It should be sampled first, reviewed, and
  only then committed to the whole file. Adding one as another `-- step:`
  would skip exactly the gate that makes it safe to run. See
  [Recipes](working-with-it.md#recipes).
- `backlog` **What the Data pane was showing reaches the model but not the transcript.**
  A message sent from the pane carries the open dataset and the query box, so
  "this" has a referent. But it goes onto the prompt, not onto the
  transcript's copy of what was said. A `/command` expansion makes the same
  split, with the same consequence. A conversation reopened a week later
  shows "which category refunds most?" with no record of which dataset it
  meant. The chip above the composer makes it visible at the time, and the
  answer beneath usually names the dataset. That makes this bearable, not
  fine. Fixing it properly means a transcript entry that can carry more than
  text and images.
- `limit` **The turn strip says what's happening, not what was said.** It's one line
  above the composer while a turn runs in the Data pane, showing the running
  tool or the last sentence of prose. It isn't a transcript and can't be: a
  table or a chart has nowhere to go on one line. The question card matters
  most, because the turn parks and only you can unpark it. So it's called out
  instead of left to be inferred: the strip switches to a breathing mint ring
  and says *Waiting on your answer*. But you still have to give the answer in
  the conversation, and the strip can't show you the options.
- `limit` **The waveform's shape is the tool's category, which is coarser than the
  work.** Four shapes over six categories, and the categories are themselves
  a simplification. `grep` and `read_file` are both reads and draw the same
  sweep, though one is a search and the other isn't. Finer shapes would mean
  the harness classifying tools by something other than effect. Effect is
  what the categories exist to capture, and it's what the run header counts.
  The shape is a useful hint about the kind of work, not a readout.
- `backlog` **A query card stands alone, so a query-heavy turn is a stack of cards.**
  Any tool call that draws a view is left out of the folded run header.
  That's what stops a table getting filed under "6 steps · 11s" behind a
  disclosure triangle. `query_data` draws one, so a turn that asks six
  questions leaves six cards, not one row of six. Each is small and useful,
  but six in a column is more transcript than the turn is worth. The fix is a
  fold that can hold cards, which is a change to how a run is drawn, not to
  this tool.
- `limit` **Running a query from a card can disagree with the transcript above it.**
  The card carries the SQL and not the rows, on purpose: a remembered answer
  is the number that's right for a week and then quietly wrong. So
  **Run in Query** asks the files as they are *now*. If something has
  rewritten one since, the pane's answer and the model's sentence about it
  differ, with nothing saying why. That's the right way round, since the
  fresh number is the true one. But it's up to you to notice the
  disagreement.
- `backlog` **A recipe's steps can't be taken to the query box.** The pane shows every
  step's SQL when you open a recipe, and there's deliberately no button to
  run one. Every step reads from `input`, the rows the step before it
  produced, and no such table exists outside a run. Pasting one into the box
  gets `table 'input' not found`, which would be the button's fault, not
  yours. Making it work means materializing the chain up to that step, which
  is most of a run. The sample-then-commit gate a model step needs would cover
  it too; see *A recipe transforms; nothing here judges*.
- `limit` **The drafts these buttons write are a guess at the question.** "Add this as
  a step in a recipe" doesn't say *which* recipe, because the pane doesn't
  know. So the model asks, or picks, and either way it's a round trip you
  could have saved by typing four words. The button is a head start, not a
  complete instruction. That's why nothing is sent and the cursor is left at
  the end of it.
- `limit` **The query box's highlighting is a scanner, not a grammar.** It knows
  where a literal starts and ends, which is the half a regex gets wrong. It
  knows nothing about scope. The function list is a fixed set of the common
  ones, so a DataFusion function nobody thought of, and any UDF, draws as a
  plain identifier instead of a call. Nothing is *wrong* on screen when that
  happens. A word is just the wrong color, which is the failure mode a
  scanner is chosen for.
- `limit` **Completion knows the files, not the query.** It offers columns that exist
  in a loaded dataset, and a CTE's output columns don't. `WITH t AS (SELECT
  a + b AS total …) SELECT | FROM t` won't offer `total`, because knowing it
  exists means planning the query, which is the engine's job and a round trip
  away. Aliases are found by sweeping for `FROM`/`JOIN` and the name after
  it. So the subquery form `FROM (SELECT …) t` isn't matched either, and `t.`
  falls back to offering every column in the workspace. Both cases degrade to
  a longer list, not a wrong one.
- `limit` **The caret the completion list hangs off is computed, not measured.** The
  box is monospace and doesn't wrap, so the list's position is arithmetic:
  one cell width, times the column, plus the padding. A character that isn't
  one cell wide (CJK, most emoji) puts the list a few characters off for the
  rest of that line. The alternative is measuring a mirror element on every
  keystroke, which is a lot of DOM for a case that doesn't come up in SQL.
- `limit` **A selection in the query box shows as a block of color with no text in
  it.** That comes from painting the query on a layer behind a transparent
  textarea. The browser draws the selection on the real control, whose text
  is invisible. The highlight is tinted harder than the app's default to
  compensate. Fixing it properly means an editor component, which is the
  dependency the whole arrangement exists to avoid.
- `limit` **The tables panel is reference and nothing is clickable in it.** That's
  deliberate, not unfinished. Completion is how text gets into the box, and a
  second insertion route would be a second set of rules about where the caret
  lands. It does mean you still have to type a column you read there, and
  the first three letters are all that costs.
- `limit` **Identifier case is Taurus's own dialect choice, and a recipe carries it.**
  DataFusion lowercases an unquoted identifier by default, the way Postgres
  does. Taurus turns that off, so a column reported as `Material` is written
  as `Material`. That's the right trade for data whose column names come from
  a spreadsheet header, because it makes the tool's own output valid input to
  itself. But a recipe written here is *stricter* than the same SQL pasted
  into a database client, where `SELECT MATERIAL` against a lowercase column
  would work. Nothing warns you about that when you copy a recipe out.
- `limit` **A recipe's SQL is DataFusion's SQL, and that goes into your
  repository.** The engine sits behind a trait so the rest of the harness
  doesn't name it. But a recipe is a file with SQL text in it, so swapping
  engines would leave every recipe anybody wrote in a dialect nothing reads.
  That's a known cost. The alternative is an invented step language, which
  buys portability nobody wants with unfamiliarity everybody pays for. It's
  also the reason exactly one method on the trait writes. Nothing *tells* you
  a recipe uses something dialect-specific. A `row_number() OVER` is portable
  and a DataFusion-only function isn't, and nothing distinguishes them.
- `backlog` **A recipe writes one file, and there is no incremental run.** Every run
  reads the source from the beginning and rewrites the output whole. There's
  no "only the rows since last time", no partitioning, and no way to append.
  So a recipe over a growing export costs the whole export every time. Each
  intermediate step also spills to a scratch file. That keeps memory flat and
  the row counts exact, but a five-step recipe over a gigabyte does several
  gigabytes of temporary I/O. The scratch goes in the system temp directory,
  so a machine with a small `/tmp` is the case that fails. There's no setting
  to move it.
- `backlog` **Running a recipe from the pane asks nothing first.** The button carries
  the path it writes, and that's the whole of the consent, the same as the
  query box. `run_recipe` called by the *model* does prompt, and its prompt
  names the path parsed from the same file the run will use. Neither offers a
  preview of the output before it lands. There's no dry run, no "this would
  drop 380,000 rows, continue", and the per-step deltas arrive after the file
  is already written. A rewind undoes it, which makes that acceptable, not
  fine.
- `limit` **Writing or editing a recipe isn't rewindable.** The checkpoint sweep skips
  `.taurus`, so a turn that authors a recipe leaves nothing for
  `taurus rewind` to put back. Project skills work the same way, for the same
  reason: these are the instructions, not the output. The file a recipe
  *writes* is fully rewindable. Git is the undo for the recipe itself. That's
  an argument for committing recipes, and not much comfort before the first
  commit.
- `limit` **The list of loaded datasets doesn't travel with the repository.** It lives
  in `~/.taurus/data/<workspace>/datasets.json`, beside the transcripts and
  the search index, not in the project's own `.taurus`. That keeps loading a
  file from being a *write* to the workspace. Otherwise looking at a CSV
  would cost a permission dialog, a diff in the Changes panel, and a line in
  the next commit. The cost is that a teammate who clones the repository has
  to load the files again, which is one sentence to the agent. A recipe
  sidesteps this by naming its own files (`source: data/events.csv`, plus a
  `tables:` block for anything it joins against). That's what lets a
  committed recipe run on a fresh clone. A recipe that names loaded datasets
  instead doesn't, and nothing warns you which kind you've written.
- `backlog` **A profile can't be canceled, and it's read again whenever the file
  changes.** Once a file has been profiled, the result is kept against its
  length and modification time, the rule a page's row count follows, so going
  back to an unchanged file costs nothing. A changed one is read end to end
  again, and clicking away while that runs leaves it running to completion.
  Canceling means threading a token through the engine trait, which isn't
  written. A rewrite that keeps both the length and the time is missed, the
  blind spot every fingerprint here shares.

  What keeps this bearable is that a profile is the one thing that has to
  read everything. Loading reads a header, and paging counts a file once per
  version of it. A page deep into a CSV or NDJSON file still reads every row
  in front of it, because those formats have no index to seek by. Measured on
  an 80 MB file of two million rows: 14.1 ms for the first page and 16.3 ms
  for one at row 1,999,900, against 14.4 and 29.0 ms with every page counting
  the whole file again.
- `limit` **`.json` means newline-delimited JSON, not a JSON array.** A file holding
  one big `[ {...}, {...} ]` is refused with a message instead of read.
  Reading it would mean parsing the whole thing into memory before any of the
  streaming downstream could start, and that's the one shape of file this is
  meant to protect you from. Converting it is one `jq` line, and the agent
  can run it. There's no Excel reader either, and adding one is a dependency,
  not a design question.
- `limit` **A dataset has to sit on a local drive.** A file reached by its UNC name,
  like `\\fileserver\reports\q3.csv` or anything under a Windows share that
  hasn't been mapped to a drive letter, is refused when you load it. The
  message says to copy it into the workspace first. The engine addresses
  files by `file://` URL, a share becomes a URL with a *host* in it, and only
  the local filesystem is registered to serve one. Mapping the share to a
  drive letter is the workaround, and it's a real one. Serving
  `file://server/` properly means registering a second object store per
  share, which is more machinery than the case has asked for so far.
- `limit` **A nested column is counted and not described.** A list, a struct, or a
  map profiles as how many rows have one, and nothing else: no distinct
  count, no range, no common values. None of those has an answer until the
  column is flattened. The column is kept, not refused, so one nested column
  in an export doesn't cost you the other thirteen. Flattening is a
  transformation. A recipe can flatten one with an `unnest` step, and until
  somebody does, the profile says what it can.
- `backlog` **The grid doesn't sort or filter.** It pages, a hundred rows at a time, in
  the order the file is in. Sorting a million rows is a query, not a click.
  It has to go back to the engine, and the pane would need somewhere to say
  it's running one. Filtering is the same thing with a predicate. Both are
  worth having. The transcript's `show_table` sorts because its rows are
  already in the browser. These aren't, and pretending otherwise would sort
  the hundred rows on screen and call it sorted.

## The window and themes

- `limit` **There are nine window shortcuts and two more inside one dialog.** ⌘K and
  ⌘⇧P open the palette, ⌘P finds a file, ⌘N starts a conversation, ⌘L puts
  the cursor in the composer, ⌘B shows or hides the sidebar, ⌘⇧D starts
  dictation, ⌘, opens Settings, ⌃` shows the terminal, and ⌃R lists recent
  workspaces. That's the whole window list, and it's short on purpose. Every
  one is also a palette row showing the key it answers to, so the palette is
  where you discover them. Adding a tenth is cheap in a way adding the first
  wasn't.

  The permission dialog is the exception, and it's argued for, not an
  oversight. ⌘↵ allows once and ⌘⌫ denies, printed on the buttons. The window
  list stays short because it's a shared namespace. A modal has none, so a
  chord bound there collides with nothing and needs no discovery beyond the
  key on the button it fires. It's also the most-pressed control in the app.
  See [Permissions](safety.md#permissions) for why the two standing grants
  get no key.

  There are no user-defined bindings. A keymap file means a conflict
  resolver, a way to see what's bound, and a way to find out why a key did
  nothing.
- `limit` **The dock badge is not on Windows.** The desktop is told when a turn needs
  somebody: a badge counting what's owed, and a bounce when the count rises
  while the window isn't focused. `set_badge_count` is unsupported on
  Windows. The documented substitute there is a taskbar overlay icon, which
  means shipping a rendered image per count. So the taskbar flash carries the
  signal there, and it works. On Linux the badge needs a desktop with
  `libunity` and is dropped where there isn't one. Neither fallback is silent
  to the *user*, who still gets the flash. Both are silent to anyone reading
  the code and expecting a number.
- `limit` **Changes and the canvas share one column, so opening one hides the other.**
  Both dock to the right of the conversation, and only one is drawn at a
  time. The canvas is hidden, not closed, so its unsaved typing and scroll
  position come back when you shut Changes. This refuses a third column. At
  the width the window is designed for, the transcript already gives up half
  of itself to whichever one is open, and splitting the rest three ways
  leaves nothing readable. So reading a diff next to the file it changed
  means closing one of them.
- `limit` **A theme sets fourteen colors, three typefaces, a wordmark and logo, a
  corner radius and two column insets, and nothing else.** That's not a
  stub; the ceiling is the point.
  Everything below the top of `src/styles.css` speaks in roles, so those
  fourteen values move the whole window. If a theme could restate a *rule*
  instead, it could break a layout in a way only its author could reproduce.
  "The app is broken" would then be a report nobody could tie back to a
  color picker. The spacing ladder isn't exposed, for the same reason. It's
  a constraint the stylesheet's own tests enforce, and a theme that could
  redefine it could make the app look like nobody measured anything. The
  cost is real: a theme can't change a font size, a weight, a shadow, or the
  width of the rail. It can set how far text sits from the rail's edge and
  the center column's (`shape.rail-gutter` and `shape.gutter`), since those
  read as brand, not layout.
- `limit` **A theme can't bring a typeface with it.** `fonts` names families, and
  they have to be installed on the machine already. The window's CSP allows
  no remote stylesheet, so there's nothing to point a `@font-face` at.
  Bundling a font file inside a theme would mean reading arbitrary binaries
  out of a config directory and injecting them as `data:` URIs, which is a
  wider hole than the feature is worth. A theme naming a font this machine
  doesn't have falls back to the stack the app ships instead of failing, and
  **Settings › Appearance** names the face that's missing. That check measures
  text drawn in the family against the generic families, so a font installed
  while the app is open isn't seen until the window reloads.
- `limit` **Themes are read fresh on every status, and only the active one carries its
  logo.** The picker's full scan happens when the picker opens. The split
  exists because a resolved theme carries its logo inlined as base64, and
  the status is pushed after anything that moves a number on screen. A scan
  on that path would re-encode every logo on the machine several times a
  turn. The cost is that problems in a *different* theme, in a file you
  aren't using, aren't reported until you open Settings › Appearance.

## Voice

- `backlog` **The built-in voice is the operating system's.** It sounds different on
  each platform, and on Linux it's `espeak-ng`, which is robotic. One neural
  voice downloaded on first use, the way the speech model is, would sound the
  same everywhere. The open ones (Piper, Kokoro) turn text into sounds with
  `espeak-ng`, which is GPL, and Taurus is MIT, so that needs a phonemizer of
  its own first. ElevenLabs or a local OpenAI-shaped server is the way to a
  better voice today.
- `backlog` **Reading aloud has no speed, volume or output device setting.** It plays
  through the system's default output at each voice's own pace. Each engine
  takes a speed differently (`say` in words per minute, ElevenLabs as a
  narrow multiplier, OpenAI as a wide one), so one slider needs a mapping for
  each.
- `unverified` **The Windows voice is checked by CI's build, not by ear.** The WinRT calls
  compile there, but nobody has listened to a reply on Windows yet. The same
  is true of `espeak-ng` on Linux.
- `backlog` **The CLI doesn't read aloud.** Reading a reply is in the desktop app
  only. `taurus-cli` doesn't depend on `taurus-speech`, so it's that crate's
  player behind a flag on `run` and `repl`. Its keys can be stored from the
  CLI: `taurus key set elevenlabs --speech`, and the dictation service's with
  `--dictation`.
- `limit` **A reply is only read in the window that sent it.** Come back to a turn
  that's still running, and it isn't read: joining partway would start
  mid-sentence. Its **Read aloud** button reads it once it's done.
- `unverified` **Dictation speed on Windows and Linux hasn't been measured.** whisper.cpp
  runs on the GPU through Metal on macOS and on the CPU everywhere else. The
  CUDA and Vulkan backends aren't built in, because each needs an SDK on the
  build machine and a driver on yours. `base.en` should be quick enough on
  any recent CPU, but that's a guess until somebody times it, and `small.en`
  will be noticeably slower. That's why `large-v3-turbo` is offered only on
  macOS: timed on an M4 Max, it took 0.66–0.76 s a sentence on Metal and
  8–9 s on the CPU, the way Windows and Linux would run it. Flash attention,
  on for macOS, cut every model's time by 15–20% on Metal and made no
  difference on the CPU.
- `unverified` **Transcribing on a service has only met a stand-in server.** The
  request and its answer are tested against a local mock shaped like OpenAI's
  `/v1/audio/transcriptions`, but no dictation has yet been sent to OpenAI,
  Speaches, LocalAI or an Azure deployment. The run that closes it is one
  dictation to each, from the desktop app.
- `backlog` **Dictation uses the system's default microphone, and only inside the
  window.** To use a different microphone, change the default in your system's
  sound settings. ⌘⇧D starts and stops a recording, but holding a key isn't
  push-to-talk: macOS doesn't tell the window when a key held with ⌘ comes
  back up. Holding the mic button works instead. A shortcut that reaches the
  window from other apps needs Tauri's global-shortcut plugin, and the CLI has
  no dictation at all.
