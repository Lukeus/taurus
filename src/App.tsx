import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { LookRequest } from "./bindings/LookRequest";
import { open } from "@tauri-apps/plugin-dialog";
import { useShallow } from "zustand/react/shallow";

import { chord, isChord, SWITCH_SHORTCUT, TERMINAL_SHORTCUT } from "./lib/keys";
import { DOCS_URL, leaveToMenu, onMenu, type Command } from "./lib/commands";
import { openLink } from "./state/openLink";
import { modalOpen } from "./components/Modal";
import { isAsking } from "./lib/asking";
import { ListPaneIcon } from "./components/icons";
import { FileLinks } from "./lib/links";
import type { Action } from "./lib/palette";
// Type only, so it's erased and Settings stays a lazily loaded chunk.
import type { SettingsTab } from "./components/Settings";

import {} from "./components/Attachments";
import {} from "./components/ContextMeter";
import { ConversationTitle } from "./components/ConversationTitle";
import { keptIn, type TabMark } from "./components/CanvasSlot";
import { CanvasDeck } from "./components/CanvasDeck";
import { Boundary } from "./components/Boundary";
import { Select } from "./components/Select";
import {
  closeTab,
  isPreviewTab,
  nameTab,
  openTab,
  PREVIEW_PREFIX,
  previewTabUrl,
  recallTabs,
  rememberTabs,
  samePath,
  showTab,
  type CanvasTabs,
} from "./lib/canvasTabs";
import { useAgentsView } from "./state/agentsView";
import { LeavingDialog } from "./components/LeavingDialog";
import { PermissionDialog } from "./components/PermissionDialog";
import { NotesPane } from "./components/NotesPane";
import { useNotebook, type Which } from "./state/notebook";
import { TrustBanner } from "./components/TrustBanner";
import { PlanPanel } from "./components/PlanPanel";
import { Rail, type ProviderHealth } from "./components/Rail";
import {
  CANVAS_WIDTH,
  CHANGES_WIDTH,
  RAIL_WIDTH,
  ResizeHandle,
  TERMINAL_HEIGHT,
  useResizableHeight,
  useResizableWidth,
} from "./components/ResizeHandle";
import { AgentProposalCard } from "./components/AgentProposalCard";
import { SkillProposalCard } from "./components/SkillProposalCard";
import { TipLayer } from "./components/Tooltip";
import { Transcript, type TranscriptProps } from "./components/Transcript";
import type { DataTab } from "./components/DataPane";
import * as api from "./lib/api";
import { hostOf, lookerFor, servedBy, wait } from "./lib/preview";
import type {
  BackgroundJob,
  DataOnScreen,
  Dataset,
  DocumentOnScreen,
  LineRange,
  ModelInfo,
  NoteOnScreen,
  OnScreen,
  PermissionRequest,
  Selection,
  ProviderConfig,
  ServerStatus,
  SessionMeta,
  Theme,
} from "./lib/api";
import { basename, plural, short } from "./lib/format";
import { useProviderModels } from "./lib/useProviderModels";
import { branchesOf } from "./lib/branches";
import { withFinding } from "./lib/findings";
import { extend, sameJobs } from "./lib/jobs";
import { useStable } from "./lib/stable";
import { Count, Tab, TabList } from "./components/Tabs";
import { applyTheme, currentToken, watchSystemTheme } from "./lib/theme";
import type { Entry } from "./state/store";
import { NO_REMARKS, pinnedPlan, useStore, yourSteps } from "./state/store";
import { Composer, type Parked } from "./components/Composer";
import { DICTATE_SHORTCUT } from "./components/Mic";
import { useSpeech } from "./state/speech";

/*
 * The panels that open over the app, loaded when one is first needed rather
 * than while the window is still trying to paint.
 *
 * Every one of these already mounts behind a flag, so nothing about *when*
 * they appear changes. What changes is when their code is read and evaluated:
 * `Settings` alone is the largest module in the frontend, and it and the five
 * drawers were parsed on the main thread before React's first render, for a
 * user who in most sessions opens none of them. There is no download to save
 * in Tauri — the chunks are on disk beside the app — so this is purely about
 * getting the parse off the path to a usable window.
 *
 * One list, used twice: `lazy` below hangs off it, and `warm` walks it once
 * the window is idle. That second half is what keeps this from being a trade —
 * without it the parse merely moves onto the click that opens the drawer.
 */
const PANELS = {
  settings: () => import("./components/Settings"),
  skills: () => import("./components/SkillsDrawer"),
  agents: () => import("./components/AgentsDrawer"),
  mcp: () => import("./components/McpDrawer"),
  memory: () => import("./components/MemoryDrawer"),
  plugins: () => import("./components/PluginsDrawer"),
  usage: () => import("./components/UsagePanel"),
  traces: () => import("./components/TracePanel"),
  palette: () => import("./components/CommandPalette"),
  finder: () => import("./components/FileFinder"),
  switcher: () => import("./components/WorkspaceSwitcher"),
  changes: () => import("./components/ChangesDrawer"),
  delegate: () => import("./components/DelegateTranscript"),
  activity: () => import("./components/AgentsPanel"),
};

const Settings = lazy(() => PANELS.settings().then((m) => ({ default: m.Settings })));
const SkillsDrawer = lazy(() =>
  PANELS.skills().then((m) => ({ default: m.SkillsDrawer })),
);
const AgentsDrawer = lazy(() =>
  PANELS.agents().then((m) => ({ default: m.AgentsDrawer })),
);
const McpDrawer = lazy(() => PANELS.mcp().then((m) => ({ default: m.McpDrawer })));
const MemoryDrawer = lazy(() =>
  PANELS.memory().then((m) => ({ default: m.MemoryDrawer })),
);
const PluginsDrawer = lazy(() =>
  PANELS.plugins().then((m) => ({ default: m.PluginsDrawer })),
);
const UsagePanel = lazy(() => PANELS.usage().then((m) => ({ default: m.UsagePanel })));
const TracePanel = lazy(() => PANELS.traces().then((m) => ({ default: m.TracePanel })));
const FileFinder = lazy(() => PANELS.finder().then((m) => ({ default: m.FileFinder })));
const WorkspaceSwitcher = lazy(() =>
  PANELS.switcher().then((m) => ({ default: m.WorkspaceSwitcher })),
);

/** The recent folders before a status has said what they are. */
const NO_FOLDERS: string[] = [];
const CommandPalette = lazy(() =>
  PANELS.palette().then((m) => ({ default: m.CommandPalette })),
);
const ChangesDrawer = lazy(() =>
  PANELS.changes().then((m) => ({ default: m.ChangesDrawer })),
);
const DelegateTranscript = lazy(() =>
  PANELS.delegate().then((m) => ({ default: m.DelegateTranscript })),
);
const AgentsPanel = lazy(() =>
  PANELS.activity().then((m) => ({ default: m.AgentsPanel })),
);

/*
 * The Data pane, deliberately not in `PANELS` either.
 *
 * `PANELS` is warmed at idle because a drawer should open instantly, and every
 * session has drawers. This is a surface most workspaces never have anything
 * to put in — the tab does not exist until a dataset is loaded — so paying to
 * parse it on every launch would be paying for a feature nobody in that
 * session is using. It loads when the tab is first chosen, and the module map
 * answers every switch after that.
 */
const DataPane = lazy(() =>
  import("./components/DataPane").then((m) => ({ default: m.DataPane })),
);

/*
 * The terminal, deliberately not in `PANELS`.
 *
 * Everything above is warmed once the window goes idle, because a drawer is
 * small and opening one should be instant. This is neither: it carries a whole
 * terminal emulator, which is the largest thing the frontend can import, and a
 * session that never opens the dock should never pay to parse it. So it loads
 * on the first ⌃` and not before — and once loaded it stays, because the module
 * map answers the second import.
 */
const TerminalDock = lazy(() =>
  import("./components/TerminalDock").then((m) => ({ default: m.TerminalDock })),
);

/**
 * Reads the panels in once the window has nothing better to do.
 *
 * A dynamic import is answered from the module map the second time, so this
 * costs nothing at the point of use — it only decides *when* the cost is paid.
 * Idle rather than on a timer, and a timeout so a permanently busy window still
 * gets there; `requestIdleCallback` is missing on some WebKit builds, which is
 * what the fallback is for.
 */
function warmPanels() {
  const read = () => Object.values(PANELS).forEach((load) => void load());
  if (typeof requestIdleCallback === "function") {
    requestIdleCallback(read, { timeout: 2_000 });
  } else {
    setTimeout(read, 500);
  }
}

/** How long after a keystroke somebody still counts as typing in the canvas. */
const TYPING_MS = 5_000;

export default function App() {
  // Everything except the transcript, compared field by field.
  //
  // A bare `useStore()` subscribes to the whole store, and the store changes
  // every time a frame of a turn arrives — so the rail, the topbar and the
  // model picker were all redrawn a few dozen times a second to say the same
  // thing. The entries are read where they are drawn instead (`TranscriptPane`,
  // `PinnedPlan`), which leaves this re-rendering when something it actually
  // shows has moved: a turn starting or ending, a session opening, a setting
  // landing. `App.bench.tsx` measures the difference.
  //
  // Listing the fields is safe rather than merely tidy: `store` is typed as
  // what this returns, so reading a field that is not named here is a compile
  // error rather than a value that silently stops updating.
  const store = useStore(
    useShallow((s) => ({
      status: s.status,
      trust: s.trust,
      session: s.session,
      sessions: s.sessions,
      changed: s.changed,
      opening: s.opening,
      wrote: s.wrote,
      noteError: s.noteError,
      noteNotice: s.noteNotice,
      errorIsNotice: s.errorIsNotice,
      busy: s.busy,
      running: s.running,
      unattended: s.unattended,
      stopping: s.stopping,
      resuming: s.resuming,
      queued: s.queued,
      returned: s.returned,
      takeReturned: s.takeReturned,
      interrupted: s.interrupted,
      error: s.error,
      permission: s.permission,
      leaving: s.leaving,
      grantLeaving: s.grantLeaving,
      dismissLeaving: s.dismissLeaving,
      proposals: s.proposals,
      agentProposals: s.agentProposals,
      init: s.init,
      send: s.send,
      retry: s.retry,
      continueInterrupted: s.continueInterrupted,
      away: s.away,
      fork: s.fork,
      forkBefore: s.forkBefore,
      switchHere: s.switchHere,
      unqueue: s.unqueue,
      stop: s.stop,
      resume: s.resume,
      openConversation: s.openConversation,
      remove: s.remove,
      rename: s.rename,
      recheck: s.recheck,
      startSession: s.startSession,
      switchModel: s.switchModel,
      setWorkspace: s.setWorkspace,
      setUnattended: s.setUnattended,
      dismissError: s.dismissError,
      answerPermission: s.answerPermission,
      answerQuestions: s.answerQuestions,
      resolveProposal: s.resolveProposal,
      resolveAgentProposal: s.resolveAgentProposal,
      decideTrust: s.decideTrust,
      datasets: s.datasets,
      refreshDatasets: s.refreshDatasets,
      forgetDataset: s.forgetDataset,
    })),
  );
  const rail = useResizableWidth({ storageKey: "taurus.railWidth", ...RAIL_WIDTH });
  /*
   * Whether the rail is put away. At a laptop's width it is the biggest thing
   * beside the conversation, and with a file open the canvas wants that room
   * more than the list of conversations does. Remembered, as its width is.
   */
  const [railShut, setRailShut] = useState(readRailShut);
  const toggleRail = useCallback(
    () =>
      setRailShut((shut) => {
        keepRailShut(!shut);
        return !shut;
      }),
    [],
  );
  const dock = useResizableHeight({
    storageKey: "taurus.terminalHeight",
    ...TERMINAL_HEIGHT,
  });
  /* Pinned to the right of the centre column, so it widens as the pointer
     moves left — the same sign the Changes panel beside it uses. */
  const canvasPane = useResizableWidth({
    storageKey: "taurus.canvasWidth",
    grow: -1,
    ...CANVAS_WIDTH,
  });
  /* The same edge, and its own width: a rewind is read before it is pressed
     and the paths it lists are as long as the tree they came out of, which is
     not the width anybody wants a file open at. */
  const changesPane = useResizableWidth({
    storageKey: "taurus.changesWidth",
    grow: -1,
    ...CHANGES_WIDTH,
  });
  /**
   * Whether the terminal dock is showing.
   *
   * Unmounted rather than hidden when it is not: hiding it would keep a shell
   * running behind a pane nobody can see, and a laid-out-to-nothing terminal
   * would still be told it is zero columns wide. Closing it ends the shell, the
   * same as closing a terminal window anywhere else.
   */
  const [terminalOpen, setTerminalOpen] = useState(false);
  /**
   * The commands running in the background, and the output of the one on
   * screen.
   *
   * Here rather than in the dock because the dock is unmounted when it is
   * hidden, and the case worth catching is exactly the one where it is: a
   * model that starts a build while the pane is closed. The rail wears the
   * count, and the dock draws the tabs when it opens.
   *
   * `watching` is a job number, or null for the shell's own tab.
   */
  const [jobs, setJobs] = useState<BackgroundJob[]>([]);
  /** The jobs as they are now, for checks that run after a render. */
  const jobsNow = useRef(jobs);
  jobsNow.current = jobs;
  /** The newest address a running command is serving, for ⌘K's Preview. */
  const servingNow = useRef<string | null>(null);
  servingNow.current = [...jobs].reverse().find((job) => job.running && job.url)?.url ?? null;
  const [watching, setWatching] = useState<number | null>(null);
  const [jobOutput, setJobOutput] = useState("");
  /**
   * The pane's place in the watched command's output.
   *
   * A ref because nothing re-renders when it moves — it is an argument to the
   * next poll and not a thing on screen. `check_command` keeps its own, so
   * neither reader empties the buffer for the other; see
   * `crates/taurus-tools/src/jobs.rs`.
   */
  const jobCursor = useRef(0);
  /**
   * Which surface the centre column is showing.
   *
   * A mode rather than a drawer, because the alternative to the conversation
   * here is not something laid *over* it — it is the other thing this window is
   * for. The rail and the composer are outside it and never move, so the
   * conversation is one click away and typing still starts a turn from either
   * side.
   *
   * Falls back to the transcript on its own when the last dataset is forgotten
   * — see the effect below. A mode with nothing behind it is a blank pane and
   * a tab that has gone.
   */
  const [pane, setPane] = useState<Pane>("conversation");
  /** Which dataset the Data pane has open. Held here rather than in the pane
   *  so a card in the transcript can choose one — see `DatasetCard`. */
  const [dataset, setDataset] = useState<string | null>(null);
  /**
   * What is in the Data pane's query box.
   *
   * Up here rather than in the box, because two things outside the box need
   * it. The pane is lazily mounted and thrown away when you switch to the
   * conversation, so half-written SQL would not survive the round trip. And a
   * message sent from the pane carries it — see `onScreen` below.
   */
  const [sql, setSql] = useState("");
  /** Which of the pane's four views is showing. Up here for the same reason
   *  `sql` is, and because a card in the transcript picks it — see
   *  `showQuery`. */
  const [tab, setTab] = useState<DataTab>("columns");
  /**
   * The notebook, which is a whole surface rather than a piece of state.
   *
   * Held here for the reason `sql` is, and harder: the pane is thrown away on
   * every switch to the conversation, and what it holds is a half-typed
   * paragraph rather than a query. See `useNotebook`.
   */
  const notebook = useNotebook({
    wrote: store.wrote,
    busy: store.busy,
    workspace: store.status?.workspace ?? null,
    onError: (message) => store.noteError(message),
  });
  /**
   * A query the transcript has handed to the pane, waiting to be run.
   *
   * An errand with a lifetime of one render: the pane takes it, clears it, and
   * runs it. Held here rather than in the pane because the pane is unmounted
   * every time the conversation is shown, and a marker that went with it would
   * let the same query be run again by merely coming back.
   */
  const [pendingQuery, setPendingQuery] = useState<string | null>(null);
  /**
   * The files open in the canvas, and which is showing. See `canvasTabs`.
   */
  const [canvas, setCanvas] = useState<CanvasTabs | null>(null);
  /**
   * What each open file's tab says.
   *
   * The documents themselves live in their `CanvasSlot`s, which re-render on
   * every keystroke so that this component does not. All `App` needs is this,
   * for the row of tabs and what travels with a message, and it moves only on
   * the edge.
   */
  const [canvasMarks, setCanvasMarks] = useState<Record<string, TabMark | undefined>>({});
  /** When something was last typed in the canvas. */
  const canvasTypedAt = useRef(0);
  const canvasTyped = useCallback(() => {
    canvasTypedAt.current = Date.now();
  }, []);
  const canvasMarksNow = useRef(canvasMarks);
  canvasMarksNow.current = canvasMarks;
  /** Writes what every open file is waiting to write. See `CanvasDeck`. */
  const canvasFlush = useRef<(() => Promise<boolean>) | null>(null);
  /** What is highlighted in the canvas right now. Travels with the next
   *  message; see `onScreenFor`. */
  const [selection, setSelection] = useState<Selection | null>(null);
  /**
   * Something for the composer to say, put there by a button somewhere else.
   *
   * A fresh object every time, including for the same text twice: the composer
   * reacts to it changing, and two identical drafts have to be two events or
   * the second one does nothing.
   */
  const [draft, setDraft] = useState<{ text: string } | null>(null);
  /**
   * Unsent drafts, per conversation, for as long as the window is open.
   *
   * Held here rather than in the composer because the composer is keyed on the
   * conversation and therefore does not outlive one — which is the point. See
   * the park effect in `Composer` for what fills this and why it has to be
   * handed a key rather than reading one.
   *
   * Not persisted. A draft is a sentence somebody is in the middle of, and
   * restoring one across a restart would put words in the box that were typed
   * before whatever made them relevant.
   */
  const [parked, setParked] = useState<Record<string, Parked>>({});
  /** Bumped to put the cursor in the composer. See the prop. */
  const [focusComposer, setFocusComposer] = useState(0);
  /** Presses of the dictation shortcut, for the composer. See `Composer`'s `dictate`. */
  const [dictate, setDictate] = useState(0);
  const [skillsOpen, setSkillsOpen] = useState(false);
  const [agentsOpen, setAgentsOpen] = useState(false);
  const [mcpOpen, setMcpOpen] = useState(false);
  const [pluginsOpen, setPluginsOpen] = useState(false);
  const [memoryOpen, setMemoryOpen] = useState(false);
  const [usageOpen, setUsageOpen] = useState(false);
  const [tracesOpen, setTracesOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [finderOpen, setFinderOpen] = useState(false);
  const [switcherOpen, setSwitcherOpen] = useState(false);
  /**
   * Text a search jump is looking for in the open conversation.
   *
   * Held here rather than in the palette, which is closed by the time the
   * conversation it named has finished loading. Cleared on a timer because a
   * mark that never goes away stops meaning "here" and starts being part of
   * the page — and cleared on the next message for the same reason.
   */
  const [find, setFind] = useState<string | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  /**
   * The tab Settings opens on when a panel sent someone there to change one
   * thing; unset, it opens on the last tab looked at.
   */
  const [settingsTab, setSettingsTab] = useState<SettingsTab | undefined>(undefined);
  /** Swaps the panel that asked for the setting for Settings, on its tab. */
  const openSettingsAt = useCallback((tab: SettingsTab) => {
    setUsageOpen(false);
    setTracesOpen(false);
    setSettingsTab(tab);
    setSettingsOpen(true);
  }, []);
  const [changesOpen, setChangesOpen] = useState(false);
  /**
   * Agent activity shares the column with Changes and the canvas. Whichever
   * of the two panels was opened last has it: opening one shuts the other,
   * so neither is left open underneath with nothing saying so.
   */
  const agentsView = useAgentsView();
  // A number, so the top bar redraws when it changes and not on every word a
  // delegate streams.
  const agentsWorking = useStore(
    (s) =>
      Object.values(s.agents ?? {}).filter(
        (run) => run.finishedAt === undefined && (run.startedAt ?? run.queuedAt) !== undefined,
      ).length,
  );
  const openChanges = () => {
    useAgentsView.getState().close();
    setUsageOpen(false);
    setTracesOpen(false);
    setChangesOpen(true);
  };
  /*
   * Context and Traces dock in the same column, for the same reason: they are
   * read while a turn runs, and as modal drawers they could only be read by
   * dimming the turn they were reporting on. One panel at a time, whichever
   * was opened last, so none is left open underneath with nothing saying so.
   */
  const openUsage = useCallback(() => {
    useAgentsView.getState().close();
    setChangesOpen(false);
    setTracesOpen(false);
    setUsageOpen(true);
  }, []);
  const openTraces = useCallback(() => {
    useAgentsView.getState().close();
    setChangesOpen(false);
    setUsageOpen(false);
    setTracesOpen(true);
  }, []);
  useEffect(() => {
    if (agentsView.open) {
      setChangesOpen(false);
      setUsageOpen(false);
      setTracesOpen(false);
    }
  }, [agentsView.open, agentsView.focus]);
  const activityPane = useResizableWidth({
    storageKey: "taurus.activityWidth",
    grow: -1,
    ...CHANGES_WIDTH,
  });
  /* Context and Traces share one width: they are the same kind of report. */
  /** Bumped each time a turn ends, so a docked report reads again. */
  const [turnsEnded, setTurnsEnded] = useState(0);
  useEffect(() => {
    if (!store.busy) setTurnsEnded((n) => n + 1);
  }, [store.busy]);
  const reportPane = useResizableWidth({
    storageKey: "taurus.reportWidth",
    grow: -1,
    ...CHANGES_WIDTH,
  });
  /**
   * Workspaces whose trust banner has been waved off in this window.
   *
   * Keyed by path rather than a single boolean so switching to another folder
   * asks about that folder. Nothing is written to disk — see `TrustBanner`.
   */
  const [trustDismissed, setTrustDismissed] = useState<string[]>([]);
  // Which delegation's own conversation is open, if any. Held here rather than
  // in the row that offers it: it is a drawer over the whole app, like the
  // others, and a row that unmounted mid-read would take it down with it.
  const [delegate, setDelegate] = useState<{
    session: string;
    agent: string;
  } | null>(null);

  useEffect(() => {
    store.init();
    warmPanels();
    // Intentionally once: init wires the event listeners.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  /*
   * Control-backtick shows and hides the terminal, which is what it does in
   * every other editor a developer has open at the same time.
   *
   * On the window rather than on the dock, because the point of a toggle is
   * that it works when the thing is not there — and once the dock has focus,
   * every other key belongs to the shell inside it. Ctrl on all three
   * platforms, not Cmd: a macOS terminal has always been reached with Control
   * here, and ⌘` is the system's "next window".
   */
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key !== "`" || !e.ctrlKey || e.metaKey || e.altKey) return;
      if (modalOpen()) return;
      e.preventDefault();
      command.current("terminal");
    };
    // ⌃R for the recent folders, as other editors have it. Not from the
    // terminal, where it is the shell's history search.
    const recent = (e: KeyboardEvent) => {
      if (e.key.toLowerCase() !== "r" || !e.ctrlKey || e.metaKey || e.altKey || e.shiftKey) return;
      const target = e.target instanceof HTMLElement ? e.target : null;
      if (target?.closest(".xterm")) return;
      if (modalOpen()) return;
      e.preventDefault();
      command.current("switch");
    };
    window.addEventListener("keydown", key);
    window.addEventListener("keydown", recent);
    return () => {
      window.removeEventListener("keydown", key);
      window.removeEventListener("keydown", recent);
    };
  }, []);

  /*
   * The shortcuts that reach the whole window.
   *
   * Deliberately few. Every one of them is also a row in the palette, wearing
   * the key it answers to — which is how anybody finds out it exists, and why
   * adding a seventh is cheap in a way that adding the first was not.
   *
   * ⌘K opens the palette, and ⌘⇧P is the same door for anybody arriving from
   * an editor that spells it that way. The rest are the three verbs worth
   * reaching without it: a new conversation and settings, both of which
   * every application on the platform binds to these keys already, and ⌘L for
   * the composer — which earns its place differently. It is not a verb at all
   * but a way back: this window has four things that take the keyboard once
   * they have focus, and the box the whole layout is arranged around was the
   * only one of the five that could not be reached without the mouse. ⌘⇧D
   * presses the composer's mic, for the same reason: talking to the window
   * shouldn't start with finding a button.
   *
   * On the window, like the terminal toggle above, and for the same reason:
   * the point of a shortcut is that it works wherever you happen to be. The
   * one place it must not is inside a text box that has a use for the key —
   * which none of these do.
   */
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      // Not behind a panel that has the keyboard: ⌘N under the permission
      // prompt started a conversation nobody could see, and ⌘K over Settings
      // opened a second layer underneath it.
      if (modalOpen()) return;
      // Which command, and whether the menu bar has this exact key — see
      // `leaveToMenu`, which is why the two are decided together.
      let hit: [Command, boolean] | null = null;
      if (isChord(e, "k")) hit = ["palette", true];
      else if (isChord(e, "p") && e.shiftKey) hit = ["palette", false];
      else if (isChord(e, "p")) hit = ["finder", true];
      else if (isChord(e, "n") && !e.shiftKey) hit = ["new", true];
      else if (isChord(e, ",")) hit = ["settings", true];
      else if (isChord(e, "l")) hit = ["composer", true];
      else if (isChord(e, "b") && !e.shiftKey) hit = ["sidebar", true];
      else if (isChord(e, "d") && e.shiftKey) {
        // With Shift, unlike the rest. Plain Ctrl+D is end-of-input to the
        // shell in the terminal dock on Windows and Linux, and a shortcut
        // that took it would close somebody's shell.
        e.preventDefault();
        setDictate((n) => n + 1);
        return;
      }
      if (!hit || leaveToMenu(hit[1])) return;
      e.preventDefault();
      command.current(hit[0]);
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, []);

  // The menu bar's items, on macOS. The same guard as the keys: a menu click
  // while a prompt has the keyboard would open something behind it.
  useEffect(
    () =>
      onMenu((c) => {
        if (modalOpen() && c !== "docs") return;
        command.current(c);
      }),
    [],
  );

  /*
   * Re-asks the questions nothing can push, when the user comes back.
   *
   * Trust is the one that matters: the answer changes when a file appears in a
   * directory nothing is watching — a `git pull` that adds `.taurus/mcp.json`
   * is the case the gate exists for, and it arrives with no event attached to
   * it. Returning to the window is the closest thing to an event there is, and
   * it is precisely when somebody has most likely just been in a terminal.
   *
   * Everything else on screen is pushed, so this is a narrow catch-up rather
   * than a poll: no timer, and nothing happens while the window is not looked
   * at.
   */
  const recheck = store.recheck;
  const busy = store.busy;
  useEffect(() => {
    const ask = () => {
      void recheck();
      // The other thing that changed while the window was not looked at: a
      // skill or an agent written in an editor. Skipped mid-turn, because a
      // turn runs against the catalog and roster it started with — and the
      // turn about to finish refreshes them itself.
      if (!busy) void api.rescanLibrary().catch(() => {});
    };
    window.addEventListener("focus", ask);
    return () => window.removeEventListener("focus", ask);
  }, [recheck, busy]);

  // A new tab is a new stream. Cleared before the poll below re-reads it, so
  // the pane never shows one command's lines under another's heading — the two
  // effects run in the order they are written.
  useEffect(() => {
    jobCursor.current = 0;
    setJobOutput("");
  }, [watching]);

  /**
   * Watches the background commands.
   *
   * Here rather than in the dock because the dock is unmounted while it is
   * hidden — which is exactly when a model starting a forty-minute build is
   * worth noticing.
   *
   * It stops on its own. Nothing can start a background command except a tool
   * call, so an idle window with nothing running polls not slowly but not at
   * all: the loop ends, and a turn beginning re-runs this effect. What it costs
   * while it does run is a lock and a list — see `Jobs::list`.
   */
  useEffect(() => {
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;

    const tick = async () => {
      let running = false;
      try {
        // Nothing is watched while the dock is shut, so a closed window asks
        // only for the roster and never for a quarter megabyte of build log.
        const seen = await api.background(
          terminalOpen ? watching : null,
          jobCursor.current,
        );
        if (!live) return;
        // Kept as it was when it says nothing new. See `sameJobs`.
        setJobs((held) => (sameJobs(held, seen.jobs, terminalOpen) ? held : seen.jobs));
        running = seen.jobs.some((job) => job.running);
        // The command this tab was for is gone — a workspace change forgets
        // them. Back to the shell, which is the tab that is always there.
        if (watching !== null && !seen.jobs.some((job) => job.id === watching)) {
          setWatching(null);
        }
        const arrived = seen.output;
        if (arrived) {
          jobCursor.current = arrived.cursor;
          if (arrived.text || arrived.missed > 0) {
            setJobOutput((held) => extend(held, arrived));
          }
        }
      } catch {
        // The window is on its way out, or the host is between workspaces.
        // The next tick asks again, and there is nothing here worth a message.
      }
      if (!live) return;
      if (!busy && !running && !terminalOpen) return;
      // Fast enough to read a build by while it is on screen, and idle enough
      // to be free when it is not. Text nobody types into does not need the
      // keystroke latency the shell beside it does.
      const every = terminalOpen ? (watching === null ? 1000 : 250) : 2000;
      timer = setTimeout(() => void tick(), every);
    };

    void tick();
    return () => {
      live = false;
      if (timer) clearTimeout(timer);
    };
  }, [busy, terminalOpen, watching]);

  // Settings are the authority; main.tsx only guessed from the last run. Also
  // where following the OS is honoured — while the preference is `system`, a
  // machine that switches at dusk switches the app with it, and the listener is
  // torn down the moment someone picks a side.
  const theme = store.status?.settings.theme;
  /** The brand painting over that palette, resolved by Rust. Null is ours. */
  const custom = store.status?.theme ?? null;
  useEffect(() => {
    if (!theme) return;
    applyTheme(theme, custom);
    return watchSystemTheme(theme, custom);
  }, [theme, custom]);

  /*
   * The native window's own ground, which no stylesheet can reach.
   *
   * It is what shows for the frame before the document paints and in whatever
   * the webview does not cover; `paint_window` sets it at launch from the
   * settings file, and this is the half that moves it when a theme is picked
   * while the app is running. Read back off the document rather than off the
   * theme, because a theme that names no ink inherits the stylesheet's and
   * only the document knows what that resolved to.
   *
   * Guarded on the value rather than on the dependencies: `custom` is a fresh
   * object on every status the window is pushed, and this would otherwise be
   * an IPC call at the end of every turn to set the colour it already is.
   */
  const painted = useRef<string | null>(null);
  useEffect(() => {
    if (!theme) return;
    const ink = currentToken("--lk-ink");
    if (!ink || ink === painted.current) return;
    painted.current = ink;
    void api.setWindowBackground(ink).catch(() => {
      // A window whose edges are the previous palette is a smaller thing than
      // an unhandled rejection, and everything the user is looking at has
      // already been repainted by the effect above.
    });
  }, [theme, custom]);

  const providers = store.status?.providers ?? [];
  const providerId = currentProvider(
    providers,
    store.session?.provider_id,
    store.status?.settings.last_provider,
  );

  const { models, setModels, listedFor } = useProviderModels(providerId);

  // The Data tab disappears with the last dataset, so a window still showing
  // that pane would be left on a surface with no way back to the conversation.
  // Covers forgetting the last one and switching to a folder that has none.
  // Notes is unaffected: that tab is always there, because writing one needs
  // nothing to have happened first.
  useEffect(() => {
    if (store.datasets.length === 0) {
      setPane((was) => (was === "data" ? "conversation" : was));
    }
  }, [store.datasets.length]);

  /**
   * Takes the conversation on screen to another model, or opens one there when
   * there is nothing to take.
   *
   * Both pickers go through here. Neither starts a new conversation any more:
   * the usual reason to reach for one of them is a second opinion on the
   * question just asked, and answering that with a blank transcript meant
   * retyping it. Nothing in the history is provider-shaped, so carrying it
   * across is a matter of saying so — see `switch_model`.
   */
  /*
   * Whether a move to another model or backend is in flight.
   *
   * A switch recreates the session, which is a round trip and a capability
   * lookup. The pickers stayed live through it, so a second change could be
   * made against a session the first was still replacing — and nothing on
   * screen said the first had been heard.
   */
  const [moving, setMoving] = useState(false);
  const moveTo = async (provider: string, model: string) => {
    setMoving(true);
    try {
      await (store.session
        ? store.switchModel(provider, model)
        : store.startSession(provider, model));
    } finally {
      setMoving(false);
    }
  };

  /**
   * Switches provider, which means moving the conversation to that backend's
   * default model — a provider on its own does not answer anything.
   */
  const chooseProvider = async (id: string) => {
    if (id === providerId) return;
    listedFor.current = id;
    setModels(null);
    const config = providers.find((p) => p.id === id);
    try {
      const list = await api.listModels(id);
      // Another provider chosen meanwhile has its own list on the way.
      if (listedFor.current === id) setModels(list);
      // The named default ahead of whatever the backend happened to list
      // first, which is the order `resolve_model` uses for the CLI.
      const first = config?.default_model ?? list[0]?.id;
      if (first) await moveTo(id, first);
    } catch {
      if (listedFor.current === id) setModels("failed");
      // A backend with no model listing is still usable when the config names
      // what to talk to — an Azure APIM route often exposes the chat endpoint
      // and nothing else.
      const named = config?.default_model ?? offered("failed", config)[0]?.id;
      if (named) await moveTo(id, named);
    }
  };

  const provider = providers.find((p) => p.id === providerId);
  const available = offered(models, provider, store.session?.model);
  const workspace = store.status?.workspace ?? null;

  /** The folder dialog, then the switch. */
  const pickWorkspace = async () => {
    const chosen = await open({ directory: true, multiple: false });
    if (typeof chosen === "string") await switchWorkspace(chosen);
  };

  /** Moves the window to `chosen`, from the dialog or the recent folders. */
  const switchWorkspace = async (chosen: string) => {
    // Written now rather than after: once the host has switched, a project
    // note's autosave would land in the new folder's file of the same name.
    // A version still waiting for a choice is kept for this folder.
    await notebook.flush(true);
    // The canvas has the same problem. What it can't write is kept for this
    // folder when the switch reaches it, and said after the switch, because
    // opening the next folder's conversation clears the banner.
    await canvasFlush.current?.();
    const from = workspace;
    await store.setWorkspace(chosen);
    const left = keptIn(from);
    if (left > 0 && from && useStore.getState().status?.workspace !== from) {
      store.noteNotice(
        `Your unsaved version of ${left === 1 ? "a file" : `${left} files`} is kept for when ${basename(from)} is open again, until this window closes.`,
      );
    }
  };

  /*
   * Takes the search mark back off after a while.
   *
   * A mark that never goes away stops meaning "here" and becomes part of the
   * page — and the next thing to happen in a conversation you have just jumped
   * into is usually reading it, not searching it again. Eight seconds is long
   * enough to find the place and short enough that it is gone before it is
   * furniture.
   */
  useEffect(() => {
    if (!find) return;
    const timer = setTimeout(() => setFind(null), 8000);
    return () => clearTimeout(timer);
  }, [find]);

  /** The latest `newConversation`, for the window shortcut. See the effect. */
  const start = useRef(() => {});
  /*
   * Every window-wide command, in one place. The keyboard handlers and the
   * macOS menu bar both call this (see `lib/commands.ts`), through a ref so
   * that the listeners, registered once, always reach the current one.
   */
  const command = useRef<(c: Command) => void>(() => {});
  command.current = (c: Command) => {
    switch (c) {
      case "palette":
        return setPaletteOpen(true);
      case "finder":
        return setFinderOpen(true);
      case "new":
        return start.current();
      case "settings":
        return setSettingsOpen(true);
      case "composer":
        return setFocusComposer((n) => n + 1);
      case "sidebar":
        return toggleRail();
      case "terminal":
        return setTerminalOpen((open) => !open);
      case "switch":
        return setSwitcherOpen(true);
      case "docs":
        return openLink(DOCS_URL);
    }
  };
  /**
   * The latest `pickWorkspace` and `chooseTheme`, for the palette.
   *
   * Filled in where `chooseTheme` is defined, further down: the palette's list
   * is built before that line runs, and reading the function itself there
   * would be reading it before it exists.
   */
  const latest = useRef<{
    pickWorkspace: () => Promise<void>;
    switchWorkspace: (path: string) => Promise<void>;
    chooseTheme: (next: Theme) => Promise<void>;
  } | null>(null);

  const newConversation = () => {
    const model =
      store.session?.model ?? provider?.default_model ?? available[0]?.id;
    if (providerId && model) return store.startSession(providerId, model);
    // Nothing to start a conversation with yet; the place to fix that is here.
    setSettingsOpen(true);
  };
  start.current = newConversation;

  // The listing entry rather than the session: a title is a fact about the
  // transcript, and a conversation with no entry has none of either yet.
  /*
   * How many skills and agents there are, as one value to notice moving.
   *
   * The `/` menu is a snapshot of the last scan, and this is what tells it the
   * scan has been redone: a rescan that found something new emits a status with
   * a different count, and the composer re-reads the namespace off the back of
   * it. Counting rather than comparing the lists themselves because the counts
   * are already on screen — the rail draws both — and a menu that refreshed on
   * an unchanged catalog would refetch on every status.
   */
  const library = `${store.status?.skill_count ?? 0}:${store.status?.agent_count ?? 0}`;

  // The folders opened before, and why switching to one can't happen now. The
  // same rule the rail's button keeps, and the backend's.
  const recentFolders = store.status?.settings.recent_workspaces ?? NO_FOLDERS;
  const switchBlocked =
    store.busy || store.running.length > 0
      ? "Stop the running turn before switching workspace"
      : null;

  // What the two reading-aloud commands say and whether Stop can run.
  const readAloud = store.status?.settings.speech?.read_aloud ?? false;
  const speaking = useSpeech((s) => s.speaking);

  /**
   * Everything the palette can do.
   *
   * One list, and it is the only place any of these is written down as a
   * *thing you can do* rather than as a button somewhere. That is what makes
   * it worth building: a drawer reachable only from a row in the rail is
   * discoverable by scanning the rail, and this makes the same drawer
   * reachable by naming it — including by a name it does not wear, which is
   * what `keywords` is for.
   *
   * `unavailable` rather than filtering: a command that disappears when it
   * cannot run teaches that it does not exist, and one that says why teaches
   * what it needs.
   */
  const hasData = store.datasets.length > 0;
  const actions = useMemo<Action[]>(
    () => [
      {
        id: "new",
        label: "New conversation",
        group: "Do",
        keywords: "start chat session",
        shortcut: chord("N"),
        run: () => start.current(),
      },
      {
        id: "stop",
        label: "Stop this turn",
        group: "Do",
        keywords: "cancel interrupt halt",
        unavailable: store.busy ? undefined : "Nothing is running",
        run: store.stop,
      },
      {
        id: "compose",
        label: "Write a message",
        group: "Do",
        keywords: "composer box type focus prompt reply ask",
        shortcut: chord("L"),
        run: () => setFocusComposer((n) => n + 1),
      },
      {
        id: "dictate",
        label: "Dictate a message",
        group: "Do",
        keywords: "voice speak microphone mic talk speech transcribe",
        shortcut: DICTATE_SHORTCUT,
        run: () => setDictate((n) => n + 1),
      },
      {
        id: "read-aloud",
        // A setting, so it says it turns something on or off. "Stop reading
        // replies aloud" sat beside "Stop reading", which silences one reply,
        // and the two differed by two words.
        label: readAloud ? "Turn off reading replies aloud" : "Read replies aloud",
        group: "Do",
        keywords: "voice speak speech say tts listen hear audio",
        unavailable: store.status ? undefined : "Still loading",
        run: () => {
          const speech = useStore.getState().status?.settings.speech;
          if (!speech) return;
          void api
            .saveSpeechSettings({ ...speech, read_aloud: !speech.read_aloud })
            .catch((e) => useSpeech.setState({ failed: String(e) }));
        },
      },
      {
        id: "stop-reading",
        label: "Stop reading",
        group: "Do",
        keywords: "voice speech quiet silence mute hush",
        shortcut: "esc",
        unavailable: speaking ? undefined : "Nothing is being read",
        run: () => useSpeech.getState().stop(),
      },
      {
        id: "find-file",
        label: "Go to file",
        group: "Do",
        keywords: "open find search file canvas editor",
        shortcut: chord("P"),
        run: () => setFinderOpen(true),
      },
      {
        id: "workspace-switch",
        label: "Switch workspace",
        group: "Do",
        keywords: "recent folder project directory open",
        shortcut: SWITCH_SHORTCUT,
        run: () => setSwitcherOpen(true),
      },
      {
        id: "workspace",
        label: "Open another workspace…",
        group: "Do",
        keywords: "workspace folder project directory switch",
        run: () => void latest.current?.pickWorkspace(),
      },
      // The centre tabs, which the palette's list of panels left out.
      {
        id: "pane-conversation",
        label: "Conversation",
        group: "Panels",
        keywords: "transcript chat messages",
        run: () => setPane("conversation"),
      },
      {
        id: "pane-notes",
        label: "Notes",
        group: "Panels",
        keywords: "notebook markdown write project global",
        run: () => setPane("notes"),
      },
      {
        id: "pane-data",
        label: "Data",
        group: "Panels",
        keywords: "dataset query sql table csv",
        unavailable: hasData ? undefined : "No dataset in this conversation yet",
        run: () => setPane("data"),
      },
      {
        id: "terminal",
        label: "Terminal",
        group: "Panels",
        keywords: "shell console command line",
        shortcut: TERMINAL_SHORTCUT,
        run: () => setTerminalOpen((open) => !open),
      },
      {
        id: "activity",
        label: "Agent activity",
        group: "Panels",
        keywords: "delegates subagents sub-agents workers parallel tree running spawn",
        unavailable: store.session ? undefined : "No conversation open",
        run: () => useAgentsView.getState().show(),
      },
      {
        id: "sidebar",
        label: railShut ? "Show the sidebar" : "Hide the sidebar",
        group: "Panels",
        keywords: "rail conversations list collapse fold room wider canvas",
        shortcut: chord("B"),
        run: toggleRail,
      },
      {
        id: "preview",
        label: "Preview a local server",
        group: "Panels",
        keywords: "browser localhost dev server vite page web app ui",
        // What a running command is serving, newest first; Vite's default
        // port when nothing has said. Read when it runs, through `latest`'s
        // reason: this list is built long before the palette opens.
        run: () => linkTo.current(`${PREVIEW_PREFIX}${servingNow.current ?? "http://localhost:5173/"}`, null),
      },
      {
        id: "changes",
        label: "Changes",
        group: "Panels",
        keywords: "diff undo rewind revert commit git",
        unavailable: store.session ? undefined : "No conversation open",
        run: openChanges,
      },
      {
        id: "context",
        label: "Context",
        group: "Panels",
        keywords: "usage tokens cost window budget spent",
        run: openUsage,
      },
      {
        id: "traces",
        label: "Traces",
        group: "Panels",
        keywords:
          "telemetry otel opentelemetry latency slow timing duration spans waterfall performance",
        run: openTraces,
      },
      {
        id: "skills",
        label: "Skills",
        group: "Panels",
        keywords: "procedures library",
        run: () => setSkillsOpen(true),
      },
      {
        id: "agents",
        label: "Agents",
        group: "Panels",
        keywords: "sub-agents delegates",
        run: () => setAgentsOpen(true),
      },
      {
        id: "memory",
        label: "Memory",
        group: "Panels",
        keywords: "notes remembered",
        run: () => setMemoryOpen(true),
      },
      {
        id: "plugins",
        label: "Plugins",
        group: "Panels",
        keywords: "install bundle claude extensions",
        run: () => setPluginsOpen(true),
      },
      {
        id: "mcp",
        label: "MCP servers",
        group: "Panels",
        keywords: "tools servers connections",
        run: () => setMcpOpen(true),
      },
      {
        id: "settings",
        label: "Settings",
        group: "Panels",
        keywords: "providers keys model preferences",
        shortcut: chord(","),
        run: () => setSettingsOpen(true),
      },
      ...(["dark", "light", "system"] as const).map((next) => ({
        id: `theme-${next}`,
        label: `Theme: ${next}`,
        group: "Panels",
        keywords: "appearance colour color",
        // The one already in force is offered and does nothing rather than
        // being left out, so the list of three does not change shape
        // depending on which is on.
        unavailable: theme === next ? "Already in use" : undefined,
        run: () => void latest.current?.chooseTheme(next),
      })),
      // One row per recent folder, so its name alone gets you there.
      ...recentFolders
        .filter((path) => path !== workspace)
        .map<Action>((path) => ({
          id: `workspace:${path}`,
          label: `Switch to ${basename(path)}`,
          group: "Workspaces",
          keywords: `workspace folder project recent ${path}`,
          unavailable: switchBlocked ?? undefined,
          run: () => void latest.current?.switchWorkspace(path),
        })),
    ],
    // Rebuilt when whether each one can run changes. What each one does is
    // read at the moment it runs, through `start` and `latest`: this list is
    // built long before the palette opens, and a handler held from then would
    // start a conversation against the model list as it stood before the
    // models arrived, or paint with the custom theme that was in force then.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [store.busy, store.session, theme, readAloud, speaking, recentFolders, workspace, switchBlocked, railShut, toggleRail, hasData],
  );

  /**
   * Opens a conversation a search named, and marks what it was found for.
   *
   * Resuming is asynchronous and the mark is not: `find` is set first so the
   * transcript is already looking for it as the entries arrive, rather than
   * scrolling to the bottom and then jumping.
   */
  const openFound = (id: string, text: string | null) => {
    setFind(text);
    if (id !== store.session?.id) void store.openConversation(id);
  };

  const listed = store.sessions.find((s) => s.id === store.session?.id);
  const title = listed?.title || "New conversation";

  /**
   * The same two steps `ThemePicker` takes, because the rail row and the
   * Settings pills set one preference between them: paint immediately, so the
   * click is answered by the screen it changed, then write.
   *
   * There is no third step any more. The settings file is still the authority
   * on which theme is in force, and what it now says arrives on `EVENT_STATUS`
   * — which is what the effect above repaints from.
   */
  const chooseTheme = async (next: Theme) => {
    const was = theme;
    applyTheme(next, custom);
    // Every caller fires and forgets, so a failed write looked applied and
    // then reverted on the next status. Put the screen back and say so.
    try {
      await api.setTheme(next);
    } catch (e) {
      applyTheme(was ?? "system", custom);
      store.noteError(`Could not save the theme: ${String(e)}`);
    }
  };
  latest.current = { pickWorkspace, switchWorkspace, chooseTheme };

  /** Opens a dataset in the Data pane, from a card in the transcript. */
  const showDataset = (name: string) => {
    setDataset(name);
    setPane("data");
  };

  /**
   * Takes a query the model ran to the pane and asks it again there.
   *
   * The trip out of the conversation, and the only one that changes what the
   * pane is doing rather than just what it is looking at. Four things at once
   * because they are one intention: the SQL in the box, the box on screen, the
   * pane in front, and the query run — leaving any of them out would put
   * somebody one click from the thing they clicked for.
   */
  const showQuery = (next: string) => {
    setSql(next);
    setTab("query");
    setPane("data");
    setPendingQuery(next);
  };

  /**
   * Opens a file in the canvas beside the conversation.
   *
   * The trip out of a transcript card, and also what the `open_file` tool's
   * announcement runs. Deliberately does *not* switch panes: the canvas is a
   * split, so opening a file leaves whatever was in the middle column where it
   * was — which is the whole difference between this and the Data pane.
   */
  const showDocument = (path: string, lines: LineRange | null, quietly = false) => {
    const mark = canvasMarksNow.current;
    setCanvas((now) =>
      // A preview's path is an address, which `samePath` would mangle.
      openTab(now, isPreviewTab(path) ? path : samePath(path, workspace), lines ? { from: lines.from, to: lines.to } : null, {
        quietly,
        keep: (open) => !!mark[open]?.unsaved || !!mark[open]?.trouble,
      }),
    );
  };

  /*
   * A transcript card's Open. A preview card is drawn before
   * `open_preview` decides, so a refused call has one too, and the card's
   * button holds the same rule the tool does: the page has to be one a
   * command here is serving now.
   */
  const openFromCard = (path: string, lines: LineRange | null) => {
    if (isPreviewTab(path) && !servedBy(jobsNow.current, previewTabUrl(path))) {
      store.noteError(
        `Nothing here is serving ${hostOf(previewTabUrl(path))} now. Start the dev server, then preview it from its command in the terminal dock.`,
      );
      return;
    }
    showDocument(path, lines);
  };

  /*
   * Puts away whatever has the side column, so the canvas has it. Every way
   * of bringing a tab forward goes through here: a panel left open over the
   * canvas would hide the tab it brought, and a look waits for its tab to show.
   * The setters and the store are the same on every render, so a stale copy of
   * this is still right.
   */
  const giveCanvasTheColumn = () => {
    setSkillsOpen(false);
    setAgentsOpen(false);
    setChangesOpen(false);
    useAgentsView.getState().close();
  };

  /*
   * A link to a file, from an answer, a README in the canvas or anything else
   * drawn from Markdown. The same trip as the finder's: whatever had the side
   * column gives it to the canvas, because the file is what was asked for.
   * Through a ref so the context's value never changes and no block of
   * Markdown re-renders because App did.
   */
  const linkTo = useRef<(path: string, lines: LineRange | null) => void>(() => {});
  linkTo.current = (path, lines) => {
    giveCanvasTheColumn();
    showDocument(path, lines);
  };
  const openFromLink = useCallback(
    (path: string, lines: LineRange | null) => linkTo.current(path, lines),
    [],
  );

  /*
   * The model looking at the preview.
   *
   * At the tab in front if it's a preview, or the last one used. Brought to
   * the front first, with whatever had the column put away: the model looks at
   * what the person sees, so what it reports is something they can check.
   */
  const canvasNow = useRef(canvas);
  canvasNow.current = canvas;
  useEffect(() => {
    const look = async (request: LookRequest) => {
      const now = canvasNow.current;
      const tab =
        now && isPreviewTab(now.active)
          ? now.active
          : now?.tabs
              .filter((t) => isPreviewTab(t.path))
              .sort((a, b) => b.used - a.used)[0]?.path;
      const looker = tab ? lookerFor(tab) : undefined;
      if (!tab || !looker) {
        void api.previewLookAnswer(
          request.id,
          null,
          "No preview is open. Open the page with open_preview first.",
        );
        return;
      }
      giveCanvasTheColumn();
      setCanvas((c) => c && showTab(c, tab));
      try {
        void api.previewLookAnswer(request.id, await looker(request), null);
      } catch (e) {
        void api.previewLookAnswer(request.id, null, e instanceof Error ? e.message : String(e));
      }
    };
    // One look at a time. Two at once (the model can call tools in parallel)
    // would each set a width and both photograph whichever landed last, each
    // labelled with the width it asked for.
    let queue = Promise.resolve();
    const off = api.onPreviewLook((request) => {
      queue = queue.then(() => look(request));
    });
    return () => {
      void off.then((unlisten) => unlisten());
    };
  }, []);

  const closeDocument = useCallback((path: string) => {
    setCanvas((now) => now && closeTab(now, path));
    setCanvasMarks(({ [path]: _closed, ...rest }) => rest);
  }, []);
  const showTabOf = useCallback((path: string) => {
    setCanvas((now) => now && showTab(now, path));
  }, []);
  const nameDocument = useCallback((path: string, shown: string) => {
    setCanvas((now) => now && nameTab(now, path, shown));
  }, []);
  const markDocument = useCallback((path: string, mark: TabMark) => {
    setCanvasMarks((all) => {
      const was = all[path];
      return was?.unsaved === mark.unsaved && was?.trouble === mark.trouble
        ? all
        : { ...all, [path]: mark };
    });
  }, []);

  /*
   * Open files belong to a folder, where the same path is a different file.
   *
   * Swapped in an effect and not during the render, so the slots first hear the
   * new folder while still mounted: that's how they know what's typed in them
   * can't be written here, and keep it instead.
   */
  const tabsByFolder = useRef(new Map<string, CanvasTabs>());
  /** The folder `canvas` holds the tabs of. `null` to begin with, so the first
   *  folder to open counts as a switch and gets its tabs back. */
  const tabsFolder = useRef<string | null>(null);
  /*
   * Kept on this machine as they change, so a restart opens them again. Before
   * the switch below, so on the render where both run it still files the tabs
   * under the folder they belong to. Not on `workspace`: the render that
   * switches folder still holds the old folder's tabs.
   */
  useEffect(() => {
    if (tabsFolder.current) rememberTabs(tabsFolder.current, canvas);
  }, [canvas]);
  useEffect(() => {
    const from = tabsFolder.current;
    if (from === workspace) return;
    tabsFolder.current = workspace;
    setCanvas((now) => {
      if (from) {
        if (now) tabsByFolder.current.set(from, now);
        else tabsByFolder.current.delete(from);
      }
      if (!workspace) return null;
      return tabsByFolder.current.get(workspace) ?? recallTabs(workspace);
    });
    setCanvasMarks({});
  }, [workspace]);

  /**
   * Opens a skill, agent or brief in the canvas, from a library drawer.
   *
   * Closes the drawer, which would otherwise sit over the file it just
   * opened, and Changes, which takes the column the canvas needs. A file
   * outside the workspace is reachable here only because it is one a drawer
   * listed — see `taurus_host::library::editable_roots`.
   */
  const openLibraryFile = (path: string) => {
    setSkillsOpen(false);
    setAgentsOpen(false);
    setChangesOpen(false);
    showDocument(path, null);
  };

  /**
   * Opens a note in the notes pane, from a card in the transcript.
   *
   * Switches panes, unlike `showDocument`, because the notes pane replaces the
   * transcript rather than sitting beside it — and this is the person pressing
   * **Open**, which is the one case where changing what fills the screen is the
   * thing that was asked for. The tool that drew the card does not do this.
   */
  const showNote = (scope: Which["scope"], name: string) => {
    setPane("notes");
    notebook.choose({ scope, kind: "note", name });
  };

  /*
   * The model's own request to open something.
   *
   * An errand from the store, taken once. Not cleared afterwards — clearing it
   * would mean a write per turn to undo a write per turn — so this keys off
   * the counter instead, which is what makes "open it again, at line 90" move
   * the view a second time.
   */
  const opening = store.opening;
  useEffect(() => {
    if (!opening) return;
    // Not pulled out from under somebody typing in another file. The tab appears
    // beside theirs, and pointing into the file they're in still moves the view.
    // Typed lately rather than focused: the model pointing at lines focuses the
    // editor itself, so focus would have kept its next file behind its last.
    const typing = Date.now() - canvasTypedAt.current < TYPING_MS;
    if (!isPreviewTab(opening.path)) {
      showDocument(opening.path, opening.lines, typing);
      return;
    }
    // A page the model opens has to be one a command here is serving,
    // the rule `open_preview` holds it to. That check runs after this
    // announcement does, so the window holds it too. Given a moment, because
    // the job list is polled and the address it reported may not be in it yet.
    let gone = false;
    void (async () => {
      const url = previewTabUrl(opening.path);
      for (let waited = 0; waited <= 3000 && !gone; waited += 250) {
        if (servedBy(jobsNow.current, url)) {
          showDocument(opening.path, null, typing);
          return;
        }
        await wait(250);
      }
    })();
    return () => {
      gone = true;
    };
    // Only the counter. The path and the lines are read through the closure,
    // and depending on them would re-open the file every time this component
    // re-rendered with the same errand still sitting there.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [opening?.at]);

  /**
   * Puts a sentence in the composer without sending it.
   *
   * The trip the other way, and the pane's only route into a turn besides
   * typing. Nothing is sent: every one of these drafts is the first half of a
   * question, and the second half is the bit only the person knows.
   *
   * Stable, because the transcript hands it to every turn and the canvas takes
   * it too. `Transcript` holds its callbacks steady itself, so this is not what
   * keeps the turns still — it is what keeps the next reader from wondering.
   */
  const ask = useCallback((text: string) => setDraft({ text }), []);

  /**
   * Takes a conversation's unsent draft as the composer for it goes away.
   *
   * Stable, because the composer registers it once at mount and calls it once
   * at teardown. Empty drafts are dropped rather than stored: the map is keyed
   * by every conversation ever opened in this window, and filling it with
   * blanks would make "is there something parked here" a question about the
   * value rather than the key.
   */
  /** Which conversation the composer is typing at. `"none"` before there is
   *  one, so the key is a string and the map needs no special case. */
  const sessionKey = store.session?.id ?? "none";

  /**
   * Which of the two right-hand panels is showing, if either.
   *
   * Derived rather than held, so the two cannot disagree: opening Changes with
   * a file already open needs no bookkeeping beyond this line, and closing it
   * puts the file back because the file never went anywhere. See the slot in
   * `main` for why there is only one.
   */
  const side: "changes" | "activity" | "usage" | "traces" | "canvas" | null =
    changesOpen && store.session
      ? "changes"
      : agentsView.open && store.session
        ? "activity"
        : usageOpen
          ? "usage"
          : tracesOpen
            ? "traces"
            : canvas
              ? "canvas"
              : null;

  /**
   * Sends a message that was typed ahead and then not fired, because the turn
   * in front of it broke or was stopped.
   *
   * The queue drains itself after a clean turn; this is the hand-operated
   * half, and it exists so that the alternative to an automatic resend is one
   * click rather than retyping the sentence.
   */
  const setUnattended = (unattended: boolean) => void store.setUnattended(unattended);

  const sendQueued = () => {
    const held = store.queued;
    if (!held) return;
    store.unqueue();
    void store.send(held.text, held.images, held.onScreen);
  };

  const park = useCallback((key: string, held: Parked) => {
    setParked((all) => {
      const empty = !held.text.trim() && held.images.length === 0;
      if (empty && !(key in all)) return all;
      if (empty) {
        const { [key]: _gone, ...rest } = all;
        return rest;
      }
      return { ...all, [key]: held };
    });
  }, []);

  // A message the store took from the box and couldn't start — see
  // `returned` — goes back where it was typed: into the box if that
  // conversation is still on screen, and otherwise onto its parked draft,
  // ahead of anything already there, for when it is opened again.
  const returned = store.returned;
  const takeReturned = store.takeReturned;
  useEffect(() => {
    if (!returned) return;
    takeReturned();
    if (returned.sessionId === sessionKey) {
      setDraft({ text: returned.text });
      return;
    }
    setParked((all) => {
      const was = all[returned.sessionId];
      return {
        ...all,
        [returned.sessionId]: {
          text: was?.text.trim() ? `${returned.text}\n\n${was.text}` : returned.text,
          images: [...returned.images, ...(was?.images ?? [])],
        },
      };
    });
  }, [returned, takeReturned, sessionKey]);

  /** Whichever dataset the pane is actually showing — see `DataPane`, which
   *  falls back to the first rather than being open on nothing. */
  const showing =
    store.datasets.find((d) => d.name === dataset) ?? store.datasets[0] ?? null;

  /**
   * What travels with a message sent from the Data pane.
   *
   * `null` from the transcript, which is most messages: a question asked while
   * reading a conversation is about the conversation, and a paragraph about a
   * dataset nobody mentioned would be the app talking over the user.
   *
   * It reaches the model and not the transcript — the same split a `/command`
   * expansion makes. See `taurus_host::onscreen`, which explains why and what
   * it costs. What keeps that from being invisible context is the chip on the
   * composer: it is on screen, next to the box, while the message is typed.
   */
  const onScreen = onScreenFor(
    pane,
    showing,
    sql,
    // A page in front is not a file on screen. Telling the model about
    // the page is a later step; naming it as a file would send it reading one.
    canvas && !isPreviewTab(canvas.active) ? {
      // The file on screen and no other. A tab behind it isn't what "this" means.
      path:
        canvas.tabs.find((tab) => tab.path === canvas.active)?.shown ?? canvas.active,
      selection,
      // Nearly always false — the canvas saves a moment after typing stops.
      // What it catches is the conflict, where the screen and the disk hold
      // different things until somebody decides.
      unsaved: !!canvasMarks[canvas.active]?.unsaved,
    } : null,
    notebook.onScreen,
  );

  /*
   * The rail's props, held steady.
   *
   * The rail is memoized, and a memo compares what it is handed: a function
   * written inline or an object built here would be new on every render of
   * `App`, and redraw the rail each time to say the same thing.
   */
  const railMcp = useMemo(
    () => mcpCounts(store.status?.mcp_servers),
    [store.status?.mcp_servers],
  );
  const railProviderCount = store.status?.providers.length;
  const railHealth = useMemo(
    () => health(railProviderCount, providerId, models),
    [railProviderCount, providerId, models],
  );
  const railBrand = useMemo(
    () =>
      custom && (custom.wordmark !== null || custom.logo !== null)
        ? { name: custom.name, wordmark: custom.wordmark, logo: custom.logo }
        : null,
    [custom],
  );
  const railJobs = jobs.filter((job) => job.running).length;
  const railPickWorkspace = useCallback(() => setSwitcherOpen(true), []);
  const railNew = useStable(newConversation);
  const railTheme = useStable(chooseTheme);
  const railSkills = useCallback(() => setSkillsOpen(true), []);
  const railAgents = useCallback(() => setAgentsOpen(true), []);
  const railMemory = useCallback(() => setMemoryOpen(true), []);
  const railPlugins = useCallback(() => setPluginsOpen(true), []);
  const railUsage = openUsage;
  const railTraces = openTraces;
  const railMcpDrawer = useCallback(() => setMcpOpen(true), []);
  const railTerminal = useCallback(() => setTerminalOpen((open) => !open), []);
  const railSettings = useCallback(() => setSettingsOpen(true), []);

  const forgetDataset = (name: string) => void store.forgetDataset(name);

  return (
    <FileLinks.Provider value={openFromLink}>
      <div className="app" data-rail-shut={railShut || undefined}>
        {!railShut && (
          <Rail
            width={rail.size}
            workspace={workspace}
            sessions={store.sessions}
            running={store.running}
            currentId={store.session?.id}
            changedCount={store.changed.length}
            branch={store.status?.branch ?? null}
            busy={store.busy}
            skillCount={store.status?.skill_count ?? null}
            agentCount={store.status?.agent_count ?? null}
            noteCount={store.status?.note_count ?? null}
            mcp={railMcp}
            health={railHealth}
            theme={theme ?? "system"}
            brand={railBrand}
            onPickWorkspace={railPickWorkspace}
            onNew={railNew}
            onOpen={store.openConversation}
            onDelete={store.remove}
            onTheme={railTheme}
            onSkills={railSkills}
            onAgents={railAgents}
            onMemory={railMemory}
            onPlugins={railPlugins}
            onUsage={railUsage}
            onTraces={railTraces}
            onMcp={railMcpDrawer}
            jobsRunning={railJobs}
            onTerminal={railTerminal}
            onSettings={railSettings}
          />
        )}

        {!railShut && <ResizeHandle pane={rail} label="Rail width" />}

        <div className="pane">
          {/* The window is dragged by its header, now that the platform's
              title bar is gone on macOS. Only the header and the spacer in
              it: a drag region is the element itself, never its children, so
              every control in here still takes its own clicks. */}
          <header className="topbar" data-tauri-drag-region>
            <button
              className="pane-toggle"
              onClick={toggleRail}
              aria-expanded={!railShut}
              aria-label={railShut ? "Show the sidebar" : "Hide the sidebar"}
              data-tip={`${railShut ? "Show the sidebar" : "Hide the sidebar"} (${chord("B")})`}
            >
              <ListPaneIcon size={14} />
            </button>
            <ConversationTitle
              title={title}
              // Only once there is a transcript to write a name into, which there
              // is from the moment the first question is asked.
              renamable={listed !== undefined}
              onRename={(next) => listed && store.rename(listed.id, next)}
            />

            {store.session && !store.session.native_tools && (
              <span
                className="tag warn"
                tabIndex={0}
                data-tip="This model has no built-in tool calling; Taurus prompts for it instead."
              >
                prompted tools
              </span>
            )}

            <div className="spacer" data-tauri-drag-region />


            {/* Only while there's something to watch. Delegates working in the
                background, or two side by side, are otherwise one line each
                inside a folded run of tool calls. */}
            {store.session && agentsWorking > 0 && (
              <button
                className="chip"
                data-tip="What each delegate is doing"
                onClick={() => agentsView.show()}
              >
                <span className="dot warn" />
                {agentsWorking === 1 ? "1 agent working" : `${agentsWorking} agents working`}
              </button>
            )}

            {store.session && (
              <button
                className="chip"
                data-tip="Files this conversation changed, and the way back"
                onClick={openChanges}
              >
                <span className={`dot${store.changed.length > 0 ? " accent" : ""}`} />
                {store.changed.length > 0
                  ? `${plural(store.changed.length, "file")} changed`
                  : "No file changes"}
              </button>
            )}
          </header>

          {/* Drawn above the pane rather than in the topbar: the topbar names the
              conversation, and that does not change when the
              centre column does.

              Notes is always here and Data only once a dataset is loaded, and the
              difference is not an inconsistency. A dataset arrives because a tool
              put it there, so before that happens the Data tab is a tab with
              nothing behind it — the rule the composer's `/` hint and the rail's
              MCP badge follow. A note needs nothing to have happened first: the
              tab *is* how you write the first one, and hiding it until one exists
              would hide the only door into the room. */}
          <TabList
            label="View"
            className="pane-switch"
            layout={`${pane}|${notebook.pages?.length ?? 0}|${store.datasets.length}`}
          >
            <Tab selected={pane === "conversation"} onSelect={() => setPane("conversation")}>
              Conversation
            </Tab>
            <Tab selected={pane === "notes"} onSelect={() => setPane("notes")}>
              Notes
              {notebook.pages !== null && notebook.pages.length > 0 && (
                <Count>{notebook.pages.length}</Count>
              )}
            </Tab>
            {store.datasets.length > 0 && (
              <Tab selected={pane === "data"} onSelect={() => setPane("data")}>
                Data
                <Count>{store.datasets.length}</Count>
              </Tab>
            )}
          </TabList>

          <main>
            {/* The centre column, which the canvas sits beside rather than over.
                A split and not a third tab: see `Canvas`, and see the Data pane
                above for the experiment that argued it. */}
            <div className="pane-split">
            {pane === "notes" ? (
              <NotesPane
                notebook={notebook}
                onAsk={ask}
                hasWorkspace={!!workspace}
              />
            ) : pane === "data" ? (
              <Boundary label="The Data pane">
                <Suspense fallback={<div className="data-pane" />}>
                  <DataPane
                    datasets={store.datasets}
                    selected={dataset}
                    onSelect={setDataset}
                    onForget={forgetDataset}
                    onRan={() => void store.refreshDatasets()}
                    tab={tab}
                    onTab={setTab}
                    sql={sql}
                    onSql={setSql}
                    pending={pendingQuery}
                    onPendingRun={() => setPendingQuery(null)}
                    onAsk={ask}
                  />
                </Suspense>
              </Boundary>
            ) : (
              <TranscriptPane
                conversationId={store.session?.id}
                busy={store.busy}
                stopping={store.stopping}
                pending={store.resuming}
                onAnswer={store.answerQuestions}
                onOpenDelegate={setDelegate}
                onOpenDataset={showDataset}
                onOpenDocument={openFromCard}
                onOpenNote={showNote}
                onRunQuery={showQuery}
                find={find}
                onRetry={async () => {
                  await canvasFlush.current?.();
                  await store.retry();
                }}
                // Not an edit in place — see the prop. It arrives in the box the
                // way every other offered sentence does, added to whatever is
                // already there rather than replacing it.
                onEditPrompt={ask}
                // The edit that rewrites nothing: a new conversation from just
                // before the question, with the question in its box. Not under
                // a running turn, and not from a branch whose files are set
                // aside, both of which the backend refuses.
                onForkPrompt={
                  store.busy || store.away
                    ? undefined
                    : async (turn, text) => {
                        try {
                          await store.forkBefore(store.session!.id, turn);
                          setDraft({ text });
                        } catch (e) {
                          useStore.setState({ error: String(e) });
                        }
                      }
                }
                empty={
                  <FirstRun
                    workspace={workspace}
                    ready={!!store.session}
                    health={health(store.status?.providers.length, providerId, models)}
                    onPickWorkspace={pickWorkspace}
                    onSettings={() => openSettingsAt("models")}
                    onSuggest={ask}
                  />
                }
              />
            )}

            {/* Kept out of the Data pane. A proposal is about the conversation
                that raised it, and answering one from a screen that does not
                show it would be approving something you cannot read. */}
            {pane === "conversation" &&
              (store.proposals.length > 0 ||
              store.agentProposals.length > 0) && (
              <div className="proposals">
                {store.proposals.map((p) => (
                  <SkillProposalCard
                    key={p.id}
                    proposal={p}
                    onResolve={(approve, target, edited) =>
                      store.resolveProposal(p.id, approve, target, edited)
                    }
                  />
                ))}
                {store.agentProposals.map((p) => (
                  <AgentProposalCard
                    key={p.id}
                    proposal={p}
                    onResolve={(approve, target, edited) =>
                      store.resolveAgentProposal(p.id, approve, target, edited)
                    }
                  />
                ))}
              </div>
            )}
            </div>

            {/*
              * One column beside the conversation, and two things that want it.
              *
              * Changes wins while it is open, and the canvas is hidden rather
              * than closed — every piece of state a file being edited has lives
              * in `CanvasSlot`, which stays mounted while the file is open, so it
              * comes back with its unsaved typing and
              * its scroll position when Changes is shut again. Closing it for
              * real would be the app throwing away work to make room for a
              * panel.
              *
              * Not a third column. At the width this window is drawn for, the
              * transcript is already giving up half of itself to whichever of
              * these is open; giving up the other half would leave three
              * columns, none of them readable, which is exactly the outcome the
              * Data pane experiment argued against.
              */}
            {side === "changes" && store.session && (
              <>
                <ResizeHandle pane={changesPane} label="Changes width" />
                <div
                  className={`side-slot${changesPane.easing ? " easing" : ""}`}
                  ref={changesPane.slot}
                  style={{ width: changesPane.size }}
                >
                  <Boundary label="Changes">
                    <Suspense fallback={<aside className="drawer changes-pane" />}>
                      <ChangesDrawer
                        sessionId={store.session.id}
                        busy={store.busy}
                        away={store.away}
                        onClose={() => setChangesOpen(false)}
                        // The new conversation opens with the question it was
                        // forked before, ready to be asked again or differently.
                        // From a review finding, the question carries what the
                        // review found, for the second attempt to take in.
                        // Read from the rail's listing, which already knows every
                        // conversation's parent.
                        branches={branchesOf(store.sessions, store.session.id)}
                        onOpenBranch={(id) => void store.openConversation(id)}
                        onFork={async (turn, finding) => {
                          const forked = await store.fork(store.session!.id, turn);
                          setDraft({
                            text: finding ? withFinding(forked.prompt, finding) : forked.prompt,
                          });
                          return forked;
                        }}
                      />
                    </Suspense>
                  </Boundary>
                </div>
              </>
            )}

            {side === "activity" && store.session && (
              <>
                <ResizeHandle pane={activityPane} label="Agent activity width" />
                <div
                  className={`side-slot${activityPane.easing ? " easing" : ""}`}
                  ref={activityPane.slot}
                  style={{ width: activityPane.size }}
                >
                  <Boundary label="Agent activity">
                    <Suspense fallback={<aside className="drawer agents-pane" />}>
                      <AgentsPanel
                        model={store.session.model}
                        busy={store.busy}
                        focus={agentsView.focus}
                        onClose={agentsView.close}
                        onOpenTranscript={setDelegate}
                      />
                    </Suspense>
                  </Boundary>
                </div>
              </>
            )}

            {(side === "usage" || side === "traces") && (
              <>
                <ResizeHandle
                  pane={reportPane}
                  label={side === "usage" ? "Context width" : "Traces width"}
                />
                <div
                  className={`side-slot${reportPane.easing ? " easing" : ""}`}
                  ref={reportPane.slot}
                  style={{ width: reportPane.size }}
                >
                  <Boundary label={side === "usage" ? "Context" : "Traces"}>
                    <Suspense fallback={<aside className="drawer" />}>
                      {side === "usage" ? (
                        <UsagePanel
                          docked
                          sessionId={store.session?.id ?? null}
                          revision={turnsEnded}
                          onClose={() => setUsageOpen(false)}
                          onOpenTools={() => openSettingsAt("tools")}
                        />
                      ) : (
                        <TracePanel
                          docked
                          sessionId={store.session?.id ?? null}
                          revision={turnsEnded}
                          onClose={() => setTracesOpen(false)}
                          onOpenTracing={() => openSettingsAt("tracing")}
                        />
                      )}
                    </Suspense>
                  </Boundary>
                </div>
              </>
            )}

            {/* Mounted while a file is open, whichever panel has the column.
                While Changes has it this draws nothing and keeps the documents.
                See `CanvasDeck`. */}
            {canvas && (
              <Boundary label="The open file" resetKey={canvas.active}>
                <CanvasDeck
                  canvas={canvas}
                  marks={canvasMarks}
                  workspace={workspace}
                  showing={side === "canvas"}
                  pane={canvasPane}
                  onShow={showTabOf}
                  onClose={closeDocument}
                  onNamed={nameDocument}
                  onMark={markDocument}
                  onTyped={canvasTyped}
                  onSelect={setSelection}
                  onAsk={ask}
                  flushRef={canvasFlush}
                />
              </Boundary>
            )}
          </main>

          {/* Only away from the conversation, and only while something is
              happening. On the transcript itself all of this is already being
              said, and a strip repeating it would be the app talking twice. */}
          {pane !== "conversation" && store.busy && (
            <TurnStrip onOpen={() => setPane("conversation")} />
          )}

          {/* Above the error banner, because it is about the state the whole
              session is running in rather than about something that just went
              wrong. Dismissed per workspace, so switching folders asks again
              about the new one rather than inheriting an answer about the old. */}
          {store.trust && !trustDismissed.includes(store.trust.workspace) && (
            <TrustBanner
              trust={store.trust}
              onTrust={() => void store.decideTrust(true)}
              onDismiss={() =>
                setTrustDismissed((seen) => [...seen, store.trust!.workspace])
              }
            />
          )}

          {store.error && (
            // An alert, like the conflict banner: the trust banner and the
            // composer's notices are announced, and this one, the banner that
            // reports failures, wasn't.
            // A notice (something kept, not something failed) is a status
            // in neutral colours: red for good news teaches the reader that
            // red does not mean anything.
            <div
              className={`banner ${store.errorIsNotice ? "info" : "error"}`}
              role={store.errorIsNotice ? "status" : "alert"}
            >
              {/* A slow pulse on a dot, and nothing else. The motion spec is
                  explicit about this one: no shake, no flash — a banner that
                  flinches trains the reader to stop reading banners. The pulse
                  is there so an error that arrives while you are looking
                  somewhere else is catchable out of the corner of an eye. */}
              {!store.errorIsNotice && <span className="banner-dot" />}
              {store.error}
              <div className="spacer" />
              <button onClick={store.dismissError}>Dismiss</button>
            </div>
          )}

          {/* Between the error banner and the composer, so its position does not
              move when an error arrives and clears. The plan is the thing you
              look at while typing the next message; it belongs against the box
              you type in. */}
          <PinnedPlan />

          <Composer
            // Keyed on the conversation, so a half-written question never
            // follows a click in the rail into another one. What was typed is
            // handed back through `onPark` on the way out and restored through
            // `parked` on the way in — see both.
            key={sessionKey}
            sessionKey={sessionKey}
            parked={parked[sessionKey] ?? null}
            onPark={park}
            queued={store.queued}
            interrupted={store.interrupted}
            onContinue={store.continueInterrupted}
            away={store.away}
            onSwitch={store.switchHere}
            onSendQueued={sendQueued}
            onUnqueue={store.unqueue}
            focus={focusComposer}
            dictate={dictate}
            busy={store.busy}
            unattended={store.unattended}
            onUnattended={setUnattended}
            stopping={store.stopping}
            ready={!!store.session}
            vision={store.session?.vision ?? false}
            workspace={workspace}
            onPickWorkspace={pickWorkspace}
            pickers={
              <>
              {/* Only worth a control when there is a choice to make. One provider
                  is the common case and the picker would be a dropdown that can
                  only ever say what the model list already implies. */}
              {providers.length > 1 && (
                <Select
                  className="provider-select"
                  aria-label="Provider"
                  data-tip={providerId ?? undefined}
                  value={providerId ?? ""}
                  disabled={store.busy || moving}
                  onChange={chooseProvider}
                  options={providers.map((p) => ({ value: p.id, label: p.id }))}
                />
              )}

              {/* `available` already carries the running session's model even
                  when nothing listed it, so the picker can always show what the
                  conversation is actually on. */}
              <Select
                className="model-select"
                aria-label="Model"
                data-tip={available.find((m) => m.id === store.session?.model)?.display_name}
                value={store.session?.model ?? ""}
                disabled={store.busy || moving || !providerId}
                placeholder="no models"
                onChange={(v) => providerId && moveTo(providerId, v)}
                options={available.map((m) => ({
                  value: m.id,
                  label: m.display_name,
                  hint: m.context_length ? short(m.context_length) : undefined,
                }))}
              />
              </>
            }
            showWorkspace={railShut}
            library={library}
            onScreen={onScreen}
            draft={draft}
            // Also the moment the mark stops being what you are looking at:
            // asking something is the end of having been sent here.
            onSend={async (text, images, onScreen) => {
              setFind(null);
              // What was typed in the canvas a moment ago, on disk before the turn
              // starts. A fixed hooks file has to be there for this message to get
              // past it. Written, it's no longer unsaved, whatever the chip said.
              const written = (await canvasFlush.current?.()) ?? false;
              return store.send(
                text,
                images,
                written && onScreen?.document?.unsaved
                  ? { ...onScreen, document: { ...onScreen.document, unsaved: false } }
                  : onScreen,
              );
            }}
            onStop={store.stop}
            onUsage={openUsage}
          />

          {/* Below the composer rather than between it and the transcript: the
              box you type in belongs to the conversation above it, and a
              terminal wedged between the two would separate a message from the
              thread it is being written into. Mounted only while it is showing
              — see `terminalOpen`. */}
          {terminalOpen && (
            <>
              <ResizeHandle pane={dock} label="Terminal height" />
              <Boundary label="The terminal">
                <Suspense fallback={<div className="dock-loading" />}>
                  <div className="dock-slot" ref={dock.slot} style={{ height: dock.size }}>
                    <TerminalDock
                      // A new folder is a new shell. Keyed rather than handled
                      // inside, so the old one is torn down by the same path that
                      // closes the dock instead of a second one that has to agree
                      // with it.
                      key={workspace ?? "none"}
                      workspace={workspace}
                      jobs={jobs}
                      watching={watching}
                      output={jobOutput}
                      onWatch={setWatching}
                      onStop={api.stopBackground}
                      onClose={() => setTerminalOpen(false)}
                      onAsk={ask}
                      onPreview={(url) => linkTo.current(`${PREVIEW_PREFIX}${url}`, null)}
                    />
                  </div>
                </Suspense>
              </Boundary>
            </>
          )}
        </div>

        {/* Renders nothing. Mounted here because it is about the window rather
            than about anything in it. */}
        <Attention />

        {/* One boundary for all of them: they are mutually exclusive in practice
            and none is ever nested inside another, so a boundary each would be
            seven of the same thing. `null` rather than a spinner because by the
            time a drawer is opened its module is almost always already in hand —
            see `warmPanels` — and a flash of skeleton for a frame that usually
            does not happen reads worse than the drawer simply appearing. */}
        <Boundary label="This panel" resetKey={[switcherOpen, finderOpen, paletteOpen, usageOpen, tracesOpen, memoryOpen, delegate, skillsOpen, agentsOpen, mcpOpen, pluginsOpen, settingsOpen].join()}>
          <Suspense fallback={null}>
            {switcherOpen && (
              <WorkspaceSwitcher
                current={workspace}
                recent={recentFolders}
                blocked={switchBlocked}
                onSwitch={(path) => void switchWorkspace(path)}
                onBrowse={() => void pickWorkspace()}
                onForget={(path) =>
                  void api.forgetWorkspace(path).catch((e) => store.noteError(String(e)))
                }
                onClose={() => setSwitcherOpen(false)}
              />
            )}
            {finderOpen && (
              <FileFinder
                open={canvas?.tabs.map((tab) => tab.shown ?? tab.path) ?? []}
                onOpen={(path) => {
                  giveCanvasTheColumn();
                  showDocument(path, null);
                }}
                onClose={() => setFinderOpen(false)}
              />
            )}
            {paletteOpen && (
              <CommandPalette
                actions={actions}
                sessions={store.sessions}
                onOpenSession={openFound}
                onClose={() => setPaletteOpen(false)}
              />
            )}

            {memoryOpen && (
              <MemoryDrawer
                onClose={() => setMemoryOpen(false)}
                // Not offered mid-turn: switching conversations under a running one
                // is not something the rail offers either.
                onOpenSession={
                  store.busy
                    ? undefined
                    : (id) => {
                        setMemoryOpen(false);
                        void store.openConversation(id);
                      }
                }
              />
            )}

            {delegate && store.session && (
              <DelegateTranscript
                sessionId={store.session.id}
                subagentId={delegate.session}
                agent={delegate.agent}
                onClose={() => setDelegate(null)}
              />
            )}
            {skillsOpen && (
              <SkillsDrawer onClose={() => setSkillsOpen(false)} onOpenFile={openLibraryFile} />
            )}
            {agentsOpen && (
              <AgentsDrawer onClose={() => setAgentsOpen(false)} onOpenFile={openLibraryFile} />
            )}
            {mcpOpen && <McpDrawer onClose={() => setMcpOpen(false)} />}

            {pluginsOpen && (
              <PluginsDrawer
                busy={store.busy}
                trusted={store.trust?.trusted ?? true}
                onClose={() => setPluginsOpen(false)}
              />
            )}
            {settingsOpen && (
              <Settings
                initialTab={settingsTab}
                onOpenFile={openLibraryFile}
                onClose={() => {
                  setSettingsOpen(false);
                  setSettingsTab(undefined);
                }}
              />
            )}
          </Suspense>
        </Boundary>

        {/* After every drawer and picker, so a request that arrives while one
            is open paints over it, and `Modal` counts it as the one in front:
            the scrims share a z-index, so document order is what decides. */}
        {store.permission && (
          <PermissionDialog
            request={store.permission}
            askedBy={askedBy(store.permission, store.session?.id, store.sessions)}
            onDecide={store.answerPermission}
          />
        )}

        {store.leaving && (
          <LeavingDialog
            rules={store.leaving}
            onGrant={store.grantLeaving}
            onClose={store.dismissLeaving}
          />
        )}

        {/* Last, so it paints over the drawers and dialogs above it without
            needing a z-index that has to be kept ahead of theirs. One layer for
            the whole window — every tip in the app is an attribute, and this is
            the only thing that renders one. */}
        <TipLayer />
      </div>
    </FileLinks.Provider>
  );
}

/**
 * Which provider the header is showing.
 *
 * The open conversation decides it, because a session is bound to the provider
 * it was started on. With no session, the one this workspace was last worked in
 * — falling back to the first configured only when that provider is gone, which
 * is what happens after it is removed in Settings.
 *
 * `last_provider` matters more than it looks: the store restores it on launch,
 * so ignoring it here meant the header disagreed with the session actually
 * running whenever the restore failed.
 */
/**
 * Which conversation a permission request came from, when it is not the one on
 * screen.
 *
 * `undefined` for the ordinary case — the turn you are watching asked — and the
 * dialog says nothing then, because naming the conversation in front of you is
 * noise. A request from a conversation the rail does not list, or from a
 * process that never named one, also says nothing: a title is what makes this
 * worth printing, and "another conversation" is not one.
 */
export function askedBy(
  request: PermissionRequest,
  open: string | undefined,
  sessions: SessionMeta[],
): string | undefined {
  if (!request.session || request.session === open) return undefined;
  const title = sessions.find((session) => session.id === request.session)?.title;
  return title || undefined;
}

export function currentProvider(
  providers: ProviderConfig[],
  sessionProvider: string | undefined,
  lastProvider: string | null | undefined,
): string | undefined {
  if (sessionProvider) return sessionProvider;
  const remembered = providers.find((p) => p.id === lastProvider);
  return (remembered ?? providers[0])?.id;
}

/**
 * What the model picker can offer.
 *
 * A listing is the answer when there is one. When there is not, the config
 * still knows: a gateway with no `/v1/models` is exactly the case `models` and
 * `default_model` exist for, and the picker used to say "no models" while a
 * conversation ran happily on one of them — the app disagreeing with itself
 * about something the user can see in two places at once.
 *
 * `current` is folded in for the same reason. A session already running on a
 * model nothing listed still has to be selectable, or the `<select>` falls
 * back to displaying its first option and names the wrong model as chosen.
 */
export function offered(
  models: ModelInfo[] | "failed" | null,
  provider: ProviderConfig | undefined,
  current?: string,
): ModelInfo[] {
  const listed = Array.isArray(models) ? models : [];
  const from = listed.length > 0 ? listed : declared(provider);
  if (current && !from.some((m) => m.id === current)) {
    return [...from, named(current)];
  }
  return from;
}

/** The models a provider's own config names, in the order it names them. */
function declared(provider: ProviderConfig | undefined): ModelInfo[] {
  if (!provider) return [];
  if (provider.models.length > 0) {
    return provider.models.map((m) => ({
      id: m.id,
      display_name: m.display_name ?? m.id,
      context_length: m.context_length ?? null,
    }));
  }
  // Predates `models`, and still the whole config for a provider that serves
  // one thing.
  return provider.default_model ? [named(provider.default_model)] : [];
}

function named(id: string): ModelInfo {
  return { id, display_name: id, context_length: null };
}

/**
 * Whether the provider behind this session is answering.
 *
 * There is no health endpoint to ask, so the model listing stands in for one:
 * it is the first thing the app does with a provider and the first thing that
 * fails when the provider is not there.
 */
export function health(
  providerCount: number | undefined,
  providerId: string | undefined,
  models: ModelInfo[] | "failed" | null,
): ProviderHealth {
  if (providerCount === 0) return { state: "none" };
  if (!providerId || models === null) return { state: "unknown" };
  if (models === "failed") return { state: "unreachable", id: providerId };
  return { state: "connected", id: providerId, models: models.length };
}

/**
 * The two numbers the rail shows for MCP: how many servers, and how many of
 * them are answering.
 *
 * Both, rather than a total, because they say different things. A count alone
 * cannot distinguish four working servers from four broken ones, and the whole
 * complaint this feature answers is a server that is configured and not there —
 * which is exactly the case where those two numbers differ.
 *
 * `null` before the first status has landed, so the rail shows no badge rather
 * than a zero it would have to take back.
 */
export function mcpCounts(
  servers: ServerStatus[] | undefined,
): { total: number; connected: number } | null {
  if (!servers) return null;
  return {
    total: servers.length,
    connected: servers.filter((s) => s.connected).length,
  };
}

/**
 * Starters for an empty conversation in a workspace that is ready. Generic on
 * purpose — each is a question any repository can answer — and phrased as the
 * message itself, so what is pressed is what appears in the box to be edited.
 */
export const STARTERS: readonly { label: string; prompt: string }[] = [
  {
    label: "Tour the project",
    prompt: "Give me a tour of this project: what it does, how it is laid out, and where to start reading.",
  },
  {
    label: "Review my changes",
    prompt: "Review the changes I haven't committed yet. Point out bugs and anything that looks unintended.",
  },
  {
    label: "Run the tests",
    prompt: "Find how this project runs its tests, run them, and tell me what fails and why.",
  },
  {
    label: "Find what's unfinished",
    prompt: "Look for TODOs, failing checks and half-finished work here, and tell me what is worth doing first.",
  },
];

/**
 * What fills the transcript before there is one.
 *
 * Says the same thing in both of the states it covers — this is a folder
 * Taurus works in and every change is undoable — but only offers setup when
 * setup is what is missing.
 */
export function FirstRun({
  workspace,
  ready,
  health,
  onPickWorkspace,
  onSettings,
  onSuggest,
}: {
  workspace: string | null;
  ready: boolean;
  health: ProviderHealth;
  onPickWorkspace: () => void;
  onSettings: () => void;
  /** Puts a starter into the message box, unsent. */
  onSuggest?: (text: string) => void;
}) {
  // The one step that is blocking, so the hero leads with it. Both buttons
  // used to be offered side by side whatever was missing, with the provider's
  // state only in the faint line underneath — so somebody with a folder open
  // and no model could not tell which of the two was the problem.
  const needsWorkspace = !workspace;
  const needsModel = health.state === "none" || health.state === "unreachable";
  const heading = needsWorkspace
    ? "Point Taurus at a workspace"
    : needsModel
      ? health.state === "unreachable"
        ? `${health.id} is not answering`
        : "Connect a model to start"
      : ready
        ? `Ready in ${basename(workspace)}`
        : `Opening ${basename(workspace)}…`;
  const modelFirst = !needsWorkspace && needsModel;
  // Nothing left to set up. The setup buttons were still offered here — Change
  // workspace and Models, on a screen whose whole job by now is to get a first
  // message written — so the one thing on it that could be pressed was a way
  // back to a step already done. Both live elsewhere now (the rail's first row,
  // the composer's model pill), and the room goes to somewhere to start.
  const set = !needsWorkspace && !needsModel && ready;
  return (
    <div className="hero">
      <div className="hero-mark">t</div>
      <div className="hero-copy">
        <h1>{heading}</h1>
        <p>
          {set
            ? "Ask about the code or have Taurus change it. Every edit is shown to you before it's made, and any turn can be undone."
            : modelFirst
            ? "Taurus needs a model to talk to: a local Ollama, anything OpenAI-compatible, Anthropic, or Gemini. Add one in Settings › Models."
            : "A workspace is the folder Taurus works in. It reads and edits files there, runs commands with your approval, and remembers every change so any turn can be undone."}
        </p>
      </div>
      {set && onSuggest ? (
        // Filled in, not sent: a starter is somewhere to begin writing, and the
        // folder it is about is one only the person at the keyboard knows.
        <ul className="hero-starters" aria-label="Ways to start">
          {STARTERS.map((starter) => (
            <li key={starter.label}>
              <button className="hero-starter" onClick={() => onSuggest(starter.prompt)}>
                <b>{starter.label}</b>
                <span>{starter.prompt}</span>
              </button>
            </li>
          ))}
        </ul>
      ) : (
        <div className="hero-actions">
          <button className={modelFirst ? undefined : "primary"} onClick={onPickWorkspace}>
            {workspace ? "Change workspace" : "Choose a workspace"}
          </button>
          <button className={modelFirst ? "primary" : undefined} onClick={onSettings}>
            {needsModel ? "Connect a model" : "Models"}
          </button>
        </div>
      )}
      <div className="hero-status">
        <span className={`dot ${health.state === "connected" ? "ok" : health.state === "unreachable" ? "error" : ""}`} />
        {health.state === "connected"
          ? `${health.id} · ${plural(health.models, "model")} available`
          : health.state === "unreachable"
            ? `${health.id} is not answering`
            : health.state === "none"
              ? "no provider configured yet"
              : "looking for a provider…"}
      </div>
    </div>
  );
}

/**
 * The transcript, reading the entries itself.
 *
 * This is the one thing on screen that changes as a turn streams, and it
 * subscribes on its own behalf so that being redrawn thirty times a second does
 * not mean redrawing the rail thirty times a second alongside it. Everything
 * else it needs comes from `App`, which by then is re-rendering only when
 * something it shows has moved.
 */
function TranscriptPane(props: Omit<TranscriptProps, "entries">) {
  const entries = useStore((s) => s.entries);
  return <Transcript entries={entries} {...props} />;
}

/**
 * The pinned plan, for the same reason.
 *
 * `pinnedPlan` reads the transcript, so leaving it in `App` would have put the
 * entries back into `App`'s subscription and undone the whole arrangement. It
 * returns the view off the entry that carries it, so an unchanged plan is the
 * same object twice and this does not re-render on every frame either.
 */
function PinnedPlan() {
  const plan = useStore((s) => pinnedPlan(s.entries));
  // Shallow: a fresh array of the same strings every frame is the same answer.
  const yours = useStore(useShallow((s) => yourSteps(s.entries)));
  const editPlan = useStore((s) => s.editPlan);
  const session = useStore((s) => s.session?.id ?? null);
  const planning = useStore((s) => (s.session ? !!s.planning[s.session.id] : false));
  const busy = useStore((s) => s.busy);
  const approve = useStore((s) => s.approvePlan);
  const addRemark = useStore((s) => s.addRemark);
  const remarks = useStore((s) =>
    s.session ? (s.remarks[s.session.id] ?? NO_REMARKS) : NO_REMARKS,
  );
  if (!plan) return null;
  // Comments on steps only while planning: then the plan is a proposal, and a
  // comment is how to change it before anything happens. Once it is running,
  // Edit is the way to change it, and the model reads that at its next step.
  const comments = planning && session;
  return (
    <PlanPanel
      view={plan}
      yours={yours}
      onEdit={editPlan}
      planning={planning}
      busy={busy}
      onApprove={planning ? () => void approve() : undefined}
      onComment={
        comments
          ? (step, text) => addRemark(session, { anchor: { kind: "step", text: step.text }, text })
          : undefined
      }
      commented={(step) =>
        remarks.some((r) => r.anchor.kind === "step" && r.anchor.text === step.text)
      }
    />
  );
}

/**
 * What travels with a message, from where it was sent.
 *
 * Extracted and exported because the decision is the interesting part and it
 * is entirely a decision: nothing here renders. The rules it encodes are that
 * a message from the transcript alone carries nothing, that a pane open on
 * nothing carries nothing, that an empty query box is left out rather than
 * sent as an empty string — and that the two halves are independent, because
 * the canvas is a *split* rather than a third tab, so a file and a dataset can
 * both genuinely be on screen and choosing between them would be guessing.
 *
 * Returns `null` rather than an empty object when there is nothing at all,
 * which is what keeps the chip off the composer and the paragraph off the
 * prompt for the ordinary case of somebody just talking.
 */
export type Pane = "conversation" | "data" | "notes";

export function onScreenFor(
  pane: Pane,
  showing: Dataset | null,
  sql: string,
  canvas: { path: string; selection: Selection | null; unsaved: boolean } | null,
  note: NoteOnScreen | null,
): OnScreen | null {
  // A question asked while reading a conversation is about the conversation. A
  // paragraph about a dataset nobody mentioned would be the app talking over
  // the user.
  const typed = sql.trim();
  const data: DataOnScreen | null =
    pane === "data" && showing
      ? {
          dataset: showing.name,
          path: showing.path,
          // Omitted rather than empty — the field is optional on the Rust
          // side, and an empty box is nothing to say rather than something to
          // say nothing.
          ...(typed ? { sql: typed } : {}),
        }
      : null;

  // The canvas travels whichever pane is behind it, and that is the point of
  // it being a split: the file is still on screen while you read the
  // conversation, so a question about it is still a question about it.
  const document: DocumentOnScreen | null = canvas
    ? {
        path: canvas.path,
        unsaved: canvas.unsaved,
        ...(canvas.selection ? { selection: canvas.selection } : {}),
      }
    : null;

  // Like the dataset and unlike the canvas: the notes pane replaces the
  // transcript rather than sitting beside it, so a note is only on screen while
  // that pane is the one showing. A question typed on the conversation is about
  // the conversation.
  const showingNote = pane === "notes" ? note : null;

  if (!data && !document && !showingNote) return null;
  return {
    ...(data ? { data } : {}),
    ...(document ? { document } : {}),
    ...(showingNote ? { note: showingNote } : {}),
  };
}

/**
 * What the turn is doing, for somebody who is not looking at the transcript.
 *
 * The composer sits under the Data pane as well as under the conversation, so
 * a message can be sent from a screen that shows none of the answer. Without
 * this that is typing into a void: the turn runs, tools are called, prose
 * streams, and the pane looks exactly as it did before.
 *
 * One line, and deliberately not a second transcript. It says the last thing
 * that happened and gets out of the way; reading the answer means going to
 * where the answer is, which is one click and is what the line is for.
 */
export function TurnStrip({ onOpen }: { onOpen: () => void }) {
  // Subscribed here rather than passed down, the way `PinnedPlan` is. `App`
  // deliberately does not select `entries` — it would re-render the whole
  // window on every frame of a streaming turn — and what this needs is one
  // short string, which zustand compares by value and mostly finds unchanged.
  const latest = useStore((s) => lastActivity(s.entries));
  const asking = useStore((s) => isAsking(s.entries));
  const stopping = useStore((s) => s.stopping);
  const state = stopping ? "stopping" : asking ? "asking" : "working";
  return (
    <button className={`turn-strip ${state}`} onClick={onOpen}>
      {/*
       * Three states, three motions, and the difference between them is the
       * point rather than the decoration.
       *
       * Working is the run pill from the motion spec: a three-dot cadence over
       * a hairline shimmer, which is what indeterminate progress looks like
       * when there is no percentage to show. Stopping keeps the cadence and
       * turns peach — the spec's rule for a run that has paused, a slow pulse
       * and nothing else, because "the pause itself is the alarm".
       *
       * Asking is a different thing entirely, and it is why this is not one
       * animation with a colour swap: nothing is progressing. It draws the
       * spec's breathing mint ring, which is calm and catchable in peripheral
       * vision, because the turn is now waiting on somebody who is looking at
       * another pane.
       */}
      {asking ? (
        <span className="turn-wait" />
      ) : (
        <span className="turn-dots">
          <i />
          <i />
          <i />
        </span>
      )}
      {/* Keyed on the text so a new one animates in rather than swapping under
          the eye. The spec's word-change reveal: 320ms, up four pixels. */}
      <span className="turn-what" key={latest ?? ""}>
        {stopping
          ? "Stopping…"
          : asking
            ? "Waiting on your answer"
            : (latest ?? "Working…")}
      </span>
      <div className="spacer" />
      <span className="micro">
        {asking ? "Answer in the conversation" : "Show the conversation"}
      </span>
    </button>
  );
}

/**
 * Says to the desktop, rather than to the window, that the turn needs somebody.
 *
 * The gap this closes is the one that made a long turn not worth walking away
 * from. A model on your own machine takes minutes, and the harness stops dead
 * at three things it cannot decide — a permission, a question card, a proposal
 * — so the ordinary shape of a session was: ask, alt-tab, and come back some
 * unknown number of minutes after it had actually needed you. Nothing outside
 * this window said so, because a webview cannot say anything outside itself.
 *
 * Renders nothing, and subscribes on its own behalf for the reason `TurnStrip`
 * does: both of the values it reads collapse to a number and a boolean, so a
 * turn streaming thirty frames a second re-renders this zero times.
 *
 * Two signals with two different jobs, and keeping them apart is most of what
 * makes this bearable to live with. The badge is a *state* — how much is owed
 * — and it is worth being wrong about quietly. The ring is an *event*, a dock
 * bounce or a taskbar flash, and it is only worth having if it never fires for
 * something you were already looking at. So:
 *
 *   - Nothing at all while the window has focus. Everything the badge could
 *     say is on screen, in colour, three inches from the pointer.
 *   - The ring fires when the count *rises* while you are away, and not when
 *     you leave with something already pending. Alt-tabbing away from a
 *     permission dialog is not news about the permission dialog.
 *   - A turn that finished counts as one thing owed, and coming back is what
 *     clears it. It is the commonest reason to walk away and the only one of
 *     these that is not a question.
 */
function Attention() {
  const waiting = useStore(
    (s) =>
      (s.permission ? 1 : 0) +
      s.proposals.length +
      s.agentProposals.length +
      (isAsking(s.entries) ? 1 : 0),
  );
  // Any conversation, not only the one on screen. A turn is no longer tied to
  // being looked at, and the case this whole component exists for — somebody
  // walks away from a long run — is now most likely to be a turn in a
  // conversation they left open behind another one.
  const busy = useStore((s) => s.busy || s.running.length > 0);

  // Seeded from the platform rather than assumed: a window can be opened
  // behind something, and a first turn finishing in a window that never had
  // focus is exactly the case worth ringing for. Guarded because this file is
  // also rendered to a string by the tests, where there is no document to ask
  // — and "not away" is the right answer for a render with no window, since
  // nothing there can ring anyway.
  const [away, setAway] = useState(
    () => typeof document !== "undefined" && !document.hasFocus(),
  );
  /** A turn that ended with nobody watching. */
  const [missed, setMissed] = useState(false);

  useEffect(() => {
    const here = () => {
      setAway(false);
      // Coming back *is* seeing it. Anything still genuinely outstanding is
      // still on screen and still counted; this only clears the one thing
      // whose whole content was "it finished while you were out".
      setMissed(false);
    };
    const gone = () => setAway(true);
    window.addEventListener("focus", here);
    window.addEventListener("blur", gone);
    return () => {
      window.removeEventListener("focus", here);
      window.removeEventListener("blur", gone);
    };
  }, []);

  const ran = useRef(busy);
  useEffect(() => {
    const ended = ran.current && !busy;
    ran.current = busy;
    if (ended && away) setMissed(true);
    // `away` is a dependency so this reads the current answer rather than a
    // stale one. It cannot fire spuriously on that account: re-running for a
    // focus change finds `ran.current` already equal to `busy`, so `ended` is
    // false.
  }, [busy, away]);

  const owed = waiting + (missed ? 1 : 0);
  const before = useRef(owed);
  useEffect(() => {
    // Compared against the raw count and not against what the dock was last
    // told, which is what keeps leaving the window from ringing: blurring
    // changes what is *shown* without changing what is owed.
    const rose = owed > before.current;
    before.current = owed;
    api
      .attention(away ? owed : 0, rose && away)
      .catch((e) => console.warn("could not update the dock badge", e));
  }, [owed, away]);

  return null;
}

/**
 * Whether the turn has stopped and is waiting to be answered.
 *
 * A question card is the one thing the strip could never stand in for — it is
 * a form, and this is one line — and that was written down as a gap: the turn
 * parks, the strip goes on saying `Ask 2 questions`, and nothing distinguishes
 * a call that is working from one that has been waiting for a minute. Saying
 * so is most of the fix; the rest is that the answer is one click away and the
 * line now says which click.
 *
 * Read off the last entry rather than searched for. A parked call is by
 * definition the newest thing in the transcript — the harness runs one call at
 * a time and this one is blocking it.
 */
export { isAsking } from "./lib/asking";

/**
 * The last thing worth reporting from a turn in flight.
 *
 * A running tool beats finished prose, because a tool is what the turn is
 * doing *now* and the prose is what it was saying before it went and did
 * something. Prose is cut to its last sentence rather than its first: the
 * first is a paragraph old by the time anyone reads this.
 */
/**
 * The last sentence of `text`, found from the end.
 *
 * Runs on every frame of a streaming answer, so it walks back to the last
 * sentence break rather than splitting the whole answer to keep one piece.
 * A break is `.`, `!` or `?` followed by whitespace, as it always was.
 */
export function lastSentence(text: string): string {
  const trimmed = text.trim();
  for (let i = trimmed.length - 1; i > 0; i--) {
    if (/\s/.test(trimmed[i]) && /[.!?]/.test(trimmed[i - 1])) {
      let start = i;
      while (start < trimmed.length && /\s/.test(trimmed[start])) start++;
      return trimmed.slice(start);
    }
  }
  return trimmed;
}

export function lastActivity(entries: Entry[]): string | null {
  for (let i = entries.length - 1; i >= 0; i--) {
    const entry = entries[i];
    if (entry.kind === "tool" && entry.status === "running") return entry.preview;
    if (entry.kind === "assistant" && entry.text.trim()) return lastSentence(entry.text);
    // A finished tool is worth showing only while nothing newer has happened,
    // which is exactly the gap between one call ending and the next beginning.
    if (entry.kind === "tool") return entry.preview;
  }
  return null;
}

const RAIL_SHUT_KEY = "taurus.railShut";

/** Whether the rail was left put away. Guarded the way `remembered` is. */
function readRailShut(): boolean {
  try {
    return typeof localStorage !== "undefined" && localStorage.getItem(RAIL_SHUT_KEY) === "1";
  } catch {
    return false;
  }
}

function keepRailShut(shut: boolean): void {
  try {
    localStorage.setItem(RAIL_SHUT_KEY, shut ? "1" : "0");
  } catch {
    // Storage turned off still hides it. It just forgets.
  }
}
