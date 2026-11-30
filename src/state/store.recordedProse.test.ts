// Reopening a conversation while a round's tools run: the transcript already
// holds that round's prose, so the replay must not draw it a second time.
import { describe, expect, it } from "vitest";

import type { UiEvent } from "../lib/api";
import { withoutRecordedProse } from "./store";

const text = (t: string): UiEvent => ({ type: "text_delta", text: t });
const thinking = (t: string): UiEvent => ({ type: "thinking_delta", text: t });

describe("withoutRecordedProse", () => {
  it("drops the round's prose up to its first call and keeps the rest", () => {
    const call = { type: "tool_call_started", id: "c1", name: "read_file" } as UiEvent;
    const after = text("not this round's");
    const { events, done } = withoutRecordedProse([thinking("why"), text("I'll read it"), call, after]);
    expect(events).toEqual([call, after]);
    expect(done).toBe(true);
  });

  it("keeps waiting while the batch holds only prose", () => {
    const { events, done } = withoutRecordedProse([text("a"), text("b")]);
    expect(events).toEqual([]);
    expect(done).toBe(false);
  });

  it("stops at the next round too", () => {
    const next: UiEvent = { type: "iteration_started", iteration: 2 };
    const { events, done } = withoutRecordedProse([text("a"), next, text("b")]);
    expect(events).toEqual([next, text("b")]);
    expect(done).toBe(true);
  });

  it("keeps the round's own opening and drops the prose after it", () => {
    // The live replay always starts with the round's iteration_started.
    const own: UiEvent = { type: "iteration_started", iteration: 3 };
    const call = { type: "tool_call_started", id: "c1", name: "read_file" } as UiEvent;
    const { events, done } = withoutRecordedProse([own, thinking("why"), text("I'll read"), call]);
    expect(events).toEqual([own, call]);
    expect(done).toBe(true);
  });

  it("carries the opening across batches", () => {
    const own: UiEvent = { type: "iteration_started", iteration: 3 };
    const first = withoutRecordedProse([own]);
    expect(first).toEqual({ events: [own], done: false, opened: true });
    const next: UiEvent = { type: "iteration_started", iteration: 4 };
    const second = withoutRecordedProse([text("a"), next], first.opened);
    expect(second.events).toEqual([next]);
    expect(second.done).toBe(true);
  });
});
