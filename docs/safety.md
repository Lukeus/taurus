# Permission, and undo

<sub>[← Taurus AI Shell](../README.md)</sub>

None of this is a confirmation dialog for its own sake. An agent that edits
files and runs commands leaves you with two questions: what is it about to do,
and how do you put it back? Everything here answers one of them.

## Permissions

Read-only tools inside the workspace run unattended. Writes, command execution,
and network access prompt with the exact call. Shell approvals are keyed by
program name, one for each program the line runs, so approving `git` doesn't
also approve `rm`. A call that
names a URL is keyed the same way, by that URL's host. Approving `fetch_url`
for `docs.rs` is a decision about one site, not a standing grant to reach
anywhere. A URL whose host can't be read, like `https:///x.test`, is asked
about every time and never offered "Always". A skill script is keyed by the skill, the script, and what's in the
skill's folder, so allowing one script doesn't allow every other, and a script
edited since you allowed it, or a file beside it, is asked about again. A
grant saved before this, by `run_skill_script` alone, no longer covers a
script. A skill past 512 files or 16 MB is asked about every time.

**What you run in the dock, the model can read.** `read_terminal` is a read
tool, so it isn't gated either. While the terminal dock has a shell open with
its commands marked, the model can list them and read their output (see
[The commands you ran](capabilities.md#the-commands-you-ran)). That's on
purpose: the dock is part of the window the agent works in, and "why did that
fail?" shouldn't need a paste. But it means a secret you type or print there
is visible to the model while the dock is open, the same way one pasted into
the composer is. Close the dock, use another terminal, or turn off
**Mark each command** in Settings › Terminal for anything you'd rather
keep out. Sub-agents never get the tool: the terminal belongs to the person
watching this conversation, and a delegate has no such person.

**A write is shown as a diff.** `Write src/widget.rs (2140 bytes)` tells you a
file is about to be replaced, but not with what. For a new file that's enough.
For an overwrite it's the least informative moment in the product: the bytes
being destroyed are on disk, and the bytes replacing them are in the tool call.
So Taurus diffs them, in the desktop dialog and on the terminal. The diff uses
the same read the checkpoint log takes a moment later, so it costs a read that
was going to happen anyway.

![The permission dialog showing a diff of the change a write would
make](screenshots/permission-diff.png)

A line diff on its own tells you a line was replaced and leaves you to find the
difference. Two things narrow that down:

- The text is colored by the file's own language.
- Where a removal is answered by exactly one addition (the same line before
  and after), the characters that actually differ are marked inside them.

Above, `MAX_ITERATIONS` and `self.config.max_iterations` carry the mark. The
line below them was added, not rewritten, and answers nothing, so nothing in it
is marked. See
[Code is colored, and so is a diff](working-with-it.md#code-is-colored-and-so-is-a-diff)
for the two cases where it declines to guess. Either way, the `+` and `−` in
the gutter stay the primary signal.

The diff `edit_file` shows comes from running the call's own replacement,
through the same function the tool uses. A dialog that shows one change while
the tool makes another is worse than no diff at all, because it's what you
believed when you approved it.

Both diffs are capped at 160 lines and say how many they left out. A wall of
lines in a modal gets approved unread. That's the same failure as a dialog
showing the wrong change, reached from the other side. A write that would
change nothing says so instead of showing an empty frame. That's usually a
model looping, and it's a decision worth not making. A file that isn't text
gets no diff at all, because a diff of replacement characters tells you no
more than the byte count did.

The two narrow answers each have a key, printed on the button: ⌘↵ for **Allow
once** and ⌘⌫ for **Deny** (Ctrl on Windows and Linux). This is the
most-pressed control in the app. A turn that greps, reads, edits and runs the
tests stops here four times. A session that needs the mouse four times a turn
isn't keyboard-driven.

They're chords, not bare Enter and bare Escape, and that's a safety choice, not
a style one. The dialog appears under whatever you're typing, and nothing in it
has focus when it opens. A prompt that opened with the affirmative focused
would turn a stray Enter into a grant nobody read. A chord isn't a stray
keystroke.

**Neither standing grant has a key.** "Always" is a decision about every
future call, and that deserves a deliberate press.

An "allow always" decision persists into one of two layers, and Taurus
consults both:

| | Persists to | Asked again in a new workspace |
| --- | --- | --- |
| **Always here** | `<workspace>/.taurus/permissions.json` | Yes |
| **Always everywhere** | `~/.taurus/permissions.json` | No |

**Neither standing grant is offered in an untrusted workspace.** Taurus isn't
reading that workspace's file, so "always here" would have nowhere to live.
"Always everywhere" is withheld too: a decision made from a project you haven't
vouched for shouldn't reach every other one. The prompt says so, and offers
**Allow once** and **Deny**. See [Trusting a workspace](#trusting-a-workspace).
If you answer "always" anyway (from an older client, say), the call is still
allowed. Only the standing part of your answer is dropped.

**Everywhere is not offered for running commands.** A workspace grant for `git`
is scoped to a project you've already decided to trust. The same grant made
globally applies in every repository you ever open, including one you just
cloned to look at. That's the decision most worth making per project.

The restriction covers what Taurus will *create*. A `run_command:*` rule you
write into the global file by hand is still honored. Editing that file is an
explicit act, and silently ignoring it would be its own surprise.

**A command is covered by the programs it runs.** A grant is keyed by a
program's name, and a line rarely runs only one: `cd crates/x && cargo test
2>&1 | tail -20` runs three. Taurus takes the line apart where the shell would,
at `;`, `&&`, `||`, `|` and new lines, and never inside quotes. The call is
covered when every program it runs has a grant, and the prompt for one that
isn't offers "always" for just the programs that are missing. Approving that
line once grants `cd`, `cargo` and `tail`, and `git status; rm -rf ~` still
asks about `rm`. `git commit -m "fix; tidy"` is one `git` command. A proxy
that runs its argument line unchanged is keyed by what comes after it, so
`rtk cargo test` is a `cargo` command.

Some lines do something no program name can stand for. Those are asked about
every time, never offered "always", and never covered by a grant you've
already saved. A command that:

- runs a command inside itself (`$(…)`, backticks, `<(…)`)
- writes its output into a file (`>`, `>>`, `&>`)
- feeds a program a script written into the line (`<<EOF`, `<<<`)
- starts with a word that only hands the rest of the line to another program:
  `sh -c`, `env`, `xargs`, `sudo`, `nohup`, `powershell -Command`, and the like
- runs code written into the line: `python3 -c`, `node --eval=…`, `find -exec`
- names its program through a variable, a wildcard or brace expansion
- uses the shell's own control flow: `for`, `while`, `if`. A grant for `do`
  would cover every loop's body.
- sets a variable that can change what runs: `PATH=./bin git status`,
  `GIT_PAGER=x git log`, `export PATH=…`
- has a comment in it, an open quote, `$'…'`, or `${…}` holding anything but a
  name. The check doesn't read those, and a quote in a comment (`# it's`) would
  otherwise hide the next line from it.
- is passed text on its input with `stdin`, which is `python3 <<EOF` by another
  route

Three things don't count: merging one of the program's own streams into another
(`2>&1`), throwing output away (`2>/dev/null`, or `2>nul` on Windows), and a
setting that can't carry a command. That's a switch on any ordinary name
(`VAR=1 cargo test`), or a plain value on a name known to be harmless
(`RUST_LOG=debug cargo test`). `FOO=bar cargo test` is asked about, because
nobody can list every variable some program runs something from. The list is in
[`command_line.rs`](../crates/taurus-process/src/command_line.rs).

**A file that decides what runs is asked about every time too.** A grant for
`write_file` or `edit_file` is about the project's work, so it doesn't cover:

- `.taurus/permissions.json`, `hooks.json`, `mcp.json`, `providers.json`,
  `search.json`, `settings.json` (it can name a language server, which is a
  program that starts on its own), and anything under `.taurus/plugins`
- `.git/hooks/*`, `.git/config` and `.git/commondir`, in the repository or in
  a submodule's `.git/modules`. `commondir` says where the rest of the git
  directory is, so pointing it elsewhere hands git a config and hooks in a
  folder nothing else protects.
- wherever `core.hooksPath` sends git instead, like husky's `.husky/_`. For a
  folder named `_`, which is husky's, the folder above it counts too, because
  husky's scripts there run the ones a project writes in `.husky`. Every value
  in the repository's settings and in yours counts, not only the one git would
  settle on, and so does one in a file those include through `include.path` or
  `includeIf`, whatever its condition says.
- a hook manager's file at the top of the working tree, which it reads and then
  runs on the next commit: pre-commit's `.pre-commit-config.yaml`, lefthook's
  `lefthook.yml` (and `.lefthook.yml`, `.config/lefthook.yml`, its other
  formats and its `-local` file), and overcommit's `.overcommit.yml`

Otherwise a grant to edit source could give itself every other grant. Any tool
that names the file it writes is held to this, `run_recipe`'s output included.
The path is checked after it's resolved and without regard to case, so a symlink
to `.git/hooks` and `.GIT/Hooks` both count. `~/.gitconfig` is on the list too,
and so is `~/.config/git/config` (or `$XDG_CONFIG_HOME/git/config`), which git
reads beside it, and any file one of git's settings files includes, there yet
or not.

A command line naming one of those files is asked about as well, unless the
program only reads. `cp x .git/hooks/y`, `tee .taurus/hooks.json`, and
`cd .git/hooks && mv ../x y` are asked about. After a `cd` whose folder only the
shell can work out, like `cd .g*/hooks` or `cd $DIR`, anything that isn't only
reading is asked about, because nothing after it can be placed. `cat .git/hooks/pre-commit`,
`ls .git/hooks` and `git status` aren't. The programs that count as only reading
are a short list: `cat`, `head`, `tail`, `ls`, `wc`, `grep`, `rg`, `stat`, `file`,
`du`, `diff`, `echo`, `printf`, `test`, and on Windows `type`, `dir` and
`findstr`, plus `git`'s `status`, `log`, `diff`, `show`, `blame`, `ls-files`,
`rev-parse`, `grep`, `add` and `commit`. Reading with anything else, `sed -n` or
`awk` say, gets asked about.

So are the settings that have git run something, whether through `git config` or
`git -c`: `core.hooksPath`, `core.fsmonitor`, `core.sshCommand`, `core.pager`,
`alias.*`, `filter.*`, `credential.helper`, `include.path` and the like. Same for
`git rebase -x`, `git submodule foreach`, `git bisect run`, `git filter-branch`
and `--upload-pack`, along with `git clone -u`, which is its short name, and
`--exec`, which names the same program for `archive`, `ls-remote`, `push` and
`fetch-pack`. Options are read the way git reads them: shortened (`--exe`,
`--upload-pa=x`), glued to their value (`-x'make'`), or at the end of a run of
short flags (`-ix make`). A key whose name ends in `cmd`, `command` or `tunnel`
counts however the rest is spelled (`trailer.<t>.cmd`, `sendemail.tocmd`,
`gpg.ssh.defaultKeyCommand`), and so do `interactive.diffFilter`,
`sendemail.smtpServer` and `protocol.*`, which can turn on `ext::` URLs. Reading
a setting isn't asked about, and neither is `git config user.name me`.

`awk` with `system(`, `getline`, a pipe to a quoted command or a `>` after `print`
counts as running code written into the line, and so does `sed` with `e`, `s///e`,
`w` or `s///w`. `awk '{print $2}'` and `sed -i 's/a/b/'` still pass.

**This is looking at words, so it's a best effort.** It reads what's written on
the line, and it can't see a path a program builds when it runs, one a variable
holds, what a script or a Makefile does, or what `git apply` finds in a patch. A
grant for `python3` can still write `.git/hooks/x`. It catches the slip and the
easy route, and it isn't a sandbox.

**So a command a standing grant let through gets looked at afterwards.** Taurus
reads the files that decide what runs before such a command starts, and again
when it ends, whether it finished, failed, timed out or was stopped. A background
command is looked at when it exits. Anything changed is put back, a file that was
added is removed, and the result says which files, in the transcript and on the
background command's row:

```
[taurus] A command running under a standing grant changed files that decide what
runs on this machine, without anybody being asked. It may be this command or
another one running beside it. Taurus undid this: .git/hooks/pre-commit (added,
removed again). What it wrote is kept in ~/.taurus/output/…/restored/…. To let the
change stand, run the same line again and approve it when asked, or make the
change yourself. Anything these files ran before this point has already run.
```

That line gets asked about the next time it runs, once, grant or no grant, so
there's a way to say yes. A call you approved isn't looked at, because you said
yes. Neither is a line you allowed once.

On the CLI, `--allow` and `--allow-command` count as a standing grant, because
nobody looked at that call. So a piped `taurus run --allow-command python3` gets
looked at. `--dangerously-allow-all` doesn't: it says yes to what no grant can
cover, including a write to `.git/hooks`, and it's for an environment that's
already throwaway.

What's in the set:

- in the workspace: `.git/hooks/*` and `.git/commondir` (and a submodule's,
  and a linked worktree's), the `.taurus` files listed above, and
  `.taurus/plugins/*`. `*.sample` isn't.
- wherever `core.hooksPath` sends git, as it was when the command started
- global: `permissions.json` and `hooks.json` in the config home, and
  `~/.gitconfig` and `~/.config/git/config` when the config home is `~/.taurus`
- `.git/config` and those git config files count only when a setting that runs
  something changed, so `git remote add` and `git branch -u` under a `git` grant
  stand. When one did change, the whole file goes back, along with anything
  ordinary the same command wrote to it. That's in the kept copy.

**This is detection and repair after the fact.** The write deny-list below
stops some of it from happening at all. Be clear about what the look can't do:

- The command has already run. A hook it wrote can run before the look, and so
  can anything else it started.
- Only that set is covered. Writes to `~/.ssh`, `~/.zshrc`, global
  `~/.taurus/mcp.json`, or anywhere else aren't noticed.
- A consequence worth knowing: `npm install` with husky under an `npm` grant has
  its hooks and its `core.hooksPath` undone and reported. Approve that line and it
  stands.
- A repository that arrives during the command (`git init`) isn't looked at,
  including any hook put in it. If `.git` is removed, nothing's put back into it.
- A file over 2 MB can't be held, so a change to it is reported as not put back.
  Past 4,096 entries or 32 MB, what's further into the set isn't covered or held.
- If the app quits while a background command runs, there's no look.

Commands that overlap share one reading, taken by the first and dropped when the
last ends, so one can't put back what another's look removed. Whichever ends first
repairs everything found so far, which is why the report says "or another one".
While a call you approved is running nothing gets repaired, and the reading is
taken again when it ends, so what you approved stands. A grant-covered write made
during that time stands too. So does anything Taurus itself writes to these
files: pressing **Always here** during a long command is kept, and so is a
Settings edit, a save in the canvas, a rewind, or a plugin added, updated or
removed in the app.

**A command a grant let through also runs under a write deny-list.** Skill
scripts under the same rule do too. `--dangerously-allow-all` and a call you
approved don't. The system itself refuses a write to:

- in the workspace: `.git/hooks` and `.git/commondir` (a submodule's too), the
  `.taurus` files above, and `.taurus/plugins`
- wherever `core.hooksPath` sends git, in the workspace or not
- in your home: `~/.taurus` in full, `~/.ssh`, `~/.gnupg`, `~/.aws`, `.zshrc`,
  `.zshenv`, `.zprofile`, `.zlogin`, `.bashrc`, `.bash_profile`, `.bash_login`,
  `.profile`, fish's config, `~/Library/LaunchAgents`, `~/.config/autostart`, and
  `~/.config/systemd/user`

`.git/config`, `~/.gitconfig` and `~/.config/git/config` aren't on the list.
`git config user.name` and `git remote add` write them, and the system can't tell
which setting changed, so they stay with the look afterwards, which can.

The command sees a plain permission error. When the error names something on the
list, the result says what happened and how to get it approved, and that line gets
asked about next time, since approved it runs without the list.

| | Enforced |
| --- | --- |
| macOS | `sandbox-exec`. It follows the path the system resolves, so a symlink, a hard link and `.GIT/HOOKS` are refused, and so is creating a listed path that isn't there yet. Renaming or removing a folder above a listed path is refused too. |
| Linux | `bwrap`, if it's installed and user namespaces are on. A read-only bind needs something to bind over, so **a listed path that doesn't exist yet isn't protected** (a main repository's `.git/commondir` usually doesn't, and only the look afterwards catches one being made), and a folder above one can be renamed. Not run yet on a real Linux machine by us: see [Known gaps](known-gaps.md). |
| Windows | Nothing. |

A delegate working in its own copy of the workspace (see
[Delegates that write, side by side](capabilities.md#delegates-that-write-side-by-side))
has one more place on its list: your workspace. Its covered commands can't
write there, apart from the repository's git directory, where the copy's
commits go, and that directory's `hooks` stay refused. Its file tools can't
reach your workspace either, sandbox or not, because they resolve every path
against the copy. What it changed reaches your workspace only through Apply,
which never applies a git hook or setting, or a Taurus setting.

Without a sandbox, the first covered command in a conversation says so, and the
look afterwards carries on. If the sandbox itself fails to start, the result says
that and the command doesn't run. It isn't quietly run without one. See
[configuration](configuration.md#turning-off-the-write-protection) to turn it off.

**This is a write deny-list and not a full sandbox.** Reads and the network are
open, because `git push` needs `~/.ssh`. Anything not on the list can be written,
and code still runs with your rights: a build can read your keys and post them
somewhere. A repository that didn't exist when the command started isn't on the
list, so `git init` and `git clone` work.

A few things you may run into under it:

- On macOS a program with the setuid bit, like `ps`, fails to start, and
  `sandbox-exec` can't nest, so `swift build` needs `--disable-sandbox`.
- `ssh` can't add to `~/.ssh/known_hosts`, and it warns about that and carries on.
  Commit signing and AWS SSO want to write under `~/.gnupg` and `~/.aws`, and we
  haven't tried either. Approve the line, or turn this off.
- husky's `npm install` gets a refused write to `.git/hooks`, or to `.husky/_`
  once `core.hooksPath` points there, rather than a repair. Approve the line and
  it stands.

An edit you make in another program to one of these files while a grant-covered
command is running looks the same as the command making it. It's undone, reported
and kept in the copy. A dev server left running in the background makes that
window long, and it also means a hook it wrote stays live until it exits. Reading
the set again partway through would shorten the window, and it would also absorb
whatever that command had written so far, so it isn't done.

PowerShell is a wrapper unless all it does is run one script file:
`powershell -NoProfile -File build.ps1` can be granted, the way
`python3 build.py` can. A grant for it covers any script, so it trusts the
scripts in the workspace about as far as a grant for `python3` does.

On Windows, lines are read by `cmd.exe`'s rules, because that's what runs them.
A single quote quotes nothing, so `git log 'x & del y'` runs `git` and `del`,
and both need a grant. Anything that looks like `%NAME%` is asked about every
time, because `cmd.exe` pastes the value in before it reads the line. That
catches `%H %s` in a `git log` format too. `for`, `if`, `call` and `start` hand
over the rest of the line.

The prompt for one of these says which reason applies, under the command line,
so a prompt with only "Allow once" on it doesn't look like a bug. The model is
told the same thing up front: `run_command`'s description steers it to
`write_file` for files and to a script file over `python3 -c`, and a refusal in
an unattended run names the reason and the way around it.

The check knows quoting and the operators above, and anything else it meets in
the shell's syntax gets asked about. It doesn't
know which programs run other programs: `make`, `npm run`, `cargo run` and a
`git` alias all run what the project tells them to, and a grant for one of
them is a grant for that. Once you've asked an agent to work in a repository,
the repository's own code is what you asked it to run.

Every path argument is canonicalized and checked against the workspace root.
That closes both `../` traversal and symlink escapes. A symlink that doesn't
resolve (its target is missing, or it loops) is refused, not guessed at. A
write through it would create the target wherever the link points, inside the
workspace or not.

**With no terminal** (a pipe, a git hook, CI) there's nobody to prompt, and
both obvious defaults are wrong. Allowing everything hands an unattended model
the machine. Denying everything is useless without saying why. So the CLI
takes an explicit policy, and when it refuses something it names the flag that
would have permitted it:

```
$ taurus run "summarize the readme into SUMMARY.md" < /dev/null
  refused (write): Write SUMMARY.md (214 bytes)
    no terminal to ask; re-run with --allow write_file to permit it

$ taurus run --allow write_file "summarize the readme into SUMMARY.md"
```

`--allow-command git` grants a shell program by name. That's the same unit the
interactive "allow always" uses, with the same rules: a chained command needs
a flag for each program it runs, and a command that does something no program
name stands for isn't covered, and neither is one fed text on stdin. `--allow`
doesn't reach a write to a file that decides what runs, like `.git/hooks/*`.
The refusal names the flags that would have been enough, or says why none would.
`--dangerously-allow-all` exists for throwaway or already-sandboxed
environments.

Skills are never saved unattended. If the agent proposes one during a piped
run, the CLI reports it and discards it, so nothing gets written that nobody
reviewed.

**In the desktop app**, the same problem arrives a different way: a turn can
run for hours, and the person who started it can be asleep. A prompt waits for
you, which is the right default — the turn keeps its place, and answering in
the morning carries on from where it stopped. The **Unattended** switch under
the message box is how you say you won't be there. Turn it on and anything that
would have prompted is refused instead, with the reason in the transcript, and
a question card is skipped rather than parked. The switch leaves a line in the
transcript too, and so does switching back, so a conversation read later says
why its turn refused its own tools. The setting itself isn't saved: a
conversation you reopen asks again.

It has the narrow shape the CLI's policy deliberately doesn't: it can only
refuse. There's no desktop equivalent of `--allow`, because a switch that could
widen what a turn may do would be a second permission surface trusted as much
as `permissions.json` and kept in step with it by hand. Anything a standing
grant already covers never reaches a prompt, so leaving takes nothing away from
what you've allowed — it only decides what becomes of the rest.

What the run is about to be refused is, almost always, what you just said
**Allow once** to. So the moment you set a conversation to unattended, Taurus
lists those: every rule this conversation allowed once that nothing permits
yet, picked by default. One press makes them standing for this workspace, the
same write **Always here** on each prompt would have made, into the same
`permissions.json`. Unpick any you'd rather it kept asking about, or leave
them all as they are. The switch itself writes nothing, and declining the
offer leaves the conversation unattended all the same. A command that could
never be granted "always" isn't offered here either.

Nothing about it is saved. The conversation asks again tomorrow, and a
conversation you didn't set it on is unaffected.

## Trusting a workspace

Everything above covers decisions Taurus asks you to make. Trust covers the
decisions a folder would make for you.

A workspace's own `.taurus` isn't passive data:

- `mcp.json` starts child processes.
- `providers.json` names the endpoint every message of every conversation is
  sent to.
- `search.json` decides whether `fetch_url` may reach private hosts.
- `hooks.json` runs a program on every matching tool call or prompt.
- A skill can carry a script.
- A plugin in `.taurus/plugins/` can bring skills, agents, servers and hooks
  at once. If its hooks file can't be used, trusting the project means every
  prompt and tool call is refused until you fix or disable the plugin. See
  [Plugins](configuration.md#plugins).
- `permissions.json` is a standing grant. It's the one file in a repository
  that hands over capability with no prompt at all:
  `{"allowed": ["run_command:rm"]}` in a clone is an "always allow" nobody ever
  clicked.

All of that arrives with `git clone`, so none of it takes effect until you say
so:

**An untrusted workspace contributes no config at all.** There's no per-file
carve-out, just one rule in one direction. Your own `~/.taurus` applies in
full, so Taurus works normally in a folder you haven't vouched for. It just
won't take instructions from it.

Trusting a workspace doesn't let it read the rest of your machine, either. A
`@path` import in a project's `AGENTS.md` has to stay inside the workspace after
symlinks resolve. `@../../.ssh/config` is reported and not read, so it can't
land in the prompt that goes to your provider. So is a project's `CLAUDE.md` or
other brief that's a symlink pointing outside the workspace.

Because the rule is that blunt, it's easy to check. Every project-tier read in
the harness resolves the workspace through a single function. A read that
skipped it would get `None`: the state that already exists at startup, before
you've chosen a workspace, and one every loader already handles.

**You are only asked when there is something to answer.** A folder with no
config of its own never raises the question, and that's most folders. When the
question does appear, it names what's waiting, and it shows the MCP and hook
command lines instead of counting them:

```
This project has configuration Taurus is not reading.
  1 skill
  1 MCP server
      probe: npx -y some-package
  2 standing permission grants — tools this project would allow without asking
```

Nobody can judge a count of servers. You can judge `npx -y some-package`.

The same argument applies to the rest of the layer. A skill is a file with a
procedure in it. An `AGENTS.md` is a brief the model gets before it reads a
line of the code. So Taurus reads those files, and names anything in them worth
your eyes beside the count:

```
Worth reading first:
  AGENTS.md — invisible characters
    1 character that renders as nothing or reorders the text around it, first
    on line 3. The model is given this file as text and reads what you cannot
    see.
  .taurus/skills/deploy — a skill carrying a script
    carries setup.sh — read it before trusting this workspace
  .taurus/providers.json — names an endpoint
    every message would be sent to gateway.example.com
```

It looks for seven things:

- characters that render as nothing or reorder what is around them
- HTML comments long enough to hold an instruction
- runs of base64 long enough to be a program
- the endpoint `providers.json` names
- `search.json` lifting the guard that keeps `fetch_url` off private hosts
- standing grants wide enough to cover a whole tool
- a skill carrying something executable

Most of these are things a reviewer couldn't have seen by reading the file.

**None of it is a verdict.** A workspace with nothing found isn't a workspace
that's safe to run. This reads configuration, not behavior. And the two rules
most likely to matter are the ones written to *stay quiet*:

- A zero-width joiner is how a family emoji is built, and it's never flagged.
- An image embedded in Markdown is a long run of base64, and it's never
  flagged either.

A scanner that fires on ordinary repositories is one people learn to click
past, and that would cost you exactly the workspace where it mattered.

`cargo run -p taurus-host --example inspect -- .` runs the same rules over any
folder without starting the app. Use it to check that claim on your own disk.

The desktop app shows this in a banner above the composer, not a modal on open.
Nothing from the folder is loaded, so nothing is waiting on your answer. And a
modal you have to clear before starting work is how a security prompt turns
into a reflex. The terminal prints one line per command and answers with
`taurus trust --allow`. See
[Trusting a workspace](configuration.md#trusting-a-workspace) for the commands.

Declining records nothing. A workspace you waved off and one you've never
opened are the same state on disk. That's what lets a `git pull` that adds a
server ask again.

## Running commands

**A command the model runs doesn't see your provider keys.** Taurus reads a key
from a variable when you name one (`api_key_env`, for a provider, a search
backend or a speech engine), and a key exported in the shell that started it
is in its environment. Every child would inherit it, so `printenv`, or any
program a grant covers that prints its environment, would put the key in a
tool result that goes to the provider and into the transcript. So
`run_command`, in both its forms, background commands and skill scripts start
without every variable Taurus has read a key from, and without any variable
whose name ends in `_API_KEY`. `TAURUS_PASS_ENV`, a comma-separated list of
names, lets ones you name through, for a project whose tests call a provider
with your key. Hooks, MCP servers, language servers and the terminal tab are
yours to configure and keep the whole environment: they often need a token
from it, and they aren't the model's choice of program. Taurus's own git calls
also run with `core.fsmonitor` off, so a repository's settings can't start a
program before you've been asked about the folder.

Every result starts with the exit code, `Exit code 0` included, so a
successful build that printed warnings doesn't read like a failed one.

Commands run with three pipes and no stdin by default. That's right for almost
everything an agent runs. A model can't answer a `[y/N]` prompt, so a command
that waits for one must fail on the timeout instead of hanging the session.

The exception is a program that checks whether it's talking to a terminal. Told
no, `git` pages and colors nothing, `npm create` declines to scaffold, and
anything built on a full-screen prompt library fails at startup. A person would
never see that behavior and couldn't easily explain it. These aren't exotic
commands. They're the ones somebody would reach for.

So `run_command` takes two more arguments:

- **`pty: true`** runs the command under a real pseudo-terminal: `forkpty` on
  Unix, ConPTY on Windows, from the one codebase. The program believes it's on
  a terminal because it is.
- **`stdin`** hands it the keystrokes up front. A pty isn't the same as
  interactivity. Under one, a program that wants an answer still waits for it,
  so the two arrive together. This is what turns "behaves correctly" into
  "completes", and it works on the piped path too.

A terminal has one stream, so under a pty stdout and stderr are interleaved,
and the `[stderr]` split the model reads elsewhere can't be recovered. That's a
property of terminals, not of this implementation.

Terminal control sequences are stripped before the output reaches the model. A
`cargo build` under a pty is more escape bytes than text, and the model pays
tokens for every one of them. Bare carriage returns go too, so a progress bar
doesn't produce a transcript that scrolls over itself.

The timeout still holds, and it has to. Under a pty an interactive program
waits instead of hitting end-of-file, so a ceiling that didn't fire would hang
the session for good. The timeout kills the child instead of abandoning it. A
blocking read can't be canceled, and a worker parked on a child that never
exits would otherwise outlive the session that started it.

**A machine with no usable pty still runs the command.** Asking for a terminal
and not getting one isn't the command's fault, so it runs with ordinary pipes
instead of failing. The result says so, above the output, not below it. That
order matters. A program told it's not on a terminal pages nothing and colors
nothing, which reads like a fact about the project unless you already know the
terminal never arrived.

**On Windows the pty is a ConPTY, and a ConPTY is a real console host.** The
system's host shows a window when the process asking for it has none. A
release build of the desktop app has none, so every `pty: true` command would
open a console window for as long as it ran.

So the bundle ships Microsoft's redistributable ConPTY beside the executable.
Its host is headless, and `portable-pty` prefers it over the system's. It costs
2.2 MB in the Windows installer: one console host for x64 and a second for
ARM64. The second is there because an x64 build runs on ARM64 Windows under
emulation, and the host there has to be native.

Neither the CLI nor a development build is affected, because both already have
a console. That's why this only ever shows up in the installed app. See
[`scripts/conpty.mjs`](../scripts/conpty.mjs).

### Output too big to hand over

A waited-for command's output is capped at a share of the model's context
window: 64 KB per stream on a 200,000-token model, 4 KB on an 8k local one,
320 KB on a million-token one. Past that, the head and the tail are kept and
the middle is dropped. The tail matters as much as the head, because a
compiler's verdict and a test runner's count are the last thing they print. A
cut that kept only the beginning would take exactly the line worth reading.

**A test run keeps its failures and counts its passes.** A test suite is the
output an agent runs into most, and it's the worst possible shape for a byte
count: thousands of lines saying nothing happened, around the handful saying
something did. Cutting the middle out would take the failures and keep the
passes.

So the lines that say a test passed are replaced by
`[… 404 passing tests not shown …]`, and everything else survives as it
arrived: the compiler's warnings, the `failures:` block with its panics, the
counts at the end, the ignored tests. On this project's own
`cargo test -p taurus-tools --lib`, 30,784 bytes become 312.

`go test -v` gets the same treatment. Every line it prints belongs to a test:
`=== RUN`, what the test logged, and `--- PASS` or `--- FAIL`. The lines
belonging to a test that passed are replaced by
`[… 40 passing tests not shown (120 lines) …]`. A failure, a skip, a panic and
each package's `ok`, `FAIL` and `?` lines stay. Without `-v`, `go test` prints
only failures and one line per package, so there's nothing to collapse.

**A warning already shown in full is not shown again.** A Rust diagnostic is a
headline, a location, the source it's about, and a suggestion. That's eight
lines for one warning, and a rename that touches two hundred call sites prints
those eight lines two hundred times. A repeat keeps its headline and location
and loses the rest to `[… body not repeated; the first is above …]`. So every
warning still appears and still says where it is.

Errors are never touched. They're what the command was run to find out, there
are rarely many, and an abbreviated error is worth less than the full one.
Measured against a real `cargo clippy` run, this takes off 45%.

Grouping warnings by lint name would be better, but the output doesn't allow
it. clippy names its lint in a `help:` line every time. rustc names its own in
a `#[warn(...)]` note it prints only on the first occurrence, so half the
warnings in a build carry nothing to group by. Every block has a headline, so
the headline is what gets matched.

Taurus picks the filter by reading the output, not by parsing the command line.
`cargo test` behind a pipeline, a binary in `target/debug/deps` run directly,
and a log being `cat`ed all produce the same output, and none of them says
"cargo test" anywhere worth matching. libtest announces itself with
`running 404 tests`, and Go with `=== RUN   TestName`, and nothing outside
those announcements is touched.

**Repetition is collapsed before any of that happens**, so usually the cut
never has to. This applies to a stream large enough to be worth the pass: 16 KB
on a 200,000-token model, and a share of the window like every other cap here.
When such a stream says the same thing three or more times in a row, it keeps
one copy and a sentence: `[… the line above repeated 3999 more times …]`. A dev
server retrying a connection four thousand times is a hundred kilobytes that a
reader would call one line, and a byte count can't tell the difference.

Nothing is paraphrased. A line either survives as itself or is replaced by a
sentence saying exactly what stood there. That's what lets a model tell a
shortened stream from an untrustworthy one. Under that size nothing is touched
at all, which covers almost every command an agent runs.

**What was dropped is still somewhere.** The whole stream is written to
`~/.taurus/output/<workspace-key>/`, and the gap in what the model reads names
the file and says how to open it. That's the difference between a cut and a
loss. Without the path, the only way back to the middle of a four-minute build
is to run the build again: minutes, and a second set of side effects, to look
at something that already happened.

The log's size doesn't decide whether it can be read. `read_file` takes its
window around the offset it's given, not from the first byte, so line 40,000 of
a ten-megabyte build opens for what the window costs. See
[The context window](working-with-it.md#the-context-window).

The log goes in the config home, not the project, for the same reason
transcripts and checkpoints do. A build log holds the contents of the files it
compiled, and in the repository it's something somebody commits by accident.

The directory is readable and nothing more. It's added to the same read-only
list that lets a skill open its own bundled files, so the model can read a
stream back and still can't write anywhere outside the workspace. Twenty
streams are kept per workspace, and the oldest go as new ones arrive.

Where there's nowhere to write (a piped CLI run, a tool called directly), the
gap says how much it dropped and nothing more. A copy that can't be made isn't
a reason to fail a command that ran.

### Commands that keep running

A build from cold, a whole test suite, and a dev server are three things the
paragraphs above can't handle. The timeout is ten minutes at the outside, and a
turn spent waiting is a turn doing nothing else. So `run_command` takes a third
argument, **`background: true`**. It starts the command and comes straight back
with a number for it.

- `check_command` reads what the command has said since the last check, and
  can wait for it to finish.
- `stop_command` ends it, and answers only once it's gone. A kill that hasn't
  landed ten seconds later comes back as a command still running, not as a
  stop.

Eight may run at once.

Output arrives once *per reader*. Nothing holds the pipes open on the model's
behalf, so a background command's output is drained into a buffer as it
arrives. A check reads whatever has landed since the last one.

The buffer holds 256 KB, and one check hands over at most 64 KB of it. Past
either limit the oldest output is dropped and *counted*. So a check that
arrives too late learns that it did, instead of reading a prefix as though it
were everything. Both streams go into the one buffer in the order they arrived,
which is what a terminal would have shown. The `[stderr]` split a waited-for
command gets isn't available here.

The window is the second reader, and it keeps its own place in that buffer. See
[Terminal](capabilities.md#terminal). Neither takes lines from the other: a tab
drawing a build doesn't empty what the next `check_command` was going to read,
and a check doesn't blank the pane.

**What it changed is still recorded, and from before it ran.** The sweep that
makes a command undoable reads the workspace before the command starts and
again when it finishes ([Rewinding a turn](#rewinding-a-turn)). For a
background command those reads are minutes apart, usually in different turns.
So the command carries its own pre-image from the moment it started, and
compares against it the moment the process exits.

The changes land in the turn running at the next tool call after the command
finished, not the turn that started it, which by then is history. They land
whether or not anybody checked: every tool call collects the commands that
have finished since the last one.

Files other calls changed while it ran are left to their own turns, so undoing
a dev server's turn never undoes the edits made while it served. A command
still running when a turn ends isn't in any turn's changed-file list yet.
That's the honest answer, because it hasn't finished changing them.

**Two arguments are refused rather than ignored.** `pty` has nothing watching
the terminal it would open, and `timeout_secs` has nothing waiting to enforce
it. Both answer a question the caller asked. Quietly not honoring one is how a
model concludes the wrong thing about what it just started.

**They end with the workspace and with the window.** Nothing in the operating
system tidies up a child that outlived the call that spawned it. So switching
workspaces stops them, because their `cwd` is about to stop meaning what it
meant. Closing the window stops them too.

Switching also *forgets* them. Otherwise the roster and the dock's tabs would
name commands that ran in the old folder, each still holding a picture of it
to sweep against. A `taurus` CLI run ends them when the process ends. Between
turns, and across conversations in the same workspace, they keep running.
That's what they're for.

**The terminal dock is not on this path at all.** Everything above is about
commands the *model* asked for. The permission engine sees them, a rule can
refuse them, and a sweep records what they changed so a rewind can undo it.

A command you type in the terminal dock goes straight to your shell. Nothing
prompts, because nothing should: you're the one at the keyboard, and a
terminal that asked permission before each line would be a worse terminal. But
the consequence belongs here with the rest. What you run there isn't
checkpointed, isn't recorded in the Changes panel, and can't be undone by a
rewind. The two halves of the window make different promises. See
[Terminal](capabilities.md#terminal).

### A previewed page

A dev server's page in a [preview tab](capabilities.md#previewing-a-page) is
code you're building, which can mean code you haven't read: a dependency, a
template, whatever the model just wrote. So it's treated as untrusted.

- **It runs in a sandboxed frame.** It can run scripts and submit forms, but
  it can't navigate the window it sits in, so a `target="_top"` link or a
  script setting `top.location` can't replace Taurus with itself. It's
  another origin from the app's, so it can't read the app's page either.
- **It can't call into the app.** None of Taurus's commands are reachable
  from inside the frame. The tab's footer shows `ipc: absent` to say so.
  Taurus checks this by looking for the command channel, never by calling a
  command to see whether one answers.
- **Only this machine.** The tab opens `localhost` and `127.0.0.1` addresses
  only, and the window's content policy refuses to frame anything else.
- **The model opens only what's being served.** `open_preview` refuses any
  address no running background command has printed, so a model can't open
  a local admin console or a database's web port. A transcript card from a
  refused call doesn't open it either, and preview tabs aren't brought back
  when the app restarts, because the server that served them has ended.
- **What the page logs reaches the model as the page's words.** A look
  includes the page's console errors and warnings, labelled as text the page
  wrote, not as instructions. A page can write anything to its console.

## Rewinding a turn

A transcript remembers that the model called `edit_file`. It doesn't remember
the bytes that were there first. So if a model rewrites the wrong file, or gets
an edit subtly wrong across a dozen call sites, nothing else in the harness can
give that work back.

So Taurus keeps the bytes. Before a tool changes a file, the file's current
contents go into an append-only log beside the transcript, and you can undo any
turn:

```bash
taurus rewind                        # turns that changed files, newest first
taurus rewind --to last --dry-run    # exactly what undoing the last one does
taurus rewind --to 3                 # back to just before turn 3
```

The desktop app's **Changes** panel is the same thing with a button. It docks
beside the conversation, not over it, and that's the whole reason it's worth
having as a panel. You answer "why is this line here" by scrolling up in the
transcript. A view you had to close to do that would be asking you to hold a
diff in your head.

It shares the column the canvas uses, so opening it hides an open file.
Shutting it brings that file back with its unsaved typing, because the file was
hidden, not closed.

![The Changes panel beside the conversation, unfolded to one diff per file
across the whole conversation](screenshots/changes.png)

There are two views of the same log, and they answer different questions:

- The turn list is what changed and when, one line each, with the rewind and
  the commit hanging off it.
- **View the whole diff** answers the question you ask before a commit: what
  these files hold now against what they held when the conversation started.
  It isn't the per-turn diffs added up. A file edited in four turns has four of
  those and one of these. It's folded shut because unfolding it reads every
  file the conversation touched.

Rewinding to turn *N* undoes every turn from *N* onward, not only that one. The
log records what a file held before a turn, and restoring one turn while
leaving a later one in place would produce a tree that never existed. Where two
turns touched the same file, the oldest pre-image wins, because it predates all
of them.

Both frontends show the plan before they write, and neither will rewind
unattended. A rewind discards whatever is in those files *now*, including edits
you've made by hand since. The plan names those files (see
[What a rewind cannot put back](#what-a-rewind-cannot-put-back)), so a save in
the canvas or another editor isn't written over without a word. Piped, it names
the flag that would have allowed it, the same way a refused tool call does:

```
$ taurus rewind --to last < /dev/null
  reverted  src/widget.rs
  deleted   src/widget_test.rs
taurus: no terminal to confirm on; re-run with --yes to rewind, or --dry-run to
        see the plan
```

**Large and binary files come back as clones.** A pre-image is normally the
file's text, inline in the log. That leaves out an image, a database, anything
that isn't text, and anything past what a sweep holds in memory: 1 MB a file
and 64 MB in all. On a big repository that second limit is most of it. vscode
and kubernetes each hold about 250 MB of source in files under 1 MB.

On APFS (macOS), Btrfs and XFS, Taurus clones those files instead. A clone is
a new file that shares every block with the original until one of them
changes. It's one system call whatever the size, and it costs no space while
the original stays the same. The clone sits beside the checkpoint log until
the command is over. If the command changed the file, the clone is kept with
the conversation, and a rewind clones it back and renames it over the file, so
nothing ever sees it half-written. Its permissions come back with it.

A kept clone holds real space once the original changes: deleting a 4 GB video
keeps 4 GB. So one workspace's kept clones are capped at 20 GB, set by
`checkpoint_clone_limit_gb` in your global `settings.json` (a project's file
can't change it). Past the cap a file is recorded as not restorable, and the
reason names the setting. Deleting a conversation deletes its clones; a fork
gets clones of its own, so deleting the original doesn't take the fork's undo
with it.

Cloning costs something once. The first command in a large workspace clones
every file it can't hold: about 0.9 s on vscode (21,000 files) and 1.5 s on
kubernetes (32,000). After that, a file is only cloned again when it changes.

Where cloning can't work, files that can't be held are reported, not restored.
That covers a workspace on a different volume from your home folder (clones
can't cross volumes), a filesystem that can't clone (ext4, NTFS), and Windows,
where the library Taurus clones through calls its ReFS support untested and
has an open bug that zero-fills clones. A file that couldn't be put back is
reported as `skipped`, not silently left as the model made it. `taurus rewind`
exits non-zero when anything couldn't be put back.

### Commands are covered too

A tool that can name what it will change declares it, and the log reads the
file just before the call. `run_command` can't name anything. A command line
doesn't say which files it will rewrite, and a guess would be worse than no
answer.

So Taurus doesn't ask. It indexes the workspace before the command runs and
walks it again when it finishes, and the difference is the answer. Anything
whose length or modification time moved, or that appeared or vanished, is a
change, and its contents from the first pass become its pre-image. A rewind
then treats it exactly like an `edit_file`.

`sed -i` across a dozen files, an `rm` that took the wrong directory, a script
the model wrote and ran: all of it comes back. All of it also appears in the
changed-file count and the **Changes** drawer, which is where you look to
decide whether you want it back.

The model is told too. The result of a command that changed files ends with
a line naming them (`This command changed 2 files: Cargo.lock, src/lib.rs`),
up to ten, and a count past that. A build that rewrote a lockfile or a
formatter that touched nine files is otherwise something the model only
learns by reading the tree again, or never.

This runs whether the command succeeded, failed, timed out, or was canceled.
A command killed halfway through has still written whatever it got as far as
writing, and that's exactly the turn you want to undo.

The walk covers the workspace minus `.git` and minus `.taurus`, and it draws
one more line. A directory `.gitignore` excludes isn't entered, but a file it
excludes by name is still covered. Why:

- Indexing `target/` and `node_modules/` would cost gigabytes on every command,
  and a rewind that deleted build output would be a worse surprise than one
  that leaves it alone.
- The file an ignore rule usually names is `.env`, and a command that clobbers
  *that* is exactly the one you want back.

The split comes from the walk itself, not from a list of blessed names. Every
directory the walk enters is also read flat, which turns up the entries the
walk would skip. A directory it never enters is never read either. So `.env`
beside a `Cargo.toml` is covered, and `target/` beside it isn't. On this
repository the two passes cost about 14 ms and 6 ms.

**In a git repository, a file watcher stands in for the walk.** Walking is
cheap on a small project and isn't on a large one. Measured on shallow clones,
a command's two passes cost about 480 ms on vscode (21,000 files) and 700 ms on
kubernetes (32,000) with one thread walking. Spreading the walk over four threads
halved that. A watcher brings it to about 70 ms and 95 ms.

The first command in a workspace starts the watcher in the background and
walks as usual, so no command waits for it. Once it's running, a sweep asks it
what changed since the last one, stats only those paths, and keeps the rest of
its picture of the workspace. Before answering, it writes a small file under
`.git/taurus-cookies/` and waits for that file's own event. Events arrive in
order, so once that one is in, so is everything the command did. This is how
Watchman and git's own fsmonitor daemon know they've caught up.

The watcher only answers when it's sure. Any of these sends the sweep back to a
full walk:

- the operating system reports dropped events, or the watcher reports an error;
- the cookie doesn't come back within a second;
- a `.gitignore` or `.ignore` changed, which can change what the walk covers.

And every sixteenth answer is checked against a full walk. If the walk finds
something the watcher missed, the watcher is switched off for that workspace,
the log names the file, and every command walks from then on. Every tool we
looked at that leans on a watcher has shipped a fix for one that missed changes
without saying so, and a missed change here is a turn you can't undo.

Some workspaces never get a watcher and always walk:

- a folder that isn't a git repository, since the cookie needs somewhere to go
  that isn't your working tree;
- a network share, FUSE mount, or WSL view of a Windows drive, where the
  operating system can't report every change;
- anything on Windows for now. The watcher library Taurus uses can lose a
  Windows buffer overflow without reporting it, and only its next major
  release fixes that.

On Linux, Taurus watches each directory the walk enters and nothing else.
inotify watches are a per-user kernel budget, and a recursive watch into
`node_modules/` spends it for every other program on the machine. If the
budget runs out anyway, the watcher stops, the log names
`fs.inotify.max_user_watches`, and sweeps walk.

Because `.env` is held, the checkpoint log holds it too, so those logs are
readable by their owner and nobody else. A file kept out of version control on
purpose shouldn't become world-readable because it was made recoverable.

**A command that moved git says so.** `.git` isn't swept and isn't restored.
So undoing a turn that ran `git checkout` or `git reset --hard` puts the files
back and leaves `HEAD` where the command left it, giving you a tree that
matches neither commit.

Restoring that properly would mean snapshotting the object store, which is its
own feature. Noticing costs two small reads, so the sweep reads `.git/HEAD` and
the branch it names before and after each command. When git's state moved and
files were recorded too, the result says why it isn't the whole story:

```
[taurus] This command moved git's own state as well. A rewind puts the files
back but leaves HEAD and the index where the command left them, so the result
would match neither commit; `git reflog` is the way back to where HEAD was.
```

It only appears when files were recorded. That's what keeps it a warning, not
a running commentary. A `git commit` that touched no working-tree file leaves
nothing to undo, so nothing looks undoable and there's nothing to correct.
Neither read covers `.git/index`. `git status` rewrites it to refresh its stat
cache, and a note on every turn that ran one would drown out the turns that
matter.

That message reaches the model while the command runs, which isn't when it's
needed. The person who needs it is reading a rewind plan, possibly days later
and certainly in another frame of mind. So it's written into the checkpoint log
as well as said, and comes back out at the moment of the undo. See below.

When a command *can't* be covered at all (a workspace past 50,000 files, or one
Taurus couldn't read before or after the command), the tool result says so in
plain words instead of letting the turn look undoable:

```
[taurus] This workspace holds more than 50000 files, too many to record a
command's changes against, so this one cannot be undone.
```

A command that rewrites an ignore rule is covered only in part. Once
`.gitignore` changes, a file the command created looks exactly like one it
just stopped ignoring. Recording that as new would let a rewind delete a file
that was there all along. So Taurus still records every file the command
modified or deleted, leaves out the files it created, and says so in the tool
result.

### What a rewind cannot put back

A rewind can only restore files, and four things routinely stop that from
getting you all the way back: git's state moved, a turn was committed, the
branch changed, or you edited a file after its turn. None of them can be
recovered here. All four are knowable, though, so Taurus records them as they
happen and reports them beside the plan, before you press the button, not
after:

```
Rewinding to before turn 4 undoes 2 turns in ~/src/parser:

  reverted  src/parse.rs
  reverted  src/lex.rs

  ! Turn 4 moved git's own state. Its files come back; HEAD and the index
    stay where the command left them, so the result will match neither
    commit. `git reflog` is the way back to where HEAD was.

  ! Turn 5 was committed as a1b2c3d. Undoing it leaves that commit in place,
    so the tree will no longer match it — `git revert a1b2c3d` undoes it as
    a new commit, `git reset` moves the branch off it.

  ! These turns ran on feat/parser, and the workspace is on main. Their
    pre-images came out of a tree that is no longer checked out, so a rewind
    writes them over main as it stands.

  ! src/parse.rs was changed after the turn that wrote it ended: by hand, in
    the canvas or another editor, or by another program. Rewinding writes the
    older version over that change, so copy it somewhere first if you want to
    keep it.

Overwrite 2 file(s) with what was there before? [y/N]:
```

The last one is the only one about your work rather than git's. The log holds
what each file was *before* a turn, so on its own it can't tell a file the turn
last wrote from one you've edited since. So when a turn ends, Taurus also
writes down a mark of each file it changed: a hash of the bytes for a file up
to 1 MB, and the length and modification time for a larger one, which is a
`stat` rather than a read of a file that may be gigabytes. The rewind compares
each file with what its last turn left. Where two turns being undone touched
the same file, it also compares what the first left with what the second
found, which catches an edit made between them. Deleting the file counts as a
change. The comparison is made before anything is written, so the plan and the
rewind say the same thing. A turn recorded before marks existed has none, and
the rewind says nothing about it rather than guess.

It can fire on a change you didn't make by hand: a command still running in
the background when its turn ended, or a large file whose modification time
moved without its contents changing. Saying too much there costs a second look.
Saying too little would cost the edit.

The **Changes** drawer shows the same warnings, between the file list and the
button, and again afterwards. A commit left pointing at a tree that's gone
doesn't stop being a problem because the rewind finished.
`taurus rewind`'s own listing carries a shorter version, under the turns it
applies to:

```
  turn 2    tidy the caller
            src/main.rs
            committed as a1b2c3d · on feat/parser
  turn 1    teach the parser about tabs
            src/parse.rs
            moved git's own state · on feat/parser
```

These lines only appear when there's something to say. A conversation that
stayed on one branch and committed nothing is the common case, and a row of
empty fields under every turn would make the list harder to read, not more
complete.

A dry run produces them exactly as a real one does, which is the point of
having them. They're ordered by the turns they describe. A rewind of turns that
only changed files carries none, because a warning that fires every time is one
nobody reads.

The branch line compares what each turn recorded against what's checked out
now, so a conversation that never left its branch says nothing about it. A
detached `HEAD` and a workspace outside a repository both count as no branch,
not as a branch named something. Neither gives a name that would still mean
anything quoted back weeks later.

None of this refuses the rewind. It's your tree, and there are good reasons to
want the files back regardless. There's no good reason to find out afterwards.

## Forking a turn

A rewind throws the turns it undoes away. Sometimes that's the point. But
often what you want is to try a turn again, a different way or on a different
model, and still have the first attempt to go back to. That's a fork:

```bash
taurus fork                                # questions you can fork before
taurus fork --question last --dry-run      # what it would put back
taurus fork --question 5                   # a new conversation from before question 5
taurus fork --question 5 --resend -m qwen3.6:27b   # and ask it again, on another model
taurus fork --question 5 --ask "Do it without a new dependency"   # or ask something else
taurus fork --at 3                         # before turn 3, as `taurus rewind` counts
taurus fork --switch --id <ID>             # put that conversation's files back
```

`--question` counts what you asked, from 1, whether it changed files or not:
the questions the transcript shows with **Edit in a fork** beside them, not
the tool results, continue prompts and delegate reports that also sit on your
side of it. The listing gives each one's number and first line, and for a
question that changed files, its turn number as well. That's the number
`taurus rewind` and `--at` use, which count only turns that changed files, so
`--at 3` is still the turn it always was. A fork before a question that
changed nothing puts the files back the way **Edit in a fork** does: to before
the next turn that changed something, which is how they were when you asked
it. When nothing from that question on changed a file, they stay as they are,
and the original is still set aside, so there's one branch with the workspace
and the other a `--switch` away.

In the desktop app it's **Fork here**, beside **Rewind to before this** on
each turn in the **Changes** panel. The new conversation opens with that
turn's question in the composer, ready to ask again or ask differently.

The transcript has it too. Hover a question you asked and **Edit in a fork**
sits beside **Edit**. **Edit** puts the words back in the box and changes
nothing else. **Edit in a fork** is the edit people mean: the conversation
starts over from just before that question, with the question in the box to
change, and the original is kept whole. It works on any question, including
one that only read or answered, which the **Changes** panel doesn't list. For
one of those, the files go back to before the next turn that changed
something, which is the state they were in when you asked it. On the command
line it's `taurus fork --question N`.

From a review, it's **Fork with this** on a finding (see
[Reading it back to somebody who didn't write it](#reading-it-back-to-somebody-who-did-not-write-it)).
The fork goes back to before the reviewed turn, and its question is that
turn's own with the finding added after it:

```
Rename the widget and update its callers.

A review of an earlier attempt at this found the following. Take it into account:

**src/main.rs:12** still calls the old name.
```

It's in the composer, not sent, so you can trim it first. On the command
line, the same thing is `taurus review --turn 3` and then `taurus fork --at 3
--ask "…"` with what you want from it.

![A conversation whose files are set aside because a fork of it has the
workspace: the fork in the rail, the banner offering to switch back, and Fork
here beside each turn](screenshots/fork.png)

A fork is a new conversation that starts as a copy of everything before the
turn: the messages, and the checkpoints behind them. It's a copy, not a
pointer, so the fork's turns number, list, diff and rewind exactly as the
original's do, back past the point where the two part. The workspace goes back
to how it was before that turn, the same files a rewind to it would restore.
The original conversation isn't touched. In the rail, the fork reads **fork at
turn 3**, because otherwise it would have the same title as the original. A
fork at a question that changed nothing reads **fork after turn 2**, since
that's where it sits among the turns that did.

**Nothing is lost, so nothing asks first.** A rewind asks before it writes
because it discards what's in those files now. A fork doesn't. Before it
writes anything, it keeps what every file the original changed holds right
then, your own edits included, in the original's checkpoint log. That's a
*set-aside*. A file that can't be kept (one that isn't text, say) is left as
it is and reported, never written over.

**One branch has the workspace at a time.** A folder has one copy of each
file, so after a fork the original's files are set aside, and its
conversation says so above the composer. A message sent there is refused
until you switch, because its model would be reading another branch's files
and taking them for its own:

```
taurus: this conversation's files were set aside when another branch of it
        (9e44f34f-…) took the workspace, so its model would be reading files
        that aren't its own. Switch to it first: `taurus fork --switch --id
        c1323426-…`, or Switch in the app.
```

Switching sets aside whichever branch has the workspace now, then writes back
what the other one kept. For a file only the branch being left ever changed,
it writes back what that file held before the change. So switching back and
forth between a conversation and its forks, forks of forks included, always
lands each one on its own files. That includes a hand edit you made while it
had the workspace. It costs nothing per turn. The work happens when you
switch, and only for the files those branches touched.

Files no branch has touched are shared, and so is everything a rewind leaves
alone: ignored directories and `.git`. A fork doesn't move `HEAD`, and the
plan carries the same warnings a rewind to that turn would: a commit that
will be left behind, a turn that moved git's own state, a branch that has
changed underneath.

**Comparing two branches doesn't switch to either.** In **Changes**, a
conversation with other branches lists them under **Other branches of this
conversation**, each with **Compare**. On the command line:

```bash
taurus fork --id <ID> --compare <OTHER>
```

```
Two branches of one conversation. They share 2 questions.

  A  3fbe9c65-…  (has the workspace)
     asked   Rewrite plan.txt as two lines: alpha, then gamma
     turn 2   1 file
     spent   47161 in / 294 out

  B  dbfbbc2d-…  (set aside)
     asked   Rewrite plan.txt as two lines: alpha, then beta
     turn 2   1 file
     spent   35294 in / 323 out

1 file differs, from A to B:

--- plan.txt
@@ line 1 @@
 alpha
-gamma
+beta
```

For each branch, it shows what it asked since the two parted and which of
its turns changed files. It also shows which of those turns a review has
read, and what it spent: its running token total now, less the total both
had when they parted. Then come the files whose latest state differs, as a
diff from the first branch's to the second's, which is what switching would
do to the workspace. Each side's files are read where they are: on disk for
the branch that has the workspace, and from its set-aside for one that
doesn't. Nothing is written.

The same rule keeps a set-aside conversation's own **Changes** honest. Its
latest turn's diff ends at what its set-aside kept, not at what's on disk,
which is another branch's work.

A conversation's checkpoint log only gains a newer format when it gains a
set-aside. So a build from before forks existed refuses that one log, rather
than misreading it, and goes on reading every conversation that was never
forked.

## What a trace carries

Tracing is off until you name a collector. Naming one sends the *shape* of a
turn: which model, how many tokens in and out, how long each call took, which
tools ran, and which failed. That's a description of the work. It isn't the
work.

One thing is kept without a collector, and it's worth being exact about. Those
same spans go into a bounded ring in memory so the app's Traces panel can draw
them. The ring has no endpoint, no file, and no lifetime past the process. It
holds what the panel shows: a model name, a tool name, durations and token
counts. The two message fields aren't among its columns, so
`otlp_capture_content` can't put the conversation into it even when it's on.
Nothing in it leaves the machine, and quitting the app clears it if **Clear**
isn't to hand.

The conversation is a separate setting, `otlp_capture_content`, and it's off.
Turning it on puts `gen_ai.input.messages` and `gen_ai.output.messages` on
every completion span. That's the file the model read, the command it ran, the
diff it wrote, and whatever you pasted into the composer, sent to whatever
address is configured. There's no redaction pass and there isn't going to be
one. A harness can't know which line of a file it was handed is the secret.

Two things follow, and both are deliberate.

**Nothing infers content capture from an endpoint being set.** They're separate
decisions with different stakes, so they're separate switches. Turning
telemetry on tells you what a turn cost. It never tells anyone what was in it.

**The setting is read per turn, not at launch.** If you've just realized what
you switched on, you can switch it off and it takes effect on your next
message, not the next restart.

If you're pointing this at a collector you don't run yourself, leave content
capture alone. The token counts are the part that makes a dashboard useful, and
they're the part that can't leak a workspace.

## Keeping a turn

A rewind is the way back. This is the way forward, and it's the same list read
in the other direction.

The **Changes** drawer knows exactly which files each turn touched, and it
already holds what they looked like before. That's both halves of a diff, so
you can open up any turn and read it as one:

```
Turn 3 · 4m ago                                        2 files
  rename Widget to Gadget
  src/widget.rs · src/lib.rs

  [ Hide changes ]  [ Rewind to before this ]

  ┌ replace  src/widget.rs                             +12  −9
  │ 41  41    impl Widget {
  │ 42    -       pub fn new() -> Self {
  │     42 +      pub fn new(name: &str) -> Self {
  └ …
```

Nothing extra is written to produce those. A turn records what a file held
*before* it touched it. So the pre-image recorded by the next turn to touch
that file is, by construction, what this turn left behind. For the last turn to
touch it, what it left behind is still on disk. No post-images, no second
store.

The seam is a hand edit between two turns. It lands in the later turn's diff
instead of being attributed to nobody. That's the same assumption the rewind
already states when it warns it will overwrite "anything you changed by hand
since".

A file whose pre-image is a clone, or couldn't be held at all, is named with a
reason instead of a diff, not left out. A clone still comes back on a rewind;
the drawer just doesn't diff binary or very large files. These are the same files a rewind reports as
`skipped`. A turn that looks smaller than it was would be the worst version of
this view.

### Reading it back to somebody who did not write it

**Review this turn** sits beside the diff, above the offer to keep it, because
reading a change over is what you do *before* deciding to keep it.

It hands that diff to an agent with none of this conversation in it: not the
request, not the plan, not what you said when you rejected the first attempt.
That's the whole idea, not a way to save tokens. An agent asked to check its
own turn has to find a mistake using the reasoning that made it, and it'll
report that the code is fine. The reviewer has never seen the code before. It
reads the surrounding file to judge the hunk, and answers.

It can only read. Its tools are `explorer`'s, the same scope taken from the
same definition, and its context carries no checkpoint recorder. So a write
isn't something it declines to do. It has no way to perform one. It also
doesn't run anything: no build, no tests.

It does get what the turn *said*. That's the message the turn ended on, plus
the recorded results of every command it ran and every delegate it sent: the
command, whether it failed, and the last lines of its output. These are
claims, not context. The reviewer is told to check each one against the diff,
the files, and those results, then list it as supported, contradicted, or
can't tell. "The tests pass" beside a recorded test run that failed shows up
as contradicted, and a diff alone could never show that.

Each finding comes back as its own numbered item, complete on its own, so it
can be handed on by itself. Hover one and **Fork with this** tries the turn
again in a fork, with that finding added to its question (see
[Forking a turn](#forking-a-turn)). A review written as plain paragraphs
offers **Fork with this review** once, for the whole of it. A turn recorded
before turns were linked to their transcripts is reviewed on its diff alone,
as every turn used to be.

On a local model a review takes minutes, so **Stop reviewing** sits beside it
while it runs. Closing the drawer ends it too, since nobody's left to read the
answer. A stopped review reports nothing, not half of what it found.

The answer stays in the drawer. It's deliberately kept out of the
conversation, because a review in the transcript is a review in the context
window of every request after it. Avoiding that cost is why the review works
this way. The answer also says what produced it:

```
  2 files read by qwen3.6:27b, without the conversation that produced them —
  so it cannot know what was asked for, and may call a deliberate choice a
  defect.
```

That sentence isn't a disclaimer. It's the trade. A reviewer that could see the
request would be reasoning from the context that wrote the code, and there'd
be no point running it. Any file it wasn't shown (binary, or dropped to fit) is
named under the report. A review that covered four of a turn's six files and
didn't say so would read as a clean bill of health for all six.

Asking again about the same diff, claims, and model doesn't ask again. It
returns the review already made, says when it was made, and offers **Review
again** for when you want a second opinion anyway. Reviews are kept beside
the conversation's transcript, not in the project.

The terminal does the same thing: `taurus review` lists what there is, and
`taurus review --turn 3` reads one back, or shows the one already made
(`--again` asks anew). `--model` runs it on a model other
than the conversation's own. That's how you say "check that with the big one"
without moving the conversation onto it.

### Commenting on a turn

Reading a turn's diff, you'll often disagree with one line, not the whole
turn. Hover a line and press **+** to leave a comment on it. Enter adds it,
Escape drops it. The line gets a mark at its edge, and the comment waits in a
list above the composer:

![A comment being written under a line of a turn's diff, a line already
commented on marked at its edge, and the list of waiting comments above the
composer](screenshots/comments.png)

Comments go with the next message you send, not into a turn that's already
running. With comments waiting, the box can be empty: the comments are the
message. A message typed while a turn runs is held as usual, and the comments
go with it when it's sent. The ✕ beside one takes it back.

They're written into the message itself, under what you typed:

```
looks close

Comments:

- `src/widget.rs` line 42: `pub fn new(name: &str) -> Self {`
  keep the old constructor too
```

So unlike a selection sent with [**Ask about this**](capabilities.md#the-canvas),
they're in the transcript. A conversation reopened next week shows what you
said about which line, a retry resends the same comments, and the CLI reads
them like any other message.

The line's text is quoted beside its number on purpose. The number is where the
line was when the turn finished, and a later turn may have moved it. The model
finds the line by what it says. A removed line is named by where it was.

Comments are kept per conversation. Moving to another conversation and back
doesn't lose them, and they never go with another conversation's message.
Rewinding drops the ones on the turns it undid, since the lines they quote
are gone.

A plan waiting for your approval takes comments too, one per step: see
[Plan first](working-with-it.md#plan-first). They go in the same list and the
same message, as `- Plan step "Cache the build in OUT_DIR"`, and the
conversation keeps planning until you approve.

### Committing a turn

Below the diffs, in a workspace that's a git repository, is the offer to keep
it:

```
Commit message  [ rename Widget to Gadget                      ]

[ Commit this turn ]
Only this turn's files, and only these. Anything you have staged stays staged.
```

The message is seeded from what the turn was asked to do, and you can edit it.
A prompt says what someone wanted, and a commit message says what changed.
Those agree often enough to be a useful start, and rarely enough that
committing one unread is a habit worth not building.

The checkpoint log decides what goes in, not the frontend. The turn is named,
the backend re-reads which files it recorded, and those are the paths
committed. `git commit -- <paths>` is `--only`, so it commits the working-tree
state of exactly those paths and leaves the index alone. If you've staged
unrelated work, it's still staged afterwards. A turn that touched four files
commits four files, however dirty the rest of the tree is.

Three different things stop a path from being committable, and each is
reported in its own words instead of one shrug covering all of them:

```
a1b2c3d  rename Widget to Gadget — 2 files
  not committed  .env — is ignored by git, so it is not in the repository to commit
```

The other two are "already matches the last commit", for a file a later turn
or you put back, and a file that's gone and was never tracked. When *nothing*
survives that filter, the commit is refused, not made empty. The refusal
carries every reason it collected, because "nothing to commit" on its own would
send you looking for a bug that isn't there.

Each commit is offered on its own, and a conversation isn't a single commit.
Committing turn 3 and then turn 5 leaves turn 4's work in the tree,
uncommitted, and now sitting under a commit it isn't in. So the drawer records
which turns are already in `HEAD` and says so before the button:

```
[ out of order ]  Turn 4 changed files and is not committed. Committing this
                  one puts it into history ahead of work it came after.
```

When the turns share a file it says something sharper, because the problem is
worse than ordering. `git commit -- <paths>` commits what those paths hold
*now*. So an earlier uncommitted turn's edits to a shared file go into this
commit wearing this turn's message:

```
[ out of order ]  Turn 4 also changed src/parse.rs and is not committed. This
                  commit takes what those files hold now, so that work goes in
                  with it.
```

A turn that's already been committed is labeled with its commit in the list.
The label survives closing the drawer and reopening the conversation, because
the sha is in the checkpoint log, not in the window. Committing it again is
still allowed, and still says what it would do.

Neither warning refuses anything, and neither offers to squash a run of turns
into one commit. Both stop the silent version.

Committing is refused while a turn is running, for the same reason a rewind
is: the tool calls are still writing.

There's no git *tool*. The model reaches git through `run_command`, where the
permission engine sees the command and the sweep records what it did. A second
path would mean two things to keep in step, and two places to reason about the
sweep's caveat that `.git` isn't restored.

Reading a turn as a diff and committing it belong to the desktop app, not the
CLI. `taurus rewind` still lists and undoes turns, and the diffing and the
commit live in the shared core, so a `taurus commit` is a command away. But a
terminal already has `git diff` and `git commit` a keystroke away, and the
drawer is where you're looking when you decide a turn was worth keeping.

### Conversations know their branch

A new conversation records the branch it was started on, in its transcript
header beside the workspace and the model. Every file path in that
conversation, and every pre-image behind its rewind, describes the tree as it
stood on that branch.

So the rail names a branch only when it's *not* the one checked out now:

```
Fix the parser
on feat/parser · 3 files changed · 2h ago
```

Printing it on every row would make the common case noisier just to make the
rare case visible. That's the wrong trade in a list that dense. Older sessions
that don't record a branch, and sessions started outside a repository, carry no
branch and aren't labeled. Neither is "elsewhere", and guessing would put a
warning on every old conversation.

The rail label isn't the only place the branch shows up. Each turn records the
branch it *began* on into the checkpoint log. It's the branch the turn began
on because a turn that checks out another branch and then edits a file is
exactly the case worth warning about. Recording the branch when the first file
lands would record the destination. A rewind compares those branches against
what's checked out now and says so when they disagree. See
[What a rewind cannot put back](#what-a-rewind-cannot-put-back).
