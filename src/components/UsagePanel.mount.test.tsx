// @vitest-environment jsdom
//
// The panel fetches in an effect and refetches when the scope changes, so both
// of the things worth checking here happen after the first paint. A string
// render would see neither.
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invoke(...args),
  Channel: class {},
}));

import { UsagePanel } from "./UsagePanel";
import type { UsageReport } from "../lib/api";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT =
  true;

const report = (patch: Partial<UsageReport> = {}): UsageReport => ({
  sessions: 1,
  turns: 4,
  messages: 22,
  reported_in: 180_000,
  reported_out: 6_000,
  cached_in: null,
  cache_write_in: null,
  models: [],
  unattributed: { input_tokens: 0, output_tokens: 0 },
  history: 41_000,
  tools: [
    { name: "read_file", calls: 9, tokens: 30_000, failures: 0, share: 75 },
    { name: "grep", calls: 4, tokens: 10_000, failures: 1, share: 25 },
  ],
  repeats: 0,
  repeat_tokens: 0,
  system_prompt: 3_400,
  schemas: [{ name: "run_command", tokens: 900 }],
  on_demand: [],
  ...patch,
});

let cleanup: (() => void)[] = [];
afterEach(() => {
  cleanup.forEach((fn) => fn());
  cleanup = [];
  invoke.mockReset();
});

async function mount(sessionId: string | null = "s1", onOpenTools?: () => void) {
  const host = document.createElement("div");
  document.body.appendChild(host);
  const root = createRoot(host);
  await act(async () => {
    root.render(
      <UsagePanel sessionId={sessionId} onClose={() => {}} onOpenTools={onOpenTools} />,
    );
  });
  cleanup.push(() => {
    act(() => root.unmount());
    host.remove();
  });
  return {
    host,
    text: () => host.textContent ?? "",
    click: async (label: string) => {
      const button = [...host.querySelectorAll("button")].find(
        (b) => b.textContent === label,
      );
      await act(async () => (button as HTMLElement).click());
    },
  };
}

describe("the context account", () => {
  it("asks about the open conversation first", async () => {
    // The conversation is the one that just did something. The workspace view
    // answers "is it always like this", which is a question you ask second.
    invoke.mockResolvedValue(report());
    const ui = await mount("s1");

    expect(invoke).toHaveBeenCalledWith("usage_report", { sessionId: "s1" });
    expect(ui.text()).toContain("read_file");
    expect(ui.text()).toContain("75%");
  });

  it("asks about the workspace when the scope is switched", async () => {
    invoke.mockResolvedValue(report({ sessions: 12 }));
    const ui = await mount("s1");
    await ui.click("Every conversation here");

    expect(invoke).toHaveBeenLastCalledWith("usage_report", { sessionId: null });
    expect(ui.text()).toContain("12 conversations");
  });

  it("starts on the workspace when there is no conversation open", async () => {
    invoke.mockResolvedValue(report({ sessions: 3 }));
    const ui = await mount(null);

    expect(invoke).toHaveBeenCalledWith("usage_report", { sessionId: null });
    // And the tab that would ask about nothing is not offered.
    const tab = [...ui.host.querySelectorAll("button")].find(
      (b) => b.textContent === "This conversation",
    ) as HTMLButtonElement;
    expect(tab.disabled).toBe(true);
  });

  it("still reports what a request costs in a workspace with no history", async () => {
    // The half that does not come from a transcript, which is the half worth
    // reading *before* running anything — so an empty workspace is not an
    // empty panel.
    invoke.mockResolvedValue(
      report({ sessions: 0, turns: 0, messages: 0, tools: [], history: 0 }),
    );
    const ui = await mount(null);

    expect(ui.text()).toContain("Nothing has been recorded");
    expect(ui.text()).toContain("Sent again with every request");
    expect(ui.text()).toContain("run_command");
  });

  it("names the cache only when there was one to read from", async () => {
    // A local Ollama has no cache to have missed, and a line reading "0
    // cached" beside its numbers invites exactly the wrong conclusion.
    invoke.mockResolvedValue(report({ cached_in: null }));
    expect((await mount()).text()).not.toContain("from cache");

    invoke.mockResolvedValue(report({ cached_in: 90_000 }));
    expect((await mount()).text()).toContain("50% of input came from cache");
    expect((await mount()).text()).not.toContain("written to it");
  });

  it("names what was written to the cache, which is where a broken cache shows", async () => {
    invoke.mockResolvedValue(report({ cached_in: 18_000, cache_write_in: 144_000 }));
    expect((await mount()).text()).toContain(
      "10% of input came from cache, 80% was written to it",
    );
  });

  it("splits the bill by model once there is more than one", async () => {
    const spend = (provider: string, model: string, input_tokens: number) => ({
      provider,
      model,
      usage: { input_tokens, output_tokens: 1_000 },
    });
    invoke.mockResolvedValue(report({ models: [spend("anthropic", "opus", 150_000)] }));
    expect((await mount()).text()).not.toContain("Billed by model");

    invoke.mockResolvedValue(
      report({
        models: [spend("anthropic", "opus", 150_000), spend("ollama", "qwen3:8b", 30_000)],
      }),
    );
    const ui = await mount();
    expect(ui.text()).toContain("Billed by model");
    expect(ui.text()).toContain("anthropic/opus");
    expect(ui.text()).toContain("ollama/qwen3:8b");
  });

  it("owns up to spending recorded before it was kept by model", async () => {
    invoke.mockResolvedValue(
      report({
        models: [{ provider: "ollama", model: "qwen3:8b", usage: { input_tokens: 9, output_tokens: 1 } }],
        unattributed: { input_tokens: 170_000, output_tokens: 5_000 },
      }),
    );
    expect((await mount()).text()).toContain("earlier turns");
  });

  it("calls out repeated calls, which are the part that is pure waste", async () => {
    invoke.mockResolvedValue(report({ repeats: 3, repeat_tokens: 12_000 }));
    const ui = await mount();
    expect(ui.text()).toContain("repeated an earlier one exactly");
    expect(ui.text()).toContain("12k");
  });

  it("says nothing about repeats when there were none", async () => {
    invoke.mockResolvedValue(report());
    expect((await mount()).text()).not.toContain("repeated an earlier one");
  });

  it("says how many schemas it did not name", async () => {
    // A list that stops without saying so reads as the whole list, and the
    // tools it hid are exactly the ones somebody deciding what to turn off
    // would want to know about.
    invoke.mockResolvedValue(
      report({
        schemas: Array.from({ length: 9 }, (_, i) => ({
          name: `tool_${i}`,
          tokens: 100 * (9 - i),
        })),
      }),
    );
    const ui = await mount();
    expect(ui.text()).toContain("4 more");
  });

  it("keeps tools that wait to be loaded out of what every request carries", async () => {
    // On a window where MCP tools are offered by name, adding them to the
    // fixed cost would overstate every request by what deferring saves.
    invoke.mockResolvedValue(
      report({ on_demand: [{ name: "mcp__web__search", tokens: 4_000 }] }),
    );
    const ui = await mount();
    expect(ui.text()).toContain("1 loaded on demand");
    expect(ui.text()).toContain("mcp__web__search");
    expect(ui.text()).toContain("Sent again with every request~4.3k");
  });

  it("says nothing about loading on demand when nothing waits", async () => {
    invoke.mockResolvedValue(report());
    expect((await mount()).text()).not.toContain("loaded on demand");
  });

  it("reports a backend that could not answer rather than staying blank", async () => {
    invoke.mockRejectedValue("no such session");
    const ui = await mount("gone");
    expect(ui.text()).toContain("no such session");
    expect(ui.text()).not.toContain("Reading…");
  });
});

describe("switching tools off", () => {
  it("sends you to Settings › Tools rather than to settings.json", async () => {
    invoke.mockResolvedValue(report());
    const open = vi.fn();
    const ui = await mount("s1", open);

    expect(ui.text()).not.toContain("disabled_tools");
    await ui.click("Settings › Tools");
    expect(open).toHaveBeenCalledOnce();
  });
});
