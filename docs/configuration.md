# Configuration

<sub>[← Taurus AI Shell](../README.md)</sub>

The desktop app's **Settings** drawer edits providers, revokes permission
rules, and toggles skill and sub-agent synthesis. Everything it writes is a
plain file under `~/.taurus` that the CLI reads too, so the UI and a text
editor are interchangeable.

Every config file has two layers: the global `~/.taurus` and the workspace's
own `.taurus`. The workspace layer is read second and wins, the same
precedence skills use, **but only once you've said that workspace's config may
be read.** Until then only the global layer applies. See
[Trusting a workspace](#trusting-a-workspace).

Settings edits the **global** layer, and tells you when the current workspace
overrides a value on screen. That's deliberate: saving the merged view back
would write one project's overrides into the file every other project reads.

| File | Global | Workspace |
| --- | --- | --- |
| `providers.json` | Backends, including the header a key is sent in. Never the key itself, which lives in the OS keychain or an env var. Edit it by hand while the app is open and your next message uses the new list. | Overrides and additions for this project. |
| `mcp.json` | MCP servers over stdio or HTTP, in the same format Claude Desktop uses. Values may name env vars, and `env` and `headers` may name [saved credentials](#saved-credentials). The **MCP** panel reads and writes it; **Edit mcp.json** opens it. | Extra servers, or `{"disabled": true}` to switch an inherited one off. |
| `search.json` | Web search backends and which one is active. Never the key itself, which lives in the OS keychain or an env var, as with providers. | A different backend for this project, or field overrides on an inherited one. |
| `settings.json` | Last workspace, the two synthesis toggles, `shell_integration` (whether the terminal dock marks each command; on by default), theme and theme id, fallback model, `max_iterations`, `max_concurrent_agents` (how many sub-agents one message runs at once, 2 by default, 1 to 8, see [how many run at once](capabilities.md#how-many-run-at-once)), `context_strategy` (`compact` or `relay`, see [the context window](working-with-it.md#the-context-window)), `context_limit` (the working context in tokens, 200,000 by default, `0` for the model's whole window), `defer_tools` (`auto`, `always` or `never`: when MCP tools are offered by name until the model loads them, see [what goes out with every request](working-with-it.md#the-context-window)), `plugins`, which plugins are switched on or off, `voice_model`, the speech model the mic transcribes with (`base.en` by default, see [Talking instead of typing](working-with-it.md#talking-instead-of-typing)), `voice_language`, the language the multilingual models expect (a code such as `en` or `de`, or `auto`, the default), `dictation`, where the mic's recordings are transcribed: `engine` (`local`, the default, or `openai`) and, under `openai`, `base_url`, `model` (`whisper-1` by default), `api_key_env` and `api_key_header` (read from this file only, never a project's, see [Transcribing on a service](working-with-it.md#transcribing-on-a-service)), `notify_when_done` (on by default), `verify_changes`, whether a turn that changed files and ran nothing is asked once to check its work (on by default, see [Checking its work](working-with-it.md#one-thing-extends-a-turn)), `ui_scale` (the interface size in percent, 75 to 150, read from this file only), `terminal_shell` (read from this file only, never a project's), `checkpoint_clone_limit_gb` (how much one workspace's kept clones of large and binary files may hold, 20 by default, `0` for none, also read from this file only; see [Rewinding a turn](safety.md#rewinding-a-turn)), `terminal_font` and `terminal_font_size`, and `speech`, which reads replies aloud: `read_aloud` (off by default), `engine` (`system`, `elevenlabs` or `openai`), and each engine's own voice, model and `api_key_env` (plus `base_url` and `api_key_header` for `openai`, see [Reading replies aloud through the same gateway](#reading-replies-aloud-through-the-same-gateway)), kept so switching engines loses nothing (see [Hearing replies read aloud](working-with-it.md#hearing-replies-read-aloud)). A project's file can set `speech` too, and then it replaces yours whole in that project: **Settings › Voice** shows it and won't save it as yours, so change it in that file. A file that doesn't parse is shown at the top of **Settings › Behavior**, and the app won't write to it until you fix or delete it, so a typo never costs you the rest of the file. | The provider and model this project was last worked in, a step limit for turns here, how many sub-agents run at once, the context strategy, and the working context. Settings always writes the global file; when this one sets a value, **Settings › Behavior** says so under that control, because this one wins here. |
| `themes/` | Custom palettes, typefaces, wordmarks, logos, corner radii and column insets. See [Themes](#themes). | Themes that travel with the project, so a repository can brand the app for everyone who opens it. |
| `sketch-library.excalidrawlib` | The shapes in the sketch editor's library, in Excalidraw's own format. Written when a shape is added or removed; see [Sketching](working-with-it.md#sketching). | Not read. The library is yours, not a project's. |
| `skills/` | Skills available in every workspace. | Skills that travel with the project. |
| `permissions.json` | "Always everywhere" decisions. A file that doesn't parse grants nothing, is named in the log, and is never written over, so its rules are still there once you fix it. | "Always here" decisions, read the same way. |
| `sessions/` | Transcripts, in a directory per workspace. | — |
| `checkpoints/` | Pre-images of changed files, keyed by workspace like sessions and for the same reason. | — |
| `hooks.json` | Programs run at fixed points in a turn. | Extra hooks, or `{"disabled": true}` to switch an inherited one off. |
| `plugins/` | Plugins, each a folder of skills, sub-agents, MCP servers and hooks in Claude Code's layout. See [Plugins](#plugins). | Plugins that travel with the project. |
| `models/whisper/` | Speech models the mic downloaded, each checked against its pinned SHA-256. **Settings › Voice** deletes them. | — |
| `profiles/` | Who's using Taurus, a folder per profile. Global only, because a repository doesn't get to say who you are. See [Your profile](#your-profile). | — |
| `trust.json` | Which workspaces' own config may be read. Global only, because a repository that declared itself trusted would have declared nothing. A file that doesn't parse trusts nothing and is never written over. Trusting a folder then tells you which file to fix. | — |

## Your profile

**Settings › Profile** holds who's using Taurus. Today that's your name and
one switch:

- **Your name** is what you'd like to be called. It stays on this computer.
- **Tell the model your name** adds one line to every conversation's
  instructions, so the model knows who it's working with. It's off until you
  turn it on, because that line goes to whichever provider you're using. It
  takes effect on your next message.

The profile is a file, `~/.taurus/profiles/default/profile.json`:

```json
{
  "name": "Ada",
  "introduce": true
}
```

There's no workspace layer. A project can say how to work on it, but a
`.taurus/profile.json` committed by somebody else would put their name in your
prompt, so Taurus never reads one. An edit by hand is picked up at the next
reload or folder switch. A file that doesn't parse is shown on the Profile
tab, nobody is introduced until it's fixed, and the tab won't write over it.

Below them, **Saved credentials** holds the tokens your MCP servers use. See
[Saved credentials](#saved-credentials).

Each profile has a folder of its own so a second one can sit beside it. Only
`default` exists for now. See [Known gaps](known-gaps.md).

![Settings, Profile](screenshots/profile.png)

## Trusting a workspace

The workspace layer isn't passive data:

- `mcp.json` starts child processes.
- `providers.json` names the endpoint your conversation is sent to.
- `search.json` decides whether `fetch_url` may reach private hosts.
- `permissions.json` is a standing grant.
- `hooks.json` runs a program on every matching tool call or prompt.
- A skill can carry a script.
- A plugin in `.taurus/plugins/` can bring all of the above.

All of that travels in a repository you may have cloned a minute ago.

So there's one rule: **an untrusted workspace contributes no config at all.**
Your own `~/.taurus` still applies in full, so Taurus works normally in a fresh
clone. It just doesn't take instructions from the clone.

**Taurus asks nothing about a workspace that has no config of its own**, which
is most of them. A `.taurus/settings.json` holding only `last_provider` and
`last_model` doesn't count: earlier versions wrote that into every workspace
themselves, and the model a folder was last used with is now kept in
`~/.taurus/last-used.json` instead. The question only appears when the folder
actually holds something, and it lists what:

```
This project has configuration Taurus is not reading.
  1 skill
  1 MCP server
      probe: npx -y some-package
  2 standing permission grants — tools this project would allow without asking
```

MCP servers and hooks are listed by command line, not counted. That's the
only part of the list you can actually judge, and the part that starts a
process on your machine. A project's plugins are named, and their servers and
hooks are listed with the rest under the names they'd run as.

In the desktop app this is a banner above the composer, not a modal on open.
The decision isn't urgent: nothing from the folder is loaded, so nothing is
waiting on your answer. And a modal you must clear before starting work is how
a security prompt becomes a reflex. **Not now** dismisses it for that window
and records nothing.

In the terminal, every command prints one line when a workspace has config
going unread. You answer with `taurus trust`:

```
taurus trust             # what this workspace holds, and whether it is read
taurus trust --allow     # read it, from now on
taurus trust --revoke    # stop reading it
taurus trust --list      # every workspace trusted so far
```

Your answer takes effect immediately, not on the next launch. Trusting a
workspace loads its skills and agents and connects its servers. Revoking
unloads them and shuts the servers down.

In an untrusted workspace, the permission prompt offers **Allow once** and
**Deny**, and neither **Always here** nor **Always everywhere**. There's no
workspace layer to keep a standing decision in, and a grant for every project
shouldn't be made from one you haven't trusted. The prompt says why, so a lone
**Allow once** doesn't read as a bug.

## Hooks

A hook is a program Taurus runs at a fixed point in a turn: a command line in
`hooks.json` that reads what's about to happen on stdin and answers with an
exit code. There's no API to build against and nothing to compile.

```json
{
  "hooks": {
    "no-force-push": {
      "on": "pre_tool_use",
      "command": "./scripts/no-force-push.sh",
      "matches": { "tools": ["run_command"], "commands": ["git"] }
    },
    "format-rust": {
      "on": "post_tool_use",
      "command": "cargo",
      "args": ["fmt"],
      "matches": { "paths": ["**/*.rs"] }
    }
  }
}
```

**A hook can refuse and can't permit.** `pre_tool_use` runs *after* the
permission engine has allowed a call. A hook can stop something you permitted
but never permit something you refused, so adding hooks only ever shrinks what
a machine will do.

That's deliberate. The alternative is a second permission system sitting
beside the first and disagreeing with it. It's also what makes a project's
hook file safe to honor at all once you trust the project.

| Event | When | Can it stop anything? |
| --- | --- | --- |
| `pre_tool_use` | Before a tool call, after permission | Yes |
| `post_tool_use` | After a tool call, pass or fail | No, the call has happened |
| `user_prompt_submit` | When you send a message | Yes |
| `stop` | When a turn ends | No |

A turn here is one of yours: a message sent and answered. A delegation
inside it and a review of it aren't turns, so neither fires
`user_prompt_submit` or `stop`. Their tool calls still meet `pre_tool_use` and
`post_tool_use`.

`matches` narrows which calls a hook is about. Every field is optional.
Without `matches`, the hook applies to everything on its event.

- `commands` matches any program a command line runs, the same unit an
  "always allow" decision uses: a hook on `git` fires for `cd x && git push`,
  and `git` never matches `rm`. Names are compared bare, so a hook on `git` also covers
  `/usr/bin/git`, `Git` and `git.exe`. A line whose programs can't all be read
  from its words, like `env git push`, `sh -c '…'` or `$(…)`, runs every hook
  that has a `commands` filter, since none of them can tell it isn't about
  them.
- `paths` globs against the workspace-relative paths a call names, taken from
  each tool's own declaration of what it touches. One glob covers every tool
  that writes.

Hooks run with **no shell**. `command` is a program and `args` are its
arguments. If you want a pipeline, put it in a script and name the script.

**What a hook is told:** one JSON object on stdin. Reading it is optional:

```json
{
  "event": "pre_tool_use",
  "workspace": "/Users/me/project",
  "session_id": "s-1a2b",
  "tool": "run_command",
  "input": {"command": "git push --force"},
  "paths": ["src/widget.rs"]
}
```

`TAURUS_HOOK_EVENT`, `TAURUS_WORKSPACE`, and `TAURUS_TOOL` are in the
environment too, if your hook would rather not parse JSON. The working
directory is the workspace.

**What a hook says back:** its exit code, and nothing else. No JSON protocol
on stdout. A hook is usually three lines of shell, and a format it had to emit
*correctly* to be obeyed would sometimes come out wrong and be silently
ignored.

| Exit | Meaning |
| --- | --- |
| `0` | Fine. Anything on stdout reaches the model as a note, without terminal escapes. |
| `2` | Refused. stderr (or stdout) becomes the reason the model is given. |
| anything else | The hook didn't work. |

**A hook that can't run refuses.** A missing program, a crash, a timeout: on
`pre_tool_use` and `user_prompt_submit`, all of these deny. That's the
uncomfortable half, and it's on purpose. A hook exists to decide, and one that
couldn't hasn't approved anything. That includes a `hooks.json` that's there
and can't be used: its permissions, bytes that aren't UTF-8, a syntax error, the
wrong shape, or an entry that isn't valid. Both events refuse, naming the file
and what's wrong with it, until you fix or remove it. In a file with one bad
entry, the good ones go on running too.

You don't have to restart to get out of that. A refusal stops the model and your
prompts, not you: fix the file in any editor, and your next message reads the
fix. `taurus hooks check` names the problem without sending a prompt. A file like this isn't in `taurus hooks list` or Settings as hooks,
only as a problem, since the hooks refusing in its place aren't ones you wrote.

A typo in `hooks.json` that blocks every call is loud, names the hook and the
exit code, and takes seconds to fix. A guard that silently stops guarding
never gets fixed, because nobody knows. On `post_tool_use` and `stop` there's
nothing left to stop, so a failure there is reported and the turn continues.

`timeout_seconds` defaults to 30 and stops at 600. A larger number is lowered
to ten minutes, not refused, because a hook refused at load doesn't run at
all. `taurus hooks list` shows the limit each hook actually gets.

A hook runs inside a turn, so a hook that hangs is a turn that hangs. A hook
that hits its limit is killed and, on events that can still refuse, counted as
a refusal. The limit covers everything, including handing the payload to a
hook that never reads its stdin.

Stop ends a running hook the same way, and cancels (not refuses) the call it
was guarding. `stop` hooks are the exception: they run once the turn is over,
stopped or not, so Stop has nothing left to end and only their own limit
bounds them.

The kill reaches the whole process tree, not just the program the hook names.
A script that calls a linter takes the linter with it.

- On Unix the hook runs in its own process group, and the group is signaled.
- On Windows it runs in a Job Object. Ending the job ends every process in it,
  including one whose own parent has already exited.

Neither reaches a process that leaves on purpose. See
[Known gaps](known-gaps.md).

To see what will run, and why something isn't:

```
taurus hooks list      # every hook that will run, and what narrows it
taurus hooks check     # entries that would not load, with the field named
```

**Settings › Hooks** shows the same in the app: every hook from your file,
the project's, and each plugin, including the ones that are off and which
file switched them off. It writes `hooks.json` for you when you switch one:

- A hook you or a plugin defined can be switched off in this project only,
  which adds `{"disabled": true}` under its name in the project's file, or
  everywhere, which goes in yours.
- A hook the project defines is switched off in the project's file.
- Switching one back on removes the toggle that turned it off. If a layer
  below still has it off, such as a plugin that ships it disabled, the file
  says `{"disabled": false}` instead.

It won't write a `hooks.json` that doesn't parse. Writing or changing a hook
is still done in the file.

Hooks follow the trust gate like every other layered file. A workspace's own
`hooks.json` does nothing until you trust that workspace. See
[Trusting a workspace](#trusting-a-workspace).

## API keys

A key never goes in a config file. Type it into Settings and it goes to the OS
credential store, under the service `taurus` and the provider's id:

- Keychain on macOS
- Credential Manager on Windows
- the Secret Service on Linux

Web-search backends use the same store under `search:<id>`, since you choose
both kinds of id and a backend and a provider may well share a name. Speech
services use `speech:elevenlabs` and `speech:openai`, and the transcription
service uses `dictation:openai`, all stored from **Settings › Voice** or with
`--speech` and `--dictation`. The two OpenAI-shaped keys are kept apart even
when both point at OpenAI, so a key is only sent to the address it was stored
beside.

Or from a terminal:

```bash
taurus key set openai        # prompts, input not echoed
taurus key set openai < key.txt
pass show openai | taurus key set openai
taurus key set brave --search   # the same, for a web-search backend
taurus key set elevenlabs --speech   # or for a speech service
taurus key set openai --dictation    # or for the service that transcribes
taurus key status            # where every key comes from, every kind
taurus key clear openai
```

The key is read from stdin, never from an argument. A key on the command line
is visible to every process on the machine through `ps`, and it lands in the
shell history of whoever typed it.

**An environment variable wins over a stored key.** Exporting one is an
explicit act, usually in CI or a container with no keychain at all. If a
stored key silently beat it, headless runs would be unpredictable.

So `api_key_env` is optional. Name a variable and it wins. Leave it unset and
the stored key is used. `taurus key status` and the Settings field both show
which is in effect. Otherwise "I stored a key and it isn't being used" is a
401 that explains nothing:

```
$ taurus key status
ollama               none
openai               $OPENAI_API_KEY  (a stored key is being overridden)
azure                keychain
```

Settings never shows a stored key, only where it comes from. The field is for
typing a new one, not reviewing the old one. A secret handed to the webview
lives in JavaScript memory and whatever the DOM does with it, and nothing on
that screen needs the value.

Two platform details:

- On macOS the keychain grants access per binary. The first time the `taurus`
  CLI reads a key the desktop app stored (or the reverse), the OS asks you to
  allow it. "Always Allow" makes that once. An update is a new binary, so it
  can ask again. Loading never waits on that dialog: Taurus checks that a key
  is saved without reading it, and reads it the first time it's used (a
  provider's on its first request, a search backend's on the first search).
- On Linux the Secret Service is a running D-Bus service, not a file, and a
  headless box may have none. Then storing fails, `taurus key status` says so,
  and environment variables are the whole story.

## MCP servers

**Browse servers** in the MCP panel has the setup for the servers Taurus
knows: the command, which argument takes the directory, which header holds the
token. Adding GitHub doesn't start with reading a README.

Filling one in produces an ordinary entry and hands it to the same form you'd
use to type one by hand. You see the command line before anything is written,
and **Test** is the same Test.

![The catalog, listing the servers Taurus knows the setup
for](screenshots/mcp-catalog.png)

Adding one writes into `mcp.json` and nothing else. Nothing is downloaded and
no installer runs: `npx` and `uvx` fetch the program at launch, as they do for
an entry you typed. The blast radius of the button is a config file.

The list ships with the app instead of being fetched. Somebody reviewed each
entry in a commit against its source, which each card links.

That's the whole difference from a registry search. The reviewable part of
`npx -y @scope/package` is a package name, which says nothing about what the
package does. A search box returning those would ask for a decision nobody in
the loop can make. The costs:

- The list goes out of date between releases. The panel shows when it was last
  checked.
- A server not on it is added by hand: one extra step, not a dead end.

A stale list can't break a working setup. Installing copies the entry into
`mcp.json`, and the catalog never looks at it again.

**Some of what you'll search for isn't there, and says why.** Postgres has had
no first-party server since the reference one was archived and deprecated over
a SQL-injection vulnerability, and nothing official replaced it. Entries like
that show the reason instead of a button, so searching for something you
can't have gets an explanation, not nothing.

### Signing in

Hosted servers (Linear, Google Drive, and most vendor-run ones) use OAuth, not
a token you can paste. Add the entry, then press **Sign in** on its card.
Taurus discovers the authorization server, registers itself, and opens your
browser. Approving there sends the browser back to a loopback address Taurus
listens on until the request carrying this sign-in comes in. The tokens land in
the OS keychain, like provider API keys, and never in `mcp.json`.

A sign-in belongs to the URL it was made for. If you point an entry somewhere
else under the same name, Taurus stops before contacting the server and asks
you to press **Sign out**, then **Sign in** again, so a token never follows a
name to a new address. A
sign-in saved before Taurus recorded the URL doesn't say where it's from, so
it gets the same treatment once.

**A server with a client of its own.** Some servers don't let an app register
itself. They issue a client id ahead of time, through a developer console or
in a plugin, and accept only that. An `oauth` block on the entry names it,
spelled the way Claude Code's `.mcp.json` spells it:

```json
{
  "mcpServers": {
    "tracker": {
      "url": "https://mcp.tracker.example/mcp",
      "oauth": {
        "clientId": "abc123",
        "clientSecret": "${secret:tracker-oauth}",
        "callbackPort": 8080
      }
    }
  }
}
```

With a `clientId`, **Sign in** uses that client and registers nothing. PKCE
applies either way. `clientSecret` is only for a server that gave you one. It
takes `${VAR}` or a [saved credential](#saved-credentials), as a header does,
and stays in the entry, not in the sign-in. `callbackPort` is for a client
registered with one fixed redirect URI: Taurus listens on that port and sends
`http://localhost:<port>/callback`, which is what Claude Code sends, so a
client registered for Claude Code works here too. Leave it out and the OS picks
a port. The panel's form has no fields for `oauth`, so add it in the file. A
save from the panel keeps it.

**A server that has to be told.** Taurus finds a server's authorization server
from the server itself, and asks for the scopes its challenge or metadata names.
A server that publishes neither, or whose authorization server lives somewhere
discovery doesn't look, can be told both in the same block:

```json
"oauth": {
  "clientId": "abc123",
  "authServerMetadataUrl": "https://auth.tracker.example/.well-known/openid-configuration",
  "scopes": "issues:read issues:write"
}
```

`authServerMetadataUrl` is the authorization server's metadata document, and
it's read in place of discovery, at sign-in and on each connection after. It
has to be `https` (or `http` on `localhost`), redirects aren't followed, and a
document whose `issuer` isn't where it was fetched from is refused. `scopes`
is space-separated, as OAuth writes it, or a list, and is asked for in place of
anything the server says.

A sign-in also belongs to the client it was made with, because a refresh token
only works for the client it was issued to. If you add, change or remove the
`clientId` after signing in, Taurus asks you to sign out and in again.

Nothing starts that flow on its own. A browser window opening because a server
answered 401 would be the app taking over your screen for something you didn't
do. A server that needs an account says so and waits to be asked.

Every request carries a token minted for it, refreshed once it has expired, so
a window left open overnight keeps working with no failed call after the token
lapses. **Sign out** forgets Taurus's copy. The grant itself stays until you
remove the app in the provider's own settings, the only place it can be
revoked.

Stdio servers have no sign-in and aren't offered one. The MCP authorization
spec says a local program takes its credentials from the environment, which is
what `${VAR}` and saved credentials below are for.

**A token you type into the catalog goes to your keychain.** Filling in an
entry that asks for one saves it as a [saved credential](#saved-credentials)
named after the entry, and the file gets `${secret:github}` where the token
would have gone. An HTTP server's credential is pinned to its own host. The
one case that can't work that way is a stdio server saved into a project's
file, because a project's program never gets a saved credential. There, the
token is written into `<workspace>/.taurus/mcp.json`, a file one `git add .`
from being published, so Taurus asks you to confirm first. The same happens
on a system with no keychain.

`mcp.json` takes stdio and streamable-HTTP servers in the format Claude Desktop
and Claude Code use, so an existing `mcpServers` block pastes in unchanged:

```jsonc
{
  "mcpServers": {
    "filesystem": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"] },
    "remote": {
      "url": "https://mcp.example.com/mcp",
      "headers": { "Authorization": "Bearer ${EXAMPLE_MCP_TOKEN}" }
    }
  }
}
```

`${VAR}` is read from the environment wherever a value appears: a URL, a
header value, a stdio `command`, an argument, an `env` value. A server almost
always needs a credential, and the workspace `mcp.json` is meant to be
hand-written and version-controlled, so a literal token there is a token in
the repository. `providers.json` makes the same bargain for API keys.

An unset variable fails the server with the variable's name in the message.
Taurus doesn't send an empty `Authorization` header and get a 401 that looks
like a bad token instead of a missing one. A literal value passes through
untouched.

### Saved credentials

A token can live in your keychain instead of a file or your shell. Add it under
**Saved credentials** in **Settings › Profile**, then name it from a server's
`env` or `headers`:

```jsonc
{
  "mcpServers": {
    "linear": {
      "url": "https://mcp.linear.app/mcp",
      "headers": { "Authorization": "Bearer ${secret:linear}" }
    },
    "github": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-github"],
      "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "${secret:github}" }
    }
  }
}
```

The file only names it, so it's safe to read, share and commit. The value is
read from the keychain when the server starts and never comes back to the
screen. The list of names lives in
`~/.taurus/profiles/default/credentials.json`, beside your profile.

A reference is only text, and a project's own `mcp.json` can write one as
easily as yours. So each credential lists the hosts it may go to, and every use
is checked:

- **An HTTP server** gets it when its URL's host is on the list.
  `*.example.com` covers every subdomain of `example.com`, but not
  `example.com` itself. A pasted URL is cut down to its host.
- **A credential with no hosts listed** goes to any server, but only one
  defined in your own `~/.taurus/mcp.json`.
- **A stdio program** gets it only when your own `mcp.json` defines it. A
  project's program is a program the project chose, and it could send the
  value anywhere, so it never gets one. Give it a `${VAR}` instead.

A plugin's server counts as the layer the plugin is installed in. Workspace
trust already stands between a project and its servers. This is the second
gate, for the case trust can't see: a folder you trusted once, and a
`git pull` since that added a server.

A refused or missing credential fails that server with a message saying which
rule stopped it and what to change. `${secret:…}` is refused outright in a
`command`, an argument or a URL, all of which get logged and shown.

Saving or removing a credential restarts the servers that use it, and no
others. Their entries read the same as before, so without the restart they'd
keep running with the old value. **Settings › Profile** shows which servers
use each credential, and whether the keychain still holds it.

### The MCP panel

**MCP** in the rail lists every configured server across both layers: what
each one is, whether it connected, and what it offers. Adding, editing,
enabling, and removing each write one entry of `mcp.json`. The rest of the
file is copied through untouched, including keys this version doesn't model.
So a server added in the panel and one pasted by hand are the same thing, and
neither route disturbs the other. **Edit mcp.json** covers anything the form
can't express.

**Test** connects the entry in front of you, reports the tools it found, and
disconnects. It registers nothing and leaves any live connection alone, so you
can check an edit before you save it.

Each connected server shows its cost, such as **~1.2k tokens of every
request**, and the header shows a total for the drawer beside the tool count.
That's the number the switch next to it is for.

You pay for a tool on every iteration of every turn, called or not. Four
servers left on out of habit are four servers the conversation starts out
owing. On an 8k window, that's the difference between a harness that works and
one with no room left to think in. It's the Context panel's fixed-half figure
narrowed to one server, from the same arithmetic, so the two can't disagree.

A server that isn't running is priced from the last time it was: **~3.4k
tokens of every request when on · seen 2h ago**. Every reload writes down what
each connected server listed, in `~/.taurus/cache/mcp-seen.json`, so the
figure before you flip a switch is what flipping it brings back. It's only
shown for the entry it was recorded from. Point the server at a different
command or URL and it shows nothing until it has run again. The time is always
shown with it, because a server's tools can change without its entry changing,
such as an `npx` package updating. A server that has never run here shows no
figure, not a zero. A connected server that offers nothing shows a real `~0`,
which is worth saying out loud: it's a child process running for no benefit.

**Compact schemas** cuts what every server costs. It's the box under the
total, or `compact_mcp_schemas` in `settings.json`. Each tool keeps every
argument, type, enum, default and `required` list. Each top-level argument
keeps the first sentence of its description, and everything below that keeps
none. A call that was valid before is still valid. What the model loses is the
prose, which is usually most of a schema. It's off by default because it
changes what the model is told about somebody else's tools. A server whose
nested fields need explaining gets called wrong without it. Switching it
re-wraps the running servers' tools without restarting them, and the figures
are repriced on the spot.

The figures are estimates at four characters a token. To see what a backend
actually bills for a server, run `taurus mcp cost <server>`. It sends the same
tiny request with and without that server's tools, a few times, and reports
the median difference in the input tokens the backend reports beside the
estimate. That spends real tokens: two small requests per repetition (three
repetitions by default) on the session's model, which `-p` and `-m` change.

A stored value that isn't a reference is treated as a secret. A reference is
`${VAR}` or `${secret:name}`, optionally after `Bearer`, `Token` or `Basic`.
The panel is told the key is set but never gets the value. Leave the field alone
to keep what's on disk, or type over it to replace it.

**A token you type into a header or variable goes to your keychain.** A
**Keychain** box appears beside any value you type that isn't a reference.
It's ticked for every header, and for a variable whose name says it holds a
credential (`TOKEN`, `KEY`, `SECRET`, `PASSWORD` and the like). Saving with it
ticked stores the value as a [saved credential](#saved-credentials) named after
the server and the key, such as `github-authorization`, and writes
`Bearer ${secret:github-authorization}` into the file. The scheme stays in the
file, and only the token moves. An HTTP server's credential is pinned to its
own host. Untick the box to write the value as typed.

The box isn't offered to a stdio server in a project's file, which can't use a
saved credential, or on a system with no keychain.

![Editing a server, with a token typed into its header and Keychain
ticked](screenshots/mcp-keychain.png)

Saving reconnects the MCP servers and nothing else. Skills, providers, and the
index are untouched, the same rule agent edits follow. The one exception is the
agent roster, and only when a save changes which tools the servers offer. An
agent can be scoped to an MCP tool, so adding its server has to make that agent
usable, and deleting the server has to stop the roster claiming a tool that's
gone.

Saving restarts the server you saved, plus any other server whose entry changed.
Everything else keeps running. The same goes for switching folders and for
trusting or revoking one: a server only restarts when its merged entry is
different, so your global servers carry on across a switch. "Different" means
what would actually start. A `${VAR}` whose value changed counts, and so does a
folder's own entry for a server with the same name. The folder itself doesn't:
a server starts in Taurus's own working directory, and nothing tells it which
folder is open. A server that isn't connected, because it never started or
stopped answering, is always started again. **Reconnect** restarts every
server regardless, which is what you want for one that's hung. Signing in or
out restarts that server, since a connection keeps the credentials it opened
with.

### When a server will not start

The most common failure isn't a wrong entry. An app launched from the Dock or
Finder inherits the launcher's environment. On macOS that PATH is
`/usr/bin:/bin:/usr/sbin:/sbin`: no Homebrew, no nvm, no pyenv, no
`~/.local/bin`. `npx` and `uvx` live in exactly those places, so a correct
entry for an installed program fails with "command not found".

Taurus asks your login shell for its PATH at startup and merges what it
finds, which fixes this for most setups. It uses `-l -i`, because nvm and pyenv
install themselves into `.zshrc`, not `.zprofile`.

Windows has the same problem in a different form. A program there gets a
copy of whatever started it, as it was then, so a Taurus started before you
installed Rust, or started from VS Code or an old terminal, doesn't have
`cargo`. A new Windows Terminal tab does, because it reads the PATH saved in
your Windows settings. Taurus reads that one too, the system entries then
yours, and adds whatever's missing after what it already had. Nothing that
started Taurus loses its place at the front.

Installed something since? Press **Reconnect**. It asks your shell (on
Windows, the registry) again before restarting the servers. The new PATH
reaches every program Taurus starts from then on, not only MCP servers:
`run_command`, skill scripts, hooks, git, and a new terminal tab. It only
ever adds directories.

The panel's **Program search path** section shows the result:

- the directories being searched
- which of them the shell (or the registry) contributed
- when a server's command isn't among them, that it couldn't be found

Set `TAURUS_SKIP_LOGIN_PATH=1` to skip the probe. A program named by its full
path doesn't need it.

The panel also tells you, so you don't have to find out:

- A server that won't parse is reported **by name, with the key that's
  wrong**, and its neighbors still load. One typo doesn't discard every
  server in the file.
- A server switched off is listed as `off`, not hidden.
- A server that never answers is given up on after 60 seconds, so one hung
  program can't stall the reload the others are waiting for.
- A server that **stops** answering partway through a session goes back to
  red with the reason, instead of staying listed as connected while every
  call against it fails. Its tools leave the model's list from the next turn
  on, as if you'd disconnected it. Press **Reconnect** to start it again and
  bring them back.

### What a call may take

Every tool call an MCP server serves has two limits, because a server is a
program nobody here reviewed, running in the same window as everything else.

**Two minutes of silence.** A call silent for two minutes is given up on, and
the model is told the server either hung or reports no progress. The clock
measures *silence*, not work. Every progress notification restarts it, so a
job that legitimately takes an hour and says so is never cut off.

There's no ceiling beyond that, since Taurus can't usefully guess how long
your build takes. **Stop** ends a call at any point, and tells the server to
stop instead of just walking away from the answer.

**A share of the context.** A result too large for the window is cut to its
head and tail, with a line saying how many bytes went and where. The whole
answer is written where long command output goes, so the middle is a
`read_file` away, not lost. Pictures are never cut, since half an image is a
broken image. The share is the same one the shell tool takes.

### What the agent may and may not do

**The agent can draft an entry but never install one.** `draft_mcp_server`
takes a name and a command line and hands back a block to paste, the file it
belongs in, and what you must fill in first. It writes nothing and starts
nothing.

That differs from skills and sub-agents on purpose. Those are reviewable: what
you approve is the text that will run. An MCP entry points at code nobody in
the loop has seen (the reviewable part of `npx -y @scope/package` is a package
name), and that program runs at every launch, before any tool call, outside
the permission engine. A review card there would ask for a decision with the
information missing. So the model does what it's good at, knowing the
server's name and which arguments it takes, and installing stays with you.

The panel doesn't change that. It's a form *you* fill in, the agent can't
reach it, and drafting still writes nothing and starts nothing. It changes
where you install: in a window that can tell you the entry is malformed, the
program isn't on the PATH, or the server doesn't answer. A text editor can
tell you none of that.

Secrets are never carried through the draft. `env` and `headers` take variable
and header *names*. The block has `<replace-me>` where each value goes, and the
model is told to explain each one, not guess at it. A key the model typed would
live in the transcript, and every copy of it, for as long as the conversation
is kept. The block is rendered through the same type the loader reads, so what
comes back will parse.

## Language servers

After `write_file` or `edit_file` changes a file, Taurus asks the language
server for that file's language what it thinks, and puts the answer in the
call's result. The model reads it before its next edit. What it reads is
covered in
[Checked as it's written](working-with-it.md#checked-as-its-written).

It's on by default, and needs nothing installed beyond the server itself.
Each of these is used when its program is already on your `PATH`, and only
then:

| Server | Files | Program |
|---|---|---|
| `rust-analyzer` | `.rs` | `rust-analyzer` |
| `typescript-language-server` | `.ts` `.tsx` `.js` `.jsx` and the `m`/`c` variants | `typescript-language-server` |
| `pyright` | `.py` `.pyi` | `pyright-langserver`, else `basedpyright-langserver` |
| `gopls` | `.go` | `gopls` |
| `clangd` | `.c` `.h` `.cc` `.cpp` `.cxx` `.hh` `.hpp` | `clangd` |

Nothing is downloaded. A server that isn't installed is never mentioned, so a
machine without `clangd` doesn't hear about it on every C edit.

A server starts the first time a file it covers is read or written, and keeps
running for the rest of the session. A read starts it without waiting, so it's
usually ready by the time the file is edited.

**Only in a trusted workspace.** Starting a language server runs the project's
code: rust-analyzer runs build scripts and proc macros, and other servers load
a project's own plugins. That's the project configuring your machine, which is
what the [trust prompt](#trusting-a-workspace) is the gate for. So in a
workspace you haven't vouched for, none start, whatever the settings say.

Configure it under `lsp` in `settings.json`, globally or per project:

```json
{
  "lsp": {
    "enabled": true,
    "timeout_ms": 3000,
    "servers": {
      "clangd": { "disabled": true },
      "rust-analyzer": { "command": ["/opt/homebrew/bin/rust-analyzer"] },
      "ruff": { "command": ["ruff", "server"], "extensions": ["py"] }
    }
  }
}
```

- `timeout_ms` is the longest one write waits, a server's start included,
  between 500 and 30,000. A server slower than that keeps starting, and
  checks the edits after.
- A server named like a built-in changes that one. `command` replaces its
  program, `extensions` its files, and `disabled` switches it off.
- Any other name adds a server, and needs both `command` and `extensions`.
  `language_id` sets the protocol's name for the language when it isn't the
  extension. An added server takes over the extensions it names from any
  built-in, so `ruff` above checks `.py` instead of pyright.
- The block replaces the one in a lower layer whole, like `speech`. A project
  that sets `servers` is stating the list it wants.

A plugin's own language servers (`lspServers`, `.lsp.json`) aren't started.
Name the ones you want here instead.

## Plugins

A plugin bundles skills, sub-agents, MCP servers and hooks under one name. The
layout is Claude Code's, so a plugin written for Claude Code installs here as
it is:

```text
my-plugin/
  .claude-plugin/plugin.json   name, version, description, component paths
  skills/<skill>/SKILL.md
  agents/<agent>.md
  .mcp.json                    {"mcpServers": {...}}
  hooks/hooks.json             Taurus's hook format, or Claude Code's
```

Codex and GitHub Copilot plugins use the same layout with the manifest
somewhere else, so they install as they are too. Taurus looks for the
manifest in this order and reads the first it finds:

- `.claude-plugin/plugin.json` (Claude Code)
- `.codex-plugin/plugin.json` (Codex)
- `plugin.json`, `.plugin/plugin.json`, `.github/plugin/plugin.json`
  (Copilot)

Copilot's other places are read too: `hooks.json` at the plugin's root,
`com.github.copilot/hooks/hooks.json`, agents in `com.github.copilot/agents/`,
and agent files named `<agent>.agent.md`.

Only `name` is required in the manifest, and the manifest itself is optional:
a folder without one is named after itself. A name is lowercase letters,
digits and hyphens, starting with a letter, and can't be `claude`,
`anthropic` or `claude-code`. A name that only starts with one, like
`claude-security`, is fine: Anthropic's own plugins are named that way.

Plugins live in `~/.taurus/plugins/` (yours) and a project's
`.taurus/plugins/` (the project's). Install one from a folder or a git URL:

```bash
taurus plugin add ~/code/ops-plugin            # copied in
taurus plugin add https://github.com/acme/ops-plugin.git --ref v1.2
taurus plugin add https://github.com/acme/plugins/tree/main/plugins/ops   # one folder of a repository
taurus plugin add ../ops-plugin --project      # into this project
taurus plugin list                             # what each brings, and whether it's on
taurus plugin disable ops                      # or enable; --project for this project's settings
taurus plugin update ops                       # fetch it again from where it came from
taurus plugin remove ops
taurus plugin validate ./ops-plugin            # check one without installing it
taurus plugin new kit --description "My tools" # an empty plugin of your own
```

**A plugin can be one you made.** `taurus plugin new`, or **Make a plugin** in
the Plugins drawer, writes a manifest and empty `skills/` and `agents/`
folders. It has no source, so nothing updates it. The skill and agent editors
offer it as a place to save, and its skills and agents open, change and
delete like your own. That's the way to bundle what you've written so it can
be shared, since the folder is a plugin any client that reads Claude Code's
layout can load.

A plugin with no `.claude-plugin/plugin.json` is named after the folder or
repository it came from. Hand `add` a marketplace (a repository with
`.claude-plugin/marketplace.json`, like Claude Code's own) and it installs
nothing, but lists the plugins in it with the address to add each one by.

In the desktop app it's **Plugins** in the rail, which does the same.

![The Plugins drawer: a Claude Code plugin with its skills and MCP servers and
two notes about servers it can't start as written, and a project plugin with a
part Taurus doesn't run](screenshots/plugins.png)

**A plugin is checked before it's installed.** One that wouldn't load isn't
installed, and the reasons are the error. A clone is made at the ref you
name (the default branch otherwise) and stays at that commit until you run
`update`, which fetches that same ref again. A plugin added with `--ref v1.2`
stays on `v1.2`. You can't add a folder that holds the plugins folder itself,
like `taurus plugin add . --project`, since it would be copied into itself. An
`update` is held to the same check: a new copy that wouldn't load is turned
away, and the one you have stays. A clone's `.git` is dropped, so a project's `.taurus/plugins/` holds plain
files rather than a repository inside yours. Links in a plugin folder aren't
followed when it's copied in, because one could point anywhere on the machine
it was made on.

**A plugin whose hooks file can't be used refuses, like a broken `hooks.json`.**
That covers a syntax error, the wrong shape, a bad entry, a file that can't be
read, and a hooks file its manifest names that isn't there. You can only get
there by editing an installed plugin, or by a file going missing. Every prompt
and tool call is refused, naming the plugin, the file and what's wrong. The
plugin's skills, agents and servers stay out until then.

There are three ways out, and any of them takes effect on your next message
with no restart:

- Fix the file.
- Switch the plugin off with `taurus plugin disable ops`. A plugin that's off
  doesn't refuse.
- Remove it with `taurus plugin remove ops`.

Add `--project` to either command for a project's plugin. **Plugins** in the
rail does both in the app. A fetched plugin's `taurus plugin update` also mends
it, if the new copy is fine.

**Every part is named under its plugin**, as Claude Code names them. Skill
`deploy` in plugin `ops` is `ops:deploy`, and so is an agent. Run it as
`/ops:deploy`. A plugin's MCP server `db` is keyed `plugin_ops_db`, which makes
its tools `mcp__plugin_ops_db__query`. So two plugins never collide with each
other or with anything of yours, and a plugin can't quietly replace a skill
you wrote. A project plugin with the same name as one of yours replaces it.

**A plugin's commands run as `/plugin:name`.** Each Markdown file in its
`commands/` folder is a command named after the file, so `commands/fix-issue.md`
in `ops` is `/ops:fix-issue`. A file in a subfolder keeps its own name. A
manifest's `"commands"` adds folders or single files to that. Claude Code
folded its commands into skills, and Taurus reads them the same way: a command
is a one-file skill, so it shows up in **Skills** and the model can pick it
too, unless its frontmatter says `disable-model-invocation: true`. When a
skill and a command share a name, the skill runs.

A command's frontmatter is optional. Without a `description`, the first line
of the file stands in. `argument-hint` shows beside the name as you type it.
What you type after the name fills the file:

- `$ARGUMENTS` is the whole line, and `$1` to `$9` are its words. A quoted
  phrase counts as one word, and a position past the last word is empty.
- With neither in the file, what you typed is added at the end under
  "User input", so it isn't lost.
- `` !`git status` `` asks for that command's output. Claude Code runs it
  before sending the prompt. Taurus asks the model to run it with
  `run_command`, so it goes through the same permission check as any other
  command. Typing a command never runs a program on its own.
- `model` isn't used, because a command runs on the conversation's model. The
  command says so on its row in **Skills**.
- `allowed-tools` is shown and grants nothing, as it is for a skill.

Its parts show up in **Skills**, **Agents** and **MCP** with where they came
from. They aren't edited there: a plugin's files are the plugin's, and an edit
would be lost on the next `update`. A plugin's MCP server can still be switched
off in the MCP panel, which writes `{"disabled": true}` under its key in your
own `mcp.json`.

**Switching a plugin off** is a line in `settings.json`, in your layer or the
project's, merged name by name:

```json
{ "plugins": { "ops": false } }
```

A plugin not named there is on, unless its manifest says
`"defaultEnabled": false`.

**Paths in a plugin's config.** `${CLAUDE_PLUGIN_ROOT}` is the plugin's
folder, and so are `${PLUGIN_ROOT}` (Codex), `${COPILOT_PLUGIN_ROOT}` and
`${TAURUS_PLUGIN_ROOT}`. `${CLAUDE_PLUGIN_DATA}` and its three matching
spellings are `~/.taurus/plugin-data/<name>/`, made the first time something
names it. `${CLAUDE_PROJECT_DIR}` is the workspace. They're filled in a
server's command, args, env, URL and headers, and in a hook's command and
args. A hook in another agent's format also gets them as environment
variables. Its shell expands them there, so a folder name with a space or a
`$` in it stays one path.
Component paths in the manifest start with `./` and can't leave the plugin's
folder.

**What isn't run.** Some parts of Claude Code's format have nothing in Taurus
to run them. Each is listed on the plugin by name, with why, rather than
skipped in silence:

- LSP servers, output styles, workflows, themes and monitors.
- `modules` in a hooks file: TypeScript that extends Claude Code's own
  interface. A hooks file that holds only `modules` isn't broken, and its
  plugin loads.
- `bin/`, which Claude Code puts on `PATH`. A plugin's servers and hooks can
  still name a program in it by path.
- A plugin's own `settings.json`, `userConfig` (so `${user_config.…}` stays
  unfilled), and `dependencies`.
- Codex apps (`apps`, `.app.json`), and Copilot's rules and LSP servers.
- Any hook event or hook type with nothing here to run it. See below.

Two things the real plugins Claude Code ships turned up:

- An MCP server with an empty `url` is a placeholder Claude Code fills in from
  its own connectors. It isn't started, and the plugin says so.
- A server that names its own `oauth` client. Its `clientId` and
  `callbackPort` are what **Sign in** uses (see
  [Signing in](#signing-in)). Claude Code keeps a client's secret in its own
  keychain, not in the plugin, so a server whose client needs one has to be
  added to your own `mcp.json` with `clientSecret`. Its
  `authServerMetadataUrl` and `scopes` are read too. Claude Code's `xaa` isn't,
  and the plugin names any server that sets it.

**A project's plugins are project config.** They wait for the workspace to be
trusted, like everything else in `.taurus/`, and the trust prompt names them.

### Hooks from Claude Code, Codex and Copilot

A plugin's hooks file can be in Taurus's format (see [Hooks](#hooks)) or in
another agent's, and Taurus tells them apart by shape. Taurus's maps a hook's
name to an object. The others map an event to a list:

```json
{"hooks": {"PreToolUse": [{"matcher": "Bash",
  "hooks": [{"type": "command", "command": "\"${CLAUDE_PLUGIN_ROOT}/guard.sh\""}]}]}}
```

That's Claude Code's format. Codex uses it as it is, and Copilot reads it
too. Copilot also has its own, with camelCase events (`preToolUse`) and
`bash`/`powershell` commands in place of `command`. Hooks inline in a
manifest are read the same way. Each entry that can run becomes a hook named
`<plugin>:<Event>#<n>`, and `taurus hooks list` shows which format it came
from.

The events map onto Taurus's four:

| Claude Code, Codex | Copilot | Taurus |
| --- | --- | --- |
| `PreToolUse` | `preToolUse` | `pre_tool_use` |
| `PostToolUse` | `postToolUse` | `post_tool_use`, after a success |
| `PostToolUseFailure` | `postToolUseFailure` | `post_tool_use`, after a failure |
| `UserPromptSubmit` | `userPromptSubmitted` | `user_prompt_submit` |
| `Stop` | `agentStop` | `stop` |

Taurus speaks each hook's own protocol, so the hook doesn't have to know
it's running here:

- **Tool names.** A matcher sees the tool under the hook's own names:
  `run_command` is `Bash` (Copilot: `bash`), `edit_file` is `Edit`,
  `MultiEdit` or Codex's `apply_patch` (Copilot: `edit`), and `write_file` is
  `Write` (Copilot: `create`). `read_file`, `glob`, `grep`, `fetch_url` and
  `web_search` map the same way. An MCP tool keeps its `mcp__server__tool`
  name. A matcher is a name, `A|B`, or a regex over the whole name.
- **`if` conditions** like `Bash(git push:*)` or `Edit(src/**)` narrow a
  hook further, as in Claude Code. A command rule matches any one command in
  a line, so `cd repo && git push` is a push.
- **What it's told.** stdin carries `tool_name`, `tool_input`,
  `hook_event_name`, `session_id` and `cwd` (Copilot: `toolName`,
  `toolArgs`, `sessionId`). Arguments are renamed to that tool's own names,
  and paths are absolute, so `.tool_input.file_path` is there for a hook that
  reads it.
- **What it says back.** A JSON answer on stdout is read for a decision:
  `permissionDecision: "deny"` (top-level or under `hookSpecificOutput`),
  `decision: "block"`, or `continue: false` refuses, with its reason.
  `additionalContext` and `systemMessage` reach the model as a note. Exit 2
  refuses, as it does everywhere. stdout is kept to 32 KB, and an answer cut
  off there refuses, because a refusal past the cut can't be read. Send logs
  to stderr.
- **Where it runs.** The command runs under `sh -c` (`bash -c` for Copilot's
  `bash`; `cmd /C` or PowerShell on Windows) in the workspace. A command
  starting `./` names the plugin's own file, as Codex runs it.

Three rules hold whatever the format says:

- **`allow` permits nothing**, and **`ask` refuses**, because a hook here
  can't ask anyone. See [Hooks](#hooks).
- **A hook that breaks on `pre_tool_use` or `user_prompt_submit` refuses**,
  as every Taurus hook does. Claude Code and Codex carry on past one.
- **A `Stop` hook that blocks is reported, not obeyed.** In Claude Code that
  means "keep going", which Taurus doesn't do, so its reason reaches the
  model as a note instead.

What has nothing here to run it is listed on the plugin, with why, and none of
it runs:

- Events other than the five above, like `SessionStart`, `PreCompact` and
  `SubagentStop`.
- `prompt`, `agent`, `http` and `mcp_tool` hooks. Taurus hooks are programs.
- `async` and `asyncRewake` hooks, which run in the background and report
  later. A Taurus hook runs inline with the call it's about.

## Themes

The window ships two palettes and follows your system between them. A
**theme** sets whose colors, typefaces and wordmark they wear. It's a file in
`~/.taurus/themes/`. Settings › Appearance edits it, but you can also write one
by hand.

![Settings, Appearance](screenshots/appearance.png)

A theme supplies fourteen colors, three typefaces, a wordmark and logo, a
corner radius and two column insets, and nothing else. It can be that small because `src/styles.css` names
its raw values exactly once and speaks in *roles* everywhere else: a panel is
`--bg-raised`, a hairline is `--rule`, the lead accent is `--accent`. Fourteen
colors at the top move six thousand lines below them.

There's no stylesheet, selector or length beyond those. A theme that could
restate a rule could break a layout in a way only its author could reproduce.

### The file

Everything is optional. The common case is a different accent, which takes
four lines:

```json
{
  "name": "Midnight",
  "dark": { "accent": "#b48cff", "accent-hover": "#c9aaff" }
}
```

Anything you leave out falls through to the shipped palette, which also keeps
a theme written today working after the app adds a token tomorrow. A fuller
one:

```json
{
  "name": "Acme",
  "dark": {
    "ink": "#07090d",
    "surface-1": "#10141c",
    "surface-2": "#182131",
    "surface-hover": "#141a26",
    "line": "#26314a",
    "text": "#eef2f6",
    "text-dim": "#9aa6bb",
    "text-faint": "#7c8b9c",
    "accent": "#b48cff",
    "accent-hover": "#c9aaff",
    "on-accent": "#07090d",
    "ok": "#a3ffb0",
    "warn": "#ffbb7c",
    "danger": "#ff9a9a"
  },
  "light": { "accent": "#6b3fd4", "on-accent": "#ffffff" },
  "fonts": { "display": "IBM Plex Sans", "body": "Inter", "mono": "JetBrains Mono" },
  "brand": { "wordmark": "acme", "logo": "acme.svg" },
  "shape": { "radius": 0.4, "gutter": 28, "rail-gutter": 18 }
}
```

| Key | What it is |
| --- | --- |
| `name` | What the picker calls it. Falls back to the file name. |
| `dark`, `light` | The fourteen colors, by the names in the table below. Hex only: `#rgb`, `#rrggbb` or `#rrggbbaa`. |
| `fonts` | `display`, `body`, `mono`. A family name, not a stack. The fallbacks after it stay the app's, so naming a font you don't have degrades instead of breaking. **Settings › Appearance** names any it can't find, and the theme editor says so under the field as you type. It has to be **installed on the machine**. The window loads no remote stylesheets, so a theme can't bring a typeface with it. |
| `brand.wordmark` | The word beside the mark. An empty string is a real answer and means a mark on its own. Leaving the key out keeps `taurus`. |
| `brand.logo` | An SVG, PNG, JPEG or WebP up to 256KB. A bare name is read from the theme file's folder, so a logo committed beside it travels with it. |
| `shape.radius` | Multiplier on the corner-radius ladder, 0 to 3. `0` is square, `1` is as shipped. |
| `shape.gutter`, `shape.rail-gutter` | The two column insets, in px, up to 96. |

The color names are *jobs*, not colors. The design system names its accents
after what they happen to be (cyan, peach, mint), which is fine with one
palette and absurd in a file whose whole point is that the accent might be
violet.

| Name | Where it is |
| --- | --- |
| `ink` | The window itself, and the native ground behind the webview. |
| `surface-1` | A panel raised off it: the rail, a drawer, a card. |
| `surface-2` | A panel raised off that, and the active state of a row. |
| `surface-hover` | The step between, so a hover reads as on the way to a selection, not as one. |
| `line` | The one hairline weight. |
| `text`, `text-dim`, `text-faint` | Three weights, brightest first. The faint one carries the 10px mono micro-labels. |
| `accent`, `accent-hover` | The lead color. |
| `on-accent` | What stays legible on top of it, like a filled button's label. |
| `ok`, `warn`, `danger` | The three signals. |

### Dark, light, or both

`dark` and `light` are separate palettes, not one palette with a base. Fill in
both and the System/Light/Dark choice keeps working under your brand. "Follow
the system" is a preference people keep, and a theme that couldn't honor it
would quietly take it away.

Fill in only one and you've said *this brand is dark*. Selecting it pins the
mode, and the three choices say why instead of seeming to do nothing. A theme
that only changes the typeface and wordmark names neither palette, and is as
good in daylight as at night.

### Contrast

The editor measures every pair the app actually puts on screen:

- body text on each of the three surfaces
- the faint labels
- the accent
- the label on a filled button
- the three signals

It names each pair below 4.5:1 by where it is on screen, not by which two
tokens it's between.

It warns, it doesn't refuse. WCAG's floors are the right default, but it's
your machine and your screen, and a checker that blocked saving a 4.2:1 would
be enforcing a taste. What it won't do is let it happen silently, which is
where a branding feature ends up if nobody builds this.

### Where a theme can live

Both config layers, like everything else here. `~/.taurus/themes/` is yours.
`.taurus/themes/` inside a workspace travels with the repository, which is how
a project brands the app for everyone who opens it.

A workspace theme shadows a global one of the same name, the precedence skills
and providers use. It's [trust-gated](#trusting-a-workspace) too: a theme
names a file path for its logo, so a cloned repository's themes aren't read
until you've said the folder's config may be.

Editing a theme saves it back to the layer it came from. A theme a repository
ships stays in the repository instead of being forked into your home
directory, where the project could never see it again.

A file that won't parse costs only itself. The rest still load, and Settings ›
Appearance says what's wrong, naming the file, the key and what to put there.
The same goes for a color that isn't a color, a missing logo, or a size past
its maximum: the theme paints the part of itself that works.

## Turning off the write protection

A command let through by a standing grant runs under a write deny-list (see
[Permissions](safety.md#permissions)). If that breaks something you need, start
Taurus with `TAURUS_NO_SANDBOX=1` set, and those commands run without it. The look
after each command stays on either way. `0`, `false`, `no`, `off` or an empty value
leave it on. It's read from Taurus's own environment, so a project can't set it and
a command line can't set it for itself.

On Linux it needs `bwrap`. Without it, or with user namespaces off, the first
covered command in a conversation says so. Windows doesn't have it yet.

## Web search

Two tools, `web_search` and `fetch_url`, and **neither exists until you turn
one on.** Searching sends your prompt to a third party, which shouldn't start
just because you installed a program.

In the app, open **Settings › Search**, pick a backend, and paste its key. The
key goes to the OS keychain like provider keys, and the tools are registered
the moment the backend resolves. No restart.

It all lands in `~/.taurus/search.json`, which the CLI reads too. A first run
leaves it with every backend spelled out and none selected:

```jsonc
{
  "backend": "brave",           // ← unset means off
  "backends": {
    "brave":   { "kind": "brave",   "api_key_env": "BRAVE_API_KEY" },
    "tavily":  { "kind": "tavily",  "api_key_env": "TAVILY_API_KEY" },
    "searxng": { "kind": "searxng", "base_url": "http://localhost:8888" }
  }
}
```

`api_key_env` also works and **wins over a stored key** when both are set,
which is what makes CI and keychain-less machines work. The precedence matches
providers because both resolve through the same code.

| `kind` | Needs | Notes |
| --- | --- | --- |
| `brave` | An API key | Free tier covers ordinary use. |
| `tavily` | An API key | Built for agents. Returns page extracts, not one-line snippets. |
| `searxng` | A `base_url` | No key and no account. Your instance has to enable the `json` format in its `settings.yml`, or it answers API requests with a 403. |

Backends layer field by field, like providers. So a workspace can change one
thing without restating the rest:

- retarget one setting:
  `{"backends": {"brave": {"base_url": "http://proxy.internal"}}}`
- switch which one is active, with a bare `{"backend": "searxng"}`

`base_url` may name an environment variable the same way `mcp.json` does.

Both tools carry the `network` effect, so both prompt with what they'd send:
`web_search` the full query, `fetch_url` the whole URL, never abbreviated.
You're approving which host the request goes to, and a shortened URL is
exactly what hides it.

Redirects are followed only while the host stays the same. One approval is
worth exactly one host, and the default policy would spend it elsewhere:
approve a link shortener and the hop lands wherever it points, including on
your own network. A redirect that crosses hosts stops and reports its target,
which the model can then ask for on its own terms.

**`fetch_url` won't reach your own machine or network.** Every address the
host resolves to has to be public. So `http://127.0.0.1:8080/admin` is
refused, and so is `http://169.254.169.254/`, the cloud metadata endpoint,
which answers unauthenticated and with credentials.

The resolution happens inside the HTTP client `fetch_url` uses, so the
connection gets exactly the addresses that were checked. There's no second
lookup for a name to answer differently.

The URL there is chosen by a model that just read a web page. Search backends
and MCP servers are different: those are addresses you wrote down, and this
check never applies to them. To have the model read a docs server you run
locally, opt in on purpose:

```jsonc
{ "allow_private_hosts": true }
```

It's file-only on purpose, not a Settings checkbox. It's the one setting here
where the easy version of the mistake is expensive, and a config file makes
you think for a moment.

The tools are registered together or not at all. A `fetch_url` with no way to
find a URL only works on links you paste, and search without fetch leaves the
model holding snippets it can't follow.

If the selected backend can't run (no key saved and none in the environment,
or a SearXNG entry with no URL), nothing is registered and Settings › Search
says why. The model doesn't spend a turn discovering it has no credential. The
tab also says outright when a picked backend still isn't running, because a
selection alone isn't a working backend.

## Tracing a turn

Tracing is off, with no default endpoint: not localhost, not a vendor. A
harness that reads private repositories has no business deciding where a
description of that work goes, so you type the endpoint, in
**Settings › Tracing** or in `settings.json`:

```json
{ "otlp_endpoint": "http://localhost:4318" }
```

It's read when Taurus starts, so a new endpoint applies from the next launch.
The tab says what this run is actually exporting to, so a change waiting on a
restart, or an endpoint that couldn't be used, doesn't look like it's working.

That's OTLP over HTTP, which Langfuse, Phoenix, Jaeger, Grafana Tempo,
Honeycomb, and `docker run otel/opentelemetry-collector` all read. Spans
follow the OpenTelemetry GenAI semantic conventions, so those tools read the
*fields* too instead of showing a span called `chat` with an opaque bag beside
it:

```
invoke_agent  gen_ai.request.model=qwen3.6:27b  gen_ai.conversation.id=…
├─ chat            gen_ai.usage.input_tokens=1204  output_tokens=88
├─ execute_tool    gen_ai.tool.name=read_file
├─ execute_tool    gen_ai.tool.name=spawn_subagent
│  ├─ chat         …the delegate's own calls, nested
│  └─ execute_tool gen_ai.tool.name=grep
└─ chat            gen_ai.response.finish_reasons=stop
```

Delegation nesting is most of why this is worth having. A nine-step turn that
delegated twice reads as a tree, not a flat list you reassemble by timestamp.
It answers *why did that take ninety seconds*, which no log line has ever
answered well.

There's also a local half that needs none of this. The same spans sit in a
bounded ring in memory whether or not an endpoint is set, and the app's
**Traces** panel draws them. See
[Where the time went](working-with-it.md#where-the-time-went).

The ring goes nowhere, holds no message content, and is gone when you quit.
That's the trade: it answers *why was that turn slow* while you're asking, and
a collector keeps the answer past today. Both can be on at once.

`OTEL_EXPORTER_OTLP_ENDPOINT` overrides the setting. Every other instrumented
program reads it, and tracing one run shouldn't mean editing a file:

```bash
OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318 taurus run "fix the flaky test"
```

**What's sent is the shape of a turn, not the turn.** Which model, how many
tokens, how long, which tools ran, what failed. Not the conversation. Sending
that takes a second setting, **Include the messages themselves** on the same
tab, and it's off:

```json
{ "otlp_capture_content": true }
```

Turn it on to debug why a model went the wrong way, since reading the prompt it
actually got is the only way to answer that, then turn it off. It sends the
files the model read, the commands it ran, and whatever you pasted in, to
whatever address is in the field above. See
[What a trace carries](safety.md#what-a-trace-carries).

An unreachable collector is reported once, at startup, and changes nothing
else: the turn runs and the logs still work. Refusing to start because a
dashboard is down would be a strange trade.

## Sending jobs to other models

The conversation runs on the model you picked. Some of the work it starts
doesn't need that model, and some of it needs a different one. Settings ›
Routing sends each kind of job to its own provider and model:

- **Drafts**: an agent or skill editor's Generate button.
- **Reviews**: reviewing a turn's changes. A different strong model is often
  the better choice here, so the work isn't marked by the model that did it.
- **Sub-agents**: every delegate that doesn't name its own model.
- **One sub-agent**: a route for one agent by name, over the one above.

A job with no route runs on the conversation's model. A route with an empty
provider is a different model on the conversation's provider, which is how you
name a smaller model on the same Ollama. The routes live in your own
`~/.taurus/settings.json`:

```jsonc
"routes": {
  "utility": { "provider": "gemini", "model": "gemini-2.5-flash" },
  "review": { "provider": "anthropic", "model": "claude-opus-5-5" },
  "delegate": { "provider": "ollama", "model": "qwen3:8b" },
  "agents": {
    "coder": { "provider": "anthropic", "model": "claude-sonnet-5-5" }
  }
}
```

A project's `.taurus/settings.json` can't set these. A route decides which
backend your code is sent to and whose bill it lands on, and a cloned
repository has no business choosing either.

**An agent file's own `model:` wins** while its provider can be used. The file
is the more specific statement, and somebody wrote it for that agent. When the
file names a provider this machine doesn't have, or one with no key, the agent
runs on its route instead of the conversation's model. The Agents drawer says
which route an agent is on.

**A route that can't be used falls back.** If it names a provider with no key,
the job runs on the conversation's model and the problem list says why. Saving
a route to a provider that isn't configured at all is refused on the spot.

**Compaction isn't routable, on purpose.** A summary reads the conversation's
history from the provider's prompt cache, and a cached read costs a tenth of a
fresh one on Anthropic. A cheaper model reading that history uncached usually
costs more as well as summarizing worse, so summaries and relay notes stay on
the conversation's model.

The routing is by job, not by guessing how hard each message is. A job that
starts a fresh context can go to any backend without losing anything.
Switching the conversation's own model between messages would lose its prompt
cache, which belongs to one model, and any reasoning the backend handed back
for its own eyes only. You can still switch it yourself from the picker.

The Context panel splits what was billed by model once more than one did the
work. See [The context window](working-with-it.md#the-context-window).

## Ollama, and the window nothing chooses for you

Ollama needs nothing but a `base_url`. Its models are probed: tool support,
vision, thinking, and the context window all come back from `/api/show`, per
model tag, remembered for the life of the provider.

Two optional fields are for an Ollama that isn't on your own machine. A key,
from `api_key_env` or `taurus key set <id>`, goes out as
`Authorization: Bearer` on every request, for a server behind an
authenticating proxy or ollama.com's API. A `models` list replaces
`/api/tags` as the menu, for a server that lists more than you want to pick
from. Capabilities are still probed per model either way.

The context window it reports is the wrong number for Taurus. A model reports
the window it was **trained** for. What your machine can serve at a speed
anyone will wait for is a different number, and nothing on the wire reports
it. Left alone, Ollama allocates the trained window, which on a modern local
model is a KV cache far larger than the machine wants to hold.

Measured on `qwen3-coder:30b` (trained window 262,144) with an ordinary
9,019-token agent prompt, warm, on one machine:

| Allocated | Prompt eval | Total | VRAM |
|---|---|---|---|
| 262,144 | 202.8s | 233.3s | 29.0 GB |
| 32,768 | 10.7s | 10.8s | 21.7 GB |

A turn is a dozen requests like that. That's the difference between a local
model that works and one nobody waits for, and the symptom is never an error,
just a model that seems to have stopped thinking.

So `context_length` here is a **ceiling**, not a declaration:

```jsonc
[{ "id": "ollama", "base_url": "http://localhost:11434", "context_length": 65536 }]
```

Unset, it's 32,768: a working history of roughly 24,500 tokens after the
reply's reserve. Set it higher on a machine with room to spare, lower on one
without. A model trained for less than the ceiling keeps its own smaller
window either way. Taurus only ever takes the smaller of the two, because
asking for more window than a model has gets you an error, not a larger
window.

**The cost of a large window depends on the runner.** The table above is
the llama.cpp runner, which allocates the whole cache up front. Ollama's MLX
runner on Apple Silicon allocates it as it fills. Measured on
`qwen3.8:27b-mlx` (trained window 262,144) on a 48 GB machine:

| Allocated | Prompt | Prompt eval | Rate |
|---|---|---|---|
| 32,768 | 16,463 | 27.5s | 598 tok/s |
| 262,144 | 16,357 | 26.2s | 625 tok/s |
| 262,144 | 65,464 | 136.7s | 479 tok/s |

There a 262,144 ceiling costs nothing until the conversation actually uses
it. To run a model at its whole quarter-million-token window:

```jsonc
[{ "id": "ollama", "base_url": "http://localhost:11434", "context_length": 262144 }]
```

The working context in **Settings → Behavior** still applies on top of
this, and it's 200,000 by default. Set it to `0`, or to at least the ceiling,
to fill the whole window; `ollama ps` shows what Ollama actually allocated.

A large window filled cold is slow to read back: after the model was
unloaded, or once a relay has rewritten the start of the conversation, the
whole prompt is evaluated again, and Ollama sends nothing while it does. The
rate falls as the prompt grows, so a full 262,144-token window can take well
over ten minutes on the machine above. Taurus normally gives up on a
response after ten minutes of silence. For Ollama it waits as long as the
ceiling would take to read at 100 tokens a second, if that's longer: about 44
minutes at 262,144, and the usual ten minutes at the default.

Compaction plans against the same number, by construction: the request
allocates exactly the window the harness is filling, so the two can't
disagree. That matters more than it sounds. A harness planning for a window
the server was never asked to allocate fills a prompt the server truncates
from the front, taking the system prompt and the tool definitions with it. The
model doesn't report that. It just gets worse.

## Anthropic and Google Gemini

Each is its own `kind`, not a `base_url` pointed at a different host, because
neither is OpenAI-shaped:

- Anthropic reads the key from `x-api-key` by default, puts the system prompt
  in a top-level field, and sends tool input as an object.
- Gemini calls the assistant `model`, gives tool calls no ids at all, and takes
  an OpenAPI subset where the others take JSON Schema.

```jsonc
[
  { "id": "anthropic", "kind": "anthropic", "base_url": "https://api.anthropic.com" },
  { "id": "gemini", "kind": "gemini", "base_url": "https://generativelanguage.googleapis.com" }
]
```

That's the whole configuration. Keys go in the OS keychain as usual
(`taurus key set anthropic`) or in a variable named by `api_key_env`. Serving
Anthropic through a gateway needs two more fields. See
[Anthropic behind a gateway](#anthropic-behind-a-gateway).

**Neither needs a `context_length`,** and you should only give one as a
fallback. Anthropic reports a window and a capability tree per model, so
Taurus asks. Gemini reports a window in its model listing.

Each answer is remembered per model for the life of the provider. Compaction
asks once per iteration of the agent loop and the number can't change mid-turn,
so probing each time would put a round trip before every model call. A
configured value that disagrees with the model makes a conversation compact at
the wrong moment. So Settings offers the field as "only used if the backend
will not report its own window" and leaves it empty by default.

**Prompt caching is on by default on Anthropic.** The system prompt and tool
schemas are exactly the fixed overhead [`taurus usage`](working-with-it.md#the-context-window)
exists to report, re-sent on every iteration of every turn. Anthropic is the
one backend here that serves them back at about a tenth of the price.

Taurus uses three of the four allowed breakpoints:

- one after the system prompt, which also covers the tools rendered before it
- one at the end of the stable history, so the cached prefix grows with the
  conversation instead of resetting each iteration
- one where the previous request put that second one, which is the entry this
  request reads. Anthropic looks back only about twenty blocks from a
  breakpoint for an earlier entry, and a round of many parallel tool calls is
  more blocks than that, so without this one a wide round would write the
  whole conversation to the cache again, at a premium

Cached tokens count toward the input total, so a well-cached turn reports what
the request carried, not only the part that missed.

**Thinking is left to the model by default.** Sending no `thinking` field is
the only setting valid on every model that API has served: newer models reason
by default, older ones don't, and neither rejects a request that says nothing.
`"thinking": "adaptive"` or `"disabled"` overrides it. The wrong one is a 400,
not a preference, which is why Taurus doesn't guess.

Reasoning blocks are replayed with the signature the provider issued them
under. That's not a nicety: a turn that reasoned and then called a tool is
only legal on the next request if its thinking comes back signed and unedited.
A signature lost in the stream means a rejected request one turn later.
Reasoning Anthropic withholds arrives as `redacted_thinking`, with no text you
can read, and goes back the same way.

**Gemini's schemas are sanitized on the way out.** Gemini accepts an OpenAPI 3
subset and refuses a request outright on a keyword it doesn't know, with an
error naming the tool, not the offending word. So `$schema`, `title`,
`additionalProperties`, and the integer-width `format`s that `schemars` emits
are stripped at every level of every tool schema.

Gemini's tool calls carry no ids, so Taurus synthesizes them and resolves them
back to names on the way out. Without that, two calls to the same tool in one
turn, and their results, would be indistinguishable.

## Anthropic behind a gateway

`kind: "anthropic"` speaks the Messages API wherever it's served from. On
`api.anthropic.com` the route is fixed (the key rides `x-api-key` and the
endpoints sit under `/v1`), and neither field below needs a value.

A gateway in front changes both, so both are settings, not constants. A fixed
header and a hardcoded `/v1` would get a 401 or a 404 from a correctly
configured Azure APIM route, depending on which it tripped over first.

```jsonc
{
  "id": "apim-claude",
  "kind": "anthropic",
  "base_url": "https://my-gateway.azure-api.net/claude",
  "api_prefix": "",
  "api_key_env": "APIM_SUBSCRIPTION_KEY",
  "api_key_header": "Ocp-Apim-Subscription-Key",
  "models": ["claude-opus-4-5", "claude-sonnet-4-5"],
  "default_model": "claude-opus-4-5"
}
```

- **`api_key_header`.** The key Taurus holds is the *gateway's*, not
  Anthropic's: an APIM route's own policy supplies the upstream key, which is
  most of the point of putting one there. Naming a header sends the key in it
  and nowhere else. Sending both would hand a subscription key to Anthropic and
  an Anthropic key to the gateway, and one of the two would reject it. Unset,
  the key rides `x-api-key`, as it does at the API itself.
- **`api_prefix`.** An APIM API is published under its own base path, and its
  operations usually map straight onto `/messages`. So the prefix should be
  empty and the base URL carries the whole path. Use `/v1`, or leave it out,
  for a gateway that mirrors Anthropic's own routes.
- **`models`.** Name them. A gateway doesn't have to proxy `/v1/models` at
  all, and Taurus never asks once this is set. Capability probing
  (`/v1/models/{id}`) degrades on its own: a route that won't answer falls
  back to a 200k window with vision on. So the listing is the only part you
  need to state.
- **`cache_ttl`.** How long the prompt cache keeps what each request writes:
  `"5m"`, the API's default, or `"1h"`. Five minutes runs out while you read
  a long answer or a command runs, and the next request then writes the whole
  conversation to the cache again, at 1.25 times the price of reading it
  fresh. An hour costs twice that to write, but each request writes only its
  newest round, and a request after a pause reads the rest back at about a
  tenth. For conversations that run long, with gaps between turns, `"1h"`
  costs less. It's set on every cache breakpoint, because the API requires a
  longer-lived entry to come before a shorter one. Anthropic documents it on
  every platform that caches, Microsoft Foundry included. Other kinds ignore
  it.

`anthropic-version` goes on every request, whatever the key header. A gateway
that injects its own isn't harmed by the same value, and one that passes the
request through needs it.

Two things a gateway can't paper over:

- Reasoning blocks must come back with the signature the provider issued them
  under. A route that strips unknown fields from responses causes a rejected
  request one turn later, not at the moment it strips them.
- `kind: "anthropic"` is about the *wire format*, not the vendor. A gateway
  exposing Claude through an OpenAI-shaped surface is
  `kind: "open_ai_compatible"`, below.

Gemini has no equivalent. Its key rides `x-goog-api-key` and its route is
fixed. If you need it behind a gateway, say so.

## OpenAI's reasoning models

An `open_ai_compatible` provider sends chat to `/chat/completions` by
default, because that's the route every OpenAI-compatible server answers.
OpenAI's reasoning models refuse function tools there unless reasoning is
off:

```text
Function tools with reasoning_effort are not supported for <model> in
/v1/chat/completions. To use function tools, use /v1/responses or set
reasoning_effort to 'none'.
```

Taurus sends tools on every turn, so with one of these models every turn
fails until you pick one of the two ways out:

```jsonc
{
  "id": "openai",
  "kind": "open_ai_compatible",
  "base_url": "https://api.openai.com",
  "wire_api": "responses",
  "models": ["gpt-6.1-sol"]
}
```

- **`"wire_api": "responses"`** sends chat to the Responses API, the route
  that takes tools and reasoning together. Use this one. Models, embeddings,
  and reranking stay where they were, so only the chat route moves. Azure
  OpenAI serves the route under the same `/openai/v1` prefix, and some
  self-hosted servers (Ollama, vLLM) serve it too.
- **`"reasoning_effort": "none"`** keeps chat completions and turns
  reasoning off. Tools work again, and the model answers without thinking
  first.

`reasoning_effort` works on both routes. Set it to `none`, `minimal`, `low`,
`medium`, `high`, or `xhigh`, as the model allows. Taurus passes the value
through as written, because the set of efforts differs by model and the API's
refusal names the ones a model takes. Leave it unset and the model picks its
own effort. Settings offers both fields on an OpenAI-compatible provider as
"Chat route" and "Reasoning effort".

On the Responses route:

- **Nothing is stored at OpenAI.** Every request carries `store: false`, so
  the conversation lives in Taurus the way it does for every other backend.
  That's also what an organization with zero data retention requires.
- **Reasoning carries across tool calls.** The model's reasoning comes back
  encrypted, and Taurus sends it in front of the call it led to on the next
  request. Without it, a reasoning model works out its plan again after every
  tool result. The summary shows up as thinking in the transcript.
- **A model that doesn't reason is detected, not configured.** Taurus asks
  every model for a reasoning summary. One that refuses, because it doesn't
  reason, gets the same request again without it, and Taurus remembers that
  model until the app restarts. You don't see the refusal. That only happens when
  `reasoning_effort` is unset. An effort you named is always sent, and a
  model that refuses it shows you the API's error.
- **Stop sequences are enforced by Taurus.** The route has no `stop`
  parameter, so Taurus cuts the text at the first stop sequence itself. The
  prompted-tool fallback (`native_tools: false`) depends on that to keep a
  model from writing its own tool results, so it works here too.
- **A cut-off stream is retried.** The route always says how a response
  ended. A stream that closes without saying is treated as a dropped
  connection, not as a short answer.

Reasoning from one provider isn't replayed to another. If a conversation
moves between OpenAI and Anthropic or Gemini, each leaves out the other's
reasoning blocks rather than sending something the API can't verify.

## Azure OpenAI, and gateways in front of it

Azure is an OpenAI-compatible backend that disagrees about one thing: where the
key goes.

- OpenAI and everything imitating it read `Authorization: Bearer`.
- Azure OpenAI reads `api-key`.
- An Azure API Management gateway reads `Ocp-Apim-Subscription-Key`.

Both Azure headers take the key bare. A `Bearer ` in front of the value gets a
401 that looks exactly like a wrong key.

`api_key_header` names the header. The key is sent raw in it, with no scheme
prefix:

```jsonc
{
  "id": "apim",
  "kind": "open_ai_compatible",
  "base_url": "https://my-gateway.azure-api.net",
  "api_prefix": "/openai/v1",
  "api_key_env": "APIM_SUBSCRIPTION_KEY",
  "api_key_header": "Ocp-Apim-Subscription-Key",
  "models": ["gpt-4o", "gpt-4o-mini", "o3"],
  "default_model": "gpt-4o",
  "context_length": 128000
}
```

Unset, it keeps bearer auth and nothing else changes. There's deliberately no
setting for the scheme: naming `Authorization` sends the key bare in that
header, the only other shape a gateway asks for. The value is marked
sensitive, so a subscription key can't reach a debug log through the header
map.

Other fields matter more here than elsewhere:

- **`api_prefix`.** Azure's OpenAI-shaped surface lives under `/openai/v1`,
  where the model goes in the request body. Its older data plane puts the
  deployment name in the path and requires an `api-version` query parameter.
  Taurus can't express either, so point it at the `/openai/v1` route, or at an
  APIM route whose policy supplies them.
- **`models`.** A gateway doesn't have to expose `/v1/models`, and plenty that
  do answer with an inventory, not an entitlement: every model the vendor
  sells, including ones this key can't call. Naming models here replaces that
  listing outright. The picker offers what's listed, and no request is made to
  find out. Leave it out and Taurus asks, which is right for Ollama and any
  endpoint that answers usefully.

  An entry is either a bare id or an object, so the common case stays one word:

  ```jsonc
  "models": [
    "gpt-4o",
    {
      "id": "llama-3.1-8b",
      "context_length": 8192,
      "native_tools": false,
      "vision": false
    }
  ]
  ```

  The overrides matter because an OpenAI-compatible endpoint reports no
  capabilities at all, and one gateway commonly fronts models that share
  neither a context window, tool support, nor the ability to read an image.
  Told the provider-wide 128000 above, an 8k model compacts tens of thousands
  of tokens too late. Anything unset inherits the provider's own value, so a
  bare id means exactly what it means with no overrides.

  **Unset anywhere, a context window here is 128,000.** That's a guess, and
  the one number on this page that can't be probed: `/v1/models` answers with
  ids and nothing else, whatever is behind it. It goes wrong in both
  directions, silently. Too high, and a server truncates history from the
  front without reporting it. Too low (a model with a larger window than the
  guess), and the harness keeps compacting a conversation that had room to
  spare. A session seems to fill up in a few turns, and the summarizer runs on
  almost every one. If a model's window isn't 128k, say so here.

  A workspace layer *replaces* this list, it doesn't add to it. Appending
  couldn't express dropping a model, and a workspace that names models is
  saying which ones it wants.

- **`default_model`.** Which of them a new conversation starts on. Optional:
  the first model is used otherwise. It also works alone, without `models`,
  which is all a single-model gateway needs. With neither, and no listing, the
  error says so instead of reporting an unreachable backend.

- **`vision`.** Whether attached images are sent. Defaults to true: every
  model the hosted OpenAI API has served since gpt-4o reads them, and nothing
  on the wire says so. Set it to `false` on a provider or a single model that
  fronts text-only weights. Taurus then refuses an attachment before the turn
  starts, naming the picture, instead of a round trip later with a wire error
  naming a field. Other kinds ignore it: Ollama reports vision per model, and
  every model Anthropic and Gemini serve reads images.

- **`prompt_cache_key`.** Whether each request carries its conversation's id
  as `prompt_cache_key`. OpenAI and Azure route a request to a cache by its
  first tokens. Every conversation in a workspace starts with the same system
  prompt and tools, so once there's enough traffic they spill onto machines
  that have never seen the rest of any one of them, and most of each request
  is billed fresh. The key keeps a conversation on one cache.

  Unset, it's on for `api.openai.com` and for Azure's own hosts
  (`*.openai.azure.com`, `*.services.ai.azure.com`,
  `*.cognitiveservices.azure.com`), which document the field. It's off for
  anything else, since a server that doesn't know the field may refuse the
  request. Set it to `true` for an APIM route in front of Azure OpenAI, and to
  `false` if your gateway rejects it.

### Reading replies aloud through the same gateway

The OpenAI-shaped voice in **Settings › Voice** takes the same header, as
`api_key_header` under `speech.openai` in `settings.json`, or the **API key
header** field. Its address keeps any query string, so an Azure speech
deployment is reachable directly or through APIM, `api-version` included:

```jsonc
"speech": {
  "engine": "openai",
  "openai": {
    "base_url": "https://my-gateway.azure-api.net/openai/deployments/tts?api-version=2025-03-01-preview",
    "model": "gpt-4o-mini-tts",
    "voice": "alloy",
    "api_key_header": "Ocp-Apim-Subscription-Key"
  }
}
```

Taurus adds `/audio/speech` to the path, so this asks
`…/deployments/tts/audio/speech?api-version=…`. Store the subscription key in
**Settings › Voice**, not in the address: APIM also accepts it as a
`subscription-key` query parameter, but there it sits in plain text in
`settings.json` and shows up in any error that names the address.

Dictation sent to a service works the same way, under `dictation.openai`.
Taurus adds `/audio/transcriptions` to the path:

```jsonc
"dictation": {
  "engine": "openai",
  "openai": {
    "base_url": "https://my-gateway.azure-api.net/openai/deployments/whisper?api-version=2024-06-01",
    "model": "whisper",
    "api_key_header": "Ocp-Apim-Subscription-Key"
  }
}
```

## Intel hardware, and other backends

Taurus never touches an accelerator. Every provider crate is JSON over HTTP,
with no inference code and no device selection in this repository. Whether
your CPU, GPU, or NPU runs a model is up to the server you point it at.

That matters because **stock Ollama on Intel runs on the CPU.** Intel
acceleration means installing a different server, not configuring Taurus:

| Server | Intel target | Taurus config |
| --- | --- | --- |
| [OpenVINO Model Server](https://docs.openvino.ai/2025/model-server/ovms_what_is_openvino_model_server.html) | CPU, Arc GPU, Core Ultra NPU | `open_ai_compatible` |
| [IPEX-LLM's Ollama build](https://github.com/intel/ipex-llm) | Arc and integrated GPUs | `ollama`, unchanged |
| llama.cpp built with the SYCL backend | Arc and integrated GPUs | `open_ai_compatible` |

### OpenVINO Model Server

Serve a model, choosing the device with `--target_device`:

```bash
docker run --rm -p 8000:8000 \
  -v $(pwd)/models:/models openvino/model_server:latest \
  --model_path /models/Qwen3-8B-int4-ov --model_name qwen3 \
  --task text_generation --target_device NPU --rest_port 8000
```

Models must be in OpenVINO IR format. Export with
`optimum-cli export openvino`, or pull a pre-converted one from the `OpenVINO`
org on HuggingFace.

```jsonc
{
  "id": "openvino",
  "kind": "open_ai_compatible",
  "base_url": "http://localhost:8000",
  "context_length": 8192,
  "native_tools": true
}
```

Three settings decide whether this works. Getting them wrong fails in ways
that don't look like configuration errors:

- **`api_prefix`.** Before 2026.3, OVMS serves the OpenAI routes only under
  `/v3`. 2026.3 adds `/v1` as an alias. On anything earlier, add
  `"api_prefix": "/v3"`, or you get a flat `404` from a server that's running
  fine.
- **`context_length`.** OVMS caps prompts at 8k tokens on NPU. This value
  drives compaction and can't be probed over the OpenAI API, so it defaults to
  128000, roughly sixteen times too high for an NPU. History would never be
  compacted before the server began rejecting requests, and the failure shows
  up as a provider error, not as "this conversation got too long".
- **`native_tools`.** Tool calling in OVMS needs a per-model *tool parser*.
  Qwen3, Hermes3, Llama3, Mistral-7B-v0.3, phi-4-mini and others have one. A
  model served without one, with `native_tools` left at its default of true,
  narrates tool calls it never actually makes. Set it to `false` and Taurus
  switches to prompted tool calling, the same fallback it uses for `gemma3` on
  Ollama. That fallback teaches the protocol in the system prompt and sends
  the tags a result is wrapped in as stop sequences, so a model that starts
  writing the answer to its own call is cut off at the first character of it
  instead of carrying on as though the call had run.

`api_prefix` isn't OpenVINO-specific. Any server behind a reverse proxy that
mounts the API elsewhere needs it. `""` puts the routes directly on the base
URL.

Layering is per key, not per file, so an override states only what it changes:

```jsonc
// <workspace>/.taurus/providers.json — point one provider at a different box
[{ "id": "ollama", "base_url": "http://gpu-box:11434" }]
```

`kind`, `api_key_env`, `api_key_header`, and the capability overrides are
inherited from the global entry with the same `id`. An entry whose `id` is new
to this layer is added instead, and needs its own `kind` and `base_url`.

Anything unresolvable (a malformed layer, an override with no `kind`, an MCP
toggle naming a server nothing defines) is reported as a startup problem, not
silently dropped, and the other layer still loads.

The workspace layer belongs to a directory you can change at any time, so all
of it is re-resolved on every workspace switch, not just at startup.

Three values are deliberately not layered:

- `last_workspace` is written globally only. A pointer to a workspace, stored
  inside the workspace it names, could only ever point at itself. It's the
  folder the app and the CLI open on. Before there is one, the app opens on
  your home folder and the CLI on the directory you run it from.
- `recent_workspaces` is written globally only, for the same reason. It's the
  list the workspace switcher offers, newest first, up to 10.
- Edits from the app's provider settings also write globally. The workspace
  layer is meant to be hand-written and version-controlled, and round-tripping
  the merged view into it would bake every inherited value into the project
  file.
