# Development

<sub>[← Taurus AI Shell](../README.md)</sub>

```bash
cargo test --workspace     # 1466 tests
pnpm test                  # transcript reducer, replay, settings, rewind, diffs
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all

# What a token costs to draw. See "Drawing a token", below.
pnpm bench

# The README's screenshots. Needs Chrome or Chromium; nothing else does.
pnpm screenshots

# TypeScript types are generated from Rust; regenerate after changing a payload.
# `src/bindings` is not committed, so this is also the first thing a fresh clone
# needs — without it `pnpm build` cannot find a single frontend type.
pnpm bindings
```

## Styling

Styling lives in two files:

- `src/styles.css` names the Lukeus palette once at the top, then writes
  everything in roles: the window at `--bg`, a panel raised off it at
  `--bg-raised`, anything inset back into a panel at `--bg-sunken`.
- `src/tailwind.css` hands those roles to Tailwind 4 as its theme and removes
  Tailwind's own defaults.

So `bg-raised` compiles to `background-color: var(--bg-raised)`: the same
declaration a hand-written rule makes, from the same token, resolved at the
element instead of frozen at build time.

Nothing else has to know Tailwind is there. The light theme restates only the
raw `--lk-*` tokens, a custom theme writes fourteen inline properties on
`<html>`, and `contrast.test.ts` measures the pairs the app puts on screen. A
utility and a rule are two spellings of one decision.

**There is no `dark:` variant in this app and there should never be one.** The
role ladder exists so a token means the same thing under both themes. A
`dark:` prefix makes that decision twice, the second time out of the theme
editor's reach. `tailwind.css` does define a `light:` variant, a marked escape
hatch for the rare rule the ladder doesn't cover, like a shadow that needs
less black on a light ground. Reaching for it should feel like reaching for
something.

An alias that only restates its declaration earns nothing, so there's no
`.mono` or `.muted`: `font-mono` and `text-dim` say the same thing in the same
tokens. `.spacer` stays, though it means exactly `flex: 1`. `flex-1` says what
the browser does. `spacer` says why the empty div is there, which the
declaration can't.

Tailwind's palette, type scale, radii, easings and shadows are cleared, not
just unused. `bg-gray-800` compiles to nothing, and so do `text-sm` and
`rounded-2xl`. The vocabulary is the app's own:

- surfaces: `canvas`, `rail`, `raised`, `sunken`, `elevated`, `hover`,
  `active`, `row`
- text: `ink`, `dim`, `faint`
- lines: `line`, `rule`, `thread`
- signals: `accent`, `ok`, `warn`, `danger`
- a type scale named by size: `text-12-5` is the app's control size, `text-10`
  its mono micro-labels

### Converting a component

The worked example is `src/components/Rail.tsx`, which uses utilities
throughout. Its conversion deleted four hundred lines of `styles.css` and came
out pixel-identical. That's the bar. Settings is the second, more instructive
example (see "What belongs to a component").

1. **Write every property the element ends up with, except the primitives.**
   `button`, `input` and friends keep base rules as the app's own reset, so a
   converted button spells out only its deltas. Everything else on the element
   should be readable from its class list.
2. **State becomes a `data-` attribute, not a class.** Use `data-current`,
   `data-armed`, `data-shut`, styled with `data-current:bg-active`, or for
   descendants, `group` plus `group-data-current:text-ink`. Render
   `data-current={current || undefined}` so the attribute is absent, not
   `"false"`.
3. **Keep the semantic class name.** It costs nothing, tests and `data-tip`
   tooling find the element by it, and it says what the element *is*. The
   utilities only say what it looks like.
4. **Move the rationale with the decision.** The comments in `styles.css` are
   most of its value. Deleting a rule without landing its comment beside the
   new class list is a net loss, whatever the diff says.
5. **Delete the rules you replaced, and re-run `pnpm screenshots`.** A
   zero-pixel diff is the proof. Anything else is a decision you didn't know
   you were making. If the surface has no baseline, add one. The providers tab
   got `docs/screenshots/providers.png` and four IPC stubs for this reason:
   most of the Settings form had never been photographed.

   Every baseline reproduces between runs on the same machine except
   `motion.png`, whose waveform never stops. A different Chrome or font stack
   still rewrites every file, so take the baseline on your own machine before
   you change anything, and compare against that.

### What belongs to a component

Not whatever its name says. This is the biggest trap in the migration, and
every guess costs a silent regression.

Settings looked like 1,714 lines of its own markup. Almost none of it was:

- The drawer wears `card`, `drawer`, `micro`, `spacer` and `hint`, which
  fifteen to twenty-seven other files also wear.
- Less obviously, it wears `settings-field`, `settings-actions`,
  `settings-problem` and `settings-check`. The prefix says Settings owns them,
  and it's wrong. The theme editor lays out its fields with the first, and
  eleven panels say why something failed with the third.

Deleting those rules because of the prefix unstyled all eleven panels, and
nothing failed.

So before you delete a rule, count the files that write its class:

```bash
grep -rlE 'className=\{?[`"][^`"]*\bsettings-problem\b' --include='*.tsx' src
```

- **One file:** the component owns it, and it converts.
- **More than one:** it's a shape several components agreed on, and that's
  what a rule is for. Leave it, whatever it's called.

Past a certain reach, a shared rule should be a component. Eleven panels
wearing `settings-problem` wasn't a styling problem but a missing abstraction.
That sentence is `<Problem>` and `<Problems>` in `src/components/Problem.tsx`,
and the eleven import it instead of knowing which drawer happened to write it
first. Three `settings-*` names are shared and misnamed. They're worth
renaming on their own, not inside a conversion.

Drawers follow the same pattern. Ten panels were writing out the same `Modal`,
the same `<aside className="drawer">` and the same header, and they had
drifted. Three spelled the dismiss as the word "Close" and seven as a ✕, so
one control in one corner read two ways depending on which panel was open.
`src/components/Drawer.tsx` writes that shape once:

- `<Drawer title onClose panel actions overlay>` for the seven that fit
- `<DrawerHead>` for the five that share only the title bar

The extraction barely changed the line count; most of its diff was
re-indentation. What it's for is one line that was in nine of the ten and is
easy to leave out of the tenth:

```jsx
onClick={(e) => e.stopPropagation()}
```

`Modal` dismisses on any click that reaches the scrim. Without that line,
clicking any patch of drawer that isn't a control closes the drawer. No type
catches it and no test notices. The panel just shuts under somebody's cursor.

The `overlay` slot is the same kind of knowledge. An editor opened from a
drawer has to render *inside* that drawer's scrim and outside its panel.
That's how `Modal` decides whether Escape belongs to it or to whatever is on
top of it.

The extraction turned up two more things, both about order:

- **A rule's position in the file can be load-bearing.** `.hint` looks like a
  primitive, so it was moved up to sit with `.micro` and `.mono`. But the MCP
  drawer opens with `class="drawer-intro hint"` and needs `hint` to win. Both
  have the same specificity, so only source order decides. After the move, the
  intro read a point larger and a shade brighter, and every row under it
  shifted three pixels down. `.hint` stays put, with a comment saying why.
- **A rule that never applied looks exactly like one that does.**
  `.index-bar { width: 100% }` lost to `.plan-bar { width: 64px }` seven lines
  below it, so the index progress bar had been a 64px stub. As a utility it
  wins, as the rule always said. Converting a class can turn a dead rule live.

### What the tests hold

`src/styles.test.ts` reads the stylesheet *and* every `className` in the tree,
because half the styling decisions live in the markup.

- **The ladder** (2, 4, 6, 8, 10, 12, 16, 20, 24, 32) holds for padding,
  margin and gap, whether written `padding: 12px` or `p-3`. Sub-4px is exempt.
  So is `auto`, which isn't a distance.
- **No class name may be one a utility also claims.** `.table-row { display:
  grid }` taught this. `table-row` is a CSS `display` value, so Tailwind
  generates a utility for it, and a utility outranks the stylesheet's layer by
  design. Every table in the app silently stopped being a grid, while the
  typecheck and a thousand tests passed. That's why the class is `.table-line`.
- **No second palette**, and no size or radius from a scale this app doesn't
  have. A cleared name compiles to nothing, and "the text is the wrong size" is
  the slowest way to find out a class name was wrong.
- **The one destructive control in the rail keeps a 28px target**, read from
  its class list, where the two numbers live.
- **No shared class name is left without a rule or a utility behind it.** Every
  class the markup writes must be one or the other. A name that's neither
  renders as nothing. The check covers only names used by more than one file,
  since a converted component can keep a ruleless name of its own: tests find
  `rail-row` and `settings-provider` by name, with every declaration in the
  utilities beside them. This check catches a deleted rule and names the files
  still wearing it.

### The cascade, once

`tailwind.css` declares the order: `theme, base, vendor, taurus, components,
utilities`. `taurus` is `styles.css`, wrapped at both ends. `vendor` is xterm's
own sheet, imported through `src/vendor.css`.

Layering the hand-written stylesheet isn't cosmetic. Unlayered CSS beats every
layer regardless of specificity, so `button { padding: 6px 12px }` would
quietly beat `px-3 py-1.5` on a converted button. The conversion would look
finished and change nothing on screen.

`styles.css` imports `tailwind.css` itself, not the entry point, because there
are two entry points: the app and the screenshot harness. When only one of
them had both files, every image came out of a rail with none of its layout.
One import brings the other with it, in the right order.

Preflight is deliberately not imported. The app already has its reset:
box-sizing, margins, the button and input primitives, the scrollbars. A second
reset under it would move pixels in twenty-one baselines just to land where
the app already is.

### Choosing and doing

Picking one of several things has three controls, and doing something has
one. They live in `src/components/Tabs.tsx`, and the shape tells you which
one you're looking at:

| Control | Use it for | Looks like |
|---|---|---|
| `TabList` + `Tab` | A place, with a pane under it that changes: the centre column's views, open files, terminal jobs, Settings' sections (`variant="nav"`) | A strip on one ground. The selected tab takes its pane's ground (`--tab-ground`) and carries the accent on its top edge |
| `Segmented` | Two to four modes of one thing: Preview/Source, Columns/Rows, which turns to count, the theme | A sunken track with a raised thumb that slides |
| `Chips` | A filter, or a pick from a list that can grow: datasets, a drawer's "needs attention", where a file is saved | Fully round. A faint fill when on, never the accent |
| `button` / `button.compact` | A command | A rectangle. `compact` is the toolbar and card-foot size |

An on/off setting for the turns ahead (Unattended, Plan first) is a
`role="switch"` with a fixed label. It's never a pill whose word flips with
its state.

Pass `tabs` to `Segmented` or `Chips` when picking one swaps the panel under
it. That changes what assistive technology is told (`tablist`/`tab` instead of
`radiogroup`/`radio`), not the look. The look depends on how many options
there are and how they relate.

The accent marks two things: the selected place (a tab's top edge) and the
one primary command on screen. It never fills a choice.

`Tabs.test.ts` keeps this the only place that spells `role="tab"` or
`role="radio"`, and fails on any `pill` class. Seven tab rows drifted into
seven looks because each wrote its own roles, arrow keys and idea of
"selected". The primitives own all three, plus the gliding marker and
scrolling the selected tab into view.

Reports a person reads while a turn runs (Changes, Context, Traces, agent
activity) dock in the side slot beside the conversation; see
`Drawer`'s `docked`. Lists and editors that are opened, used and closed stay
modal drawers.

## Drawing a token

```bash
pnpm bench     # src/components/Transcript.bench.tsx
```

Read whether the rows climb, not any one row.

A transcript grows all day. A renderer that redraws the whole conversation for
every token gets slower as the conversation runs, the kind of slowness people
report as "it was fine this morning". The four cases differ only in how much
conversation sits *above* the turn being streamed into, so a healthy result is
four numbers that stay flat:

```
· under  1 turn  of history    0.111 ms
· under  5 turns of history    0.093 ms
· under 20 turns of history    0.121 ms
· under 50 turns of history    0.159 ms
```

Before per-turn memoization, the transcript redrew the whole conversation, and
the same four read 0.173, 0.395, 1.449, and 3.406: a twenty-fold climb, and
22x the cost at fifty turns.

Two things keep it flat, and both are load-bearing:

- **Turns carry their identity forward.** For any turn whose entries are the
  same objects, `reuse` in `Transcript.tsx` hands back the object it built last
  time, which gives the per-turn memo something to compare. The reducer never
  rewrites an entry it didn't touch, so this is exact, not a heuristic.
  `Transcript.test.tsx` covers it, because a refactor that dropped it would
  cost nothing visible and quietly bring back the full redraw.
- **The transcript holds its callbacks steady itself.** Callers naturally
  write `onAnswer={() => …}` inline, and `DelegateTranscript` does. Without
  this, every turn would get a new function on every token, undoing all of the
  above. Owning it beats making every caller learn a rule.

Underneath both, the store batches a frame of stream events at a time
(`batchEvents`) instead of writing per token, so a fast local model produces
thirty-odd renders a second, not hundreds.

The other axis is the reply itself. Parsing the whole reply every frame would
make each frame dearer than the last, and the reply as a whole would cost the
square of its length. So `blocks` in `Markdown.tsx` cuts the text at blank
lines nothing can reach across and memoizes each piece on its own text. A
frame parses only the paragraph being written. The bench's second group is
one frame at three reply lengths:

```
· 10 paragraphs in      1.10 ms
· 50 paragraphs in      1.08 ms
· 200 paragraphs in     1.40 ms
```

Parsed whole, the same three measured 3.93, 14.78, and 58.63 ms. The bench
draws a finished entry, because an open one is throttled to a parse every
60 ms and a bench never waits that long. Each throttle tick pays exactly what
one of these iterations pays.

The cut relies on one property only: parsed apart, the pieces draw what the
whole would have. `Markdown.test.tsx` checks this over documents full of the
constructs that reach furthest: loose lists, fences with blank lines inside,
indented code, a reference definition. `blocks` refuses to cut at all where a
definition or a raw HTML block could reach across a blank line.

jsdom doesn't lay out or paint, so the absolute numbers are a fraction of what
a webview pays. The ratio carries over, and the ratio is what's being tested.

`App.bench.tsx` asks the same question of the whole app: when a token lands,
does anything *else* redraw? The rail and its conversation list, the topbar
and the model picker have nothing new to show. They stay still because `App`
reads only the fields it draws, instead of subscribing to the whole store (the
default):

```
whole store   1.70 ms mean, 1.12 ms min
by field      0.84 ms mean, 0.15 ms min
```

The floor is the interesting half: the transcript's own cost, which is what a
frame should cost when nothing else has moved.

## The app icon

Every icon the bundles use is generated from `app-icon.svg` at the repository
root. It's the same mark the rail draws (the `Logo` in
`src/components/icons.tsx`, on the same grid), with the colors resolved
because Finder and Explorer don't know what `var(--accent)` means.

```bash
pnpm tauri icon app-icon.svg     # regenerates src-tauri/icons/
```

The mark and the icon are one file apart, not two unrelated drawings, for a
reason: `src-tauri/icons/` held a flat purple square long enough to ship in a
release. Nothing caught it, because no test can look at a picture.

Delete the mobile icons the generator also writes. There's no Android or iOS
project here to use them.

On Windows, the executable's icon doesn't come from the bundler at all.
`tauri-build` embeds the first `.ico` in `bundle.icon` as resource `32512`
while compiling. So a plain `cargo build --release -p taurus-app`, which is
what CI runs to produce `taurus-app.exe`, carries the icon with no bundling
step. Keep an `.ico` first in that list.

## The README's screenshots

```bash
pnpm screenshots              # rewrites docs/screenshots/*.png
pnpm screenshots notes mcp    # just these, by name
```

The images are the real frontend (the real `App`, store and stylesheet),
served on its own and driven in headless Chrome, with fixtures answering the
Tauri IPC bridge. They aren't photographs of the running desktop app: there's
no window chrome, and the conversation is canned.

That trade is deliberate, for the same reason as the app icon above. Nothing
can check a hand-taken screenshot, so it goes stale silently and ends up
showing an app nobody runs any more. One regenerated from the components in
`src/` can't drift further than the last person who ran the command.

The fixtures are the `UiEvent` stream a turn emits, folded by the store's own
reducer, not hand-built view state. A screenshot built around the components
would look right while the code feeding them was broken.

Regenerate after a visible UI change, and eyeball the result. This is the only
check in the repository that looks at pixels, and the check is you reviewing
the PNG in the diff. Commit only the images your change is about. A different
Chrome or font stack rewrites every file, and five unrelated PNGs in a diff
make the one that matters unreviewable.

The shots are taken from a build, served with the app's own CSP: the string
in `src-tauri/tauri.conf.json`, sent on every response. The run fails if the
page reports a single refusal, and names the shot and what was refused. A
refused font draws in a fallback face and a refused image draws as nothing,
and a picture of either still looks like a picture. Sketch embeds drew in a
serif in the packaged app for as long as the shots were taken without the
policy. The dev server can't be put under the CSP, because its hot-reload
preamble is an inline script, so the harness is built into
`node_modules/.cache/` instead.

Chrome is driven over the DevTools protocol, in real time. Each shot gets a
fresh browser context and a viewport of exactly its size, and the picture is
taken once the page sets `data-ready` on the body. A scene sets it after its
last step, once the DOM has stopped changing, the fonts have loaded, and every
animation that ends has ended. A scene that never sets it within 30 seconds
gets no picture: the run fails and prints what the page threw, usually
`nothing turned up to click`. The old way, `--screenshot` with
`--virtual-time-budget`, couldn't take pictures of a build at all. Virtual time
raced ahead while a large lazy chunk compiled off the main thread, so a quarter
to a third of the shots were of the moment before their scene.

Two runs on the same machine produce identical files, except `motion`, whose
waveform never stops. If a shot differs between runs, something on the page is
still moving when it's taken. Find it rather than retaking until it matches:
the canvas's selection fade was one.

The viewport is the shot's own size, so what a scene measures is what the
picture shows. Anything that sizes itself from its own box decides at that
size. Excalidraw's compact layout is the one to know: under 730 wide, or under
500 tall and under 1000 wide. At 840 tall a sketch canvas is 574, so only the
width rule applies, which is why `sketch-wide` is taken at 1200.

Some shots are the only check a behavior has. That's on purpose, not a gap.

- `query-run` presses **Run in Query** on a card in the transcript and
  photographs where it lands: a lazily mounted pane, a tab switch, and a query
  that comes back. That's a real browser doing the whole round trip.
- `query-complete` types a half-written join into the query box and
  photographs the completion list under the caret.
- `notes-complete` types a slash into a note and photographs the block list
  under it. The note editor wraps, so it finds the caret by laying the text
  out again, which jsdom can't do.
- `sketch-wide` is taken 1440 wide. It waits for Excalidraw's compact layout,
  folds the notes list away, and waits for the full layout with its zoom
  controls.
- `notes-kept` scrolls a note's editor down to its diagram, presses ⌘E, and
  photographs where Read opens. The two views are lined up by the note's
  headings, and jsdom can measure neither.

Between them, they're the only check of anything measured from the DOM. jsdom
has no layout, so it reports every `scrollHeight` and `getBoundingClientRect`
as zero. A unit test of the box's auto-sizing, or of where the list lands,
would assert numbers the browser never produces. The mount tests prove the
list has the right rows. The PNG proves it's in the right place.

`notes` and `notes-diagram` are the only pictures of the notes pane, and the
only check of two things in it:

- **The prose editor wraps**, unlike the canvas's. With no layout, jsdom can
  prove the text is in the box, but nothing about where its lines break.
- **The Mermaid reader's drawing.** Unit tests check it down to the last stage
  and edge, but none can say whether the picture is *drawn* where its own
  arrows point.

The second shot paid for itself right away. It showed an edge inside one
subgraph arriving dashed, so a Mermaid chain drew its happy path in the
treatment reserved for failures.

`sketch` and `notes-sketch` are the only pictures of Excalidraw in the app,
and the only check of three things invisible to a test:

- its fonts arrive from this origin, not a fallback face
- none of the app's own `button` and `input` rules reach its toolbar
- its menu is the trimmed one

`notes-sketch` found a bug on its first run: every embed drew at twice its
size. Excalidraw's exporter fills a missing `exportScale` from the device pixel
ratio, and the harness renders at 2×, like a Retina screen.

In both Vite configs, `scripts/excalidraw-assets.mjs` handles Excalidraw's
fonts and translations:

- It serves the fonts from `node_modules` in the dev server and copies them
  into `dist/excalidraw/fonts/` in a build, because the CSP refuses the CDN
  they'd otherwise come from.
- It points Excalidraw's fallback for every face at this origin too, because
  each CDN fallback was reported as a refused font on every sketch.
- It replaces every translation but English with an empty module. The editor
  is pinned to English, and the other fifty-two are a megabyte of files
  nothing reads.

These scenes wait for the editor to appear before pressing **Read**. Pressing
it while the note is still in flight reads the wrong note, or none. Gate each
step on what the last one fetched.

`palette` is the only check that a keyboard shortcut is bound at all. It opens
the box by dispatching the chord on `window`, not by pressing a key: the half
no unit test can reach. jsdom can prove `isChord` agrees with the label a row
wears, but only a browser can prove the listener is on the window to hear it.
The shot sends the modifier `APPLE` says this machine uses, the same constant
the label is drawn from. The other one would be correctly refused, and the
shot would fail for the one reason that isn't a regression.

`permission-diff` earns its place twice. Besides the dialog, it's the only
picture of a colored, marked diff. Its hunk rewrites one line and adds one,
so the same image shows the intra-line mark on the rewritten pair and *no*
mark on the addition, which answers nothing.

Those scenes type into a React-controlled text box, so the value has to go
through the element's own prototype setter before the `input` event. React
keeps a tracker on the node and silently drops an event whose value it thinks
it already has. `typeInto` in `scripts/screenshots/` does this, taking the
prototype from the element because the query box is a `<textarea>` and the
palette an `<input>`. The mount tests do the same, for the same reason.

`motion` is the odd one: a still image of animations. That sounds useless, but
isn't. It can't show that anything moves, and that's not its job. It's the
only check that:

- the waveform renders where it should
- a running row wears the treatment its category calls for
- none of it lands on top of something else

It seeds `busy` and a real in-flight call instead of faking either, because
the waveform's shape comes from the running call's category. The picture is
only honest if a call really is running.

## Live checks

These run against a real Ollama server. They're the fastest way to check your
change didn't break what unit tests can't reach.

```bash
# One provider, one turn, one tool call.
cargo run -p taurus-provider-ollama --example ollama-smoke -- qwen3.6:27b
cargo run -p taurus-provider-ollama --example ollama-smoke -- gemma3      # prompted fallback

# The OpenAI adapter, against Ollama's own /v1 endpoint. Two rounds: the tool
# call, then the answer that reads its result. --responses takes the Responses
# route, where round two also carries round one's sealed reasoning back.
cargo run -p taurus-provider-openai --example openai-smoke -- llama3.2:latest
cargo run -p taurus-provider-openai --example openai-smoke -- gpt-oss:20b --responses
OPENAI_API_KEY=… cargo run -p taurus-provider-openai --example openai-smoke -- \
  gpt-6.1-sol https://api.openai.com --responses

# The hosted adapters. Each prints the capabilities it probed before the turn,
# which is the half of these two that has no local equivalent.
ANTHROPIC_API_KEY=… cargo run -p taurus-provider-anthropic --example anthropic-smoke -- claude-opus-5
GEMINI_API_KEY=…    cargo run -p taurus-provider-gemini    --example gemini-smoke -- gemini-2.5-pro

# The whole harness: read files, write a file, report what happened.
cargo run -p taurus-core --example e2e -- qwen3.6:27b

# The two context strategies on one long task: eight Python functions, a spec,
# 25 tests, worked one function at a time through the same agent the app
# builds. Each strategy runs `runs` times (2 by default), alternating, at a
# window set small on purpose (12,288 by default) so the turn outgrows it.
# Prints tests passing, rounds, summaries, handovers, tokens and wall time per
# run, then the means. A measurement, not a gate. A model that thinks at
# length needs a bigger window than the default: ornith-1.5:9b ends on
# MaxTokens in its second round at 12k under either strategy.
cargo run -p taurus-host --example relay -- ornith-1.5:9b 2 20480

# The eval suite: nine tasks, each graded on its outcome by a script the
# model never sees, each aimed at a known failure (stopping without running
# the tests, a blind find-and-replace, an answer taken from the first match,
# an edit that rewrites a file's line endings, a window outgrown, a second
# bug behind a green test, a clause of the request dropped). A 9B model
# passes the first six nearly every time at its full window; two-bugs,
# compat-config and deep-file at --window 8192 are where it doesn't, and so
# where a harness change can show up. --check
# grades every task's untouched seed and its reference solution, with no
# model: each grader has to fail the first and pass the second. A run appends
# one JSON line per trial to target/evals/, tagged with the commit, and prints
# pass@1 and how many tasks passed every trial. --compare puts two result
# files side by side. Hosted providers read their key from the environment,
# never the keychain. Run it before and after a harness change; below about
# fifteen trials a side, a few points either way is noise. --requests prints
# a line per request: the harness's estimate beside what the backend counted,
# the output and its reasoning, and the stop reason. It's how to tell a turn
# cut off by a full window from one that ran out of things to say.
cargo run -p taurus-host --example evals -- --check
cargo run -p taurus-host --example evals -- --model ornith-1.5:9b --trials 3
cargo run -p taurus-host --example evals -- --window 8192 \
  --task two-bugs --task compat-config --task deep-file --trials 5
ANTHROPIC_API_KEY=… cargo run -p taurus-host --example evals -- \
  --provider anthropic --model claude-sonnet-5-5
cargo run -p taurus-host --example evals -- --compare before.jsonl after.jsonl
cargo run -p taurus-host --example evals -- --window 8192 --task deep-file --requests

# Forking, end to end through the real CLI, under a throwaway TAURUS_HOME so
# your own last-workspace setting isn't touched. Two turns, a fork before the
# second, a different second turn on the fork, the original refusing a turn,
# and switching both ways. Check plan.txt after each step.
export TAURUS_HOME=$(mktemp -d) W=$(mktemp -d); cp ~/.taurus/providers.json $TAURUS_HOME/
taurus run -w $W -m ornith-1.5:9b --allow write_file -q "Create plan.txt containing: alpha"
taurus run -w $W -m ornith-1.5:9b --allow write_file --allow edit_file --resume -q \
  "Rewrite plan.txt as two lines: alpha, then beta"
taurus fork -w $W --at last          # plan.txt is alpha again
taurus fork -w $W --switch --id <the original>   # alpha, beta
# And a fork that asks something else: plan.txt is alpha, then gamma, and
# the original (alpha, beta) is one switch away.
taurus fork -w $W --at last --ask "Rewrite plan.txt as two lines: alpha, then gamma" \
  -m ornith-1.5:9b --allow write_file --allow edit_file
# The two side by side, without switching: gamma against beta, and plan.txt
# still gamma afterwards.
taurus fork -w $W --id <the fork> --compare <the original>
# A question that only read forks too, by its number among the questions:
# the listing shows it with no turn number, and the fork leaves plan.txt as
# it is, since nothing from that question on changed it.
taurus run -w $W -m ornith-1.5:9b --resume -q "What does plan.txt say?"
taurus fork -w $W                    # the newest question has no turn number
taurus fork -w $W --question last

# The terminal dock's shell integration: your own shell, started with your
# real startup files and Taurus's hooks, two commands run in it, and a model
# asked why the second one failed. Asserts the blocks and the read_terminal
# call; prints the answer. Pass a shell to try the other one.
cargo run -p taurus-host --example terminal -- qwen3.6:27b
cargo run -p taurus-host --example terminal -- ornith-1.5:9b /bin/bash

# Plugins, through the real CLI under a throwaway TAURUS_HOME. Validate one
# without installing it, install it, and run one of its skills by its plugin
# name. Any of Claude Code's own plugins works as the folder; one with HTTP MCP
# servers shows them asking to be signed in to under `plugin_<name>_<server>`.
export TAURUS_HOME=$(mktemp -d) W=$(mktemp -d); cp ~/.taurus/providers.json $TAURUS_HOME/
taurus plugin validate <plugin folder>     # what loads, what isn't run here
taurus plugin add <plugin folder> -w $W
taurus skills list -w $W                   # its skills as <plugin>:<skill>
taurus run -w $W -m ornith-1.5:9b -q "/<plugin>:<skill> …"

# Routing, through the real CLI under a throwaway TAURUS_HOME: the same Ollama
# under two provider ids, sub-agents routed to the second. `agents list` names
# each agent's route, and `usage` splits the bill between the two models. Add a
# "review" route and `taurus review --turn 1` says it reviewed on that model;
# pass -m and it uses that instead.
export TAURUS_HOME=$(mktemp -d) W=$(mktemp -d)
echo '[{"id":"ollama","kind":"ollama","base_url":"http://localhost:11434"},
      {"id":"small","kind":"ollama","base_url":"http://localhost:11434"}]' > $TAURUS_HOME/providers.json
echo '{"routes":{"delegate":{"provider":"small","model":"ornith-1.5:9b"}}}' > $TAURUS_HOME/settings.json
mkdir $W/src && echo 'pub fn parse_port(s: &str) -> Option<u16> { s.parse().ok() }' > $W/src/net.rs
taurus agents list -w $W                   # runs on: small/ornith-1.5:9b
taurus run -w $W -p ollama -m qwen3.6:27b "Use the explorer sub-agent to find which file defines parse_port."
taurus usage -w $W                         # By model: one row for each

# Skill authoring: propose, validate, save, rediscover.
cargo run -p taurus-skills --example synthesis -- qwen3.6:27b

# Delegation: define a scoped agent, delegate to it, prove it stayed in scope.
cargo run -p taurus-agents --example delegate -- qwen3.6:27b

# Two delegates that write, at once, each in its own git worktree. Needs Ollama
# and git; writes only inside temp directories. Asserts nothing reaches the
# workspace until it's applied, the work is kept as a commit, and no worktree
# is left behind. Prints how much the two overlapped, and whether a parent
# turn asked for both in one round and applied them with `apply_delegate`.
cargo run -p taurus-host --example parallel_writers -- qwen3.6:27b

# MCP: repair the PATH the way the app does, connect, list tools, call one
# through the registry. Reports entries that would not parse, so a typo is named
# rather than passing in silence or taking its neighbours down with it.
cargo run -p taurus-mcp --example mcp-probe -- path/to/mcp.json

# Web: one real search, then fetch the first result it returns.
cargo run -p taurus-web --example web-probe -- ~/.taurus/search.json "rust async book"

# Whether asking after a stored key raises the macOS keychain dialog. Reads
# your real credential store, writes nothing, never prints a key. Every
# `cargo run` is a binary the keychain hasn't been told to trust, which is the
# state a window is in after an update. `present` has to come back in
# milliseconds with no dialog on screen, because a window's first reload asks
# exactly that. `--read` reads each key the way the first search does, and
# that one is expected to ask.
cargo run -p taurus-host --example keychain                  # the selected search backend
cargo run -p taurus-host --example keychain -- search:brave openai --read

# Reading a turn back to an agent that did not write it. Needs Ollama; writes
# only inside a temp directory. It plants a defect that is invisible from the
# hunk and visible from the doc comment two lines above it, then asserts the
# two claims a unit test cannot reach: that the reviewer read the file rather
# than only the diff, and that the workspace is untouched afterwards. A
# reviewer that "helpfully" restored the guard would have become a turn.
cargo run -p taurus-host --example review -- qwen3.6:27b

# What is inside the config a workspace wants to be trusted with. Needs no
# provider; reads a workspace and writes nothing. The answer to "why is this
# flagged", and the way to check the rules stay quiet on repositories you
# already trust — a scanner that fires on every folder is one people learn to
# click past. Run it over your own clones: a clean sweep is the expected
# result, and anything else is either a real finding or a rule to tighten.
cargo run -p taurus-host --example inspect -- .
cargo run -p taurus-host --example inspect -- ~/src/some-fresh-clone

# Themes: what the app makes of the ones on your disk. Needs no provider, reads
# `~/.taurus/themes` and writes nothing. The answer to "why is my theme not in
# the picker" — which layer each came from, which of the two palettes it can
# paint, which `--lk-*` tokens it actually sets, whether its logo was read, and
# every complaint the loader had. The app reports the problems of the theme in
# force and the picker reports the rest only while it is open; this reports all
# of them at once, without starting the app.
cargo run -p taurus-host --example theme        # global themes
cargo run -p taurus-host --example theme -- .   # and this workspace's

# Notes: what the app makes of the notebooks on your disk, and what a save does
# under a race. Listing and reading need no provider and write nothing;
# `--check` writes, and only inside a temp directory it makes and reports.
# The listing is the half a test cannot have — a real directory somebody else
# edits, holding a note added by hand, a file with the wrong extension, or a
# name the filesystem took and this would refuse, which is how a note ends up
# listed and unopenable. `--check` runs the compare-and-swap for real: read,
# write behind the editor's back, save with the stale stamp, watch it refused
# with the other version in hand, then save with the stamp the refusal returned.
cargo run -p taurus-host --example notes                     # both notebooks
cargo run -p taurus-host --example notes -- .                # and this workspace's
cargo run -p taurus-host --example notes -- . 'Auth redesign'
cargo run -p taurus-host --example notes -- --check

# What a sweep costs on a real workspace, and that it stays quiet when nothing
# changed. Needs no provider. Run it on something large before touching the
# caps in `sweep.rs` — every command pays this twice. It reports the first
# command in a workspace, the one after it, and a sweep keeping no cache: the
# second should open almost nothing, and two numbers that match mean the cache
# is not working. The second is also what the next turn's first command costs,
# because the host holds the cache for the workspace rather than for a turn. `READ_THREADS` is a measured ceiling and not a core count — past a
# handful of readers a sweep gets slower, and by eight it is slower than one
# thread. `WALK_THREADS` is the same kind of ceiling for the walk.
#
# In a git repository it then waits for the file watcher and reports three
# more commands: the one that takes the watcher's picture, then two answered
# from it. Those last two are what a command costs once a workspace is
# watched; if they match the walking numbers, the watcher isn't answering.
# Elsewhere it prints why there's no watcher. Measure on something large: a
# shallow clone of vscode or kubernetes is 20,000–30,000 files.
cargo run --release -p taurus-tools --example sweep -- .

# Whether trimming old tool output cuts what the model goes on to need.
# Replays every saved conversation through the real trimming at 16k, 32k, 64k
# and 200k windows, and checks each cut read against what the model did next.
# Reads ~/.taurus/sessions and writes nothing. Transcripts can't show this on
# their own: they're written before trimming reaches a message. Compares
# cutting by age with the ranked order the agent uses; TRIM_LOW_WATER=0.66
# tries another stopping point.
cargo run -p taurus-host --example trim_replay

# What grep costs on a tree too big to judge by eye. Needs no provider, and
# writes only inside a temp directory it makes and removes. Release, because
# the regex crate built for debug is a different program. Three numbers: a
# pattern found nowhere, which reads every file; one capped at the result
# limit; and big files whose one match sits on their last line. Measured when
# grep went parallel and stopped testing a matched file line by line: 94.8 ms
# to 49.8, 3.8 to 3.1, and 28.3 to 6.3.
cargo test --release -p taurus-tools --lib grep_cost -- --ignored --nocapture

# What read_file costs on a log too large to read whole, which is where a
# spilled command's output sends the model. Same rules as the one above: no
# provider, a temp directory, release. Four reads of one 200 MB file — its
# first window, its middle, near its end, and past its end — and they should
# cost the same, because each still counts every line for the range note.
# Measured when reads began streaming and keeping only the window: 64 to 67 ms
# each, to 25 or 26, and a read holds the window rather than the file.
cargo test --release -p taurus-tools --lib read_file_cost -- --ignored --nocapture

# What a command's output costs the process running it. Needs no provider, and
# writes only inside temp directories it makes. Two commands that each print
# 100 MB — ordinary lines, and one line with no newline in it — through
# run_command with a screen attached. The number to watch is the maximum
# resident set `time` reports (`-l` on macOS, `-v` with GNU time): output the
# model will only ever see the two ends of should not be held whole. Measured
# when output began to be read in pieces and written out past 8 MB: 228 MB to
# 16 MB for the lines, and 406 MB to 15 MB for the single line, whose screen
# was sent one 100 MB message before and nothing over 8 KB after. Most of the
# single line's three seconds is `tr` itself.
cargo build --release -p taurus-tools --example output
/usr/bin/time -l target/release/examples/output lines
/usr/bin/time -l target/release/examples/output one-line

# What building one request costs on a long conversation with pictures in it:
# sixty messages, three 2 MB screenshots and twenty 8 KB tool results, about
# 6 MB. Release, for the reason grep's is. One number per copy the request
# makes: the history cloned for the attempt, 110 µs; the wire body built from
# it, 240 µs; and the body serialized, 2.04 ms. The first two look avoidable
# and are a sixth of the whole — about 9 ms over a 25-iteration turn — so the
# adapters still build their wire bodies as JSON trees rather than borrowing
# from the history. Run this before deciding otherwise.
cargo test --release -p taurus-provider-anthropic --lib request_build_cost -- --ignored --nocapture

# What search_code spends in this process on a large index: 6,000 passages of
# 768 dimensions, about 24 MB. Release, as above. The process holds the index
# it last read or wrote, checked against the file's length and modification
# time on every load, and each entry remembers its decoded vector. Measured:
# reading the index off disk 9.1 ms and loading it held 0.8 ms; a read and its
# first search 19.9 ms, and a load and search with everything held 4.1 ms.
# The cost is memory: one index, base64 and decoded, about 42 MB at this size.
cargo test --release -p taurus-index --lib search_code_cost -- --ignored --nocapture

# What noticing a hook change costs at a turn boundary, with twenty plugins
# installed. Release, as above. The fingerprint is built when hooks load,
# from every path each plugin's load consulted, and only restated after
# that. Measured: building it 3.0 ms, which happens on a reload, and
# restating it 0.5 ms, which happens twice a turn. Rebuilding it every turn,
# which meant parsing every plugin, was 2.4 ms a time.
cargo test --release -p taurus-host --lib hook_freshness_cost -- --ignored --nocapture

# What the context estimate costs over a long session: 300 messages, a hundred
# write_file calls with 1 KB of arguments and a 4 KB result each. The loop
# walks the whole history two or three times an iteration, so this grows with
# the session. Measured when tool arguments stopped being serialized into a
# string only to be measured: 1,000 walks went from 286.7 ms to 73.6 ms, with
# every estimate unchanged.
cargo test --release -p taurus-core --lib estimate_cost -- --ignored --nocapture

# How well the index answers a question, as a number rather than by eye.
# Needs Ollama and an embedding model; reads the workspace and writes nothing.
# Fifteen questions phrased the way somebody asks them, each with the file that
# answers it, reported as the rank that file came back at. Run it, change
# something about chunking or ranking, run it again. It showed that
# structure-aware chunking retrieved worse than the line windows it would have
# replaced, and that reranking with bge-reranker-v2-m3 retrieved worse than
# cosine alone — see `docs/known-gaps.md`. With `RERANK_URL` set it scores the
# reranked order beside the cosine one, in the same run, against the same
# corpus. Start the reranker with `-b 8192 -ub 8192`, or long passages fail.
cargo run -p taurus-index --example retrieval -- . nomic-embed-text
RERANK_URL=http://localhost:8012 RERANK_MODEL=bge-reranker-v2-m3 \
    cargo run -p taurus-index --example retrieval -- . nomic-embed-text
# The built-in models, one column each, beside Ollama's, against the same corpus.
# Each entry is a folder Settings downloaded a model to, and the model's id.
# UNPREFIXED=1 adds an Ollama column without task prefixes, the way the index
# embedded before it had them. Build with --release: candle in a debug build is
# far too slow for 17,000 passages.
LOCAL_MODELS=~/.taurus/models/embeddings/CodeRankEmbed=CodeRankEmbed UNPREFIXED=1 \
    cargo run --release -p taurus-index --example retrieval -- . nomic-embed-text

# The built-in engine against a real model: a question has to land nearer the
# passage that answers it than one that doesn't.
TAURUS_EMBED_MODELS=~/.taurus/models/embeddings \
    cargo test --release -p taurus-embed -- --ignored

# What searching your real transcripts costs, and what it finds. Needs no
# provider. It reads `~/.taurus/sessions` and writes nothing. Two numbers, and
# the gap between them is the point: a query that matches nothing pays only the
# prefilter — every file read, none parsed — and a query that hits pays to
# rebuild what matched. If those are close on a large history the prefilter in
# `sessions::mentions` is not working, and the palette will feel a word behind
# the typing. It prints each hit with the mark the palette would draw, so a
# wrong offset shows up here rather than only in the window.
cargo run -p taurus-host --example search -- "something you said"

# A command that outlives the call that started it. Needs no provider. It
# starts one in a throwaway workspace, shows it running while nothing has
# changed yet, reads it back the moment it exits, and undoes it — proving the
# pre-image is the file as it stood before the command ran rather than after.
# Then it stops one that would never have stopped on its own. Last, the part
# the unit tests can only assert one moment of: a chatty command read by the
# window on a timer *while it runs*, and then read in full by `check_command`
# afterwards. Every line has to appear in both. If one is missing from the
# second, the two cursors have collapsed into one and a pane drawing a build is
# emptying the buffer the model was going to read.
cargo run -p taurus-tools --example background

# Reading your login shell's PATH again, what Reconnect in the MCP panel does,
# against your real shell. Needs no provider; runs your profile twice and
# writes nothing. It starts from launchd's PATH, the way a Dock launch does,
# runs the startup probe, then the rescan, and checks a child started
# afterwards is handed the new PATH while the process environment is left
# alone. Writing that environment with threads running is the race the rescan
# exists to avoid.
cargo run -p taurus-tools --example path_rescan

# Memory, across two conversations: one turn leaves a note, and a second one —
# a new session, told not to read anything — answers from it. The second half is
# the check that matters. A note that is written and never carried is a file
# nobody reads, and nothing in the first turn's output would say so.
taurus run --model qwen3.6:27b "Read api.py. The bug on line 2 is real but do not fix it now. \
  Leave a note so the next conversation knows about it, then stop."
taurus memory list
taurus run --model qwen3.6:27b "Without reading any files: is there anything I should know \
  about this project before I start?"

# A turn recorded, read back as a diff, and committed — against the git binary
# on this machine, in a repository it builds and throws away. Needs no
# provider. This is the only check that proves the reasons a file was left out
# of a commit are the true ones.
cargo run -p taurus-host --example turn

# An image, attached and answered. Prints the capability it probed, then whether
# the model named both colours in the right order — a model that received no
# image still answers confidently, so "it replied" is not evidence.
cargo run -p taurus-host --example vision -- gemma4:12b
cargo run -p taurus-host --example vision -- llama3.2:latest   # refused, and why

# Load, profile, and page a real data file, and say what each one cost. Needs
# no provider. The unit tests read a five-row CSV; what they cannot show is
# behaviour on a file somebody actually has, which is the only thing that
# decides whether this is any good. Run it on something large before touching
# the caps in `df.rs` or the two-pass arrangement in `profile`.
#
# Three numbers, and what each one means is in the example's own header:
# `schema` must stay flat as the file grows, `profile` is a full pass and is
# allowed to be slow, and `page` is measured at row 0 and again at the end —
# the first counts the file once per version of it, and the gap to the second
# is the offset, which a CSV or NDJSON file reads its way to.
cargo run -p taurus-data --example data-probe -- ~/data/interactions.csv

# With a query, which is the other half. The table is named the way
# `load_dataset` names it, so the SQL here is the SQL you would type in the
# pane — and handing it a write is how the refusal gets checked against a real
# file rather than a fixture.
cargo run -p taurus-data --example data-probe -- ~/data/interactions.csv \
  "SELECT category, count(*) AS n FROM interactions GROUP BY 1 ORDER BY n DESC"
cargo run -p taurus-data --example data-probe -- ~/data/interactions.csv \
  "COPY interactions TO '/tmp/escaped.parquet'"   # must refuse, and write nothing

# A recipe, which is the only thing in this crate that writes a file the user
# can see. Same argument as the probe and more so: a step that drops every row
# because a column arrived as text, or a join that fans out because a key is
# not unique, are properties of real data and cannot happen in a fixture. Watch
# the delta column — that is the whole reason a run is reported per step.
cargo run -p taurus-data --example recipe -- .taurus/recipes/purchases.sql
cargo run -p taurus-data --example recipe -- .taurus/recipes/sneaky.sql
#   ^ with a `COPY … TO` in step 2: must refuse by step number and write nothing,
#     not even the output the earlier steps had already produced.

# The same run with the harness around it — the catalog, the path guard, and
# the output being loaded as a dataset afterwards. Needs no provider either,
# which is the point: a recipe is deterministic, so it belongs in a make target.
taurus data list -w ~/data
taurus data run purchases -w ~/data

# The half the probe cannot check: whether a model reaches for these at all.
# The failure worth catching is a model answering a question about a CSV with
# `read_file`, which costs a whole context window and answers nothing — so what
# this proves is the *absence* of a tool call, and no unit test can see that.
# Ask a plain question, with nothing in it naming a tool.
taurus run -w ~/data "What is in interactions.csv, and which event type is most common?"

# And one the profile cannot answer, which is what `query_data` is for. The
# thing to watch is that it writes SQL rather than reaching for a shell and an
# awk pipeline — the tool description is the only thing steering that.
taurus run -w ~/data "Which three categories have the highest share of refunds?"

# And the recipe half: whether a model writes one rather than answering once and
# forgetting. What to watch is that it reaches for `write_file` into
# `.taurus/recipes` and then `run_recipe`, rather than running four `query_data`
# calls and pasting the numbers into the answer.
taurus run -w ~/data "Build me a purchases table: drop duplicates, keep only \
  purchases with a rating, and rank each user's by price. Save it so I can re-run it."

# Index a real workspace and ask it real questions. Proves the second pass is
# near-free, which is the property the whole design turns on, and prints
# rankings a reader of this repository can check by eye. Run it on something
# large before changing the caps in `store.rs`.
ollama pull nomic-embed-text
cargo run -p taurus-index --example index-probe -- . nomic-embed-text
```

The drawn results have no example of their own. The check worth making is that
a model reaches for them unprompted, and that what it sends survives the trip.
One turn does both:

```bash
# Draws a table on stdout, then answers in prose beside it.
taurus run "Four crates and their build times: taurus-core 42.1s, taurus-tauri
31.7s, taurus-mcp 18.4s, taurus-agents 11.9s. Show me the comparison."

# No terminal to ask on, so this must decide and say so rather than hang.
echo "" | taurus run "Ask me whether to rename everywhere or only in settings,
then act on the answer."
```

The CLI doubles as a live check on the whole stack:

```bash
taurus doctor                   # every check below at once: config, providers, MCP, language servers
taurus tools                    # what the agent can reach
taurus skills check             # non-zero exit if a skill is broken or degraded
taurus agents check             # non-zero exit if an agent will not load or run as written
taurus mcp                      # non-zero exit if a server failed to connect or would not parse
taurus key status               # where each provider's API key comes from
```

`skills check`, `agents check`, and `mcp` are meant for CI on a repository that
ships its own `.taurus` directory.

`taurus doctor` exits non-zero when something a run needs is broken: a config
file that won't read, the provider a run would use, or an enabled MCP server
that won't start. A provider that's configured but not the one in use being
unreachable is a warning, not a failure. It changes nothing, but it does start
every enabled MCP server and ask each provider for its models. Building a
provider reads its key, and on macOS a build the keychain hasn't been told to
trust (a debug build, say) asks first. That wait counts against the
provider's 15 seconds, and running out says so.

Dictation has a live check of its own, which needs no model server. It
downloads the speech model first if it's missing, into the same folder the app
uses, then transcribes twice: once with the model load, once without.

```bash
# Five seconds from the default microphone.
cargo run --release -p taurus-voice --example dictate

# A file instead, which takes the microphone and its permission out of the
# question. Any rate and channel count of 16-bit PCM; on macOS `say` makes one.
say -o s.aiff "Run the tests in taurus core" && afconvert -f WAVE -d LEI16@48000 s.aiff s.wav
cargo run --release -p taurus-voice --example dictate -- --wav s.wav

# Raises the abort flag first, so this has to end "Canceled." and not in text
# or a whisper error code. See the boxed closure in `transcribe.rs` for why
# that's worth checking.
cargo run --release -p taurus-voice --example dictate -- --wav s.wav --abort
```

Release mode matters. whisper.cpp itself is always built optimized, but the
resampler in front of it isn't, and a debug build of it skews the timings.
Set `TAURUS_HOME` to keep the download out of your real `~/.taurus`.

Reading aloud has one too. It prints each sentence the filter hands out, then
plays them and reports when the first sound came and how long the whole took.

```bash
# The filter alone, on a reply saved as Markdown. No sound.
cargo run -p taurus-speech --example speak -- --file reply.md --dry

# The system voice, and the voices it has.
cargo run -p taurus-speech --example speak -- "Hello. This is Taurus."
cargo run -p taurus-speech --example speak -- --list

# Stops partway, and fails if the speaker still says it's talking 300 ms later.
cargo run -p taurus-speech --example speak -- --stop-after 1.5 --file reply.md

# The services. Keys come from the environment here, not the keychain.
ELEVENLABS_API_KEY=… cargo run -p taurus-speech --example speak -- --engine elevenlabs --list
ELEVENLABS_API_KEY=… cargo run -p taurus-speech --example speak -- --engine elevenlabs --voice <id> "Hi."
OPENAI_API_KEY=… cargo run -p taurus-speech --example speak -- --engine openai --voice coral "Hi."
cargo run -p taurus-speech --example speak -- --engine openai \
  --base-url http://localhost:8880/v1 --model kokoro --voice af_bella "Hi."
```

## The speech engine

Dictation runs on whisper.cpp, which `whisper-rs-sys` builds from source on
every clean build. The workspace carries its own copy of that crate in
`vendor/whisper-rs-sys`, with one change to its build script (see `TAURUS.md`
there). What a build needs besides Rust:

- **CMake**, which compiles whisper.cpp itself. Metal is switched on for
  macOS; every other platform builds the CPU backend.
- **libclang, on macOS and Linux only.** `bindgen` uses it to read
  whisper.cpp's headers and write the Rust declarations for them. It comes
  with Xcode's command line tools; on Debian and Ubuntu it's
  `libclang-dev`. Set `LIBCLANG_PATH` if it's somewhere unusual.

Windows doesn't run bindgen. It uses bindings generated on Windows and checked
in as `vendor/whisper-rs-sys/src/bindings-x86_64-pc-windows-msvc.rs`, so a
Windows build needs CMake and Visual Studio's C++ tools and no LLVM. Getting
bindgen to work there was the fragile part. Even with LLVM installed and
`LIBCLANG_PATH` set, a contributor's machine failed with `'stdbool.h' file not
found`. The bindings `whisper-rs-sys` falls back to upstream were generated
on Linux, and they fail on Windows with
`attempt to compute 12_usize - 16_usize, which would overflow`.

CI's **Whisper bindings (Windows)** job regenerates that file on a runner that
has LLVM, and fails if the checked-in copy has drifted. It uploads the fresh
copy as an artifact either way, so a failure is fixed by downloading it.

When bindgen fails on macOS or Linux, the build stops and says what to
install. It doesn't fall back to anything.

## The Windows ConPTY runtime

A Windows build sideloads Microsoft's redistributable ConPTY next to the
executable. The system's console host shows a window when the process asking
for it has none, which is every release build. `scripts/conpty.mjs` fetches
it, and `tauri.conf.json` calls that script from `beforeBuildCommand`, so a
Windows build needs nothing done by hand.

```bash
node scripts/conpty.mjs                   # no-op off Windows
TAURUS_CONPTY_FORCE=1 node scripts/conpty.mjs   # run it anywhere, to test it
```

The one platform that needs this is the one you can't test it on before a
release. The force flag lets you exercise the download, both hash checks and
the extraction on a Mac or a Linux box. The script reads the zip itself, with
no tool or dependency, so nothing in that path is platform-specific.

The script pins the package version and the SHA-256 of the archive and all
three files. Bumping it means changing four hashes: download the new package,
check the bytes, paste them in. A mismatch fails the build and writes nothing.
That's the point: this is the one script whose whole job is being sure about
bytes nobody in this project compiled.

The files are gitignored. They're 2.2 MB we neither build nor own, and
committing them would add a fresh copy to history on every bump.

**How to tell it worked.** At startup, the app logs whether it found the
runtime beside the executable. That log line is the only signal. Packaged
wrong, everything still works, except a console window appears on every
`pty: true` command, which only a person on Windows running an installed build
will ever see.

## Cutting a release

```bash
node scripts/version.mjs set 0.2.0     # package.json, Cargo.toml, tauri.conf.json, Cargo.lock
git commit -am "release: 0.2.0"
git tag v0.2.0 && git push origin main v0.2.0
```

The version lives in four places, and only one is a file you can check the
tag against by eye. `set` writes all four at once, including every
workspace entry in `Cargo.lock`. A bump that stops at `Cargo.toml` leaves a
lock the next `cargo` command rewrites underneath the build.

`.github/workflows/release.yml` runs `node scripts/version.mjs check "$TAG"`
before compiling anything, so a mismatch costs twenty seconds, not three
platforms' worth of build:

```bash
node scripts/version.mjs check         # the files agree with each other
node scripts/version.mjs check v0.2.0  # …and with this tag
```

The check matters because the failure it prevents is invisible in a green run.
`tauri-action` takes the release name from the tag and the bundle filenames
from `tauri.conf.json`. So a tag pushed against an unbumped tree publishes a
release called v0.2.0 in which every downloadable file is named
`Taurus_0.1.0_…`.

The tag builds macOS (one universal `.dmg` covering both architectures),
Windows, and Linux into a **draft** release, and publishes it only once all
three have uploaded. Otherwise the first platform to finish would make the
release visible, and the other two would upload into something the world can
already see. macOS builds two architectures, so it's last by a wide margin.

If one platform fails, the draft stays a draft with the others attached.
Re-running the workflow adds the missing one to that draft instead of opening
a second.

Release notes are generated from the commits since the previous tag. That's a
floor, not a substitute for writing them: you can edit the draft for as long
as the slowest platform is still building.

To exercise the workflow without cutting a tag, run it from the Actions tab.
`workflow_dispatch` builds all three platforms, publishes nothing, and leaves
the bundles as workflow artifacts you can download and open.

### Signing

A release is signed twice over: the updater signs every bundle so installed
copies can trust what they download, and Apple and Microsoft certificates sign
the apps so Gatekeeper and SmartScreen let a first download open. All of it
comes from repository secrets. Each half is on only when its secrets are set,
so a fork without them still builds, unsigned.

| Secret | What it is |
| --- | --- |
| `TAURI_SIGNING_PRIVATE_KEY` | The updater key, the contents of `~/.tauri/taurus.key`. Required: with `createUpdaterArtifacts` on, `tauri build` fails without it. |
| `TAURI_SIGNING_PASSWORD` | That key's password. The workflow passes it as `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`, the name the bundler reads. |
| `APPLE_CERTIFICATE` | A Developer ID Application certificate exported as `.p12`, then `base64 -i cert.p12`. |
| `APPLE_CERTIFICATE_PASSWORD` | The password the `.p12` was exported with. |
| `APPLE_SIGNING_IDENTITY` | The certificate's name, `Developer ID Application: Name (TEAMID)`. |
| `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID` | For notarization. The password is an app-specific one from account.apple.com, not the account's. |
| `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`, `AZURE_TENANT_ID` | A Microsoft Entra app registration with the Trusted Signing Certificate Profile Signer role on the signing account. |
| `AZURE_SIGNING_ENDPOINT`, `AZURE_SIGNING_ACCOUNT`, `AZURE_SIGNING_PROFILE` | The Trusted Signing account's endpoint (`https://eus.codesigning.azure.net`, say), its name, and the certificate profile's name. |

Setting `APPLE_CERTIFICATE` without the other five fails the macOS job, and
`AZURE_CLIENT_ID` without the other five fails the Windows job. A half-set
group is a mistake worth hearing about, not a reason to ship unsigned.

The updater's public key is `plugins.updater.pubkey` in `tauri.conf.json`.
It's the contents of `~/.tauri/taurus.key.pub` exactly as the file has it, one
base64 line, with no PEM header around it. A new key pair means every copy
already installed rejects every later update, so treat the private key as
permanent: keep a copy somewhere other than this machine.

To build a bundle locally you need the key too:

```bash
export TAURI_SIGNING_PRIVATE_KEY="$(cat ~/.tauri/taurus.key)"
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD=…
pnpm tauri build
```

`pnpm tauri dev` doesn't bundle and doesn't need it.

### Updates

Each platform job uploads its bundles' `.sig` files and merges its entries into
one `latest.json` on the draft. Installed copies read that file from
`releases/latest/download/latest.json`, which GitHub serves from the newest
published release, so a draft is invisible to them until it's published.

Two jobs that finish close together can each upload a `latest.json` missing
the other's entry. So the publish job reads the file back and keeps the release
a draft unless `darwin-aarch64`, `darwin-x86_64`, `linux-x86_64` and
`windows-x86_64` are all in it. If one is missing, re-run that platform's job,
then the publish job.

Installing is Settings › About, and nothing checks on its own. 0.3.0 and
earlier have no updater, so moving from those to the first release with one is
a manual download.

### The CLI in the bundle

Every bundle carries the `taurus` CLI beside the app, so an update brings the
CLI along. `release.yml` merges `src-tauri/tauri.bundle-cli.conf.json`, which
adds `scripts/cli-sidecar.mjs` to the `beforeBuildCommand` and declares the
sidecar as an `externalBin`. The script builds `taurus-cli` and writes it to
`src-tauri/binaries/taurus-cli-<target triple>`. For the universal macOS job
it builds both architectures and joins them with `lipo`. That job sets
`TAURUS_CLI_UNIVERSAL=1`, because `tauri build` gives the hook the host's
triple even for a universal target.

`tauri.conf.json` doesn't declare the sidecar. `tauri-build` checks that an
`externalBin` exists at compile time, so declaring it there would make every
`cargo build` and `pnpm tauri dev` build the CLI first. To build a local bundle
that includes the CLI:

```bash
pnpm tauri build --config src-tauri/tauri.bundle-cli.conf.json
```

Inside the bundle the file is `taurus-cli`, not `taurus`. `tauri-build` copies
the sidecar into cargo's output folder, where `taurus` is the CLI's own build,
and on Windows the app is `Taurus.exe`, which a case-insensitive filesystem
treats as the same name.
Settings › About › Install the taurus command puts it on the PATH as `taurus`:

| Platform | Where | How |
|---|---|---|
| macOS | `/usr/local/bin/taurus` | A link into the `.app`. Asks for an administrator password when the folder isn't writable. |
| Linux `.deb` / `.rpm` | `~/.local/bin/taurus` | A link to `/usr/bin/taurus-cli`. |
| Linux AppImage | `~/.local/bin/taurus` | A copy, because the image mounts somewhere new on every launch. |
| Windows | `%LOCALAPPDATA%\Taurus\bin\taurus.exe` | A copy, with that folder added to the user's PATH. |

A link always points at the current bundle. A copy is replaced when the app
next starts at a new version. The app also writes `~/.taurus/desktop.json`
with its version, and `taurus doctor` warns when the CLI it's running isn't
that version.
