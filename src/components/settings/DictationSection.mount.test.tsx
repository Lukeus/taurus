// @vitest-environment jsdom
//
// Where dictation is transcribed: on this computer until a service is picked,
// and the service's fields only once it is.
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invoke(...args),
  Channel: class {},
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: () => Promise.resolve(() => {}) }));

import { DictationSection } from "./DictationSection";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT =
  true;

const status = (engine: "local" | "openai") => ({
  settings: {
    engine,
    openai: { base_url: "https://api.openai.com/v1", model: "whisper-1" },
  },
  key_status: { kind: "missing" },
});

afterEach(() => {
  document.body.innerHTML = "";
  invoke.mockReset();
});

async function mount() {
  const host = document.createElement("div");
  document.body.appendChild(host);
  const root = createRoot(host);
  await act(async () => root.render(<DictationSection keychain />));
  await act(async () => {});
  return { host, root };
}

describe("dictation", () => {
  it("is on this computer by default, with no service fields", async () => {
    invoke.mockImplementation((command: string) =>
      Promise.resolve(command === "dictation_status" ? status("local") : undefined),
    );
    const { host, root } = await mount();
    expect(host.textContent).toContain("never leaves this computer");
    expect(host.textContent).not.toContain("Address");
    act(() => root.unmount());
  });

  it("shows the service's fields and saves a model typed into them", async () => {
    const saved: unknown[] = [];
    invoke.mockImplementation((command: string, args?: { settings?: unknown }) => {
      if (command === "dictation_status") return Promise.resolve(status("openai"));
      if (command === "save_dictation_settings") saved.push(args?.settings);
      return Promise.resolve(undefined);
    });
    const { host, root } = await mount();
    expect(host.textContent).toContain("Each recording is sent to this service");
    expect(host.textContent).toContain("API key");

    const field = [...host.querySelectorAll("label")]
      .find((l) => l.textContent?.startsWith("Model"))
      ?.querySelector("input");
    expect(field).toBeTruthy();
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
      setter.call(field, "whisper-large-v3");
      field!.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => {
      field!.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
    });
    expect(saved.at(-1)).toMatchObject({
      engine: "openai",
      openai: { model: "whisper-large-v3" },
    });
    // The mic is told, so its next press doesn't offer a model download.
    expect(invoke.mock.calls.some(([c]) => c === "voice_status")).toBe(true);
    act(() => root.unmount());
  });
});
