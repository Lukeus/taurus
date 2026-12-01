// @vitest-environment jsdom
//
// Everything worth checking about this pane happens after the first paint: the
// list arrives in an effect, opening a note is a second read, and a save is a
// debounce away from the last keystroke. A string render would see none of it.
import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Notebook } from "../state/notebook";
import { recall, remember, viewKey } from "../lib/sketchView";
import { APPLE } from "../lib/keys";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invoke(...args),
  Channel: class {},
}));
// The opener plugin reaches into Tauri internals that do not exist outside the
// webview. Only a link in the rendered Markdown would use it, and nothing here
// clicks one.
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));

/*
 * Excalidraw cannot mount here — jsdom has no canvas — so the editor is a stand-in
 * that shows what it was given and has one button that "draws". What is under
 * test is everything around it: that a sketch is made, opened, saved and
 * reloaded by the same machinery as a note. The real canvas is photographed in
 * the `sketch` screenshot, which is its only check.
 */
const strokes = vi.hoisted(() => ({ count: 0, held: null as string | null }));
vi.mock("./SketchEditor", () => ({
  default: ({
    text,
    generation,
    onChange,
    drain,
    viewKey,
  }: {
    text: string;
    generation: number;
    onChange: (text: string) => void;
    drain?: { current: (() => void) | null };
    viewKey?: string;
  }) => {
    // A stroke the real editor would still be holding on its own debounce,
    // handed over only when the notebook asks for it.
    if (drain) {
      drain.current = () => {
        if (strokes.held === null) return;
        onChange(strokes.held);
        strokes.held = null;
      };
    }
    return (
      <div className="stub-sketch" data-generation={generation} data-view-key={viewKey}>
        <pre>{text}</pre>
        <button
          onClick={() =>
            onChange(`{"type":"excalidraw","elements":[{"id":"s${++strokes.count}"}]}`)
          }
        >
          draw
        </button>
        <button
          onClick={() => {
            strokes.held = `{"type":"excalidraw","elements":[{"id":"held${++strokes.count}"}]}`;
          }}
        >
          hold
        </button>
      </div>
    );
  },
}));
// And the picture an embed draws, for the same reason.
vi.mock("../lib/sketchSvg", () => ({
  draw: async () => {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("data-drawn", "yes");
    return svg;
  },
}));

const { NotesPane } = await import("./NotesPane");
const { useNotebook } = await import("../state/notebook");

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT =
  true;

const ref = (
  name: string,
  scope: "workspace" | "global" = "workspace",
  kind: "note" | "sketch" = "note",
) => ({
  scope,
  kind,
  name,
  at: Math.floor(Date.now() / 1000) - 60,
  bytes: 32,
});

const page = (
  name: string,
  text: string,
  scope: "workspace" | "global" = "workspace",
  kind: "note" | "sketch" = "note",
) => ({
  scope,
  kind,
  name,
  text,
  fingerprint: "32-1000",
});

/**
 * The pane with the state it is a view over.
 *
 * `useNotebook` lives in `App` so that a half-typed paragraph survives a switch
 * to the transcript, so the two are only ever used together and testing them
 * apart would prove nothing about either.
 */
function Harness({
  hasWorkspace = true,
  onAsk = () => {},
  busy = false,
  workspace = "/code/taurus",
  errors,
  onNotebook,
}: {
  hasWorkspace?: boolean;
  onAsk?: (draft: string) => void;
  /** Whether a turn is running — moved from true to false to finish one. */
  busy?: boolean;
  /** The folder that is open — changed to switch workspace. */
  workspace?: string | null;
  /** Where the errors `App` would show end up. */
  errors?: string[];
  /** Hands out the notebook, for what `App` calls on it directly. */
  onNotebook?: (notebook: Notebook) => void;
}) {
  const [wrote] = useState<{ at: number; paths: string[] } | null>(null);
  const notebook = useNotebook({
    wrote,
    busy,
    workspace,
    onError: (message) => errors?.push(message),
  });
  onNotebook?.(notebook);
  return <NotesPane notebook={notebook} onAsk={onAsk} hasWorkspace={hasWorkspace} />;
}

let cleanup: (() => void)[] = [];

async function mount(props: Parameters<typeof Harness>[0] = {}) {
  const host = document.createElement("div");
  document.body.appendChild(host);
  const root = createRoot(host);
  cleanup.push(() => {
    act(() => root.unmount());
    host.remove();
  });
  await act(async () => {
    root.render(<Harness {...props} />);
  });
  return {
    host,
    /** Renders again with new props, the way `App` does when the store moves. */
    rerender: async (next: Parameters<typeof Harness>[0]) => {
      await act(async () => {
        root.render(<Harness {...props} {...next} />);
      });
    },
    click: async (element: Element | null | undefined) => {
      await act(async () => {
        (element as HTMLElement).click();
      });
    },
    /** Types into a controlled field the way React's own tracker will notice. */
    type: async (element: Element | null | undefined, value: string) => {
      const field = element as HTMLTextAreaElement | HTMLInputElement;
      const setter = Object.getOwnPropertyDescriptor(
        field instanceof HTMLTextAreaElement
          ? HTMLTextAreaElement.prototype
          : HTMLInputElement.prototype,
        "value",
      )!.set!;
      await act(async () => {
        setter.call(field, value);
        field.dispatchEvent(new Event("input", { bubbles: true }));
      });
    },
    press: async (element: Element | null | undefined, key: string) => {
      await act(async () => {
        (element as HTMLElement).dispatchEvent(
          new KeyboardEvent("keydown", { key, bubbles: true }),
        );
      });
    },
  };
}

const saying = (host: HTMLElement, label: string) =>
  [...host.querySelectorAll("button")].find((b) => b.textContent === label);

beforeEach(() => {
  invoke.mockReset();
});

afterEach(() => {
  // Unmounted, and not only emptied out of the page. A root left mounted
  // keeps the notebook's effects and whatever React has scheduled for them,
  // and on a loaded CI runner that work ran after the test environment was
  // torn down: `window is not defined` from React's scheduler, reported
  // against this file with every one of its tests passing.
  cleanup.forEach((fn) => fn());
  cleanup = [];
  document.body.innerHTML = "";
  vi.useRealTimers();
});

/** Answers one command, whatever order the pane asks in. */
function answering(handlers: Record<string, (args: never) => unknown>) {
  invoke.mockImplementation((name: string, args: never) => {
    const handler = handlers[name];
    if (!handler) return Promise.reject(`nothing mocked for ${name}`);
    const answer = handler(args);
    return answer instanceof Error ? Promise.reject(answer.message) : Promise.resolve(answer);
  });
}

describe("the notes list", () => {
  it("keeps the two notebooks apart and says which is which", async () => {
    answering({
      list_pages: () => [ref("Auth redesign"), ref("Reading list", "global")],
    });
    const { host } = await mount();

    expect(host.textContent).toContain("Project");
    expect(host.textContent).toContain("Global");
    const groups = [...host.querySelectorAll(".notes-group")];
    expect(groups[0].textContent).toContain("Auth redesign");
    expect(groups[0].textContent).not.toContain("Reading list");
    expect(groups[1].textContent).toContain("Reading list");
  });

  it("explains the two scopes before a note is chosen", async () => {
    // The one moment somebody is looking for the difference between them.
    answering({ list_pages: () => [] });
    const { host } = await mount();

    expect(host.textContent).toContain(".taurus/notes/");
    expect(host.textContent).toContain("committed with the repository");
    expect(host.textContent).toContain("~/.taurus/notes/");
  });

  it("says what to do about project notes with no folder open", async () => {
    // Said rather than left blank: an empty group with no sentence reads as
    // something broken rather than as something waiting.
    answering({ list_pages: () => [] });
    const { host } = await mount({ hasWorkspace: false });

    expect(host.textContent).toContain("Open a folder to keep notes with it");
    // And there is no way to start one that would only come back refused.
    expect(host.querySelectorAll(".notes-new")).toHaveLength(1);
  });

  it("refuses a name where the box that asked for it is", async () => {
    answering({
      list_pages: () => [],
      create_page: () => new Error("There is already a note called 'Notes'."),
    });
    const { host, click, type, press } = await mount();

    await click(host.querySelector(".notes-new"));
    const field = host.querySelector(".notes-make-name");
    await type(field, "Notes");
    await press(field, "Enter");

    expect(host.querySelector(".notes-make")?.textContent).toContain(
      "already a note called 'Notes'",
    );
    // The name is still in the box, so it can be edited rather than retyped.
    expect((field as HTMLInputElement).value).toBe("Notes");
  });
});

describe("searching the notes", () => {
  /*
   * What `search_pages` would find in these files: the name, the prose, and a
   * diagram, which is a mermaid block in "Login flow" and the words on the
   * sketch "Boxes". Answered by looking, rather than canned per query, so the
   * box can be typed into letter by letter the way somebody would.
   */
  const files: { name: string; kind: "note" | "sketch"; prose?: string; diagram?: string }[] = [
    { name: "Auth redesign", kind: "note", prose: "Move the token store first." },
    { name: "Login flow", kind: "note", prose: "Steps below.", diagram: "A[Password reset] --> B" },
    { name: "Boxes", kind: "sketch", diagram: "Gateway" },
    { name: "Groceries", kind: "note", prose: "Eggs and bread." },
  ];
  const search = ({ query }: { query: string }) =>
    files.flatMap((f) => {
      const hit = (found_in: "name" | "text" | "diagram", said: string) => {
        const at = said.toLowerCase().indexOf(query);
        if (at < 0) return [];
        const excerpt = found_in === "name" ? "" : said;
        const [from, to] = found_in === "name" ? [0, 0] : [at, at + query.length];
        return [{ scope: "workspace", kind: f.kind, name: f.name, found_in, excerpt, from, to }];
      };
      const named = hit("name", f.name);
      if (named.length) return named;
      const prose = f.prose ? hit("text", f.prose) : [];
      if (prose.length) return prose;
      return f.diagram ? hit("diagram", f.diagram) : [];
    });

  const searchable = async () => {
    vi.useFakeTimers();
    answering({
      list_pages: () => files.map((f) => ref(f.name, "workspace", f.kind)),
      search_pages: search as never,
    });
    const mounted = await mount();
    const box = mounted.host.querySelector<HTMLInputElement>(".notes-search")!;
    const listed = () =>
      [...mounted.host.querySelectorAll(".notes-group")[0].querySelectorAll(".notes-row b")].map(
        (b) => b.textContent,
      );
    /** Types, and waits out the pause before the files are read. */
    const enter = async (value: string) => {
      await mounted.type(box, value);
      await act(async () => {
        vi.advanceTimersByTime(200);
      });
    };
    return { ...mounted, box, listed, enter };
  };

  it("narrows the list by name as soon as a key is pressed", async () => {
    const { type, box, listed, host } = await searchable();
    await type(box, "a");

    // Before the files are read: names alone.
    expect(listed()).toEqual(["Auth redesign"]);
    expect(host.querySelector(".notes-row mark")?.textContent).toBe("A");
    expect(invoke).not.toHaveBeenCalledWith("search_pages", expect.anything());
  });

  it("finds a note by what its prose says, and shows the line", async () => {
    const { enter, listed, host } = await searchable();
    await enter("token store");

    expect(invoke).toHaveBeenCalledWith("search_pages", { query: "token store" });
    expect(listed()).toEqual(["Auth redesign"]);
    const line = host.querySelector(".notes-hit");
    expect(line?.textContent).toBe("Move the token store first.");
    expect(line?.querySelector("mark")?.textContent).toBe("token store");
  });

  it("finds a note by the text in its diagram, and a sketch by the words on it", async () => {
    const { enter, listed, host } = await searchable();
    await enter("password");
    expect(listed()).toEqual(["Login flow"]);
    expect(host.querySelector(".notes-hit")?.textContent).toBe(
      "in a diagram · A[Password reset] --> B",
    );

    await enter("gateway");
    expect(listed()).toEqual(["Boxes"]);
    expect(host.querySelector(".notes-hit")?.textContent).toBe("on the sketch · Gateway");
  });

  it("says when nothing matches, and Escape brings the whole list back", async () => {
    const { enter, press, box, listed, host } = await searchable();
    await enter("zebra");

    expect(listed()).toEqual([]);
    expect(host.querySelector(".notes-group")?.textContent).toContain(
      "Nothing here mentions “zebra”",
    );

    await press(box, "Escape");
    expect(box.value).toBe("");
    expect(listed()).toEqual(["Auth redesign", "Login flow", "Boxes", "Groceries"]);
    expect(host.querySelector(".notes-hit")).toBeNull();
  });

  it("doesn't say nothing matches while the files are still being read", async () => {
    const { type, box, host } = await searchable();
    await type(box, "token");

    // No name has it, but the prose might.
    expect(host.textContent).not.toContain("Nothing here mentions");
  });

  it("keeps an earlier answer only for the rows whose line still matches", async () => {
    const { enter, type, box, listed } = await searchable();
    await enter("re");
    expect(listed()).toEqual(["Auth redesign", "Login flow", "Groceries"]);

    // Typed further before the next answer: "Login flow" was found on
    // "Password reset", which still holds; "Groceries" on "bread", which doesn't.
    await type(box, "res");
    expect(listed()).toEqual(["Login flow"]);
  });

  it("isn't offered before there is anything to search", async () => {
    answering({ list_pages: () => [] });
    const { host } = await mount();

    expect(host.querySelector(".notes-search")).toBeNull();
  });
});

describe("a note that is open", () => {
  const openOne = async (text: string, scope: "workspace" | "global" = "workspace") => {
    answering({
      list_pages: () => [ref("Auth redesign", scope)],
      read_page: () => page("Auth redesign", text, scope),
      save_page: (args: never) => ({
        type: "written",
        page: { ...page("Auth redesign", (args as { text: string }).text, scope), fingerprint: "40-2000" },
      }),
    });
    const mounted = await mount();
    await mounted.click(mounted.host.querySelector(".notes-row"));
    return mounted;
  };

  it("reads it off disk rather than from the list", async () => {
    // The list carries no text, for the reason a dataset is a handle: a
    // remembered copy is wrong the moment anything else writes the file.
    const { host } = await openOne("# Auth redesign\n\nUse a refresh token.\n");

    expect(invoke).toHaveBeenCalledWith("read_page", {
      scope: "workspace",
      kind: "note",
      name: "Auth redesign",
    });
    expect(host.querySelector("textarea")?.value).toContain("Use a refresh token.");
  });

  it("says where the file is, because that is what says whether it is committed", async () => {
    const { host } = await openOne("# Auth redesign\n");
    expect(host.querySelector(".notes-where")?.textContent).toBe(
      ".taurus/notes/Auth redesign.md",
    );
  });

  it("says where a global one is, not just that it's global", async () => {
    const { host } = await openOne("# Auth redesign\n", "global");
    expect(host.querySelector(".notes-where")?.textContent).toBe(
      "~/.taurus/notes/Auth redesign.md",
    );
  });

  it("renders the Markdown in Read, and draws a mermaid block", async () => {
    const { host, click } = await openOne(
      "# Auth redesign\n\n```mermaid\nflowchart LR\n  a[Client] --> b[API]\n```\n",
    );
    await click(saying(host, "Read"));

    expect(host.querySelector("h1")?.textContent).toBe("Auth redesign");
    // The whole point of the fence: a picture, in the app's own palette.
    expect(host.querySelector("svg.flow")).not.toBeNull();
    expect(host.textContent).toContain("Client");
  });

  it("shows what is typed rather than what is on disk", async () => {
    // A preview of the saved version while the editor holds a newer one would
    // be two answers to the same question on one screen.
    const { host, click, type } = await openOne("# Auth redesign\n");
    await type(host.querySelector("textarea"), "# Auth redesign\n\ntyped since\n");
    await click(saying(host, "Read"));

    expect(host.querySelector(".notes-read")?.textContent).toContain("typed since");
  });

  it("names the note in the sentence it hands the composer", async () => {
    // Names it rather than quoting it: `read_note` reads the file as it is now,
    // and a pasted copy in the transcript is wrong as soon as either writer
    // touches it.
    const drafts: string[] = [];
    answering({
      list_pages: () => [ref("Auth redesign")],
      read_page: () => page("Auth redesign", "# Auth redesign\n"),
    });
    const { host, click } = await mount({ onAsk: (d) => drafts.push(d) });
    await click(host.querySelector(".notes-row"));
    // Which note is open, said and not only shaded.
    expect(host.querySelector(".notes-row")?.getAttribute("aria-current")).toBe("true");
    await click(saying(host, "Ask about this"));

    expect(drafts).toEqual(['About my project note "Auth redesign": ']);
  });

  it("needs two presses to delete one", async () => {
    answering({
      list_pages: () => [ref("Auth redesign")],
      read_page: () => page("Auth redesign", "# Auth redesign\n"),
      forget_page: () => [],
    });
    const { host, click } = await mount();
    await click(host.querySelector(".notes-row"));

    await click(saying(host, "Delete"));
    expect(invoke).not.toHaveBeenCalledWith("forget_page", expect.anything());
    expect(saying(host, "Delete it")).toBeDefined();

    await click(saying(host, "Delete it"));
    expect(invoke).toHaveBeenCalledWith("forget_page", {
      scope: "workspace",
      kind: "note",
      name: "Auth redesign",
    });
    // And the pane goes back to the list rather than showing a note that is gone.
    expect(host.querySelector(".notes-none")).not.toBeNull();
  });

  it("stops asking once nobody answers", async () => {
    // Left armed, a Delete was answered by whatever stray click came next,
    // however much later that was.
    const { ARMED_FOR_MS } = await import("../lib/armed");
    vi.useFakeTimers();
    answering({
      list_pages: () => [ref("Auth redesign")],
      read_page: () => page("Auth redesign", "# Auth redesign\n"),
    });
    const { host, click } = await mount();
    await click(host.querySelector(".notes-row"));

    await click(saying(host, "Delete"));
    expect(saying(host, "Delete it")).toBeDefined();
    await act(async () => {
      vi.advanceTimersByTime(ARMED_FOR_MS);
    });
    expect(saying(host, "Delete it")).toBeUndefined();
    expect(saying(host, "Delete")).toBeDefined();
  });
});

describe("saving a note", () => {
  it("writes as soon as the box is left, without waiting out the pause", async () => {
    // The editor's blur was declared and documented as saving now, and never
    // passed: leaving a note waited out the debounce like any other pause.
    vi.useFakeTimers();
    answering({
      list_pages: () => [ref("Notes")],
      read_page: () => page("Notes", "# Notes\n"),
      save_page: () => ({
        type: "written",
        page: { ...page("Notes", "# Notes\n\nmore\n"), fingerprint: "40-2000" },
      }),
    });
    const { host, click, type } = await mount();
    await click(host.querySelector(".notes-row"));
    const box = host.querySelector("textarea")!;
    await type(box, "# Notes\n\nmore\n");
    expect(invoke).not.toHaveBeenCalledWith("save_page", expect.anything());

    await act(async () => {
      box.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
    });

    expect(invoke).toHaveBeenCalledWith(
      "save_page",
      expect.objectContaining({ name: "Notes", text: "# Notes\n\nmore\n" }),
    );
  });

  it("writes once typing stops, against the fingerprint it read", async () => {
    vi.useFakeTimers();
    answering({
      list_pages: () => [ref("Notes")],
      read_page: () => page("Notes", "# Notes\n"),
      save_page: () => ({
        type: "written",
        page: { ...page("Notes", "# Notes\n\nmore\n"), fingerprint: "40-2000" },
      }),
    });
    const { host, click, type } = await mount();
    await click(host.querySelector(".notes-row"));
    await type(host.querySelector("textarea"), "# Notes\n\nmore\n");

    // Nothing yet: a sentence is one save rather than forty.
    expect(invoke).not.toHaveBeenCalledWith("save_page", expect.anything());
    expect(host.querySelector(".notes-state")?.textContent).toBe("Unsaved");

    await act(async () => {
      vi.advanceTimersByTime(900);
    });

    expect(invoke).toHaveBeenCalledWith("save_page", {
      scope: "workspace",
      kind: "note",
      name: "Notes",
      text: "# Notes\n\nmore\n",
      fingerprint: "32-1000",
    });
  });

  it("waits for a save still out, so its own last keystroke is not a conflict", async () => {
    // The debounce can fire again while a save is on its way. Sent with the
    // fingerprint from before that save, the next one was refused as a change
    // on disk, and the change shown was the user's own previous keystroke.
    vi.useFakeTimers();
    let answer: (value: unknown) => void = () => {};
    const sent: { text: string; fingerprint: string }[] = [];
    answering({
      list_pages: () => [ref("Notes")],
      read_page: () => page("Notes", "# Notes\n"),
      save_page: (args: never) => {
        const { text, fingerprint } = args as { text: string; fingerprint: string };
        sent.push({ text, fingerprint });
        if (sent.length === 1) {
          return new Promise((resolve) => {
            answer = resolve;
          });
        }
        return { type: "written", page: { ...page("Notes", text), fingerprint: "48-3000" } };
      },
    });
    const { host, click, type } = await mount();
    await click(host.querySelector(".notes-row"));
    await type(host.querySelector("textarea"), "# Notes\n\nfirst\n");
    await act(async () => {
      vi.advanceTimersByTime(900);
    });
    await type(host.querySelector("textarea"), "# Notes\n\nfirst\nsecond\n");
    await act(async () => {
      vi.advanceTimersByTime(900);
    });

    // The second waits for the first rather than racing it.
    expect(sent).toHaveLength(1);

    await act(async () => {
      answer({
        type: "written",
        page: { ...page("Notes", "# Notes\n\nfirst\n"), fingerprint: "40-2000" },
      });
    });
    await act(async () => {
      vi.advanceTimersByTime(900);
    });

    expect(sent.map((s) => s.fingerprint)).toEqual(["32-1000", "40-2000"]);
    expect(sent[1].text).toBe("# Notes\n\nfirst\nsecond\n");
    expect(host.textContent).not.toContain("changed on disk");
  });

  it("lands every save queued behind one still out, in order", async () => {
    // Two queued behind a slow one each waited on the other, and neither went:
    // a debounce, then a flush on blur or send, was enough.
    vi.useFakeTimers();
    let answer: (value: unknown) => void = () => {};
    const sent: { text: string; fingerprint: string }[] = [];
    answering({
      list_pages: () => [ref("Notes")],
      read_page: () => page("Notes", "# Notes\n"),
      save_page: (args: never) => {
        const { text, fingerprint } = args as { text: string; fingerprint: string };
        sent.push({ text, fingerprint });
        const written = { type: "written", page: { ...page("Notes", text), fingerprint: `v${sent.length}` } };
        if (sent.length === 1) {
          return new Promise((resolve) => {
            answer = () => resolve(written);
          });
        }
        return written;
      },
    });
    const { host, click, type } = await mount();
    await click(host.querySelector(".notes-row"));
    for (const line of ["a", "b", "c"]) {
      await type(host.querySelector("textarea"), `# Notes\n\n${line}\n`);
      await act(async () => {
        vi.advanceTimersByTime(900);
      });
    }
    expect(sent).toHaveLength(1);

    await act(async () => answer(undefined));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });

    expect(sent.map((s) => s.text)).toEqual(["# Notes\n\na\n", "# Notes\n\nb\n", "# Notes\n\nc\n"]);
    expect(sent.map((s) => s.fingerprint)).toEqual(["32-1000", "v1", "v2"]);
  });

  it("keeps both versions when somebody got there first", async () => {
    // The rule this exists for: the one thing that must not happen is the app
    // deciding whose work to throw away.
    vi.useFakeTimers();
    answering({
      list_pages: () => [ref("Notes")],
      read_page: () => page("Notes", "# Notes\n"),
      save_page: () => ({
        type: "stale",
        current: { ...page("Notes", "# Notes\n\ntheirs\n"), fingerprint: "44-3000" },
      }),
    });
    const { host, click, type } = await mount();
    await click(host.querySelector(".notes-row"));
    await type(host.querySelector("textarea"), "# Notes\n\nmine\n");
    await act(async () => {
      vi.advanceTimersByTime(900);
    });

    const bar = host.querySelector(".notes-conflict");
    expect(bar).not.toBeNull();
    // Not "overwrote": nothing was, which is the entire point.
    expect(bar?.textContent).toContain("changed while you were working on it");
    // And what was typed is still in the editor.
    expect(host.querySelector("textarea")?.value).toContain("mine");
  });

  it("stops saving while the conflict is open, and resumes on a choice", async () => {
    // Repeating the refusal every 800ms would bury the question under its own
    // answer.
    vi.useFakeTimers();
    let saves = 0;
    answering({
      list_pages: () => [ref("Notes")],
      read_page: () => page("Notes", "# Notes\n"),
      save_page: () => {
        saves += 1;
        return saves === 1
          ? { type: "stale", current: { ...page("Notes", "theirs\n"), fingerprint: "44-3000" } }
          : { type: "written", page: { ...page("Notes", "mine\n"), fingerprint: "48-4000" } };
      },
    });
    const { host, click, type } = await mount();
    await click(host.querySelector(".notes-row"));
    await type(host.querySelector("textarea"), "mine\n");
    await act(async () => {
      vi.advanceTimersByTime(3000);
    });
    expect(saves).toBe(1);

    await click(saying(host, "Keep mine"));
    await act(async () => {
      vi.advanceTimersByTime(900);
    });

    expect(saves).toBe(2);
    // Written against the fingerprint the file actually has now, which is what
    // makes the second attempt land rather than be refused again. Not the *last*
    // call: a save that lands re-reads the list, because it changed the size and
    // the timestamp shown in it.
    expect(invoke).toHaveBeenCalledWith("save_page", {
      scope: "workspace",
      kind: "note",
      name: "Notes",
      text: "mine\n",
      fingerprint: "44-3000",
    });
  });

  it("takes the other version when that is the choice", async () => {
    vi.useFakeTimers();
    answering({
      list_pages: () => [ref("Notes")],
      read_page: () => page("Notes", "# Notes\n"),
      save_page: () => ({
        type: "stale",
        current: { ...page("Notes", "theirs\n"), fingerprint: "44-3000" },
      }),
    });
    const { host, click, type } = await mount();
    await click(host.querySelector(".notes-row"));
    await type(host.querySelector("textarea"), "mine\n");
    await act(async () => {
      vi.advanceTimersByTime(900);
    });
    await click(saying(host, "Take theirs"));

    expect(host.querySelector("textarea")?.value).toBe("theirs\n");
    expect(host.querySelector(".notes-conflict")).toBeNull();
  });
});

const EMPTY = '{"type":"excalidraw","version":2,"elements":[],"appState":{},"files":{}}';

describe("a sketch", () => {
  it("is made instead of a note when that is chosen", async () => {
    answering({
      list_pages: () => [],
      create_page: (args: never) => {
        const { name } = args as { name: string };
        return [page(name, EMPTY, "workspace", "sketch"), [ref(name, "workspace", "sketch")]];
      },
      read_page: (args: never) =>
        page((args as { name: string }).name, EMPTY, "workspace", "sketch"),
    });
    const { host, click, type, press } = await mount();

    await click(host.querySelector(".notes-new"));
    await click(saying(host, "Sketch"));
    const field = host.querySelector(".notes-make-name");
    await type(field, "Flow");
    await press(field, "Enter");

    expect(invoke).toHaveBeenCalledWith("create_page", {
      scope: "workspace",
      kind: "sketch",
      name: "Flow",
    });
    await vi.waitFor(() => expect(host.querySelector(".stub-sketch")).not.toBeNull());
    // Nothing in a sketch is Markdown, so there's no Write. The model reads the
    // words on it, so it can be asked about like a note.
    expect(saying(host, "Write")).toBeUndefined();
    expect(saying(host, "Ask about this")).toBeDefined();
    expect(host.querySelector(".notes-head")?.textContent).toContain("Copy embed");
    expect(host.querySelector(".notes-where")?.textContent).toBe(".taurus/notes/Flow.excalidraw");
  });

  it("redraws the list from the answer to making it, rather than asking again", async () => {
    // The page comes back with the list it now belongs to, the way deleting
    // one already answers. Asking for the list straight after was a second
    // round trip for something the first one could have said.
    answering({
      list_pages: () => [],
      create_page: (args: never) => [
        page((args as { name: string }).name, EMPTY, "workspace", "sketch"),
        [ref("Flow", "workspace", "sketch")],
      ],
      read_page: (args: never) =>
        page((args as { name: string }).name, EMPTY, "workspace", "sketch"),
    });
    const { host, click, type, press } = await mount();
    const listed = () => invoke.mock.calls.filter(([name]) => name === "list_pages").length;
    const before = listed();

    await click(host.querySelector(".notes-new"));
    await click(saying(host, "Sketch"));
    const field = host.querySelector(".notes-make-name");
    await type(field, "Flow");
    await press(field, "Enter");
    await vi.waitFor(() => expect(host.querySelector(".stub-sketch")).not.toBeNull());

    expect(listed()).toBe(before);
    expect(rows(host)).toHaveLength(1);
  });

  it("is saved the way a note is, against the fingerprint it was read with", async () => {
    answering({
      list_pages: () => [ref("Flow", "workspace", "sketch")],
      read_page: () => page("Flow", EMPTY, "workspace", "sketch"),
      save_page: (args: never) => ({
        type: "written",
        page: {
          ...page("Flow", (args as { text: string }).text, "workspace", "sketch"),
          fingerprint: "60-2000",
        },
      }),
    });
    const { host, click } = await mount();
    await click(host.querySelector(".notes-row"));
    await vi.waitFor(() => expect(host.querySelector(".stub-sketch")).not.toBeNull());
    const before = host.querySelector(".stub-sketch")?.getAttribute("data-generation");

    vi.useFakeTimers();
    await click(saying(host, "draw"));
    await act(async () => {
      vi.advanceTimersByTime(900);
    });

    expect(invoke).toHaveBeenCalledWith(
      "save_page",
      expect.objectContaining({
        scope: "workspace",
        kind: "sketch",
        name: "Flow",
        fingerprint: "32-1000",
      }),
    );
    // And the canvas was not reloaded by its own save. Excalidraw holds the undo
    // history and the tool in hand; a save that reset them would make the editor
    // unusable in exactly the moment somebody was using it.
    expect(host.querySelector(".stub-sketch")?.getAttribute("data-generation")).toBe(before);
  });

  it("is read into the canvas again when the other version is taken", async () => {
    answering({
      list_pages: () => [ref("Flow", "workspace", "sketch")],
      read_page: () => page("Flow", EMPTY, "workspace", "sketch"),
      save_page: () => ({
        type: "stale",
        current: { ...page("Flow", '{"elements":["theirs"]}', "workspace", "sketch"), fingerprint: "70-3000" },
      }),
    });
    const { host, click } = await mount();
    await click(host.querySelector(".notes-row"));
    await vi.waitFor(() => expect(host.querySelector(".stub-sketch")).not.toBeNull());
    const before = Number(host.querySelector(".stub-sketch")?.getAttribute("data-generation"));

    vi.useFakeTimers();
    await click(saying(host, "draw"));
    await act(async () => {
      vi.advanceTimersByTime(900);
    });
    expect(host.querySelector(".notes-conflict")?.textContent).toContain(
      "This sketch changed while you were working on it",
    );
    await click(saying(host, "Take theirs"));

    const canvas = host.querySelector(".stub-sketch");
    expect(Number(canvas?.getAttribute("data-generation"))).toBeGreaterThan(before);
    expect(canvas?.textContent).toContain("theirs");
  });
});

/*
 * Where a sketch was being looked at, kept on this machine rather than in the
 * file. The zoom and pan themselves are Excalidraw's and cannot be produced
 * here — the stub has no canvas — so what is under test is the bookkeeping the
 * notebook owns: which key a sketch's view is under, and that the key follows
 * the file through a rename, a delete and a new sketch with an old name.
 */
describe("a sketch's view", () => {
  const FOLDER = "/code/taurus";
  const VIEW = { zoom: 2, scrollX: -40, scrollY: -10, width: 800, height: 600 };
  const keyFor = (name: string) => viewKey({ scope: "workspace", name }, FOLDER);

  beforeEach(() => localStorage.clear());

  it("is looked for under the sketch's own notebook and name", async () => {
    answering({
      list_pages: () => [ref("Flow", "workspace", "sketch")],
      read_page: () => page("Flow", EMPTY, "workspace", "sketch"),
    });
    const { host, click } = await mount({ workspace: FOLDER });
    await click(host.querySelector(".notes-row"));
    await vi.waitFor(() => expect(host.querySelector(".stub-sketch")).not.toBeNull());
    expect(host.querySelector(".stub-sketch")?.getAttribute("data-view-key")).toBe(keyFor("Flow"));
  });

  it("follows the sketch to its new name, and goes when the sketch does", async () => {
    remember(keyFor("Flow"), VIEW);
    answering({
      list_pages: () => [ref("Flow", "workspace", "sketch")],
      read_page: (args: never) =>
        page((args as { name: string }).name, EMPTY, "workspace", "sketch"),
      rename_page: (args: never) => {
        const { to } = args as { to: string };
        return [page(to, EMPTY, "workspace", "sketch"), [ref(to, "workspace", "sketch")]];
      },
      forget_page: () => [],
    });
    const { host, click, type, press } = await mount({ workspace: FOLDER });
    await click(host.querySelector(".notes-row"));
    await vi.waitFor(() => expect(host.querySelector(".stub-sketch")).not.toBeNull());

    await click(saying(host, "Rename"));
    const field = host.querySelector(".notes-rename");
    await type(field, "Flows");
    await press(field, "Enter");
    await vi.waitFor(() => expect(host.querySelector(".notes-name")?.textContent).toBe("Flows"));
    expect(recall(keyFor("Flow"))).toBeNull();
    expect(recall(keyFor("Flows"))).toEqual(VIEW);

    await click(saying(host, "Delete"));
    await click(saying(host, "Delete it"));
    await vi.waitFor(() => expect(host.querySelector(".stub-sketch")).toBeNull());
    expect(recall(keyFor("Flows"))).toBeNull();
  });

  it("is not inherited by a new sketch given a name an old one had", async () => {
    // Left behind by a sketch deleted while its editor was still writing it.
    remember(keyFor("Flow"), VIEW);
    answering({
      list_pages: () => [],
      create_page: (args: never) => {
        const { name } = args as { name: string };
        return [page(name, EMPTY, "workspace", "sketch"), [ref(name, "workspace", "sketch")]];
      },
      read_page: (args: never) =>
        page((args as { name: string }).name, EMPTY, "workspace", "sketch"),
    });
    const { host, click, type, press } = await mount({ workspace: FOLDER });
    await click(host.querySelector(".notes-new"));
    await click(saying(host, "Sketch"));
    const field = host.querySelector(".notes-make-name");
    await type(field, "Flow");
    await press(field, "Enter");
    await vi.waitFor(() => expect(host.querySelector(".stub-sketch")).not.toBeNull());
    expect(recall(keyFor("Flow"))).toBeNull();
  });
});

describe("room to work", () => {
  beforeEach(() => localStorage.clear());

  it("folds the list away while a file is open, and keeps it folded next time", async () => {
    answering({
      list_pages: () => [ref("One")],
      read_page: () => page("One", "# One\n"),
    });
    const first = await mount();
    await first.click(first.host.querySelector(".notes-row"));
    await vi.waitFor(() => expect(first.host.querySelector("textarea")).not.toBeNull());
    const fold = first.host.querySelector(".notes-fold");
    expect(fold?.getAttribute("aria-expanded")).toBe("true");
    await first.click(fold);
    expect(first.host.querySelector(".notes-list")).toBeNull();
    expect(first.host.querySelector(".notes-fold")?.getAttribute("aria-label")).toBe("Show the list");

    cleanup.forEach((fn) => fn());
    cleanup = [];
    const second = await mount();
    // Nothing is open, and the list is the only thing that can open anything.
    expect(second.host.querySelector(".notes-list")).not.toBeNull();
    await second.click(second.host.querySelector(".notes-row"));
    await vi.waitFor(() => expect(second.host.querySelector("textarea")).not.toBeNull());
    expect(second.host.querySelector(".notes-list")).toBeNull();
  });

  it("offers a note being written the sketches in its own notebook, and no others", async () => {
    answering({
      list_pages: () => [
        ref("One"),
        ref("Flow", "workspace", "sketch"),
        ref("Mine", "global", "sketch"),
      ],
      read_page: () => page("One", ""),
    });
    const { host, click, type } = await mount();
    await click(host.querySelector(".notes-row"));
    await vi.waitFor(() => expect(host.querySelector("textarea")).not.toBeNull());
    await type(host.querySelector("textarea"), "![");
    expect([...host.querySelectorAll(".prose-label")].map((row) => row.textContent)).toEqual([
      "Flow",
    ]);
  });
});

describe("write, read, or both", () => {
  const TEXT =
    "# Plan\n\n- [ ] ship it\n\nSee [the store](<Token store.md>) and [the old plan](<Gone.md>).\n";

  const openPlan = async () => {
    answering({
      list_pages: () => [ref("Plan"), ref("Token store")],
      read_page: (args: never) => {
        const { name } = args as { name: string };
        return page(name, name === "Plan" ? TEXT : "# Token store\n");
      },
      save_page: (args: never) => ({
        type: "written",
        page: { ...page("Plan", (args as { text: string }).text), fingerprint: "50-2000" },
      }),
    });
    const mounted = await mount();
    await mounted.click(mounted.host.querySelector(".notes-row"));
    await vi.waitFor(() => expect(mounted.host.querySelector("textarea")?.value).toBe(TEXT));
    return mounted;
  };

  const selected = (host: HTMLElement) =>
    host.querySelector('.notes-modes [aria-selected="true"]')?.textContent;

  /** The platform's shortcut, pressed wherever `target` is. */
  const chord = async (key: string, target: EventTarget = window) => {
    await act(async () => {
      target.dispatchEvent(
        new KeyboardEvent("keydown", {
          key,
          metaKey: APPLE,
          ctrlKey: !APPLE,
          bubbles: true,
          cancelable: true,
        }),
      );
    });
  };

  it("shows both side by side, and keeps one editor through every switch", async () => {
    // Remounted, the editor lost its caret and its undo history on every look
    // at the rendered note.
    const { host, click } = await openPlan();
    const editor = host.querySelector("textarea");

    await click(saying(host, "Split"));
    expect(host.querySelector(".notes-read h1")?.textContent).toBe("Plan");
    expect(host.querySelector("textarea")).toBe(editor);

    await click(saying(host, "Read"));
    expect(host.querySelector("textarea")).toBe(editor);
    expect(host.querySelector(".notes-write")?.classList.contains("shut")).toBe(true);

    await click(saying(host, "Write"));
    expect(host.querySelector(".notes-read")).toBeNull();
    expect(host.querySelector("textarea")).toBe(editor);
  });

  it("switches with the keys, and not while somebody types somewhere else", async () => {
    const { host } = await openPlan();
    await chord("e");
    expect(selected(host)).toBe("Read");
    await chord("e");
    expect(selected(host)).toBe("Write");
    await chord("\\");
    expect(selected(host)).toBe("Split");
    // From Split, ⌘E goes to Read; ⌘\ goes back to where Split was entered from.
    await chord("\\");
    expect(selected(host)).toBe("Write");

    // The composer under the pane, say. Its keys are its own.
    const outside = document.createElement("textarea");
    document.body.appendChild(outside);
    await chord("e", outside);
    expect(selected(host)).toBe("Write");
    outside.remove();
  });

  it("finds and replaces with the canvas's bar and keys", async () => {
    // One find for every editor: the same bar, toggles and keys as a file on
    // the canvas, reached from inside the note.
    const { host, click } = await openPlan();
    const editor = host.querySelector("textarea")!;
    await chord("f", editor);
    const find = host.querySelector<HTMLInputElement>(".doc-find-input")!;
    expect(find).not.toBeNull();
    const fill = (box: HTMLInputElement, text: string) =>
      act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(box, text);
        box.dispatchEvent(new Event("input", { bubbles: true }));
      });
    await fill(find, "plan");
    expect(host.querySelector(".doc-find-count")?.textContent).toBe("1 of 2");
    expect(host.querySelectorAll(".prose-ink .ink-hit")).toHaveLength(2);

    await click(host.querySelector('[aria-label="Show replace"]'));
    await fill(host.querySelector<HTMLInputElement>(".doc-replace-input")!, "roadmap");
    await click(
      [...host.querySelectorAll<HTMLButtonElement>(".doc-find-action")].find(
        (b) => b.textContent === "All",
      ),
    );
    expect(editor.value).toBe(TEXT.replace("# Plan", "# roadmap").replace("old plan", "old roadmap"));
    expect(host.querySelector(".doc-find-count")?.textContent).toBe("Replaced 2");
  });

  it("brings the editor back from Read to search it", async () => {
    const { host, click } = await openPlan();
    await click(saying(host, "Read"));
    await chord("f", host.querySelector(".notes-read")!);
    expect(selected(host)).toBe("Write");
    expect(host.querySelector(".doc-find-input")).not.toBeNull();
  });

  it("leaves find to the canvas when the note isn't where the focus is", async () => {
    const { host } = await openPlan();
    const outside = document.createElement("textarea");
    document.body.appendChild(outside);
    await chord("f", outside);
    expect(host.querySelector(".doc-find-input")).toBeNull();
    outside.remove();
  });

  it("ticks a task in Read, into the note's own text", async () => {
    const { host, click } = await openPlan();
    await click(saying(host, "Read"));
    const box = host.querySelector<HTMLInputElement>(".notes-read input[type=checkbox]");
    expect(box?.disabled).toBe(false);

    await click(box);
    const ticked = TEXT.replace("- [ ] ship it", "- [x] ship it");
    expect(host.querySelector("textarea")?.value).toBe(ticked);
    expect(host.querySelector<HTMLInputElement>(".notes-read input[type=checkbox]")?.checked).toBe(
      true,
    );
    // And saved the way typing is.
    await vi.waitFor(
      () =>
        expect(invoke).toHaveBeenCalledWith(
          "save_page",
          expect.objectContaining({ name: "Plan", text: ticked }),
        ),
      { timeout: 3000 },
    );
  });

  it("opens the note a link names, and not one the notebook does not have", async () => {
    const { host, click } = await openPlan();
    await click(saying(host, "Read"));
    const link = (text: string) =>
      [...host.querySelectorAll(".notes-read a")].find((a) => a.textContent === text);

    expect(link("the old plan")?.classList.contains("missing")).toBe(true);
    await click(link("the old plan"));
    expect(invoke).not.toHaveBeenCalledWith("read_page", expect.objectContaining({ name: "Gone" }));

    await click(link("the store"));
    await vi.waitFor(() =>
      expect(host.querySelector(".notes-name")?.textContent).toBe("Token store"),
    );
  });

  it("opens a note at the heading a link's #section names", async () => {
    const plan = "# Plan\n\nSee [the rotation](<Token store.md#key-rotation>).\n";
    const store = "# Token store\n\nWhere tokens live.\n\n## Key rotation\n\nEvery ninety days.\n";
    answering({
      list_pages: () => [ref("Plan"), ref("Token store")],
      read_page: (args: never) => {
        const { name } = args as { name: string };
        return page(name, name === "Plan" ? plan : store);
      },
    });
    const { host, click } = await mount();
    await click(host.querySelector(".notes-row"));
    await vi.waitFor(() => expect(host.querySelector("textarea")?.value).toBe(plan));
    await click(saying(host, "Read"));

    // jsdom lays nothing out, so the heading says where it is.
    const placed = vi
      .spyOn(HTMLHeadingElement.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: HTMLHeadingElement) {
        return { top: this.textContent === "Key rotation" ? 480 : 0 } as DOMRect;
      });
    // The column stays through the switch, and keeps what it's told.
    const col = host.querySelector<HTMLElement>(".notes-preview")!;
    let top = 0;
    Object.defineProperty(col, "scrollTop", {
      configurable: true,
      get: () => top,
      set: (to: number) => void (top = to),
    });
    try {
      const link = host.querySelector<HTMLAnchorElement>(".notes-read a")!;
      expect(link.getAttribute("data-tip")).toBe('Open the note "Token store", at #key-rotation');
      await click(link);
      await vi.waitFor(() =>
        expect(host.querySelector(".notes-name")?.textContent).toBe("Token store"),
      );
      await vi.waitFor(() => expect(top).toBe(480));
      expect(host.querySelector(".notes-preview")).toBe(col);
    } finally {
      placed.mockRestore();
    }
  });

  it("offers the notebook's other notes while a link is being written", async () => {
    const { host, type } = await openPlan();
    await type(host.querySelector("textarea"), `${TEXT}\nAlso [this](`);
    expect([...host.querySelectorAll(".prose-label")].map((row) => row.textContent)).toEqual([
      "Token store",
    ]);
  });
});

describe("a sketch embedded in a note", () => {
  it("is drawn in Read, and opens from there", async () => {
    answering({
      list_pages: () => [ref("Auth")],
      read_page: (args: never) => {
        const asked = args as { kind: string; name: string };
        return asked.kind === "sketch"
          ? page(asked.name, EMPTY, "workspace", "sketch")
          : page("Auth", "# Auth\n\n![The flow](<Flow.excalidraw>)\n");
      },
    });
    const { host, click } = await mount();
    await click(host.querySelector(".notes-row"));
    await click(saying(host, "Read"));

    await vi.waitFor(() =>
      expect(host.querySelector(".sketch-embed-body [data-drawn]")).not.toBeNull(),
    );
    // Found beside the note, in the note's own notebook.
    expect(invoke).toHaveBeenCalledWith("read_page", {
      scope: "workspace",
      kind: "sketch",
      name: "Flow",
    });
    // The alt text is the caption, and the file's name is what opens.
    expect(host.querySelector(".sketch-embed-name")?.textContent).toBe("The flow");
    await click(saying(host, "open"));
    await vi.waitFor(() => expect(host.querySelector(".stub-sketch")).not.toBeNull());
  });

  it("says a sketch that is not there is not there, and offers nothing to open", async () => {
    answering({
      list_pages: () => [ref("Auth")],
      read_page: (args: never) =>
        (args as { kind: string }).kind === "sketch"
          ? new Error("There is no sketch called 'Gone' any more.")
          : page("Auth", "# Auth\n\n![Gone](<Gone.excalidraw>)\n"),
    });
    const { host, click } = await mount();
    await click(host.querySelector(".notes-row"));
    await click(saying(host, "Read"));

    await vi.waitFor(() =>
      expect(host.textContent).toContain("There is no sketch called 'Gone' in this notebook"),
    );
    expect(saying(host, "open")).toBeUndefined();
  });
});

describe("when a turn finishes", () => {
  it("lists what the turn made and re-reads a global note it changed", async () => {
    // A global note is outside the workspace, so the turn's `files_changed`
    // never names it — the end of the turn is the only moment to look again.
    let listed = [ref("Reading list", "global")];
    let version = page("Reading list", "# Reading list\n", "global");
    answering({ list_pages: () => listed, read_page: () => version });
    const { host, click, rerender } = await mount();
    await click(host.querySelector(".notes-row"));
    expect(host.querySelector("textarea")?.value).toBe("# Reading list\n");

    await rerender({ busy: true });
    listed = [ref("Made by the turn"), ref("Reading list", "global")];
    version = { ...page("Reading list", "# Reading list\n\nSICP\n", "global"), fingerprint: "48-2000" };
    await rerender({ busy: false });

    await vi.waitFor(() => expect(host.querySelector("textarea")?.value).toContain("SICP"));
    expect(host.textContent).toContain("Made by the turn");
  });
});

/** Two notes, each read as `# <name>`, each save answered as written. */
function twoNotes(extra: Record<string, (args: never) => unknown> = {}) {
  answering({
    list_pages: () => [ref("One"), ref("Two")],
    read_page: (args: never) => {
      const { name } = args as { name: string };
      return page(name, `# ${name}\n`);
    },
    save_page: (args: never) => {
      const { name, text } = args as { name: string; text: string };
      return { type: "written", page: { ...page(name, text), fingerprint: "40-2000" } };
    },
    ...extra,
  });
}

const rows = (host: HTMLElement) => [...host.querySelectorAll(".notes-row")];
const saves = () =>
  invoke.mock.calls.filter(([name]) => name === "save_page").map(([, args]) => args);

/**
 * `One` as a file somebody else can write mid-test — set `disk.one` — and `Two`
 * as one nobody does. A save against a stamp the file no longer has is refused,
 * the way the host refuses it.
 */
function contested() {
  const disk = { one: page("One", "# One\n") };
  answering({
    list_pages: () => [ref("One"), ref("Two")],
    read_page: (args: never) =>
      (args as { name: string }).name === "One" ? disk.one : page("Two", "# Two\n"),
    save_page: (args: never) => {
      const { text, fingerprint } = args as { text: string; fingerprint: string };
      if (fingerprint !== disk.one.fingerprint) return { type: "stale", current: disk.one };
      disk.one = { ...page("One", text), fingerprint: `${text.length}-9000` };
      return { type: "written", page: disk.one };
    },
  });
  return disk;
}

describe("leaving a file", () => {
  it("writes what was typed before the next one opens, rather than dropping it", async () => {
    // The debounce is right while somebody types and wrong the moment they
    // leave. Cancelled by the switch, it took the last sentence with it.
    twoNotes();
    const { host, click, type } = await mount();
    await click(rows(host)[0]);
    await type(host.querySelector("textarea"), "# One\n\nthe last sentence\n");
    await click(rows(host)[1]);

    expect(invoke).toHaveBeenCalledWith("save_page", {
      scope: "workspace",
      kind: "note",
      name: "One",
      text: "# One\n\nthe last sentence\n",
      fingerprint: "32-1000",
    });
    await vi.waitFor(() => expect(host.querySelector("textarea")?.value).toBe("# Two\n"));
  });

  it("does not let a save answered late make the note that was left current again", async () => {
    // Applied, the late answer put `One` back under `Two`'s text, and the next
    // autosave wrote `Two` into `One`.
    let land: () => void = () => {};
    twoNotes({
      save_page: (args: never) => {
        const { name, text } = args as { name: string; text: string };
        const written = { type: "written", page: { ...page(name, text), fingerprint: "40-2000" } };
        return name === "One" ? new Promise((resolve) => (land = () => resolve(written))) : written;
      },
    });
    const { host, click, type } = await mount();
    await click(rows(host)[0]);
    await type(host.querySelector("textarea"), "# One\n\nmine\n");

    vi.useFakeTimers();
    await act(async () => {
      vi.advanceTimersByTime(900);
    });
    // In flight, and not sent a second time by the switch that follows.
    await click(rows(host)[1]);
    expect(saves().filter((s) => (s as { name: string }).name === "One")).toHaveLength(1);
    expect(host.querySelector("textarea")?.value).toBe("# Two\n");

    await act(async () => land());
    await act(async () => {
      vi.advanceTimersByTime(2000);
    });

    expect(host.querySelector(".notes-name")?.textContent).toBe("Two");
    expect(host.querySelector("textarea")?.value).toBe("# Two\n");
    expect(saves()).not.toContainEqual(expect.objectContaining({ name: "One", text: "# Two\n" }));
  });

  it("keeps yours when its save on the way out is refused, and asks when it is opened", async () => {
    // There is no editor left to ask in, so it is kept, marked and said — not
    // put up as a conflict over the note that is open now.
    const disk = contested();
    const errors: string[] = [];
    const { host, click, type } = await mount({ errors });
    await click(rows(host)[0]);
    disk.one = { ...page("One", "theirs\n"), fingerprint: "44-3000" };
    await type(host.querySelector("textarea"), "mine\n");
    await click(rows(host)[1]);

    await vi.waitFor(() => expect(rows(host)[0].textContent).toContain("two versions"));
    expect(errors.join()).toContain('"One" changed on disk');
    expect(host.querySelector("textarea")?.value).toBe("# Two\n");
    expect(host.querySelector(".notes-conflict")).toBeNull();

    await click(rows(host)[0]);
    expect(host.querySelector(".notes-conflict")).not.toBeNull();
    expect(host.querySelector("textarea")?.value).toBe("mine\n");
  });

  it("hands over a sketch's last stroke before leaving it", async () => {
    // The canvas waits 200ms before it serialises, on top of the save's own
    // debounce; a stroke finished just before a switch was in neither.
    answering({
      list_pages: () => [ref("Flow", "workspace", "sketch"), ref("Notes")],
      read_page: (args: never) =>
        (args as { kind: string }).kind === "sketch"
          ? page("Flow", EMPTY, "workspace", "sketch")
          : page("Notes", "# Notes\n"),
      save_page: (args: never) => {
        const { name, text, kind } = args as { name: string; text: string; kind: "note" | "sketch" };
        return { type: "written", page: { ...page(name, text, "workspace", kind), fingerprint: "60-2000" } };
      },
    });
    const { host, click } = await mount();
    await click(rows(host)[0]);
    await vi.waitFor(() => expect(host.querySelector(".stub-sketch")).not.toBeNull());
    await click(saying(host, "hold"));
    await click(rows(host)[1]);

    expect(invoke).toHaveBeenCalledWith(
      "save_page",
      expect.objectContaining({ kind: "sketch", name: "Flow", text: expect.stringContaining('"held') }),
    );
  });

  it("writes a note under its old name before renaming it", async () => {
    twoNotes({
      rename_page: (args: never) => {
        const { to } = args as { to: string };
        return [page(to, "# One\n\nmine\n"), [ref(to), ref("Two")]];
      },
    });
    const { host, click, type, press } = await mount();
    await click(rows(host)[0]);
    await type(host.querySelector("textarea"), "# One\n\nmine\n");
    await click(saying(host, "Rename"));
    const field = host.querySelector(".notes-rename");
    await type(field, "Renamed");
    await press(field, "Enter");

    const order = invoke.mock.calls
      .map(([name]) => name)
      .filter((name) => name === "save_page" || name === "rename_page");
    expect(order).toEqual(["save_page", "rename_page"]);
    expect(saves()[0]).toMatchObject({ name: "One", text: "# One\n\nmine\n" });
  });

  it("refuses to rename a note while its conflict is open", async () => {
    // Renamed, it would be read afresh under the new name and the version still
    // waiting to be chosen would go with the old editor.
    vi.useFakeTimers();
    twoNotes({
      save_page: () => ({
        type: "stale",
        current: { ...page("One", "theirs\n"), fingerprint: "44-3000" },
      }),
      rename_page: () => [page("Renamed", "theirs\n"), [ref("Renamed"), ref("Two")]],
    });
    const { host, click, type, press } = await mount();
    await click(rows(host)[0]);
    await type(host.querySelector("textarea"), "mine\n");
    await act(async () => {
      vi.advanceTimersByTime(900);
    });
    expect(host.querySelector(".notes-conflict")).not.toBeNull();

    await click(saying(host, "Rename"));
    const field = host.querySelector(".notes-rename");
    await type(field, "Renamed");
    await press(field, "Enter");

    expect(invoke).not.toHaveBeenCalledWith("rename_page", expect.anything());
    expect(host.querySelector(".notes-doc")?.textContent).toContain("Choose a version first");
    expect(host.querySelector("textarea")?.value).toBe("mine\n");
  });
});

describe("switching workspace", () => {
  it("closes a project note and reads the list again", async () => {
    // Kept open, its next autosave would have landed in the new folder's file
    // of the same name.
    answering({ list_pages: () => [ref("Notes")], read_page: () => page("Notes", "# Notes\n") });
    const { host, click, rerender } = await mount();
    await click(host.querySelector(".notes-row"));
    expect(host.querySelector("textarea")).not.toBeNull();
    const listed = invoke.mock.calls.filter(([name]) => name === "list_pages").length;

    await rerender({ workspace: "/code/elsewhere" });

    expect(host.querySelector(".notes-none")).not.toBeNull();
    expect(invoke.mock.calls.filter(([name]) => name === "list_pages")).toHaveLength(listed + 1);
  });

  it("leaves a global note open, since it belongs to neither folder", async () => {
    answering({
      list_pages: () => [ref("Reading list", "global")],
      read_page: () => page("Reading list", "# Reading list\n", "global"),
    });
    const { host, click, rerender } = await mount();
    await click(host.querySelector(".notes-row"));
    await rerender({ workspace: "/code/elsewhere" });

    expect(host.querySelector("textarea")?.value).toBe("# Reading list\n");
  });
});

describe("where a refusal is shown", () => {
  it("keeps a refused create in the box that asked, not under the open note", async () => {
    twoNotes({ create_page: () => new Error("There is already a note called 'One'.") });
    const { host, click, type, press } = await mount();
    await click(rows(host)[0]);
    await click(host.querySelector(".notes-new"));
    const field = host.querySelector(".notes-make-name");
    await type(field, "One");
    await press(field, "Enter");

    expect(host.querySelector(".notes-make")?.textContent).toContain("already a note called 'One'");
    expect(host.querySelector(".notes-doc")?.textContent).not.toContain("already a note called");
  });

  it("does not carry a refused rename onto the next note", async () => {
    twoNotes({ rename_page: () => new Error("There is already a note called 'Two'.") });
    const { host, click, type, press } = await mount();
    await click(rows(host)[0]);
    await click(saying(host, "Rename"));
    const field = host.querySelector(".notes-rename");
    await type(field, "Two");
    await press(field, "Enter");
    await vi.waitFor(() =>
      expect(host.querySelector(".notes-doc")?.textContent).toContain("already a note called 'Two'"),
    );

    await click(rows(host)[1]);
    await vi.waitFor(() => expect(host.querySelector("textarea")?.value).toBe("# Two\n"));
    expect(host.textContent).not.toContain("already a note called");
  });
});

describe("a version kept for a note that was left", () => {
  it("keeps yours when a note is left mid-conflict, and asks again when it is opened", async () => {
    // Leaving is not a choice between the two versions, so it must not make one.
    vi.useFakeTimers();
    const disk = contested();
    const { host, click, type } = await mount();
    await click(rows(host)[0]);
    disk.one = { ...page("One", "theirs\n"), fingerprint: "44-3000" };
    await type(host.querySelector("textarea"), "mine\n");
    await act(async () => {
      vi.advanceTimersByTime(900);
    });
    expect(host.querySelector(".notes-conflict")).not.toBeNull();

    await click(rows(host)[1]);
    expect(host.querySelector("textarea")?.value).toBe("# Two\n");
    expect(rows(host)[0].textContent).toContain("two versions");

    await click(rows(host)[0]);
    expect(host.querySelector(".notes-conflict")).not.toBeNull();
    expect(host.querySelector("textarea")?.value).toBe("mine\n");
    // Back in the editor, so no longer marked in the list.
    expect(rows(host)[0].textContent).not.toContain("two versions");

    await click(saying(host, "Keep mine"));
    await act(async () => {
      vi.advanceTimersByTime(900);
    });
    expect(disk.one.text).toBe("mine\n");
  });

  it("keeps yours when its save on the way out fails, and saves it when it is opened", async () => {
    let failing = true;
    twoNotes({
      save_page: (args: never) => {
        if (failing) return new Error("The disk is full.");
        const { name, text } = args as { name: string; text: string };
        return { type: "written", page: { ...page(name, text), fingerprint: "40-2000" } };
      },
    });
    const errors: string[] = [];
    const { host, click, type } = await mount({ errors });
    await click(rows(host)[0]);
    await type(host.querySelector("textarea"), "# One\n\nmine\n");
    await click(rows(host)[1]);
    await vi.waitFor(() => expect(rows(host)[0].textContent).toContain("not saved"));
    expect(errors.join()).toContain("The disk is full.");

    failing = false;
    vi.useFakeTimers();
    await click(rows(host)[0]);
    // Nothing else has written it, so there is nothing to ask: yours saves.
    expect(host.querySelector(".notes-conflict")).toBeNull();
    expect(host.querySelector("textarea")?.value).toBe("# One\n\nmine\n");
    await act(async () => {
      vi.advanceTimersByTime(900);
    });
    const all = saves();
    expect(all[all.length - 1]).toMatchObject({
      name: "One",
      text: "# One\n\nmine\n",
      fingerprint: "32-1000",
    });
  });

  it("keeps yours when the save before a switch is refused, rather than dropping it", async () => {
    // The flush `App` runs before a switch can itself come back refused:
    // somebody wrote the file after this editor read it. Nothing on screen
    // holds the text once the folder changes, so it has to be kept like any
    // other version left behind.
    vi.useFakeTimers();
    const disk = contested();
    const errors: string[] = [];
    const handle: { notebook?: Notebook } = {};
    const { host, click, type, rerender } = await mount({
      errors,
      onNotebook: (notebook) => (handle.notebook = notebook),
    });
    await click(rows(host)[0]);
    disk.one = { ...page("One", "theirs\n"), fingerprint: "44-3000" };
    await type(host.querySelector("textarea"), "mine\n");

    // Straight to the switch, before the autosave has had its turn.
    await act(async () => {
      await handle.notebook!.flush(true);
    });
    await rerender({ workspace: "/code/elsewhere" });
    expect(errors.join()).toContain("is kept for when taurus is open again");

    await rerender({ workspace: "/code/taurus" });
    await click(rows(host)[0]);
    expect(host.querySelector(".notes-conflict")).not.toBeNull();
    expect(host.querySelector("textarea")?.value).toBe("mine\n");
  });

  it("keeps yours when the save before a switch fails", async () => {
    twoNotes({ save_page: () => new Error("The disk is full.") });
    const errors: string[] = [];
    const handle: { notebook?: Notebook } = {};
    const { host, click, type, rerender } = await mount({
      errors,
      onNotebook: (notebook) => (handle.notebook = notebook),
    });
    await click(rows(host)[0]);
    await type(host.querySelector("textarea"), "# One\n\nmine\n");

    await act(async () => {
      await handle.notebook!.flush(true);
    });
    await rerender({ workspace: "/code/elsewhere" });
    expect(errors.join()).toContain("The disk is full.");
    expect(errors.join()).toContain("is kept for when taurus is open again");

    await rerender({ workspace: "/code/taurus" });
    await click(rows(host)[0]);
    expect(host.querySelector("textarea")?.value).toBe("# One\n\nmine\n");
  });

  it("keeps a project note's version with its folder, across a switch and back", async () => {
    vi.useFakeTimers();
    const disk = contested();
    const errors: string[] = [];
    const handle: { notebook?: Notebook } = {};
    const { host, click, type, rerender } = await mount({
      errors,
      onNotebook: (notebook) => (handle.notebook = notebook),
    });
    await click(rows(host)[0]);
    disk.one = { ...page("One", "theirs\n"), fingerprint: "44-3000" };
    await type(host.querySelector("textarea"), "mine\n");
    await act(async () => {
      vi.advanceTimersByTime(900);
    });

    // What `App` does before it asks for the switch.
    await act(async () => {
      await handle.notebook!.flush(true);
    });
    await rerender({ workspace: "/code/elsewhere" });
    expect(host.querySelector(".notes-none")).not.toBeNull();
    expect(errors.join()).toContain("is kept for when taurus is open again");

    await rerender({ workspace: "/code/taurus" });
    await click(rows(host)[0]);
    expect(host.querySelector(".notes-conflict")).not.toBeNull();
    expect(host.querySelector("textarea")?.value).toBe("mine\n");
  });
});

describe("an input method", () => {
  const candidate = (field: Element | null) =>
    act(async () => {
      field!.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Enter", keyCode: 229, bubbles: true }),
      );
    });

  it("keeps Enter in the rename box when it is accepting a candidate", async () => {
    twoNotes({ rename_page: () => [page("名前", "# One\n"), [ref("名前"), ref("Two")]] });
    const { host, click, type } = await mount();
    await click(rows(host)[0]);
    await click(saying(host, "Rename"));
    const field = host.querySelector(".notes-rename");
    await type(field, "名前");
    await candidate(field);
    expect(invoke).not.toHaveBeenCalledWith("rename_page", expect.anything());
  });

  it("keeps Enter in the new note's name when it is accepting a candidate", async () => {
    twoNotes();
    const { host, click, type } = await mount();
    await click(host.querySelector(".notes-new"));
    const field = host.querySelector(".notes-make-name");
    await type(field, "名前");
    await candidate(field);
    expect(host.querySelector(".notes-make-name")).not.toBeNull();
    expect(invoke).not.toHaveBeenCalledWith("save_page", expect.anything());
    expect(invoke).not.toHaveBeenCalledWith("create_page", expect.anything());
  });
});

describe("a save queued behind another", () => {
  it("doesn't make the note that was left current when its answer lands", async () => {
    // The queued save runs after the switch, and took its ticket then. So it
    // counted as current, and put `One` back under `Two`.
    let land: () => void = () => {};
    let first = true;
    twoNotes({
      save_page: (args: never) => {
        const { name, text } = args as { name: string; text: string };
        const written = { type: "written", page: { ...page(name, text), fingerprint: "40-2000" } };
        if (name === "One" && first) {
          first = false;
          return new Promise((resolve) => (land = () => resolve(written)));
        }
        return written;
      },
    });
    const { host, click, type } = await mount();
    await click(rows(host)[0]);
    vi.useFakeTimers();
    await type(host.querySelector("textarea"), "# One\n\nfirst\n");
    await act(async () => {
      vi.advanceTimersByTime(900);
    });
    await type(host.querySelector("textarea"), "# One\n\nfirst and second\n");
    await click(rows(host)[1]);
    expect(host.querySelector("textarea")?.value).toBe("# Two\n");

    await act(async () => land());
    await act(async () => {
      vi.advanceTimersByTime(2000);
    });

    const ones = saves().filter((s) => (s as { name: string }).name === "One");
    expect((ones[1] as { text: string }).text).toBe("# One\n\nfirst and second\n");
    expect(host.querySelector(".notes-name")?.textContent).toBe("Two");
    expect(host.querySelector("textarea")?.value).toBe("# Two\n");
  });
});
