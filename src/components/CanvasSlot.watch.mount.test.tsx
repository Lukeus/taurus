// @vitest-environment jsdom
//
// The host's watch on an open file. The slot asks for it while the file is
// open and lets go when it closes, and a change the watch reports is looked at
// the way returning to the window is: same fingerprint check, same rule about
// typing that isn't saved yet.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invoke(...args),
  Channel: class {},
}));
/** Who is listening for what, so a test can send the host's events. */
const listeners = new Map<string, Set<(e: { payload: unknown }) => void>>();
vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, handler: (e: { payload: unknown }) => void) => {
    const set = listeners.get(name) ?? new Set();
    set.add(handler);
    listeners.set(name, set);
    return Promise.resolve(() => set.delete(handler));
  },
}));

import { CanvasSlot } from "./CanvasSlot";
import { EVENT_DOCUMENT_CHANGED } from "../lib/api";
import { SAVE_AFTER_MS } from "../lib/document";
import { useStore } from "../state/store";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const doc = (path: string, text: string, fingerprint: string) => ({
  path,
  text,
  lines: 1,
  fingerprint,
});

let disk: Record<string, ReturnType<typeof doc>>;
let root: Root;
let host: HTMLElement;

const reads = () => invoke.mock.calls.filter(([command]) => command === "open_document").length;
const calls = (command: string) =>
  invoke.mock.calls.filter(([c]) => c === command).map(([, args]) => args);
const box = () => host.querySelector(".doc-input") as HTMLTextAreaElement;
const settle = () => act(async () => vi.advanceTimersByTimeAsync(0));

const open = async (path: string, showing = true) => {
  await act(async () =>
    root.render(
      <CanvasSlot
        path={path}
        reveal={null}
        workspace="/src/project"
        showing={showing}
        onMark={() => {}}
        onSelect={() => {}}
        onAsk={() => {}}
        onClose={() => {}}
      />,
    ),
  );
  await settle();
};

/** The host saying a watched file changed. */
const changed = (path: string) =>
  act(async () => {
    for (const handler of listeners.get(EVENT_DOCUMENT_CHANGED) ?? []) handler({ payload: path });
    await vi.advanceTimersByTimeAsync(0);
  });

const type = (text: string) =>
  act(async () => {
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
    set.call(box(), text);
    box().dispatchEvent(new Event("input", { bubbles: true }));
  });

beforeEach(() => {
  vi.useFakeTimers();
  listeners.clear();
  disk = { "a.rs": doc("a.rs", "a\n", "1"), "b.rs": doc("b.rs", "b\n", "1") };
  invoke.mockImplementation((command: string, raw: unknown) => {
    const args = raw as { path: string; text: string };
    if (command === "open_document") return Promise.resolve(disk[args.path]);
    if (command === "save_document") {
      disk[args.path] = doc(args.path, args.text, "saved");
      return Promise.resolve({ type: "saved", document: disk[args.path] });
    }
    return Promise.resolve();
  });
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  useStore.setState({ error: null, wrote: null });
});

afterEach(async () => {
  await act(async () => root.unmount());
  await settle();
  vi.useRealTimers();
  document.body.innerHTML = "";
  invoke.mockReset();
});

describe("the host's watch on the open file", () => {
  it("is asked for while the file is open and let go of when it closes", async () => {
    await open("a.rs");
    const [asked] = calls("watch_document") as { id: string; path: string }[];
    expect(asked.path).toBe("a.rs");

    await open("b.rs");
    // The same id let go of, so the host drops exactly the hold it made.
    expect(calls("unwatch_document")).toEqual([{ id: asked.id }]);
    const watched = calls("watch_document") as { id: string; path: string }[];
    expect(watched.map((w) => w.path)).toEqual(["a.rs", "b.rs"]);
    expect(watched[1].id).not.toBe(asked.id);

    await act(async () => root.render(null));
    await settle();
    expect(calls("unwatch_document")).toEqual([{ id: asked.id }, { id: watched[1].id }]);
  });

  it("brings in a change to a clean buffer", async () => {
    await open("a.rs");
    disk["a.rs"] = doc("a.rs", "a rewritten by a build\n", "2");

    await changed("a.rs");

    expect(box().value).toBe("a rewritten by a build\n");
    expect(host.querySelector(".canvas-conflict")).toBeNull();
  });

  it("keeps unsaved typing and shows both versions", async () => {
    await open("a.rs");
    await type("mine\n");
    disk["a.rs"] = doc("a.rs", "theirs\n", "2");

    await changed("a.rs");

    expect(box().value).toBe("mine\n");
    expect(host.querySelector(".canvas-conflict")).not.toBeNull();
  });

  it("does nothing about this editor's own save", async () => {
    await open("a.rs");
    await type("mine\n");
    await act(async () => vi.advanceTimersByTimeAsync(SAVE_AFTER_MS));
    await settle();
    expect(calls("save_document")).toHaveLength(1);

    // The watch reports the save, and the look finds the fingerprint the save
    // brought back.
    await changed("a.rs");

    expect(box().value).toBe("mine\n");
    expect(host.querySelector(".canvas-conflict")).toBeNull();
    expect(calls("save_document")).toHaveLength(1);
  });

  it("ignores a change to another file", async () => {
    await open("a.rs");
    const before = reads();

    await changed("b.rs");

    expect(reads()).toBe(before);
  });

  it("waits for a tab behind another to come forward", async () => {
    await open("a.rs", false);
    const before = reads();
    disk["a.rs"] = doc("a.rs", "a rewritten\n", "2");

    await changed("a.rs");
    expect(reads()).toBe(before);

    // Brought forward, it looks then, the way it always has.
    await open("a.rs", true);
    expect(box().value).toBe("a rewritten\n");
  });
});
