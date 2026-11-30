/**
 * The app, rendered in a browser for the README's images.
 *
 * The only thing stubbed is the one thing a browser cannot have: the Tauri IPC
 * bridge. `window.__TAURI_INTERNALS__` is the whole boundary — `invoke` goes
 * through it and nothing else does — so answering it with fixtures is enough to
 * run the real `App`, the real store, the real components, and the real
 * stylesheet. Nothing here is a mock-up of the UI; it *is* the UI, reading
 * canned answers instead of a live harness.
 *
 * This has to install before anything imports the app, which is why `App` is
 * pulled in dynamically at the bottom rather than with a top-level import that
 * would hoist above the assignment.
 */
// First, so it is listening before anything can be refused.
import "./csp";

import { createRoot } from "react-dom/client";

import { APPLE } from "../../src/lib/keys";
import { useVoice } from "../../src/state/voice";
import { useSpeech } from "../../src/state/speech";

import {
  BACKGROUND_JOBS,
  BACKGROUND_OUTPUT,
  CHECKPOINTS,
  CONVERSATION_CHANGES,
  MCP_CATALOG,
  NOTE,
  NOTES,
  NOTE_EMBEDDING,
  SKETCH,
  REPO,
  DATASETS,
  DATA_EVENTS,
  DATA_PROFILE,
  BEST_OF_EVENTS,
  BEST_OF_PROMPT,
  DATA_PROMPT,
  DIAGNOSTICS_EVENTS,
  DIAGNOSTICS_PROMPT,
  DATA_QUERY,
  DATA_TABLES,
  EVENTS,
  GLOBAL_PROVIDERS,
  DOCUMENT,
  DOCUMENT_EVENTS,
  CODE_DOCUMENT,
  LONG_DOCUMENT,
  DOCUMENT_PROMPT,
  MCP_ENVIRONMENT,
  MOTION_EVENTS,
  MCP_SERVERS,
  MODELS,
  PLUGINS,
  LIBRARY_AGENTS,
  LIBRARY_INSTRUCTIONS,
  LIBRARY_SKILLS,
  MEMORY_NOTES,
  ELEVENLABS_VOICES,
  KEY_STATUSES,
  PERMISSION,
  PERMISSION_RULES,
  PROMPT,
  RECIPES,
  RECIPE_RUN,
  SEARCH_HITS,
  SESSIONS,
  SPEECH_STATUS,
  STATUS,
  USAGE,
  TOOL_SWITCHES,
  HOOKS,
  TRACES,
  THEMES,
} from "./fixtures";

/** Which part of the conversation to frame. See `capture.mjs` for the set. */
const shot = new URLSearchParams(location.search).get("shot") ?? "top";
const theme = new URLSearchParams(location.search).get("theme") ?? "dark";

/**
 * Polls until something is there, or gives up rather than hanging.
 *
 * Generous, because it runs in real time against a production build, where
 * the first click into a lazily loaded pane waits on that chunk being fetched
 * and compiled. Giving up throws, so the scene never says it is finished and
 * `capture.mjs` names it instead of photographing the moment before.
 */
function until<T>(look: () => T | null | undefined, tries = 500): Promise<T> {
  return new Promise((resolve, reject) => {
    const tick = (left: number) => {
      const found = look();
      if (found) return resolve(found);
      if (left <= 0) return reject(new Error("nothing turned up to click"));
      setTimeout(() => tick(left - 1), 20);
    };
    tick(tries);
  });
}

/**
 * Waits for the page to stop changing.
 *
 * A shot that ends on a click — a drawer, a pane, a tab — is done with its
 * target before what it opened has drawn, when that is a lazily loaded chunk.
 * Rather than a wait in every scene for whatever each one opens, this waits
 * until nothing in the document has changed for a few polls in a row. Capped,
 * so a picture with a loop in it — the waveform in `motion` — is still taken.
 */
async function settled(quiet = 6, cap = 150): Promise<void> {
  let changes = 0;
  const watch = new MutationObserver((records) => {
    changes += records.length;
  });
  watch.observe(document.body, {
    subtree: true,
    childList: true,
    attributes: true,
    characterData: true,
  });
  let still = 0;
  for (let i = 0; i < cap && still < quiet; i++) {
    const before = changes;
    await new Promise((resolve) => setTimeout(resolve, 20));
    still = changes === before ? still + 1 : 0;
  }
  watch.disconnect();
  // And the fonts, so no picture is of the fallback face mid-swap.
  await document.fonts.ready;
  // And every animation that ends, which changes pixels without changing the
  // DOM: the canvas's selected lines fade over 1.8s, and a picture taken part
  // way through differed from the next run's across the whole selection. One
  // that never ends — the waveform in `motion` — is left running, and the
  // wait is capped in case something restarts itself.
  const ending = document.getAnimations().filter((animation) => {
    const end = animation.effect?.getComputedTiming().endTime;
    return animation.playState === "running" && typeof end === "number" && Number.isFinite(end);
  });
  await Promise.race([
    Promise.all(ending.map((animation) => animation.finished.catch(() => undefined))),
    new Promise((resolve) => setTimeout(resolve, 5_000)),
  ]);
}

/** Waits for a button matching `text` to exist, and hands back its click. */
async function click(selector: string, text: (label: string) => boolean) {
  const button = await until(() =>
    [...document.querySelectorAll(selector)].find((element) =>
      text(element.textContent ?? ""),
    ),
  );
  return () => (button as HTMLButtonElement).click();
}

/**
 * The half-written join the completion shot is of.
 *
 * Ends on `i.` because that is the moment the list is worth a picture: two
 * files are in scope, one of them is aliased, and what comes next is a column
 * of that one specifically.
 */
const JOIN = `SELECT i.category, count(*) AS n
  FROM interactions x
  JOIN items i ON i.item_id = x.item_id
 WHERE x.event = 'add_to_cart'
 GROUP BY i.`;

/**
 * Types into a React-controlled text box, `<textarea>` or `<input>`.
 *
 * Setting `.value` alone is swallowed: React keeps a tracker on the node and
 * skips an event whose value it believes it already has. Going through the
 * prototype's setter writes past the tracker, which is what makes the `input`
 * that follows look like a keystroke. Which prototype comes off the element,
 * because the two do not share the property and the query box and the palette
 * are one of each.
 */
function typeInto(box: HTMLTextAreaElement | HTMLInputElement, text: string) {
  const write = Object.getOwnPropertyDescriptor(
    Object.getPrototypeOf(box),
    "value",
  )!.set!;
  write.call(box, text);
  box.setSelectionRange(text.length, text.length);
  box.dispatchEvent(new Event("input", { bubbles: true }));
}

const ANSWERS: Record<string, unknown> = {
  get_status: { ...STATUS, settings: { ...STATUS.settings, theme } },
  list_sessions: SESSIONS,
  // Which conversations are working. The motion scene overrides it below: a
  // turn left running in another conversation is the one thing on the rail
  // that only exists while something is.
  running_sessions: [],
  // Every scene opens a conversation, and opening one asks whether a turn is
  // running in it. Only the motion scene has one, and it is seeded directly.
  attach_session: { turn: null, dropped: 0, unattended: false },
  list_models: MODELS,
  list_checkpoints: CHECKPOINTS,
  repo_status: REPO,
  conversation_changes: CONVERSATION_CHANGES,
  // One turn's diff, for the comments scene. The conversation's own will do:
  // what is being photographed is the commenting, not which lines changed.
  turn_changes: CONVERSATION_CHANGES,
  // Empty everywhere but the library scenes, whose drawers are the picture.
  list_skills: ["skills", "skill-editor"].includes(shot) ? LIBRARY_SKILLS : [],
  list_instructions: shot === "skills" ? LIBRARY_INSTRUCTIONS : [],
  list_commands: [],
  list_agents: shot === "agents" ? LIBRARY_AGENTS : [],
  list_tools: [],
  agent_roster_cost: shot === "agents" ? 1_240 : 0,
  list_notes: shot === "memory" ? MEMORY_NOTES : [],
  list_datasets: DATASETS,
  dataset_profile: DATA_PROFILE,
  list_recipes: RECIPES,
  run_recipe: RECIPE_RUN,
  query_data: DATA_QUERY,
  dataset_tables: DATA_TABLES,
  // The canvas reads the file itself rather than being handed it by the tool
  // — see `taurus_host::document` — so the shot needs this as well as the
  // event that opened it.
  open_document: DOCUMENT,
  workspace_files: {
    cut: false,
    paths: [
      "crates/taurus-host/src/document.rs",
      "crates/taurus-host/src/lib.rs",
      "crates/taurus-tools/src/builtin/search.rs",
      "crates/taurus-tools/src/lib.rs",
      "docs/capabilities.md",
      "docs/retries.md",
      "README.md",
      "src/components/Canvas.tsx",
      "src/components/CanvasDeck.tsx",
      "src/components/CanvasSlot.tsx",
      "src/lib/canvasTabs.ts",
    ],
  },
  // The notes pane reads its list on mount and the note itself when one is
  // chosen, for the reason the canvas reads its file: the list carries no text,
  // so a remembered copy can never be shown in place of what is on disk.
  list_pages: NOTES,
  list_mcp_servers: MCP_SERVERS,
  list_plugins: PLUGINS,
  // The catalogue is shipped in the binary, so the real one is what the shot
  // should show — read off disk at build time rather than restated here, which
  // would let a picture of the panel disagree with what the panel offers.
  mcp_catalog: MCP_CATALOG,
  // Only `npx` resolves in the fixture, so the uvx entries wear the warning —
  // which is the state worth photographing. A frame where everything is
  // reachable says nothing about what the check is for.
  programs_on_path: ["npx"],
  search_sessions: SEARCH_HITS,
  usage_report: USAGE,
  // The fixture's settings name fish, which the dock can't mark: the state
  // the Terminal tab's warning is for.
  terminal_shell: { name: "fish", marks: false },
  tool_switches: TOOL_SWITCHES,
  hook_list: HOOKS,
  trace_report: TRACES,
  mcp_environment: MCP_ENVIRONMENT,
  list_themes: THEMES,
  themes_dir: "~/.taurus/themes",
  // Settings reads all four of these the moment it opens, whichever tab is
  // showing. Without them the providers tab draws an empty list — which is how
  // the drawer was photographed for a while, and why the form it is mostly
  // made of had no picture of it at all.
  list_global_providers: GLOBAL_PROVIDERS,
  list_key_statuses: KEY_STATUSES,
  keychain_available: true,
  list_permission_rules: PERMISSION_RULES,
  // The dock's shell. Nothing is ever written back down the channel, so the
  // Terminal tab is an empty emulator — which is the right picture, because
  // the shot is of the tab beside it.
  terminal_open: "shell-1",
  // A profile with a name and the switch on, so the shot shows both halves.
  get_profile: {
    id: "default",
    profile: { name: "Ada", introduce: true },
    path: "~/.taurus/profiles/default/profile.json",
  },
  // One pinned to its server's host and in use, and one for anywhere that
  // nothing uses yet, so the shot shows both things a card says.
  list_credentials: [
    { name: "linear", hosts: ["mcp.linear.app"], stored: true, used_by: ["linear"] },
    { name: "github", hosts: [], stored: true, used_by: [] },
  ],
  // Empty, because the turn below is replayed as live events instead. Resume
  // still runs — it is what binds the window to a session and fills the rail.
  resume_session: {
    id: "s1",
    model: "qwen3.6:27b",
    provider_id: "ollama",
    native_tools: true,
    context_length: 32_768,
    messages: [],
  },
};

window.__TAURI_INTERNALS__ = {
  invoke: async (cmd: string, args?: Record<string, unknown>) => {
    // The event plugin's listen/unlisten. Nothing is ever emitted here — a
    // permission prompt or a proposal card would be a different screenshot.
    if (cmd.startsWith("plugin:event|")) return 0;
    // The fork scene: the open conversation's files are set aside because a
    // fork of it, listed first in the rail, has the workspace.
    if (shot === "fork" && cmd === "list_sessions") {
      return [
        {
          ...SESSIONS[0],
          id: "s4",
          // Titled by the question asked in it, the way a fork is listed.
          title: "Try it with sccache instead",
          updated: SESSIONS[0].updated + 30,
          forked_from: { session: "s1", turn: "t2", checkpoint: 2 },
        },
        ...SESSIONS,
      ];
    }
    if (shot === "fork" && cmd === "resume_session") {
      return { ...ANSWERS.resume_session, away: "s4" };
    }
    // The terminal scene's shell, played down the channel the dock opened. A
    // stub that answered with an id and said nothing would leave the pane
    // empty, and the marks are the thing being photographed.
    if (cmd === "terminal_open" && shot === "terminal") {
      const channel = args?.onEvent as { id: number } | undefined;
      if (channel) setTimeout(() => playShell(channel.id), 50);
      return "shell-1";
    }
    // The one answer that has to read what it was asked. A background command
    // is polled with a cursor, and the pane appends whatever comes back — so a
    // stub that handed over the same log every quarter second would draw it
    // again every quarter second. Honouring the cursor is not extra fidelity
    // here; it is the feature the shot is of.
    if (cmd === "background") {
      const first = !args?.cursor;
      return {
        jobs: BACKGROUND_JOBS,
        output: {
          id: 1,
          text: first ? BACKGROUND_OUTPUT : "",
          missed: 0,
          cursor: BACKGROUND_OUTPUT.length,
        },
      };
    }
    // The scrolled shot needs a file longer than the panel; every other canvas
    // shot is of the short one.
    if (cmd === "open_document" && shot === "canvas-scrolled") return LONG_DOCUMENT;
    if (cmd === "open_document" && shot === "canvas-code") return CODE_DOCUMENT;
    // Each tab has to be its own file, or the row folds them into one.
    if (cmd === "open_document" && shot === "canvas-tabs") {
      return { ...DOCUMENT, path: (args as { path: string }).path };
    }
    // The conflict shot needs a save that comes back refused, which is a
    // decision about *this* call rather than a fixed answer — so it is here
    // rather than in `ANSWERS`.
    if (cmd === "save_document") {
      return shot === "canvas-conflict"
        ? {
            type: "stale",
            current: {
              ...DOCUMENT,
              text: DOCUMENT.text.replace(
                "backs off exponentially",
                "backs off exponentially, with full jitter",
              ),
              fingerprint: "9999-9",
            },
          }
        : { type: "written", document: { ...DOCUMENT, fingerprint: "2-2" } };
    }
    // The notebook's read has to know what it was asked for: a note, a second
    // note that embeds a sketch, and the sketch itself all open in these scenes.
    // The list carries no text, so this is the one place each file's text is.
    if (cmd === "read_page") {
      const asked = args as { kind?: string; name?: string };
      if (asked.kind === "sketch") return SKETCH;
      return asked.name === NOTE_EMBEDDING.name ? NOTE_EMBEDDING : NOTE;
    }
    // A scene that types into a note autosaves it a moment later. Answered as
    // written, with what was sent: a `null` here reads as a failed save, and
    // photographs as an error banner over the thing the scene is of.
    if (cmd === "save_page") {
      const sent = args as { scope: string; kind: string; name: string; text: string };
      return {
        type: "written",
        page: { scope: sent.scope, kind: sent.kind, name: sent.name, text: sent.text, fingerprint: "9-9" },
      };
    }
    // The mic's models. Nothing downloaded for `dictation`, so pressing the mic
    // asks first; base.en on disk for `voice`, the tab a model is managed from.
    if (cmd === "voice_status") {
      const on = shot === "voice";
      const model = (id: string, bytes: number, summary: string, installed = false) => ({
        id,
        bytes,
        summary,
        english_only: id.endsWith(".en"),
        installed,
      });
      return {
        model: "base.en",
        models: [
          model("tiny.en", 32_166_155, "Smallest and fastest. Misses more words."),
          model("base.en", 59_721_011, "The default. Fast and accurate for English.", on),
          model("small.en", 190_098_681, "More accurate English. Slower without a GPU."),
          model("base", 59_707_625, "Other languages. Detects which one you're speaking."),
          model(
            "large-v3-turbo",
            574_041_195,
            "Most accurate, in any language. About a second per sentence.",
          ),
        ],
        language: "auto",
        languages: [
          { code: "en", name: "English" },
          { code: "fr", name: "French" },
          { code: "de", name: "German" },
          { code: "ja", name: "Japanese" },
          { code: "es", name: "Spanish" },
        ],
        microphone: "MacBook Pro Microphone",
        folder: "~/.taurus/models/whisper",
      };
    }
    if (cmd === "speech_status") return SPEECH_STATUS;
    if (cmd === "speech_voices") {
      return (args as { engine: string }).engine === "elevenlabs" ? ELEVENLABS_VOICES : [];
    }
    if (cmd in ANSWERS) return ANSWERS[cmd];
    // Anything else is a command a screenshot does not need. Answering null
    // rather than throwing keeps one unmodelled call from blanking the window.
    console.warn(`unstubbed command: ${cmd}`);
    return null;
  },
  transformCallback: (callback: unknown) => {
    const id = Math.floor(Math.random() * 1e9);
    (window as Record<string, unknown>)[`_${id}`] = callback;
    return id;
  },
  unregisterCallback: () => {},
  convertFileSrc: (path: string) => path,
};

/**
 * A short session at a zsh prompt with shell integration on: one command that
 * passed and one that failed, each wrapped in the marks the hooks print, and
 * the block events the backend sends after them. Byte for byte what the dock
 * receives, so the scene draws through the same code a real shell does.
 */
function playShell(id: number) {
  const deliver = (window as unknown as Record<string, (m: unknown) => void>)[`_${id}`];
  let index = 0;
  const send = (message: unknown) => deliver({ index: index++, message });
  const out = (text: string) =>
    send({ kind: "output", data: btoa(unescape(encodeURIComponent(text))) });
  const OSC = "\x1b]";
  const BEL = "\x07";
  const prompt = (dir: string) =>
    `${OSC}133;D;0${BEL}${OSC}7;file://mac/Users/me/src/${dir}${BEL}${OSC}133;A${BEL}` +
    `\x1b[36m${dir}\x1b[0m \x1b[35m❯\x1b[0m ${OSC}133;B${BEL}`;
  const block = (id: number, command: string, extra: object) => ({
    kind: "block",
    block: {
      id,
      command,
      cwd: "/Users/me/src/taurus",
      started_at: 0,
      running: false,
      full_screen: false,
      dropped_bytes: 0,
      ...extra,
    },
  });

  out(prompt("taurus") + "git status\r\n");
  out(`${OSC}133;C;cmdline_url=git%20status${BEL}`);
  out("On branch feat/terminal-blocks\r\nnothing to commit, working tree clean\r\n");
  out(prompt("taurus"));
  send(block(1, "git status", { exit: 0, duration_ms: 41 }));
  out("cargo test -p taurus-tools blocks\r\n");
  out(`${OSC}133;C;cmdline_url=cargo%20test%20-p%20taurus-tools%20blocks${BEL}`);
  out(
    "\x1b[32m   Compiling\x1b[0m taurus-tools v0.3.0\r\n" +
      "\x1b[32m    Finished\x1b[0m `test` profile in 4.82s\r\n" +
      "running 14 tests\r\n" +
      "test blocks::tests::a_command_becomes_a_block ... ok\r\n" +
      "test blocks::tests::marks_split_across_reads_are_still_found ... \x1b[31mFAILED\x1b[0m\r\n" +
      "\r\nfailures:\r\n    blocks::tests::marks_split_across_reads_are_still_found\r\n" +
      "\r\ntest result: \x1b[31mFAILED\x1b[0m. 13 passed; 1 failed\r\n",
  );
  out(`${OSC}133;D;101${BEL}${OSC}7;file://mac/Users/me/src/taurus${BEL}${OSC}133;A${BEL}`);
  out(`\x1b[36mtaurus\x1b[0m \x1b[31m❯\x1b[0m ${OSC}133;B${BEL}`);
  send(block(2, "cargo test -p taurus-tools blocks", { exit: 101, duration_ms: 6_240 }));
}

// Set before the app boots so the first paint is already in the right palette;
// App re-applies it from the settings above on mount.
document.documentElement.dataset.theme = theme;

const { default: App } = await import("../../src/App");
const { useStore, reduce } = await import("../../src/state/store");
await import("../../src/styles.css");

createRoot(document.getElementById("root")!).render(<App />);

// The marker is what tells `capture.mjs` the scene is finished and the picture
// can be taken. Without it a slow first paint would produce an empty window.
requestAnimationFrame(() => {
  setTimeout(() => {
    // The transcript pins itself to the bottom as entries arrive, so framing
    // has to happen after that has settled — otherwise every image is of the
    // last thing in the conversation.
    // Folded by the store's own reducer, so the transcript on screen is
    // assembled by the code a real turn runs and not by this file.
    useStore.setState({
      // The query shot is of a data conversation rather than the build-timing
      // one — there is nothing to load or query in that turn, and the cards
      // this is a picture of only exist in one that does.
      // A turn actually in flight, which is the only state the motion exists
      // for. Seeded here rather than faked in CSS: the waveform's shape comes
      // from the category of the call that is running, so the picture is only
      // honest if a call really is.
      busy: shot === "motion",
      // The turn's own clock and the rail's marker, which only exist while
      // something is running. `started_at` is Unix seconds counted back from
      // now, so the reading is the same in every capture.
      ...(shot === "motion"
        ? {
            turn: { started_at: Math.floor(Date.now() / 1000) - 154, iteration: 6 },
            running: ["s1", "s2"],
            // The one scene where the switch beside Stop is worth showing in
            // its other state: a long turn, a second conversation working, and
            // the thing that lets somebody walk away from both.
            unattended: true,
          }
        : {}),
      entries: (
        shot === "motion"
          ? MOTION_EVENTS
          : shot === "best-of"
            ? BEST_OF_EVENTS
            : shot === "diagnostics"
              ? DIAGNOSTICS_EVENTS
              : shot.startsWith("query")
                ? DATA_EVENTS
                : shot.startsWith("canvas")
                  ? DOCUMENT_EVENTS
                  : EVENTS
      ).reduce(reduce, [
        {
          kind: "user",
          id: "u1",
          text:
            shot === "best-of"
              ? BEST_OF_PROMPT
              : shot === "diagnostics"
                ? DIAGNOSTICS_PROMPT
                : shot.startsWith("query")
                  ? DATA_PROMPT
                  : shot.startsWith("canvas")
                    ? DOCUMENT_PROMPT
                    : PROMPT,
        },
      ] as never),
      // The dialog is state, not a route, so seeding it is all it takes to
      // photograph the moment a write is actually approved.
      ...(shot === "permission" ? { permission: PERMISSION as never } : {}),
      // A conversation with nothing in it yet — what a new one opens on once a
      // workspace and a model are in place. After `entries`, so it wins.
      ...(shot === "start" ? { entries: [] } : {}),
      // Seeded, and the reason is worth the line: the canvas opens off the
      // `opening` errand, which is set as a turn's events are folded inside
      // `send`. This harness folds the same events with the same reducer but
      // never runs `send`, so nothing sets it. That is the right behaviour
      // rather than a hole — a conversation *reopened* rehydrates its entries
      // the same way, and a week-old transcript flinging a file onto the
      // screen would be the app deciding where you are looking.
      ...(shot.startsWith("canvas")
        ? {
            opening: (shot === "canvas-code"
              ? { path: CODE_DOCUMENT.path, lines: null, at: 1 }
              : { path: DOCUMENT.path, lines: { from: 15, to: 19 }, at: 1 }) as never,
          }
        : {}),
      // Seeded rather than fetched, for the same reason the entries above are:
      // the list arrives from `refresh`, which the harness never calls, and
      // the switch this shot presses does not exist until the list is there.
      ...(shot === "data" || shot === "recipes" || shot.startsWith("query")
        ? { datasets: DATASETS as never }
        : {}),
      // The title is the open session's, and this shot puts it directly above
      // a conversation about something else — the transcript and the header
      // would visibly disagree. The other data shots show the pane, where
      // there is no transcript to disagree with, so they keep the default.
      ...(shot.startsWith("query") || shot === "best-of" || shot === "diagnostics"
        ? {
            sessions: SESSIONS.map((session, index) =>
              index === 0
                ? {
                    ...session,
                    title:
                      shot === "best-of"
                        ? "A --json flag, three ways"
                        : shot === "diagnostics"
                          ? "Export takes a &Path"
                          : "Which category people finish",
                  }
                : session,
            ) as never,
          }
        : {}),
    });

    const transcript = document.querySelector(".transcript");
    const shots: Record<string, () => unknown> = {
      top: () => transcript?.scrollTo({ top: 0 }),
      chart: () => scrollTo(transcript, document.querySelectorAll(".view-card")[1]),
      questions: () => scrollTo(transcript, document.querySelector(".questions")),
      // The dialog centres itself over the scrim, so there is nothing to scroll.
      permission: () => {},
      // The panel is opened by the rail, and which drawer is open is local
      // state in `App` rather than in the store — so this presses the button
      // instead of seeding it. That is also the more honest picture: the drawer
      // in the image is one that was opened the way a user opens it.
      // Pressed rather than seeded, like the MCP drawer below: which pane is
      // showing is local state in `App`, and the picture is more honest for
      // being of a tab somebody clicked. The profile it then fetches is
      // answered from the stub above.
      // Settings, on the tab a theme is picked from. Pressed rather than
      // seeded, like the drawers below: which tab is showing is local state in
      // `Settings`, and the picture is more honest for being of one somebody
      // clicked. The theme list arrives from the stub above, which is why the
      // brand row has anything in it.
      // Settings › Tools: Taurus's own tools above a server's, two switched
      // off, and the running total that's the reason to look.
      tools: async () => {
        (await click(".rail-link b", (b) => b === "Settings"))();
        (await click(".settings-nav .tab", (b) => b === "Tools"))();
        await until(() => document.querySelector(".tools-group"));
      },
      // Settings › Hooks: yours, a plugin's in another agent's format, and
      // one the project switched off, saying which file did it.
      hooks: async () => {
        (await click(".rail-link b", (b) => b === "Settings"))();
        (await click(".settings-nav .tab", (b) => b === "Hooks"))();
        await until(() => document.querySelector(".hook-card"));
      },
      // Settings › Terminal: a chosen shell and font, and the marking switch
      // that moved here from Behavior.
      "terminal-settings": async () => {
        (await click(".rail-link b", (b) => b === "Settings"))();
        (await click(".settings-nav .tab", (b) => b === "Terminal"))();
        await until(() => document.querySelector('input[aria-label="Shell"]'));
      },
      // Settings › Profile: a name, the switch that sends it, and the saved
      // credentials below.
      profile: async () => {
        (await click(".rail-link b", (b) => b === "Settings"))();
        (await click(".settings-nav .tab", (b) => b === "Profile"))();
        await until(
          () =>
            document.querySelector<HTMLInputElement>('input[aria-label="Your name"]')?.value ===
              "Ada" && document.querySelectorAll(".credential-card").length === 2,
        );
      },
      appearance: async () => {
        (await click(".rail-link b", (b) => b === "Settings"))();
        (await click(".settings-nav .tab", (b) => b === "Appearance"))();
      },
      // The mic pressed on a machine that has never used it: the offer to
      // download a model, above the box. Pressed rather than seeded, so the
      // strip in the picture is the one the press decided on from the status
      // it fetched.
      dictation: async () => {
        (await click(".composer-mic", () => true))();
        await until(() => document.querySelector(".voice-offer"));
      },
      // Settings › Voice, with one model on disk and another arriving. The
      // download is seeded rather than started: a stub that answered at once
      // would finish it before the picture, and one that never answered would
      // leave a promise hanging in the page.
      voice: async () => {
        (await click(".rail-link b", (b) => b === "Settings"))();
        (await click(".settings-nav .tab", (b) => b === "Voice"))();
        await until(() => document.querySelector(".voice-model"));
        useVoice.setState({
          download: { model: "small.en", done: 79_841_446, total: 190_098_681, fromMic: false },
        });
      },
      // The same tab further down: replies read aloud in an ElevenLabs voice,
      // with the account's voices listed. Gated on the list, which arrives
      // after the key status says there's a key to ask with.
      speech: async () => {
        (await click(".rail-link b", (b) => b === "Settings"))();
        (await click(".settings-nav .tab", (b) => b === "Voice"))();
        const section = await until(() =>
          // A dropdown lists its options only while open, but draws every
          // label into itself to keep its width — so a voice's name being
          // there is the list having arrived.
          [...document.querySelectorAll(".speech-settings .select-sizer")].some((s) =>
            s.textContent?.startsWith("George"),
          )
            ? document.querySelector(".speech-settings")
            : null,
        );
        section.scrollIntoView({ block: "start" });
      },
      // A reply being read aloud: Stop beside the mic, the hint saying how
      // else to stop it, and the turn's own button showing which one it is.
      // Seeded, because nothing in this harness plays sound to report on.
      reading: async () => {
        useSpeech.setState({ speaking: true, reading: "u1" });
        const button = await until(() => document.querySelector(".turn-actions[data-reading]"));
        // It sits under the turn's last reply, below the fold of this one.
        button.scrollIntoView({ block: "center" });
      },
      // The providers tab, with a card unfolded — which is where nearly all of
      // this drawer's form is. Folded it is a header row, and a picture of two
      // header rows says nothing about the fields, the model list or the key
      // row underneath them. The card opens itself only when it has a problem
      // to show, so the shot presses the disclosure the way a reader would.
      providers: async () => {
        (await click(".rail-link b", (b) => b === "Settings"))();
        const folds = await until(() => {
          const found = document.querySelectorAll(".settings-provider-fold");
          return found.length > 1 ? found : null;
        });
        (folds[1] as HTMLButtonElement).click();
      },
      // Gated on the profile's rows, not on the click. The pane is a lazily
      // loaded chunk, and while it loads nothing on the page changes — so
      // waiting only for the page to go quiet photographed an empty pane.
      data: async () => {
        (await click(".pane-switch .tab", (b) => b.startsWith("Data")))();
        await until(() => document.querySelector(".profile-row:not(.head)"));
      },
      // Three clicks, so the picture is of a run somebody actually asked for
      // rather than of a report seeded into place. Each one has to wait for
      // what the last one fetched — the Recipes tab does not exist until the
      // pane is open, and the Run button does not exist until the recipe list
      // has arrived — which is why this is the one target that is async.
      recipes: async () => {
        (await click(".pane-switch .tab", (b) => b.startsWith("Data")))();
        (await click(".data-switch .seg", (b) => b === "Recipes"))();
        (await click(".recipe-head button", (b) => b.startsWith("Run")))();
        // And the report itself, which arrives a round trip after the click.
        await until(() => document.querySelector(".recipe-run"));
      },
      // Nothing to press. The cards are what the shot is of, and they are in
      // the transcript the moment the entries land — so this only has to put
      // the frame on them rather than at the bottom, where the reply is.
      // Framed on the running row and the line under it, which is where all
      // of the motion is.
      motion: () => scrollTo(transcript, document.querySelector(".working")),
      query: () =>
        scrollTo(transcript, document.querySelector(".dataset-card")),
      // The one picture of the split, and the only check of most of the
      // editor there is: jsdom reports every measurement as zero, so the mount
      // tests can prove the gutter has the right numbers in it and nothing
      // about whether a number sits on the line it counts. Nothing is pressed
      // — the canvas opens because the turn's `open_file` call opened it,
      // which is the behaviour being photographed. Waited on rather than
      // assumed, because the file arrives a round trip after the event that
      // asked for it.
      // The conflict, taken by actually causing one: type into the editor,
      // then answer the save with a `stale` carrying a different file. Nothing
      // here is seeded into place — the bar in the picture is the one the app
      // draws when a real save comes back refused, which is the only way to
      // photograph a rule rather than a stylesheet.
      "canvas-conflict": async () => {
        const area = (await until(() =>
          window.document.querySelector(".doc-input"),
        )) as HTMLTextAreaElement;
        typeInto(area, DOCUMENT.text.replace("exponentially", "with a jittered backoff"));
        await until(() => window.document.querySelector(".canvas-conflict"), 400);
        scrollTo(transcript, window.document.querySelector(".document-card"));
      },
      // The pane, on a note. Two clicks rather than seeded state: which pane is
      // showing and which note is open are both local, and the picture is more
      // honest for being of a note somebody opened. Waited on, because the note
      // arrives a round trip after the row is pressed.
      notes: async () => {
        (await click(".pane-switch .tab", (b) => b.startsWith("Notes")))();
        (await click(".notes-row b", (b) => b === "Auth redesign"))();
        await until(() => document.querySelector(".prose-input"));
      },
      // The same note in Read, which is the only picture of a Mermaid fence
      // drawn — and the only check of most of the reader there is. jsdom
      // measures nothing, so the mount tests can prove the diagram has the right
      // boxes in it and nothing about whether a box sits where its arrow points.
      "notes-diagram": async () => {
        (await click(".pane-switch .tab", (b) => b.startsWith("Notes")))();
        (await click(".notes-row b", (b) => b === "Auth redesign"))();
        // Gated on the editor before the mode is switched. The note arrives a
        // round trip after the row is pressed, and pressing Read while it is
        // still in flight reads the wrong note, or none.
        await until(() => document.querySelector(".prose-input"));
        (await click(".notes-modes .seg", (b) => b === "Read"))();
        await until(() => document.querySelector("svg.flow"));
      },
      // A sketch, open in Excalidraw. The only picture of the editor inside the
      // app, and the only check of three things nothing else can see: that its
      // fonts arrived from this origin rather than a fallback face, that the
      // app's own button and input rules stayed out of its toolbar, and that
      // its menu is the trimmed one. Waited on the canvas itself, which is
      // drawn only after the lazy chunk and the scene have both arrived.
      sketch: async () => {
        (await click(".pane-switch .tab", (b) => b.startsWith("Notes")))();
        (await click(".notes-row b", (b) => b === "Auth flow"))();
        await until(() => document.querySelector(".excalidraw__canvas"));
      },
      // A sketch drawn into a note being read — the other half of the same
      // file, rendered by Excalidraw's own exporter rather than by its editor.
      // Gated step by step, for the reason `notes-diagram` gives.
      "notes-sketch": async () => {
        (await click(".pane-switch .tab", (b) => b.startsWith("Notes")))();
        (await click(".notes-row b", (b) => b === "Token store"))();
        await until(() => document.querySelector(".prose-input"));
        (await click(".notes-modes .seg", (b) => b === "Read"))();
        await until(() => document.querySelector(".sketch-embed-body svg"));
      },
      // The block list, opened by a slash on a line of its own under the note's
      // first paragraph. The only check of where it lands: the editor wraps, so
      // the caret is found by laying the text out again, and jsdom lays nothing
      // out. High in the note, because the list opens above the caret when the
      // panel has no room below — and a scene runs on a page shorter than the
      // shot (see `docs/development.md`), so lower down it flips over room
      // the photograph then shows.
      // Find in a note, scrolled to a match below the fold: the bar pinned to the
      // panel's top, and the match brought into view, which the note finds by
      // where it is painted because its lines wrap.
      "notes-find": async () => {
        (await click(".pane-switch .tab", (b) => b.startsWith("Notes")))();
        (await click(".notes-row b", (b) => b === "Auth redesign"))();
        const area = (await until(() =>
          document.querySelector(".prose-input"),
        )) as HTMLTextAreaElement;
        area.focus({ preventScroll: true });
        area.setSelectionRange(0, 0);
        area.dispatchEvent(
          new KeyboardEvent("keydown", {
            key: "f",
            [APPLE ? "metaKey" : "ctrlKey"]: true,
            bubbles: true,
          }),
        );
        const box = (await until(() =>
          document.querySelector(".doc-find-input"),
        )) as HTMLInputElement;
        typeInto(box, "token");
        await until(() => document.querySelector(".prose-ink .ink-hit.current"));
        // Back round to the last match, which is below the fold.
        box.dispatchEvent(
          new KeyboardEvent("keydown", { key: "Enter", shiftKey: true, bubbles: true }),
        );
        await until(() => document.querySelector(".doc-find-count")?.textContent?.startsWith("1 of") === false);
      },
      "notes-complete": async () => {
        (await click(".pane-switch .tab", (b) => b.startsWith("Notes")))();
        (await click(".notes-row b", (b) => b === "Auth redesign"))();
        const box = (await until(() =>
          document.querySelector(".prose-input"),
        )) as HTMLTextAreaElement;
        const after = "three services read.\n\n";
        const text = NOTE.text.replace(after, `${after}/\n\n`);
        const caret = text.indexOf(after) + after.length + 1;
        const write = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
        write.call(box, text);
        // The caret before the focus, and a focus that does not scroll. The value
        // setter leaves the caret at the end of the note, and focusing there
        // scrolls the panel to the bottom — then placing it mid-note scrolls back
        // just far enough to put the line at the panel's top edge, under the list.
        box.setSelectionRange(caret, caret);
        box.focus({ preventScroll: true });
        box.dispatchEvent(new Event("input", { bubbles: true }));
        await until(() => document.querySelector(".prose-menu"));
      },
      // A note in Write and Read side by side. The only picture of the two
      // columns, and of a task box and a note link as the rendered note draws
      // them.
      "notes-split": async () => {
        (await click(".pane-switch .tab", (b) => b.startsWith("Notes")))();
        (await click(".notes-row b", (b) => b === "Auth redesign"))();
        await until(() => document.querySelector(".prose-input"));
        (await click(".notes-modes .seg", (b) => b === "Split"))();
        await until(() => document.querySelector(".notes-preview svg.flow"));
      },
      // Read, reached with the key from a Write view scrolled down to the
      // diagram. The only check of the two views lining up by their headings:
      // the rendered note should open at the diagram, where the editor was,
      // and not at the title. jsdom measures neither view.
      "notes-kept": async () => {
        (await click(".pane-switch .tab", (b) => b.startsWith("Notes")))();
        (await click(".notes-row b", (b) => b === "Auth redesign"))();
        await until(() => document.querySelector(".prose-input"));
        const editor = document.querySelector(".notes-write") as HTMLElement;
        editor.scrollTop = 320;
        window.dispatchEvent(
          new KeyboardEvent("keydown", {
            key: "e",
            metaKey: APPLE,
            ctrlKey: !APPLE,
            bubbles: true,
          }),
        );
        await until(() => document.querySelector(".notes-preview svg.flow"));
      },
      // A sketch with the list folded away, taken 1200 wide — see its entry in
      // `capture.mjs`. Excalidraw picks its compact layout, the one without zoom
      // controls, from its own box: under 730 wide, or under 500 tall and under
      // 1000 wide. Beside the list at this size the canvas is 680 wide, and
      // folded it is 896. So the scene waits for the compact layout first and
      // for it to go after the fold — which makes it the check that folding is
      // what did it, rather than a picture of a window that was never compact.
      "sketch-wide": async () => {
        (await click(".pane-switch .tab", (b) => b.startsWith("Notes")))();
        (await click(".notes-row b", (b) => b === "Auth flow"))();
        await until(() => document.querySelector(".excalidraw--mobile .excalidraw__canvas"));
        (await click(".notes-fold", () => true))();
        await until(
          () => document.querySelector(".excalidraw") && !document.querySelector(".excalidraw--mobile"),
        );
        // Excalidraw centered the drawing for the compact canvas and doesn't
        // again when the box grows, so the right of it is cut off. Shift+1 is
        // its own zoom-to-fit.
        // Sent to its own box, which is where it listens for keys.
        document
          .querySelector(".excalidraw")!
          .dispatchEvent(
            new KeyboardEvent("keydown", { key: "!", code: "Digit1", shiftKey: true, bubbles: true }),
          );
      },
      // The Changes panel, beside the conversation it is about — which is the
      // whole of what moved, so the shot has to hold both. Opened by pressing
      // the header chip a user presses, then unfolding the conversation-wide
      // diff: the turn list above it is the part that already existed, and the
      // one diff spanning two turns is the part that did not.
      // The turn list rather than the whole diff, because the button beside
      // Rewind is what's new; and the set-aside banner above the composer.
      fork: async () => {
        await until(() => document.querySelector(".composer-away"));
        (await click(".topbar .chip", (b) => b.includes("changed")))();
        await until(() =>
          [...document.querySelectorAll(".changes-pane button")].some((b) =>
            b.textContent?.includes("Fork here"),
          )
            ? true
            : null,
        );
      },
      // A comment left on one line of a turn's diff, and a second being
      // written: the marked line, the box under the next one, and the tray
      // above the composer that says where both are going.
      comments: async () => {
        (await click(".topbar .chip", (b) => b.includes("changed")))();
        (await click(".changes-pane button", (b) => b === "View changes"))();
        const add = async (label: string, text: string, enter: boolean) => {
          const button = (await until(() =>
            document.querySelector(`.diff-comment-add[aria-label="${label}"]`),
          )) as HTMLButtonElement;
          button.click();
          const box = (await until(() =>
            document.querySelector(".diff-comment-box textarea"),
          )) as HTMLTextAreaElement;
          typeInto(box, text);
          if (enter) {
            box.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
            await until(() => (document.querySelector(".diff-comment-box") ? null : true));
          }
        };
        await add("Comment on line 23", "Thin LTO is fine for release, but check the CI cache still hits", true);
        await add("Comment on line 413", "Keep the constant as the default", false);
        await until(() => document.querySelector(".composer-comments"));
      },
      // A plan written while planning, waiting on the person: open on its
      // own, a comment left on one step, and Approve in the foot. The
      // composer's pill below says the conversation is planning.
      planning: async () => {
        const session = useStore.getState().session!.id;
        useStore.setState((s) => ({
          planning: { [session]: true },
          entries: [
            ...s.entries,
            { kind: "user", id: "plan-q", text: "Stop a clean release build recompiling whisper.cpp every time." },
            {
              kind: "tool",
              id: "plan-1",
              name: "update_plan",
              preview: "update_plan",
              status: "ok",
              steps: [],
              view: {
                type: "plan",
                steps: [
                  { text: "Read crates/taurus-voice/build.rs and how it invokes CMake", state: "todo" },
                  { text: "Cache the whisper.cpp build in OUT_DIR keyed by its source hash", state: "todo", check: "cargo build --release -p taurus-voice" },
                  { text: "Rerun only when vendor/whisper changes", state: "todo", check: "cargo build --release -p taurus-voice --timings" },
                ],
              },
            },
            {
              kind: "assistant",
              id: "plan-a",
              text: "That's the plan. One thing to decide: step 2 keys the cache on a hash of the vendored sources, which costs about a second per build to compute.",
              thinking: "",
              open: false,
            },
          ] as never,
        }));
        const add = (await until(() =>
          document.querySelector('.plan-comment[aria-label="Comment on step 2"]'),
        )) as HTMLButtonElement;
        add.click();
        const box = (await until(() =>
          document.querySelector(".plan-comment-box textarea"),
        )) as HTMLTextAreaElement;
        typeInto(box, "Use the mtime of vendor/whisper instead, a second a build adds up");
        box.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
        await until(() => document.querySelector(".composer-comments"));
      },
      changes: async () => {
        (await click(".topbar .chip", (b) => b.includes("changed")))();
        (await click(".everything-head", (b) => b.includes("whole diff")))();
        await until(() => document.querySelector(".everything .diff"));
      },
      // The catalogue, searched. Three clicks and a keystroke, so the picture
      // is of a list somebody actually looked something up in — and the query
      // is one with no answer, because the entries that explain why are half
      // the reason this is a curated list rather than a registry search.
      catalog: async () => {
        (await click(".rail-link b", (b) => b === "MCP"))();
        (await click(".card-add", (b) => b === "Browse servers"))();
        const box = (await until(() =>
          document.querySelector(".catalog-search"),
        )) as HTMLInputElement;
        // Left empty: the frame worth having is the whole list, where the
        // installable entries and the ones that only explain themselves sit
        // next to each other. Searching would photograph one card.
        typeInto(box, "");
        await until(() => document.querySelector(".catalog-card"));
      },
      canvas: async () => {
        // The editor, not the panel: `.canvas` is on screen the moment the
        // errand lands, and waiting on that would photograph an empty frame
        // while the file was still being read. `.doc-input` is the thing that
        // only exists once there is a document in it.
        await until(() => document.querySelector(".doc-input"));
        scrollTo(transcript, document.querySelector(".document-card"));
      },
      // The editor scrolled a hundred lines down, which no other shot does: the
      // only check that the painted text and the gutter follow the box. jsdom
      // scrolls nothing, and a file shorter than the panel never moves, so the
      // two layers standing still while the box scrolled went unseen until
      // somebody opened a long file and found it blank.
      "canvas-scrolled": async () => {
        const area = (await until(() =>
          document.querySelector(".doc-input"),
        )) as HTMLTextAreaElement;
        scrollTo(transcript, document.querySelector(".document-card"));
        area.scrollTop = 99 * Number.parseFloat(getComputedStyle(area).lineHeight);
        await until(() =>
          [...document.querySelectorAll(".doc-line-no")].find((n) => n.textContent === "100"),
        );
      },
      // Scrolled into the middle of a docstring. The paint starts well below where
      // it opened, so the colours are right only if the scan began at the top.
      "canvas-code": async () => {
        const area = (await until(() =>
          document.querySelector(".doc-input"),
        )) as HTMLTextAreaElement;
        area.scrollTop = 79 * Number.parseFloat(getComputedStyle(area).lineHeight);
        await until(() =>
          [...document.querySelectorAll(".doc-line-no")].find((n) => n.textContent === "80"),
        );
      },
      // Find in a file, with matches on screen. Highlights lie under the textarea's
      // text and have to line up with it, which only a real layout can show.
      "canvas-find": async () => {
        const area = (await until(() =>
          document.querySelector(".doc-input"),
        )) as HTMLTextAreaElement;
        area.focus();
        area.setSelectionRange(0, 0);
        area.dispatchEvent(
          new KeyboardEvent("keydown", {
            key: "f",
            [APPLE ? "metaKey" : "ctrlKey"]: true,
            bubbles: true,
          }),
        );
        const box = (await until(() =>
          document.querySelector(".doc-find-input"),
        )) as HTMLInputElement;
        typeInto(box, "attempt");
        await until(() => document.querySelector(".ink-hit.current"));
      },
      // Replace, with a pattern and a group: the bar's second row and its
      // toggles, which only a real layout can show fitting over the file.
      "canvas-replace": async () => {
        const area = (await until(() =>
          document.querySelector(".doc-input"),
        )) as HTMLTextAreaElement;
        area.focus();
        area.setSelectionRange(0, 0);
        area.dispatchEvent(
          new KeyboardEvent("keydown", {
            key: APPLE ? "ƒ" : "h",
            code: APPLE ? "KeyF" : "KeyH",
            [APPLE ? "metaKey" : "ctrlKey"]: true,
            altKey: APPLE,
            bubbles: true,
          }),
        );
        (await click(".doc-find-toggle", (t) => t === ".*"))();
        const box = (await until(() =>
          document.querySelector(".doc-find-input"),
        )) as HTMLInputElement;
        typeInto(box, "(\\w+) attempt");
        const swap = (await until(() =>
          document.querySelector(".doc-replace-input"),
        )) as HTMLInputElement;
        typeInto(swap, "$1 try");
        await until(() => document.querySelector(".ink-hit.current"));
      },
      // The recent folders, on ⌃R. Where the list sits and how a long path
      // shortens beside a name are layout.
      switcher: async () => {
        window.dispatchEvent(
          new KeyboardEvent("keydown", { key: "r", ctrlKey: true, bubbles: true }),
        );
        await until(() => document.querySelector("#workspace-list .palette-row.on"));
      },
      // The finder, part way through a search. Real keys rather than state,
      // because the shortcut and the ranking are what the picture is of.
      finder: async () => {
        window.dispatchEvent(
          new KeyboardEvent("keydown", {
            key: "p",
            [APPLE ? "metaKey" : "ctrlKey"]: true,
            bubbles: true,
          }),
        );
        const box = (await until(() =>
          document.querySelector(".palette-input"),
        )) as HTMLInputElement;
        await until(() => document.querySelector(".palette-row"));
        typeInto(box, "canv");
        await until(() => document.querySelector(".palette-row mark"));
      },
      // Four files, two with one name, the way the model opens them. The row's
      // overflow and its labels are the browser's layout, which jsdom doesn't do.
      "canvas-tabs": async () => {
        await until(() => document.querySelector(".doc-input"));
        const more = ["crates/taurus-host/src/lib.rs", "crates/taurus-tools/src/lib.rs", "src/App.tsx"];
        for (const [i, path] of more.entries()) {
          useStore.setState({ opening: { path, lines: null, at: i + 2 } as never });
          await until(() => document.querySelectorAll(".canvas-tab").length === i + 2 || null);
        }
        scrollTo(transcript, document.querySelector(".document-card"));
      },
      // The rail put away and the editor widened, which is the most room a
      // file gets at the size this is drawn at. Real keys and the header's own
      // button, because the toggle and the width it lands on are the picture.
      "canvas-wide": async () => {
        await until(() => document.querySelector(".doc-input"));
        window.dispatchEvent(
          new KeyboardEvent("keydown", {
            key: "b",
            [APPLE ? "metaKey" : "ctrlKey"]: true,
            bubbles: true,
          }),
        );
        await until(() => (document.querySelector(".rail") ? null : true));
        (await click('.canvas-head [aria-label="Widen the editor"]', () => true))();
        await until(() => document.querySelector('.canvas-head [aria-pressed="true"]'));
        await until(() => document.querySelector(".canvas-deck:not(.easing)"));
        scrollTo(transcript, document.querySelector(".document-card"));
      },
      // The other half, taken the way somebody takes it: press the card's own
      // button and photograph where it lands. Async because the grid does not
      // exist until the pane has mounted and the query has come back — which
      // is also what makes this a check of the round trip and not just of the
      // stylesheet.
      "query-run": async () => {
        (await click(".query-card button", (b) => b === "Run in Query"))();
        await until(() => document.querySelector(".grid-box"));
      },
      // A join, halfway through being written. This is the only picture of
      // the completion list there is, and the only check of where it lands:
      // jsdom has no layout, so the mount tests can prove the list has the
      // right rows in it and nothing about whether it is under the caret.
      "query-complete": async () => {
        (await click(".pane-switch .tab", (b) => b.startsWith("Data")))();
        (await click(".data-switch .seg", (b) => b === "Query"))();
        const box = (await until(() =>
          document.querySelector(".sql-input"),
        )) as HTMLTextAreaElement;
        (await click(".query-tables", (b) => b.includes("tables")))();
        typeInto(box, JOIN);
        await until(() => document.querySelector(".sql-menu"));
      },
      // A section folded away, which is the only state of the fold worth a
      // picture: open, a section looks like the plain list it replaced.
      //
      // The tooltip that landed alongside it is deliberately not here. It opens
      // on hover or focus, which no scene does, and a picture of a hover is a
      // picture of one moment of it. It is checked against a real browser
      // instead; `Tooltip.tsx` says what that check covers.
      // Three kept runs, none applied, and the comparison under them. Framed
      // from the end, so the table and the Apply buttons above it share it.
      "best-of": async () => {
        await until(() => document.querySelector(".run-row-kept"));
        const table = await until(() => document.querySelector(".transcript table"));
        // The model's last sentence, under the table, is the recommendation.
        const last = [...document.querySelectorAll(".transcript p")].pop() ?? table;
        last.scrollIntoView({ block: "end" });
        if (transcript) transcript.scrollTop += 40;
      },
      // The first edit's result opened, because the error inside it is the
      // feature: the row alone reads "✓" either way.
      diagnostics: async () => {
        (await click(".run-row-head", (b) => b.includes("Edit")))();
        await until(() => document.querySelector(".run-row .tool-output"));
        transcript?.scrollTo({ top: 0 });
      },
      activity: async () => {
        const now = Date.now();
        const call = (id: string, agent: string, task: string, status: "running" | "ok") => ({
          kind: "tool" as const,
          id,
          name: "spawn_subagent",
          preview: `Delegate to ${agent}: ${task}`,
          status,
          steps: [],
          output: status === "ok" ? "Status: done." : undefined,
        });
        const tools = (list: [string, boolean | undefined, number, number?][]) =>
          list.map(([preview, ok, started, ended], i) => ({
            call: `t${i}-${preview}`,
            name: preview.split(" ")[0],
            preview,
            ok,
            startedAt: now - started,
            endedAt: ended === undefined ? undefined : now - ended,
          }));
        useStore.setState((s) => ({
          busy: true,
          entries: [
            ...s.entries,
            { kind: "user", id: "act-q", text: "Why does the release build take twice as long as debug?" },
            call("act-1", "explorer", "find where the release profile is configured", "ok"),
            call("act-2", "explorer", "list every build script and what it generates", "running"),
            call("act-3", "coder", "time the release build with codegen-units=16 and report", "running"),
          ],
          agents: {
            "act-1": {
              id: "act-1", agent: "explorer", model: "qwen3.6:27b", session: "c-1",
              startedAt: now - 64_000, finishedAt: now - 41_000, maxRounds: 20, round: 4,
              tools: tools([["grep profile.release", true, 60_000, 59_000], ["read_file Cargo.toml", true, 55_000, 54_500], ["read_file .cargo/config.toml", true, 50_000, 49_600]]),
              text: "The release profile sets `lto = \"fat\"` and `codegen-units = 1` in Cargo.toml.",
              thinking: "", detached: false, usage: { input: 18_400, output: 620 },
              report: { disposition: "done", summary: "Release uses fat LTO and one codegen unit.", files: [] },
            },
            "act-2": {
              id: "act-2", agent: "explorer", model: "qwen3.6:27b", session: "c-2",
              startedAt: now - 62_000, maxRounds: 20, round: 6,
              tools: tools([["glob **/build.rs", true, 58_000, 57_800], ["read_file crates/taurus-voice/build.rs", true, 40_000, 39_000], ["grep cc::Build", true, 30_000, 29_500], ["read_file vendor/whisper/CMakeLists.txt", undefined, 4_000]]),
              text: "Two build scripts do real work. `taurus-voice` compiles whisper.cpp with CMake on every clean build, which is most of the release time.",
              thinking: "", detached: false, context: { used: 21_000, window: 200_000 },
            },
            "act-3": {
              id: "act-3", agent: "coder", model: "qwen3.6:27b", session: "c-3",
              queuedAt: now - 60_000, startedAt: now - 41_000, maxRounds: 30, round: 2,
              tools: tools([["run_command cargo build --release --timings", undefined, 30_000]]),
              text: "", thinking: "", detached: false,
            },
          },
        }));
        (await click(".topbar .chip", (b) => b.includes("agents working")))();
        const { useAgentsView } = await import("../../src/state/agentsView");
        useAgentsView.getState().show("act-2");
        await until(() => document.querySelector(".agents-node.open .agents-calls"));
      },
      rail: async () => {
        (await click(".rail-group", (b) => b.includes("Earlier")))();
      },
      // The palette, mid-search. Opened with the key rather than by pressing
      // anything, which makes this the one check that the shortcut is bound at
      // all — jsdom can prove `isChord` agrees with the label, and nothing but
      // a real browser can prove the listener is on the window.
      //
      // Typed rather than seeded, because what this is a picture of is the
      // three groups arriving at different speeds: two of them are already
      // there when the third lands underneath.
      palette: async () => {
        // The modifier the app is actually listening for on this machine,
        // taken from the same constant the row's label is drawn from. Sending
        // the other one would be refused — which is correct, and would make
        // this shot fail for the one reason that is not a regression.
        window.dispatchEvent(
          new KeyboardEvent("keydown", {
            key: "k",
            metaKey: APPLE,
            ctrlKey: !APPLE,
            bubbles: true,
          }),
        );
        const box = (await until(() =>
          document.querySelector(".palette-input"),
        )) as HTMLInputElement;
        typeInto(box, "context");
        await until(() => document.querySelector(".palette-excerpt"));
      },
      // The context account, opened the way the rail opens it. The meter above
      // the composer opens the same panel and is the more likely route, but it
      // hides itself below half a window — and a shot that had to fill the
      // window first would be a picture of a full context rather than of this.
      context: async () => {
        (await click(".rail-link", (b) => b.startsWith("Context")))();
        await until(() => document.querySelector(".usage-table"));
      },
      // Where the time went, with the top turn's waterfall open. Expanded by
      // pressing the row rather than seeded open, because one turn at a time
      // is state inside the panel — and a shot of the collapsed list would be
      // a picture of three rows rather than of the feature underneath them.
      traces: async () => {
        (await click(".rail-link", (b) => b.startsWith("Traces")))();
        (await click(".trace-turn", () => true))();
        await until(() => document.querySelector(".trace-step"));
      },
      // The dock, on the tab of a test run that failed. Opened and switched
      // to the way anybody does it, because which tab is showing is state in
      // `App` and a seeded one would not prove the strip is reachable.
      //
      // The command that failed rather than the dev server beside it: the
      // whole reason this pane exists is that the model could read this and
      // the user could not.
      // Opened from the keyboard: with nothing running in the background, the
      // rail row that would open it sits in a shut group.
      terminal: async () => {
        window.dispatchEvent(new KeyboardEvent("keydown", { key: "`", ctrlKey: true, bubbles: true }));
        // The failed command in the bar, and its mark drawn. Only marks on
        // lines in view are drawn, and `git status` has scrolled above a dock
        // this short, so one is what there is to wait for.
        await until(() =>
          document.querySelector('.dock-block[data-state="failed"]') &&
          document.querySelector('.dock-mark[data-state="failed"]')
            ? true
            : null,
        );
      },
      background: async () => {
        (await click(".rail-link", (b) => b.startsWith("Terminal")))();
        (await click(".dock-tab", (b) => b.includes("cargo test")))();
        await until(() =>
          document.querySelector(".job-out")?.textContent?.includes("FAILED")
            ? true
            : null,
        );
      },
      // Gated on the server list for the same reason as `data`: the drawer is
      // a lazily loaded chunk.
      mcp: async () => {
        (await click(".rail-link", (b) => b.startsWith("MCP")))();
        await until(() => document.querySelector(".drawer .card"));
      },
      // A token typed over GitHub's held-back header, with the keychain box
      // ticked beside it: what the file will get instead of the token.
      "mcp-keychain": async () => {
        (await click(".rail-link", (b) => b.startsWith("MCP")))();
        const card = await until(() =>
          [...document.querySelectorAll(".drawer .card")].find((c) =>
            c.querySelector(".card-title")?.textContent?.startsWith("github"),
          ),
        );
        // Edit is behind the card's ⋯ since the card keeps only its main
        // action in view.
        (card as HTMLElement)
          .querySelector<HTMLButtonElement>('[aria-label="Actions for github"]')!
          .click();
        const edit = await until(() =>
          [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
            (b) => b.textContent === "Edit",
          ),
        );
        (edit as HTMLButtonElement).click();
        const value = await until(() =>
          document.querySelector<HTMLInputElement>('[aria-label="Headers value 1"]'),
        );
        typeInto(value as HTMLInputElement, "Bearer github_pat_11ABCDEFG");
        await until(() => document.querySelector(".keep-toggle input:checked"));
      },
      // The drawer with what a plugin brings, what isn't run here, and one
      // that doesn't load. Gated on the list, like `mcp`.
      plugins: async () => {
        (await click(".rail-link", (b) => b.startsWith("Plugins")))();
        await until(() => document.querySelector(".drawer .plugin-card"));
      },
      // The library drawers, each gated on its list like `mcp`: what a card
      // offers depends on where the thing lives, and the fixtures hold one of
      // each kind.
      skills: async () => {
        (await click(".rail-link", (b) => b.startsWith("Skills")))();
        await until(() => document.querySelector(".drawer .card"));
      },
      "skill-editor": async () => {
        (await click(".rail-link", (b) => b.startsWith("Skills")))();
        (await click(".card-add", (b) => b.startsWith("New skill")))();
        await until(() => document.querySelector(".skill-editor"));
      },
      agents: async () => {
        (await click(".rail-link", (b) => b.startsWith("Agents")))();
        await until(() => document.querySelector(".drawer .card.agent"));
      },
      memory: async () => {
        (await click(".rail-link", (b) => b.startsWith("Memory")))();
        await until(() => document.querySelector(".drawer .card"));
      },
    };
    // Own keys only: `?shot=constructor` would otherwise find Object's.
    const target = Object.hasOwn(shots, shot) ? shots[shot] : undefined;
    // A frame for React to paint the seeded entries before anything is
    // measured; the scroll targets do not exist until it has. The flag waits
    // on the target rather than racing it — a shot that clicks through two
    // fetches would otherwise be photographed on the first one.
    requestAnimationFrame(() => {
      void Promise.resolve(target?.())
        .then(() => settled())
        .then(() => {
          document.body.dataset.ready = "true";
        });
    });
  }, 400);
});

/**
 * Puts `element` at the top of the scrolling transcript, with a little air.
 *
 * Asked for rather than measured. `.turn` carries `content-visibility: auto`,
 * so a turn that is currently scrolled off has no layout boxes for anything
 * inside it — `getBoundingClientRect` on a card in one reads zero, and the
 * framing computed from that put every image back at the top of the
 * conversation. `scrollIntoView` is the API that copes: the browser renders the
 * skipped subtree to answer it. The measurement afterwards is what places the
 * card exactly, and it is accurate now that the subtree is no longer skipped.
 */
function scrollTo(container: Element | null, element: Element | null | undefined) {
  if (!container || !element) return;
  element.scrollIntoView({ block: "start" });
  const gap = element.getBoundingClientRect().top - container.getBoundingClientRect().top;
  container.scrollTop += gap - 24;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__: Record<string, unknown>;
  }
}
