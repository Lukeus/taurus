// @vitest-environment jsdom
//
// What the box does that a first paint cannot show: what it holds on to when
// the conversation under it changes, what Enter does while a turn is running,
// and what the line beneath it says about which of those is about to happen.
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() => Promise.resolve([])),
  Channel: class {},
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));

import { Composer, type Parked } from "./components/Composer";
import type { Attachment, OnScreen } from "./lib/api";
import type { Outgoing } from "./state/store";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT =
  true;

let cleanup: (() => void)[] = [];

afterEach(() => {
  cleanup.forEach((fn) => fn());
  cleanup = [];
});

type Options = {
  sessionKey?: string;
  parked?: Parked | null;
  busy?: boolean;
  queued?: Outgoing | null;
  focus?: number;
  ready?: boolean;
  unattended?: boolean;
  onUnattended?: (on: boolean) => void;
};

function mount(options: Options = {}) {
  const host = document.createElement("div");
  document.body.appendChild(host);
  const root = createRoot(host);
  const sent: { text: string; images: Attachment[]; onScreen: OnScreen | null }[] =
    [];
  const parked: { key: string; held: Parked }[] = [];
  const unqueued: true[] = [];
  const sentQueued: true[] = [];
  const stopped: true[] = [];

  const render = (opts: Options) =>
    root.render(
      <Composer
        key={opts.sessionKey ?? "s1"}
        sessionKey={opts.sessionKey ?? "s1"}
        parked={opts.parked ?? null}
        onPark={(key, held) => parked.push({ key, held })}
        queued={opts.queued ?? null}
        onSendQueued={() => sentQueued.push(true)}
        onUnqueue={() => unqueued.push(true)}
        focus={opts.focus ?? 0}
        busy={opts.busy ?? false}
        stopping={false}
        ready={opts.ready ?? true}
        vision={false}
        workspace="/src/taurus"
        library="0:0"
        onScreen={null}
        draft={null}
        onPickWorkspace={() => {}}
        unattended={opts.unattended ?? false}
        onUnattended={opts.onUnattended ?? (() => {})}
        onSend={(text, images, onScreen) => sent.push({ text, images, onScreen })}
        onStop={() => stopped.push(true)}
        onUsage={() => {}}
      />,
    );

  act(() => render(options));
  cleanup.push(() => {
    act(() => root.unmount());
    host.remove();
  });

  const box = () => host.querySelector("textarea") as HTMLTextAreaElement;
  return {
    host,
    sent,
    parked,
    unqueued,
    sentQueued,
    stopped,
    box,
    rerender: (opts: Options) => act(() => render({ ...options, ...opts })),
    type: (text: string) =>
      act(() => {
        const el = box();
        // React listens on the property setter, which assigning to `.value`
        // goes around. This is the documented way to drive a controlled input.
        const set = Object.getOwnPropertyDescriptor(
          HTMLTextAreaElement.prototype,
          "value",
        )!.set!;
        set.call(el, text);
        el.dispatchEvent(new Event("input", { bubbles: true }));
      }),
    enter: () =>
      act(() => {
        box().dispatchEvent(
          new KeyboardEvent("keydown", { key: "Enter", bubbles: true }),
        );
      }),
    escape: () =>
      act(() => {
        box().dispatchEvent(
          new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
        );
      }),
    click: (element: Element | null) =>
      act(() => {
        (element as HTMLElement).click();
      }),
    hint: () => host.querySelector(".composer-hint")?.textContent ?? "",
  };
}

describe("a half-written question and a change of conversation", () => {
  it("hands what was typed back on the way out", () => {
    const { type, parked } = mount({ sessionKey: "s1" });
    type("where is the build time");
    cleanup.pop()?.();

    expect(parked).toEqual([
      { key: "s1", held: { text: "where is the build time", images: [] } },
    ]);
  });

  it("parks it under the conversation it was typed into", () => {
    /*
     * The bug this whole arrangement exists for. The key has to be captured at
     * mount: read from a ref during teardown it would already name the
     * conversation being switched *to*, and every draft would come back under
     * the wrong one.
     */
    const { type, parked, rerender } = mount({ sessionKey: "s1" });
    type("meant for the first one");
    rerender({ sessionKey: "s2" });

    expect(parked.map((p) => p.key)).toEqual(["s1"]);
    expect(parked[0].held.text).toBe("meant for the first one");
  });

  it("does not carry it into the next conversation", () => {
    // What used to happen: the composer outlived the transcript under it, so a
    // sentence went to whichever conversation happened to be open when Enter
    // was finally pressed.
    const { type, rerender, box } = mount({ sessionKey: "s1" });
    type("meant for the first one");
    rerender({ sessionKey: "s2" });

    expect(box().value).toBe("");
  });

  it("gives it back when that conversation comes back", () => {
    const { box } = mount({
      sessionKey: "s1",
      parked: { text: "where is the build time", images: [] },
    });
    expect(box().value).toBe("where is the build time");
  });
});

describe("Enter while a turn is running", () => {
  it("sends rather than doing nothing", () => {
    // It used to return early and silently. The store is what decides to hold
    // it; the box's job is to stop swallowing the keystroke.
    const { type, enter, sent } = mount({ busy: true });
    type("and then profile it");
    enter();

    expect(sent.map((s) => s.text)).toEqual(["and then profile it"]);
  });

  it("promises nothing about Enter while there's no model to send to", () => {
    const { hint } = mount({ ready: false });
    expect(hint()).not.toContain("send");
  });

  it("says so before it is pressed", () => {
    const { type, hint } = mount({ busy: true });
    expect(hint()).toContain("↵ send");
    type("and then profile it");
    expect(hint()).toContain("sends when this turn ends");
  });

  it("goes back to saying send once the turn is over", () => {
    const { type, rerender, hint } = mount({ busy: true });
    type("and then profile it");
    rerender({ busy: false });
    expect(hint()).not.toContain("when this turn ends");
  });
});

const HELD: Outgoing = {
  text: "and then profile it",
  images: [],
  onScreen: null,
};

describe("a message waiting its turn", () => {
  it("is drawn, because a silent promise is what this replaced", () => {
    const { host } = mount({ busy: true, queued: HELD });
    expect(host.querySelector(".composer-queued")?.textContent).toContain(
      "and then profile it",
    );
  });

  it("can be thrown away", () => {
    const { host, click, unqueued } = mount({ busy: true, queued: HELD });
    click(host.querySelector('[aria-label="Discard this message"]'));
    expect(unqueued).toHaveLength(1);
  });

  it("offers no hand-send while the turn it is behind is still running", () => {
    // It goes on its own the moment that turn finishes cleanly. A button here
    // would be offering to do the thing that is already going to happen.
    const { host } = mount({ busy: true, queued: HELD });
    expect(host.textContent).not.toContain("Send it");
  });

  it("offers one once that turn has ended without taking it", () => {
    // Stopped, or died. Either way it did not go, and the alternative to an
    // automatic resend has to be one click rather than retyping the sentence.
    const { host, click, sentQueued } = mount({ busy: false, queued: HELD });
    expect(host.querySelector(".composer-queued")?.className).toContain("held");
    click([...host.querySelectorAll("button")].find((b) => b.textContent === "Send it")!);
    expect(sentQueued).toHaveLength(1);
  });
});

describe("being asked for from elsewhere in the window", () => {
  it("takes the cursor when the count moves", () => {
    const { rerender, box } = mount({ focus: 0 });
    box().blur();
    rerender({ focus: 1 });
    expect(document.activeElement).toBe(box());
  });

  it("does not grab it on the first render", () => {
    // The counter starts somewhere, and a composer that stole focus on mount
    // would fight the search box and every drawer that opens over it.
    const { box } = mount({ focus: 7 });
    expect(document.activeElement).not.toBe(box());
  });
});

describe("the mic", () => {
  it("puts what it heard at the end of a box that was never touched", async () => {
    // A textarea nobody has focused reports its caret at zero, which would put
    // the words in front of a parked draft.
    const { useVoice } = await import("./state/voice");
    const { box } = mount({ parked: { text: "check why", images: [] } });
    act(() => useVoice.setState({ heard: { text: "the build fails" } }));
    expect(box().value).toBe("check why the build fails");
    expect(useVoice.getState().heard).toBeNull();
  });

  it("puts it where the caret was, after focus moved to the mic", async () => {
    const { useVoice } = await import("./state/voice");
    const { box, type } = mount();
    type("fix test");
    act(() => {
      box().focus();
      box().setSelectionRange(4, 4);
      box().dispatchEvent(new Event("select", { bubbles: true }));
      box().blur();
    });
    act(() => useVoice.setState({ heard: { text: "the login" } }));
    expect(box().value).toBe("fix the login test");
  });

  it("says it's listening, and how to finish, on the hint line", async () => {
    const { useVoice } = await import("./state/voice");
    const { hint, host } = mount();
    act(() => useVoice.setState({ phase: { kind: "listening", since: Date.now() } }));
    expect(hint()).toContain("0:00 listening");
    expect(hint()).toContain("esc discards");
    expect(host.querySelector(".composer-mic")?.getAttribute("aria-pressed")).toBe("true");
    act(() => useVoice.setState({ phase: { kind: "idle" } }));
  });
});

describe("an input method", () => {
  const ime = (init: KeyboardEventInit & { keyCode?: number }) =>
    new KeyboardEvent("keydown", { key: "Enter", bubbles: true, ...init });

  it.each([
    ["isComposing", { isComposing: true }],
    ["keyCode 229, which is all WebKit's confirming Enter has", { keyCode: 229 }],
  ])("doesn't send on an Enter accepting a candidate: %s", (_, init) => {
    const { host, sent } = mount({ parked: { text: "こんにちは", images: [] } });
    const box = host.querySelector("textarea")!;
    act(() => box.dispatchEvent(ime(init)));
    expect(sent).toEqual([]);
    expect(box.value).toBe("こんにちは");
    // And the next, real, Enter does send.
    act(() => box.dispatchEvent(ime({})));
    expect(sent).toHaveLength(1);
  });
});

describe("Escape while a turn runs", () => {
  it("stops the turn from an empty box", () => {
    const { escape, stopped } = mount({ busy: true });
    escape();
    expect(stopped).toEqual([true]);
  });

  it("leaves the turn alone while there is a draft in the box", () => {
    // A key that stopped the turn with text in the box would make Escape
    // mean two different things a keystroke apart.
    const { type, escape, stopped } = mount({ busy: true });
    type("next, the tests");
    escape();
    expect(stopped).toEqual([]);
  });

  it("does nothing when no turn is running", () => {
    const { escape, stopped } = mount({ busy: false });
    escape();
    expect(stopped).toEqual([]);
  });
});

describe("the box's placeholder when it cannot send", () => {
  it("names the model when that is the missing step", () => {
    const { box } = mount({ ready: false });
    expect(box().placeholder).toBe("Connect a model to begin");
    expect(box().getAttribute("aria-label")).toBe("Message Taurus");
  });
});

describe("the unattended switch", () => {
  // It was a pill whose word flipped — "Asks you" became "Unattended" — so
  // neither state looked like a switch. The name stays put now; the state is
  // `aria-checked`, which is what a screen reader announces as on or off.
  const unattended = (host: HTMLElement) =>
    [...host.querySelectorAll<HTMLButtonElement>('[role="switch"]')].find(
      (b) => b.textContent === "Unattended",
    );

  it("keeps its name and says which way it is set", () => {
    const off = mount();
    expect(unattended(off.host)?.getAttribute("aria-checked")).toBe("false");
    const on = mount({ unattended: true });
    expect(unattended(on.host)?.getAttribute("aria-checked")).toBe("true");
    expect(unattended(on.host)?.textContent).toBe("Unattended");
  });

  it("asks for the other setting when pressed", () => {
    const onUnattended = vi.fn();
    const { host } = mount({ unattended: true, onUnattended });
    act(() => unattended(host)!.click());
    expect(onUnattended).toHaveBeenCalledWith(false);
  });
});
