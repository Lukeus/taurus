// @vitest-environment jsdom
//
// Context and Traces are read while a turn runs, so they open beside the
// conversation the way Changes does, rather than as drawers that dim the turn
// they report on. One of them at a time.
import { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";

const invoke = vi.fn((command: string): Promise<unknown> => {
  switch (command) {
    case "background":
      return Promise.resolve({ jobs: [], output: null });
    // Never answered: the panels stay on "Reading…", which is all this needs
    // of them. What matters is where they open, not what they say.
    case "usage_report":
    case "trace_report":
      return new Promise(() => {});
    default:
      return Promise.resolve([]);
  }
});
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invoke(...(args as [string])),
  Channel: class {},
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));

/** A provider whose config names no model, so only its listing can offer one. */
const ollama = {
  id: "ollama",
  kind: "ollama",
  base_url: "http://localhost:11434",
  models: [],
  default_model: null,
  api_key_env: null,
  api_key_header: null,
  native_tools: null,
  context_length: null,
  vision: null,
  api_prefix: null,
  thinking: null,
  wire_api: null,
  reasoning_effort: null,
};

const state = {
  status: {
    workspace: "/tmp/project",
    providers: [ollama],
    effective_providers: [],
    skills: [],
    agents: [],
    mcp_servers: [],
    problems: [],
    skill_count: 0,
    agent_count: 0,
    theme: null,
    settings: {
      last_workspace: null,
      last_provider: "ollama",
      last_model: null,
      skill_synthesis_enabled: true,
      agent_synthesis_enabled: true,
      disabled_tools: [],
      theme: "system",
      max_iterations: 25,
    },
  },
  session: null,
  sessions: [],
  entries: [],
  changed: [],
  proposals: [],
  agentProposals: [],
  datasets: [],
  queued: [],
  wrote: [],
  permission: null,
  trust: null,
  opening: false,
  resuming: null,
  busy: false,
  running: [] as string[],
  stopping: false,
  error: null,
  init: vi.fn(),
  startSession: vi.fn(),
  resume: vi.fn(),
  openConversation: vi.fn(),
  setWorkspace: vi.fn(),
  recheck: vi.fn(),
  reload: vi.fn(),
  send: vi.fn(),
  stop: vi.fn(),
  refreshDatasets: vi.fn(),
  forgetDataset: vi.fn(),
  dismissError: vi.fn(),
  noteError: vi.fn(),
  answerPermission: vi.fn(),
  answerQuestions: vi.fn(),
  decideTrust: vi.fn(),
  remove: vi.fn(),
  rename: vi.fn(),
  resolveAgentProposal: vi.fn(),
  resolveProposal: vi.fn(),
  retry: vi.fn(),
  switchModel: vi.fn(),
  unqueue: vi.fn(),
  remarks: {},
  addRemark: vi.fn(),
  removeRemark: vi.fn(),
  dropRemarksFrom: vi.fn(),
  planning: {},
  setPlanning: vi.fn(),
  approvePlan: vi.fn(),
  returned: null,
  takeReturned: vi.fn(),
};
// Applied rather than ignored, as in `App.test.tsx`: App and the panes under
// it subscribe to slices, and a mock handing every caller the whole state
// would give a pane the store object where it expects a list.
vi.mock("./state/store", async (original) => ({
  ...(await original<typeof import("./state/store")>()),
  useStore: (select?: (s: typeof state) => unknown) =>
    select ? select(state) : state,
}));

import App from "./App";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT =
  true;
// jsdom lays nothing out, so it has no `scrollIntoView`, and the palette keeps
// its selected row in view with it.
Element.prototype.scrollIntoView = vi.fn();

/** Lets pending promises and lazily loaded panels land. */
const settle = () =>
  act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });

describe("the reports", () => {
  it("dock beside the conversation, one at a time, with nothing dimmed", async () => {
    localStorage.clear();
    const host = document.createElement("div");
    document.body.appendChild(host);
    const root = createRoot(host);
    await act(async () => {
      root.render(<App />);
    });
    await settle();

    const open = async (name: string) => {
      const link = [...host.querySelectorAll<HTMLButtonElement>(".rail-link")].find((b) =>
        b.textContent?.startsWith(name),
      );
      expect(link, `no ${name} in the rail`).toBeDefined();
      await act(async () => link!.click());
      for (let i = 0; i < 100 && !host.querySelector(`.side-slot [aria-label="${name}"]`); i += 1) {
        await settle();
      }
    };

    await open("Context");
    expect(host.querySelector('.side-slot [aria-label="Context"]')).not.toBeNull();
    // Docked, not modal: no scrim, and nothing claiming to be a dialog.
    expect(document.querySelector(".scrim")).toBeNull();
    expect(document.querySelector('[aria-modal="true"]')).toBeNull();

    await open("Traces");
    expect(host.querySelector('.side-slot [aria-label="Traces"]')).not.toBeNull();
    expect(host.querySelector('.side-slot [aria-label="Context"]')).toBeNull();

    // Its ✕ puts the column back.
    const close = host.querySelector<HTMLButtonElement>(
      '.side-slot [aria-label="Traces"] .drawer-close',
    );
    await act(async () => close!.click());
    expect(host.querySelector(".side-slot")).toBeNull();

    act(() => root.unmount());
    document.body.innerHTML = "";
    localStorage.clear();
  });
});
