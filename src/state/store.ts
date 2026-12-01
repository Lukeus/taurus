/**
 * Transcript state.
 *
 * The store's job is turning the ordered `UiEvent` stream into a list of
 * renderable entries. Streaming text appends to the open assistant entry;
 * a tool call opens its own entry and is completed in place when its result
 * arrives, so the UI never has to correlate anything itself.
 */
import { create } from "zustand";
import { clip } from "../lib/format";

import * as api from "../lib/api";
import { reportFromText, takeBackgroundReports } from "../lib/delegate";
import {
  answeringTool,
  MAX_AGENT_TEXT,
  MAX_AGENT_TOOLS,
  mergeAgents,
  NO_AGENTS,
  type AgentRun,
  type Agents,
} from "../lib/agents";
import * as speech from "./speech";
import type {
  Answer,
  AppStatus,
  CreatedSession,
  Forked,
  DelegateReport,
  InterruptedTurn,
  Message,
  LineRange,
  OnScreen,
  PermissionDecision,
  PermissionRequest,
  PlanEditMark,
  PlanEdited,
  Remark,
  RunningTurn,
  UnattendedMark,
  SessionMeta,
  AgentProposal,
  Attachment,
  Dataset,
  FlowEdge,
  FlowNode,
  FlowStage,
  SequenceMessage,
  SkillProposal,
  Step,
  Switch,
  TranscriptView,
  TurnMark,
  ToolOutput,
  TrustStatus,
  UiEvent,
} from "../lib/api";

export type Entry =
  | {
      kind: "user";
      id: string;
      text: string;
      /**
       * The turn this question started, by the id its transcript record
       * carries: what a fork made from it names. Read from the transcript's
       * turn marks on a reopen, and from `turn_started` for one asked here.
       * Absent for a conversation recorded before turns had ids.
       */
      turn?: string;
      /**
       * Images sent with this message, base64, in the order they were attached.
       *
       * Held for the live view only. A resumed conversation rebuilds them from
       * the transcript's own `image` blocks, which is the same data by a
       * different route — see `entriesFromMessages`.
       */
      images?: Attachment[];
    }
  | { kind: "assistant"; id: string; text: string; thinking: string; open: boolean }
  | {
      kind: "tool";
      /** This card's own, unique among the entries. See `wireId`. */
      id: string;
      /** The id the backend knows the call by, when `id` had to differ from it. */
      call?: string;
      name: string;
      preview: string;
      status: "running" | "ok" | "error";
      output?: string;
      /**
       * Pictures the tool handed back — a screenshot, a rendered chart, a page
       * of a PDF.
       *
       * Separate from `output` because they are different things. `output` is
       * truncated for display; an image cannot be, since half a PNG is not
       * half a picture. Empty for every tool that returns prose, which is
       * nearly all of them.
       */
      images?: Attachment[];
      /**
       * What a still-running tool has reported doing.
       *
       * Two kinds of thing arrive here. Delegation reports labels — one line
       * per step it takes. A command reports its own output, in batches, as it
       * is produced. Both are progress; they differ only in how they are drawn.
       * For every other tool the array stays empty and nothing is drawn.
       */
      steps: string[];
      /**
       * Drawn in place of the call's row, for the three tools whose output is
       * something to look at. Set the moment the call is announced, so a
       * question card is on screen while the call it belongs to is waiting.
       *
       * Dropped again if the call fails, in both the live and the resumed
       * path: a table the harness refused to accept must not be left on
       * screen looking like an answer.
       */
      view?: TranscriptView;
      /**
       * A plan this card drew and a later `update_plan` replaced, kept so it
       * can come back if that update fails. See `supersedePlans`.
       */
      superseded?: TranscriptView;
      /**
       * The delegate's own conversation, for the calls that had one.
       *
       * Set while the call is still running, which is the point: a delegation
       * that hung, or was stopped, is the one somebody wants to read, and a
       * reference that only arrived with the result could not offer either.
       * Absent on a resumed conversation — the parent's transcript records the
       * delegation, not where its child was written.
       */
      transcript?: { session: string; agent: string };
      /**
       * The call returned but its work goes on: a background delegation. The
       * card stays live until `report` arrives. Live only: a reopened
       * conversation draws what arrived and nothing as still running.
       */
      detached?: boolean;
      /**
       * How a delegation's child stopped: done, blocked on someone, failed.
       *
       * Live, from its own event. On a reopened conversation, read back from
       * the result's first line, which is written in a fixed shape for this.
       */
      report?: DelegateReport;
      /**
       * Wall-clock bounds of the call, in epoch milliseconds, so a run of
       * steps can report how long it took. Absent on a resumed conversation:
       * the transcript on disk records what happened, not when, and a made-up
       * duration is worse than none.
       */
      startedAt?: number;
      endedAt?: number;
    }
  | {
      kind: "notice";
      id: string;
      text: string;
      tone: "info" | "error";
      /**
       * Renders as a labelled hairline across the transcript instead of a
       * block of prose. For the things that happened *to* the conversation
       * rather than in it — compaction being the only one so far.
       */
      rule?: { label: string; note: string };
      /**
       * Whether this is a turn that died, as opposed to a thing that went
       * wrong inside one that carried on.
       *
       * Only these get offered a way back. A provider that stopped answering
       * and a stream that broke are both one message away from working, and
       * the message is the one already sent — but a tool that returned an
       * error is part of a turn the model went on to handle, and a button
       * there would be offering to redo something that already finished.
       */
      failed?: boolean;
      /**
       * The plan as the person left it, on the line drawn where they edited
       * it. `pinnedPlan` reads it the way it reads an `update_plan` call's
       * view, so the panel shows the newest list whoever wrote it.
       */
      plan?: PlanView;
      /** What that edit added and took off, by step text. */
      edit?: { added: string[]; removed: string[] };
      /**
       * Planning started here. The backend drops the conversation's plan at
       * this point, so `pinnedPlan` stops looking at it: no plan from before
       * is offered for approval as though it answered what comes next.
       */
      planning?: boolean;
    };

/** Shared rather than a fresh `[]`, so a selector reading no comments is stable. */
export const NO_REMARKS: Remark[] = [];

/** A message on its way, or waiting for the turn in front of it to finish. */
export interface Outgoing {
  text: string;
  images: Attachment[];
  onScreen: OnScreen | null;
}

interface Store {
  status: AppStatus | null;
  /**
   * Whether this workspace's own config is being read, and what it holds.
   *
   * Held beside `status` and refreshed with it. `null` only before the first
   * read — every later refresh replaces it, including one that finds nothing
   * waiting, so a banner never outlives the file that raised it.
   */
  trust: TrustStatus | null;
  session: CreatedSession | null;
  /**
   * The branch of this conversation that took the workspace when this one's
   * files were set aside. `null` when its files are the ones on disk. Shown above the composer with a way to
   * switch; the backend refuses a turn until then. See `taurus_host::fork`.
   */
  away: string | null;
  /** This workspace's saved conversations, newest first. Drives the rail. */
  sessions: SessionMeta[];
  entries: Entry[];
  /**
   * Workspace-relative paths this conversation has changed. Counted in the
   * header, listed turn by turn in the Changes panel.
   */
  changed: string[];
  /**
   * A file the model has just asked to have opened, waiting to be shown.
   *
   * An errand rather than state. Held here because it arrives on the turn's
   * event stream, which the store owns, and acted on in `App` because which
   * pane is open is the app's business and not the conversation's.
   *
   * Never cleared, deliberately: clearing it would be a second write per turn
   * to undo the first, and it would race the render that is acting on it. The
   * reader keys off `at` instead, which makes an errand a *moment* rather than
   * a flag somebody has to remember to lower.
   *
   * `at` is a counter, so `open_file` called twice on the same file at the same
   * lines is two errands. Without it the second call would be an unchanged
   * object and nothing would move — which is exactly the case where the model
   * is saying "no, *here*".
   */
  opening: { path: string; lines: LineRange | null; at: number } | null;
  /**
   * Files the running turn has just written, waiting to be reconciled.
   *
   * The same errand shape as `opening`, and for the same reasons: it arrives on
   * the turn's event stream, and what the canvas does about it is the app's
   * business. `at` counts, so a file written twice in a turn is two errands —
   * which matters, because the second write is exactly the one a reader who
   * looked away would otherwise miss.
   *
   * Distinct from `changed`, which accumulates for the whole conversation and
   * answers "what has this turn touched": a set that only grows cannot say
   * *just now*, which is the only question a reload has.
   */
  wrote: { paths: string[]; at: number } | null;
  /**
   * How full the model's context is, as the next request would fill it.
   *
   * `null` until a turn has run: before that there is nothing measured and a
   * number would be a guess about a guess. Carries the window as well as the
   * usage because on an OpenAI-compatible backend the window cannot be asked
   * for and may be the built-in assumption — which is worth seeing, since it
   * is the one number here a person can correct.
   */
  context: { used: number; window: number; budget: number } | null;
  /**
   * Every delegation this window has watched in the conversation on screen,
   * by the parent's call id: what each delegate is doing, has done, and how
   * it stopped. Drawn by the agents panel and summarized on each card. Live
   * only, like a card's steps; a reopened conversation rebuilds what it can
   * from the delegates' transcripts.
   */
  agents: Agents;
  /**
   * The reopened conversation's delegates, as its resume listed them, for
   * `restoreAgents` to read back. Empty for a conversation started here.
   */
  delegates: SessionMeta[];
  /**
   * Set while a turn is running in the conversation on screen.
   *
   * Derived from what the backend says rather than from having a call
   * outstanding. The difference is the whole of why a turn can now be left: a
   * reload cleared the old flag while the turn ran on, and coming back to a
   * conversation whose turn this window never started had no way to know.
   *
   * See `turn` for the turn itself.
   */
  busy: boolean;
  /**
   * Whether the conversation on screen runs with nobody to answer it.
   *
   * What it changes is what happens to a call that needs a decision: refused,
   * rather than left waiting for one. It allows nothing extra — a standing
   * grant already answers everything it covers without reaching a prompt — so
   * the only thing this can do to a turn is narrow it.
   *
   * Per conversation and not persisted: it is a statement about the next few
   * hours rather than about the project.
   */
  unattended: boolean;
  /**
   * Every conversation with a turn running in it, this one or another.
   *
   * A turn is no longer tied to being looked at: leaving a conversation leaves
   * it working. So the rail marks which ones are, or a long task started and
   * then navigated away from would be invisible until it finished.
   *
   * Read once at startup and kept current by the push — a window that has just
   * opened has no other way to know about work it did not start.
   */
  running: string[];
  /**
   * The turn running in the conversation on screen, when there is one.
   *
   * Carries when it started, which is what lets the header say how long it has
   * been going — the one thing a person walking away from a long task wants to
   * know, and the one thing the app used to keep to itself.
   */
  turn: RunningTurn | null;
  /**
   * Set between pressing Stop and the turn actually unwinding.
   *
   * The two are not the same moment: a cancel has to reach the loop, the
   * in-flight tool call has to notice, and the stream has to drain. Until this
   * existed the button still read "Stop" and the `working…` marker stayed up
   * through all of it, so the only feedback a second press gave was a second
   * cancel.
   */
  stopping: boolean;
  /**
   * Set while a conversation is being reopened.
   *
   * The transcript on screen is the previous one until the new entries land in
   * a single `set`, so between the click and that moment the app looks like it
   * ignored the click. Only *shown* if the wait is long enough to notice — see
   * `.transcript.pending`, which holds off for a sixth of a second so an
   * ordinary switch does not flicker.
   */
  resuming: boolean;
  /**
   * A message typed while a turn was still running, waiting its turn.
   *
   * The composer stays live during a turn, which is an invitation to type the
   * next thing while the model works — and until this existed, pressing Enter
   * on it did nothing at all, silently. One slot rather than a list: a second
   * message typed ahead replaces the first, because a queue of three is a
   * conversation nobody is having and the box gives no way to see or reorder
   * one.
   *
   * Drained only by a turn that finished on its own. See `send`.
   */
  queued: Outgoing | null;
  /**
   * Comments waiting to go with the next message, by conversation.
   *
   * Left on a turn's diff or a plan's steps while reading, and sent with
   * whatever is sent next — never into a turn already running. Kept per
   * conversation rather than cleared on a switch, for the same reason a draft
   * is parked: leaving a conversation is not a decision to throw away what you
   * wrote about it. See `taurus_host::remarks`.
   */
  remarks: Record<string, Remark[]>;
  /**
   * The conversations that are planning, from their next turn. See
   * `taurus_host::planning`.
   *
   * A copy of what the backend holds, set only once the backend has taken it,
   * so the composer never says a conversation is planning when its next turn
   * would be handed every tool. The backend writes it into the transcript,
   * and `resume` reads it back from there.
   */
  planning: Record<string, boolean>;
  /**
   * The last message actually sent, so a turn that died can be tried again.
   *
   * Held rather than read back off `entries`, because what a retry needs is
   * not only the text: the images and the pane the question was asked from
   * travelled with it, and a retry that dropped them would be re-asking a
   * different question.
   */
  sent: Outgoing | null;
  /**
   * The turn this conversation was in when Taurus stopped, from its
   * transcript. Offered to continue above the composer; cleared by the next
   * turn to start, continued or typed.
   */
  interrupted: InterruptedTurn | null;
  /** Set while a turn is running so the composer can show Stop instead of Send. */
  permission: PermissionRequest | null;
  /**
   * What this conversation allowed once and is about to be refused, offered
   * as standing grants the moment it is set to unattended. `null` when the
   * offer is not up: nothing was allowed once, or it has been answered.
   */
  leaving: string[] | null;
  proposals: SkillProposal[];
  agentProposals: AgentProposal[];
  /**
   * The data files loaded in this workspace.
   *
   * Held here rather than fetched per component because two things read it —
   * the pane, and every dataset card in the transcript — and a card that
   * fetched for itself would make a conversation with six of them six round
   * trips that all ask the same question.
   *
   * Pointers only. Nothing about what is *in* a dataset is cached anywhere: a
   * profile is a statement about the file as it is now, and a stored one would
   * be wrong the moment somebody rewrote the file, silently, from the tool
   * meant to catch exactly that.
   */
  datasets: Dataset[];
  error: string | null;
  /** The banner's message is information, not a failure: shown neutral, as a
   *  status rather than an alert. */
  errorIsNotice: boolean;

  init: () => Promise<void>;
  startSession: (providerId: string, model: string) => Promise<void>;
  /** Reopens a saved conversation and redraws it. */
  resume: (sessionId: string) => Promise<void>;
  /**
   * `resume` for a click, which has nothing to catch with: a failure goes to the
   * banner and the conversation on screen stays. `resume` itself still rejects,
   * because opening a workspace falls through to a fresh conversation on it.
   */
  openConversation: (sessionId: string) => Promise<void>;
  /**
   * Picks up the turn running in the conversation on screen, if one is.
   *
   * Called after every open, unconditionally: whether a turn is running is the
   * one thing this window cannot work out for itself. A conversation with
   * nothing running answers so and this does nothing.
   */
  attach: (sessionId: string) => Promise<void>;
  /**
   * Says whether anybody is here to answer this conversation.
   *
   * Turning it on while a question is on screen answers that question with a
   * refusal: the point of the switch is that the turn carries on without you,
   * and a dialog left up is exactly what stops it.
   */
  setUnattended: (unattended: boolean) => Promise<void>;
  /**
   * Makes the rules the leaving dialog offered standing for this workspace.
   * The same write "Always here" on each of their prompts would have made.
   */
  grantLeaving: (rules: string[]) => Promise<void>;
  /** Closes the leaving dialog with nothing granted. */
  dismissLeaving: () => void;
  /**
   * Erases a saved conversation. Deleting the open one starts a replacement on
   * the same provider and model, so the app is never left without a session.
   */
  remove: (sessionId: string) => Promise<void>;
  /**
   * Gives a conversation a title of its own. An empty one restores the title
   * derived from its first question.
   */
  rename: (sessionId: string, title: string) => Promise<void>;
  /**
   * Moves this conversation to another model or backend, keeping it.
   *
   * Not a new conversation, which is what changing either picker used to mean.
   * A second opinion on the question you just asked is worth more than a blank
   * transcript, and none of the history is provider-shaped — see `switchModel`
   * in the API layer.
   */
  switchModel: (providerId: string, model: string) => Promise<void>;
  /**
   * Replaces the pinned plan with the person's edit of it.
   *
   * Answers with what became of it, for the panel to act on: it closes its
   * editor on a save, and goes back to the current plan when the model moved
   * it in the meantime. `seen` is the plan the editor was opened on, which is
   * what makes "in the meantime" detectable. `null` with no conversation open.
   */
  editPlan: (seen: Step[], steps: Step[]) => Promise<PlanEdited | null>;
  send: (
    text: string,
    images?: Attachment[],
    /** What the Data pane was showing, when the message came from it. */
    onScreen?: OnScreen | null,
    /** Continue the interrupted turn instead. See `continueInterrupted`. */
    continuing?: boolean,
    /** Take this conversation's waiting comments with it. Off for a retry. */
    commenting?: boolean,
    /** This message approves the plan. See `approvePlan`. */
    approving?: boolean,
  ) => Promise<boolean>;
  /**
   * A message `send` took from the box and then couldn't start, waiting to be
   * put back where it was typed.
   *
   * Only the comments' path can do this: composing them is a round trip, and
   * the window can move to another conversation, or another send can start a
   * turn, while it is out. The box has been cleared by then, so without this
   * what was typed would be gone. The window puts it back — into the box, or
   * parked as that conversation's draft — and calls `takeReturned`.
   */
  returned: { sessionId: string; text: string; images: Attachment[] } | null;
  takeReturned: () => void;
  /**
   * Sends the last message again, for a turn that died before answering.
   *
   * A resend and not a resume: the harness has no way to pick a turn back up
   * partway, so this is a second turn asking the same thing. Where the first
   * one had already written files before it broke, both turns are in the
   * checkpoint log and either can be rewound — which is the honest way round,
   * since silently folding them together would leave a rewind that undid
   * twice as much as its label said.
   */
  retry: () => Promise<void>;
  /**
   * Continues the turn Taurus stopped in the middle of. Nothing is replayed:
   * the model reads which calls have unknown outcomes and decides what's left.
   */
  continueInterrupted: () => Promise<void>;
  /**
   * Starts a new conversation from just before `turn` of `sessionId`, puts
   * the files back to that point, and opens it. The original is kept, with
   * its files set aside. Rejects with the backend's sentence.
   */
  fork: (sessionId: string, turn: number) => Promise<Forked>;
  /**
   * `fork`, before the question whose transcript turn is `turnId`. Any
   * question, including one whose turn changed no files.
   */
  forkBefore: (sessionId: string, turnId: string) => Promise<Forked>;
  /** Puts this conversation's files back in the workspace. See `away`. */
  switchHere: () => Promise<void>;
  /**
   * Reads each delegate of a reopened conversation back from its transcript,
   * for the agents panel. Only the ones this window didn't watch, once each.
   */
  restoreAgents: () => Promise<void>;
  /** Throws away a message typed ahead, without sending it. */
  unqueue: () => void;
  /** Starts or stops planning in a conversation, from its next turn. */
  setPlanning: (sessionId: string, planning: boolean) => Promise<void>;
  /**
   * Approves the plan on screen: stops planning, and sends the message that
   * says so, with any comments on its steps. A no-op during a turn — the plan
   * it would approve is still being written.
   */
  approvePlan: () => Promise<void>;
  /** Adds a comment to go with this conversation's next message. */
  addRemark: (sessionId: string, remark: Remark) => void;
  /** Takes back one of this conversation's waiting comments, by position. */
  removeRemark: (sessionId: string, index: number) => void;
  /**
   * Drops the comments on turns a rewind has undone: `turn` and every one after
   * it. Each quotes a line that is no longer in the file, and sending it would
   * ask the model about code that does not exist.
   */
  dropRemarksFrom: (sessionId: string, turn: number) => void;
  stop: () => Promise<void>;
  answerPermission: (decision: PermissionDecision) => Promise<void>;
  /**
   * Brings the dialog in line with what's actually waiting: keeps the prompt on
   * screen if it still is, and otherwise shows the oldest one that is. An event
   * only reaches a page that's listening, and only one prompt shows at a time,
   * so this is how a prompt raised during a reload, or behind another one, gets
   * seen. The slot takes one prompt by id, so arriving both ways shows it once.
   */
  syncPermission: () => Promise<void>;
  /**
   * Re-reads the skill and agent proposals still waiting. They are raised once,
   * as an event, so one raised during a reload or before the listener existed
   * would otherwise never be seen, and its backend entry never answered.
   */
  syncProposals: () => Promise<void>;
  /**
   * Releases the tool call parked behind a question card. One answer per
   * question, in order; an empty one is a skip, which every question allows.
   *
   * Rejects if the call did not land, having already raised the banner. The
   * card catches that to make itself answerable again — see `QuestionsCard`.
   */
  answerQuestions: (id: string, answers: Answer[]) => Promise<void>;
  /** `edited` is the proposal as the person changed it in the editor. */
  resolveProposal: (
    id: string,
    approve: boolean,
    target?: "project" | "user",
    edited?: SkillProposal,
  ) => Promise<void>;
  resolveAgentProposal: (
    id: string,
    approve: boolean,
    target?: "project" | "user",
    edited?: AgentProposal,
  ) => Promise<void>;
  /**
   * Moves the whole app to another folder.
   *
   * Not a setting applied to the conversation on screen: a session's transcript
   * is written under the workspace it was started in and its checkpoints are
   * keyed by it, so the conversation is closed and this workspace's own is
   * opened in its place. See `adoptWorkspace`.
   */
  setWorkspace: (path: string) => Promise<void>;
  /**
   * Opens whatever this workspace has — its most recent conversation, or a
   * fresh one on the provider and model it was last worked in.
   *
   * Shared by startup and the workspace switch, which have to agree: a folder
   * opened from the picker must land in the same state as one the app was
   * launched into.
   *
   * `listed` is a listing a caller already had in flight — startup asks for it
   * alongside the status rather than after it. A switch has none, and fetches
   * its own.
   */
  adoptWorkspace: (listed?: Promise<SessionMeta[]>) => Promise<void>;
  /**
   * Re-reads the status and the trust question together.
   *
   * Not the ordinary route any more: status is pushed, and everything that
   * changes it says so. This is for the caller that has just done something
   * on disk and wants both answers in hand before it goes on — which, since
   * trust is asked for rather than pushed, is the only way to get the pair.
   */
  refresh: () => Promise<void>;
  /**
   * Re-asks what nothing can push: the trust question, and the dataset list.
   *
   * What returning to the window calls. Not the status — that is pushed
   * whenever any part of it moves, and asking for it on every focus rebuilt
   * all of it, git and the theme included, to say what the window already
   * showed. Trust is different: what changes it is a file appearing in a
   * directory nobody watches, and a `git pull` arrives with no event.
   */
  recheck: () => Promise<void>;
  /**
   * Answers the trust question for this workspace.
   *
   * The reload that follows on the backend — saying yes is what loads this
   * project's skills, agents, and servers — arrives on `EVENT_STATUS`, so a
   * banner cannot vanish while the drawers still show the old set.
   */
  decideTrust: (trusted: boolean) => Promise<void>;
  /**
   * Re-reads the conversation list and this conversation's changed files, both
   * at once.
   */
  reload: () => Promise<void>;
  /**
   * Re-reads this conversation's changed files, and not the conversation list.
   *
   * What opening a conversation needs. The list arrives by event whenever a
   * conversation in it moves, and re-reading it opens and partly parses every
   * transcript in the workspace — on every switch, to say what the rail
   * already shows.
   */
  refreshChanged: () => Promise<void>;
  /**
   * Re-reads what datasets this workspace has.
   *
   * Never load-bearing: a stale list costs a card that says "not loaded" and
   * a tab that is one refresh behind, so a failure is logged and swallowed
   * rather than raised over whatever the user was actually doing.
   */
  refreshDatasets: () => Promise<void>;
  /**
   * Drops a dataset from the list. The file it pointed at is not touched.
   *
   * Answers from the backend's own remaining list rather than filtering the
   * one in hand, so the pane redraws from what is on disk instead of from a
   * guess about what is on disk.
   */
  forgetDataset: (name: string) => Promise<void>;
  /**
   * Puts something in the error banner from outside the store.
   *
   * The banner is the one place the window says something went wrong, and a
   * failure that happens in a pane — a save that could not be written — has
   * nowhere else to go. Everything else here sets `error` on its own way past;
   * this is the door for the parts of the app that do their own IO.
   */
  noteError: (message: string) => void;
  /** The same banner for something worth saying that is not a failure. */
  noteNotice: (message: string) => void;
  dismissError: () => void;
}

let counter = 0;
const nextId = () => `e${++counter}`;

/**
 * Lets go of a conversation the view has moved on from.
 *
 * The conversation is not deleted: it is on disk and reopens from the rail.
 * This releases the backend's live copy, which is otherwise held — every
 * message, and every image ever attached to one — for the life of the process,
 * with nothing to reach it by once the UI has stopped pointing at it.
 *
 * `replacement` is the session taking its place, so re-opening the conversation
 * that is already open does not close the thing it just returned.
 *
 * Never throws. Failing to let go of something is not worth an error banner
 * over the conversation that succeeded.
 */
async function release(session: CreatedSession | null, replacement?: string) {
  if (!session || session.id === replacement) return;
  try {
    await api.closeSession(session.id);
  } catch (e) {
    console.warn("could not close the previous conversation", e);
  }
}

/**
 * Guards `init` against React StrictMode, which runs effects twice in dev.
 * Without it, startup creates two sessions and registers two sets of event
 * listeners, so every permission prompt would arrive duplicated.
 */
let initialized = false;

/**
 * The unsubscribe of every app-lifetime listener `init` registers, so a hot
 * reload of this module can take them down. Dropped, each reload of the store
 * in development left the old set wired to a dead store, and Tauri keeps a
 * listener's id for the webview's lifetime, so every later event was handed to
 * each of them.
 */
const listeners: Array<Promise<() => void>> = [];
function kept<T extends () => void>(listening: Promise<T>): Promise<T> {
  listeners.push(listening);
  return listening;
}

/**
 * Which request to change conversation is the latest. Two clicks are two round
 * trips, and the one that answers last isn't always the one asked last: a long
 * transcript clicked first would land over the short one clicked after it.
 */
let openTicket = 0;
/** What the latest of those asked for. */
let wantedConversation: string | null = null;

/**
 * The view currently drawing a conversation's turn.
 *
 * A turn outlives the view of it, so one turn can have two: the call that
 * started it is still streaming to the window that sent it, and coming back to
 * that conversation after looking elsewhere attaches a second. Only the newest
 * folds. Without this the round in progress would be drawn twice, interleaved.
 */
let watching: ReturnType<typeof batchEvents> | null = null;

/**
 * Folds one turn's events into the conversation on screen, a frame at a time.
 *
 * See `batchEvents` for the batching. The changed-file set, the canvas and the
 * open-document set are folded in the same pass: they arrive on the same
 * ordered stream, and watching for them separately would put a second render
 * behind every one of these.
 *
 * Two things can make a batch not ours, and both drop it rather than draw it.
 * A newer view of the same conversation has taken over, or the window has
 * moved to another conversation entirely — in which case the turn is still
 * running and still being recorded, and coming back re-reads the transcript
 * and attaches afresh.
 */
/** The prompt whose answer is on its way, which a read may still list. */
let promptInFlight: string | null = null;

function turnStream(
  sessionId: string,
  get: () => Store,
  set: (partial: Partial<Store> | ((s: Store) => Partial<Store>)) => void,
  /**
   * Whether this view may read the turn aloud. Only the window that sent it:
   * a turn attached to partway through would start reading mid-sentence.
   */
  speak = false,
  /**
   * Whether this view is catching up on a turn already running. See
   * `withoutRecordedProse`.
   */
  catchingUp = false,
) {
  let prose: "unknown" | "recorded" | "live" = catchingUp ? "unknown" : "live";
  let roundOpened = false;
  const stream = batchEvents((batch) => {
    if (watching !== stream || get().session?.id !== sessionId) return;
    let events = batch;
    if (prose !== "live") {
      if (prose === "unknown") prose = recordedRound(get().entries) ? "recorded" : "live";
      if (prose === "recorded") {
        const caught = withoutRecordedProse(events, roundOpened);
        events = caught.events;
        roundOpened = caught.opened;
        if (caught.done) prose = "live";
      }
    }
    // Checked per batch rather than once, so switching it off mid-reply
    // stops feeding the rest. What's already queued is the Stop button's.
    if (speak && get().status?.settings.speech?.read_aloud) speech.hear(events);
    set((s) => ({
      ...foldTurn(events, s.entries, s.agents),
      changed: events.reduce(mergeChanged, s.changed),
      context: events.reduce(mergeContext, s.context),
    }));
    // Conditional, and deliberately so: a turn re-reads nothing on principle
    // (see the note at the end of `send`). This is not that — it fires only on
    // the one event that can have changed the answer, and the card the turn has
    // already drawn is pointing at the dataset it loaded. Waiting for the turn
    // to end would leave that card reading "not loaded" for as long as the turn
    // keeps working.
    if (loadedADataset(events, get().entries)) void get().refreshDatasets();
    // The canvas opens as the call is *announced*, not when it finishes. That
    // is the whole feel of the feature: "open the readme" puts the readme on
    // screen while the model is still typing the sentence about it, rather than
    // a beat later once a tool has returned.
    const open = opened(events);
    if (open) set((s) => ({ opening: { ...open, at: (s.opening?.at ?? 0) + 1 } }));
    // Every path this batch wrote, so a document open on one of them can
    // reload — or, if it has unsaved typing in it, say so rather than lose it.
    // Folded here with the rest, so a write costs no extra render.
    const paths = events.flatMap((e) => (e.type === "files_changed" ? e.paths : []));
    if (paths.length > 0) {
      set((s) => ({ wrote: { paths, at: (s.wrote?.at ?? 0) + 1 } }));
    }
    // Out of round trips: the strip above the composer offers Continue once
    // the turn ends, the same one a reopened conversation shows.
    const out = events.filter((e) => e.type === "out_of_rounds").pop();
    if (out?.type === "out_of_rounds") {
      set({
        interrupted: {
          unanswered: 0,
          attempts: out.attempts,
          max_attempts: out.max_attempts,
          cause: "ceiling",
        },
      });
    }
  });
  watching = stream;
  return stream;
}

/**
 * Whether the transcript just read already holds the round in progress.
 *
 * A round's calls are written down before they run, with the prose and
 * reasoning that came before them, and a card read from disk has no start time.
 * A running one of those means the replay's text for this round is already on
 * screen.
 */
function recordedRound(entries: Entry[]): boolean {
  return entries.some(
    (e) => e.kind === "tool" && e.status === "running" && e.startedAt === undefined,
  );
}

/**
 * The replay of a round the transcript already holds, less its prose.
 *
 * Its text and reasoning are what the transcript drew; folded again they open a
 * second bubble after the round's cards, saying the same thing. Everything up
 * to the round's first call or the next round is dropped as prose; `done` once
 * either arrives, after which nothing more is the transcript's.
 *
 * The replay opens with the round's own `iteration_started` — publishing one is
 * what resets it — so that one is kept and is not the cut. `opened` carries
 * whether it has gone by, for a replay split across batches.
 */
export function withoutRecordedProse(
  events: UiEvent[],
  opened = false,
): { events: UiEvent[]; done: boolean; opened: boolean } {
  let at = -1;
  for (let i = 0; i < events.length; i++) {
    const e = events[i];
    if (e.type === "tool_call_started" || (e.type === "iteration_started" && opened)) {
      at = i;
      break;
    }
    opened = true;
  }
  const head = at < 0 ? events : events.slice(0, at);
  const kept = head.filter((e) => e.type !== "text_delta" && e.type !== "thinking_delta");
  return at < 0
    ? { events: kept, done: false, opened }
    : { events: [...kept, ...events.slice(at)], done: true, opened };
}

/**
 * A pushed status, keeping whatever did not move.
 *
 * Every push is the whole status, and most change one field or none — a note
 * saved, a count gone up by one. Taken wholesale, each handed every drawer
 * reading `status` a new object, and each drawer redrew to show the same
 * thing. The held object comes back when nothing moved; otherwise each field
 * that did not move keeps the value it had, so a selector on one part of the
 * status sees a change only when that part changed.
 */
export function settle(held: AppStatus | null, pushed: AppStatus): AppStatus {
  if (!held) return pushed;
  const keys = Object.keys(pushed) as (keyof AppStatus)[];
  let moved = keys.length !== Object.keys(held).length;
  const next = { ...pushed };
  for (const key of keys) {
    if (unchanged(held[key], pushed[key])) {
      (next as Record<string, unknown>)[key] = held[key];
    } else {
      moved = true;
    }
  }
  return moved ? next : held;
}

/** The same value, for plain data that came over IPC. */
function unchanged(a: unknown, b: unknown): boolean {
  return a === b || JSON.stringify(a) === JSON.stringify(b);
}

/**
 * Opens a fork the backend just made. It's a conversation like any other,
 * opened the way the rail opens one, and the listing is re-read for its new
 * row and label.
 */
async function openFork(get: () => Store, forked: Forked): Promise<Forked> {
  if (forked.id) await get().resume(forked.id);
  await get().reload();
  return forked;
}

export const useStore = create<Store>((set, get) => ({
  status: null,
  trust: null,
  session: null,
  away: null,
  sessions: [],
  entries: [],
  changed: [],
  opening: null,
  wrote: null,
  context: null,
  agents: NO_AGENTS,
  delegates: [],
  busy: false,
  turn: null,
  unattended: false,
  running: [],
  stopping: false,
  resuming: false,
  queued: null,
  remarks: {},
  planning: {},
  returned: null,
  sent: null,
  interrupted: null,
  permission: null,
  leaving: null,
  proposals: [],
  agentProposals: [],
  datasets: [],
  error: null,
  errorIsNotice: false,

  init: async () => {
    if (initialized) return;
    initialized = true;

    /*
     * Three round trips that do not depend on each other, started together
     * rather than one after the next.
     *
     * Each is its own IPC call, and `listSessions` opens and partly parses
     * every transcript in the workspace — so waiting for each in turn put the
     * sum of all three in front of the first frame the user can do anything
     * with. The listing is started here and handed on rather than fetched
     * inside `adoptWorkspace`, because that call is also the workspace switch,
     * where there is nothing to have started early.
     */
    const listing = api.listSessions();
    // Marked as handled the moment it exists. `adoptWorkspace` still awaits
    // this same promise and still sees the failure; without this, a listing
    // that fails while the two below are in flight is an unhandled rejection
    // in the window before anything is there to catch it.
    listing.catch(() => {});

    // Read at startup, not on first refresh: the banner is about the state the
    // session is already running in, and one that appeared a minute later would
    // be reporting config that had been unread the whole time.
    //
    // A failure is said, and the rest of startup still runs. Unhandled, it
    // left the window on the first-run screen with no listeners wired, so not
    // even a later status push could bring it back.
    try {
      const [status, trust] = await Promise.all([api.getStatus(), api.workspaceTrust()]);
      set({ status, trust });
    } catch (e) {
      set({
        error: `Taurus couldn't read its status at startup: ${e}. It fills in on the next update; restart the app if it doesn't.`,
      });
    }

    // Never over a prompt already up: that one's turn is still waiting on it.
    // A prompt held back here is picked up by `syncPermission`, and so is one
    // raised before this listener existed, which is why that waits for it.
    void api
      .onPermissionRequest((permission) => set((s) => (s.permission ? {} : { permission })))
      .then((off) => {
        listeners.push(Promise.resolve(off));
        return get().syncPermission();
      });
    // By id, so one that arrives both as the event and in the list below
    // shows once.
    void Promise.all([
      kept(api.onSkillProposal((proposal) =>
        set((s) =>
          s.proposals.some((p) => p.id === proposal.id)
            ? {}
            : { proposals: [...s.proposals, proposal] },
        ),
      )),
      kept(api.onAgentProposal((proposal) =>
        set((s) =>
          s.agentProposals.some((p) => p.id === proposal.id)
            ? {}
            : { agentProposals: [...s.agentProposals, proposal] },
        ),
      )),
    ]).then(() => get().syncProposals());

    // The status above is the only one that is asked for. Every later change to
    // it is pushed — a reload, a workspace switch, a settings write, a turn
    // that left a note behind — so the rail's counts stop being as old as
    // whatever the user last happened to click.
    void kept(api.onStatus((status) => set((s) => ({ status: settle(s.status, status) }))));
    void kept(speech.listenForSpeech());

    // One conversation at a time, merged into the list already held. This is
    // what puts a new conversation in the rail the moment its first question
    // reaches disk, rather than when the turn answering it is over.
    void kept(
      api.onSession((session) =>
        set((s) => ({ sessions: mergeSession(s.sessions, session, s.status) })),
      ),
    );

    // Whether a conversation is mid-turn, from the one place that knows it.
    // This is what ends a turn on screen that this window did not start — one
    // it attached to after a reload, or after looking at something else — and
    // what keeps the composer from offering to send into a turn still running.
    void kept(api.onTurn(({ session, turn }) => {
      // The end of a turn overtakes the last of what it said, which is still
      // waiting out its frame in the batch. Closed first, that tail opened a
      // bubble of its own, cutting the answer's last sentence in two on screen
      // until the transcript was next read.
      if (!turn && get().session?.id === session) watching?.flush();
      set((s) => {
        const running = turn
          ? s.running.includes(session)
            ? s.running
            : [...s.running, session]
          : s.running.filter((id) => id !== session);
        if (s.session?.id !== session) return { running };
        if (turn) return { running, busy: true, turn };
        // The open bubble is closed here as well as in `send`, because the
        // window watching a turn end is not always the one that started it.
        return { running, busy: false, turn: null, entries: closeOpen(s.entries) };
      });
      // Stop withdraws what the turn was waiting on, and no call is there to take
      // the dialog down in a window that only attached to it.
      if (!turn) void get().syncPermission();
    }));

    // What was already running when this window opened. Everything after it is
    // the push above; this is the one read.
    api.runningSessions().then(
      (running) => set({ running }),
      (e) => console.warn("could not read which conversations are working", e),
    );

    // The turn's own stream reports files as it changes them; this is the one
    // thing that takes them back off the list. Scoped to the conversation on
    // screen, because a rewind can be run against one that is not.
    void kept(
      api.onChanged(({ session, files }) =>
        set((s) => (s.session?.id === session ? { changed: files } : {})),
      ),
    );

    await get().adoptWorkspace(listing);
  },

  adoptWorkspace: async (listed) => {
    // Reopen this workspace's most recent conversation. Failing that — a first
    // run, a deleted transcript, a model that no longer exists — fall through
    // to a fresh session rather than leaving the app with none.
    try {
      const sessions = await (listed ?? api.listSessions());
      set({ sessions });
      if (sessions[0]) {
        await get().resume(sessions[0].id);
        return;
      }
    } catch (e) {
      console.warn("could not open this workspace's last conversation", e);
    }

    // The provider and model this workspace was last worked in, when both are
    // still available. Read from the store rather than captured, because a
    // workspace switch has just replaced them: settings are resolved per
    // workspace, so the folder being opened may name a different pair.
    const status = get().status;
    if (!status) return;
    const { last_provider, last_model } = status.settings;
    const provider =
      status.providers.find((p) => p.id === last_provider) ?? status.providers[0];
    if (!provider) return;
    try {
      const models = await api.listModels(provider.id);
      const model =
        models.find((m) => m.id === last_model)?.id ?? models[0]?.id;
      if (model) await get().startSession(provider.id, model);
    } catch (e) {
      // A provider that is not running is expected on first launch; the user
      // picks one from the header.
      set({ error: String(e) });
    }
  },

  startSession: async (providerId, model) => {
    // Asked for after whatever is still being opened, so that one is dropped.
    openTicket += 1;
    wantedConversation = null;
    if (get().resuming) set({ resuming: false });
    const previous = get().session;
    const session = await api.createSession(providerId, model);
    speech.leave();
    // Released only once the replacement is in hand, so a provider that has
    // gone away leaves the conversation on screen rather than closing it in
    // exchange for nothing.
    await release(previous, session.id);
    set({
      session,
      away: null,
      entries: [],
      changed: [],
      opening: null,
      wrote: null,
      // The turn on screen is the one being left, which may still be running.
      // It ends on its own, and when it does nothing here hears of it, because
      // what's on screen is no longer its conversation: kept, these would hold
      // the new one on Stop with a turn it doesn't have.
      busy: false,
      turn: null,
      stopping: false,
      leaving: null,
      // Both belong to the conversation being left. A message typed ahead in
      // one must not fire in another, and the way back to a turn that failed
      // is not offered for a turn that is no longer on screen.
      queued: null,
      sent: null,
      interrupted: null,
      // The same: each conversation carries its own answer, and `attach` fills
      // this in with the one being opened. Cleared rather than kept, so the
      // moment between the two shows the safe answer.
      unattended: false,
      context: null,
      agents: NO_AGENTS,
      delegates: [],
      error: null,
    });
    // Nothing to re-read. A new conversation has changed no files, and it is
    // not in the list until its first question reaches disk — which the list
    // is told about by event.
    if (!session.native_tools) {
      set((s) => ({
        entries: [
          ...s.entries,
          {
            kind: "notice",
            id: nextId(),
            tone: "info",
            text: `${model} has no built-in tool calling. Taurus will use prompted tool calls instead — this works, but expect the occasional retry.`,
          },
        ],
      }));
    }
  },

  openConversation: async (sessionId) => {
    try {
      await get().resume(sessionId);
    } catch (e) {
      set({ error: `Couldn't open that conversation: ${e}` });
    }
  },

  resume: async (sessionId) => {
    const ticket = ++openTicket;
    wantedConversation = sessionId;
    if (get().session?.id !== sessionId) speech.leave();
    // Raised around the whole thing rather than only the round trip: the
    // transcript on screen is still the previous conversation's until the
    // `set` below replaces it, and that is the whole of what this marks.
    set({ resuming: true });
    try {
      const {
        messages,
        switches,
        plan_edits: planEdits,
        unattended: unattendedMarks = [],
        turns,
        interrupted,
        delegates = [],
        away,
        forked_from: _forkedFrom,
        planning = false,
        ...session
      } = await api.resumeSession(sessionId);
      // A later click has overtaken this one. What it opened is closed unless
      // that click wanted the same conversation, or it is already on screen.
      const overtaken = async () => {
        if (ticket === openTicket) return false;
        if (wantedConversation !== session.id && get().session?.id !== session.id) {
          await release(session);
        }
        return true;
      };
      if (await overtaken()) return;
      // As in `startSession`: a resume that fails must leave the conversation
      // on screen exactly as it was. Read now rather than when this was asked:
      // whatever the window moved to meanwhile is what is being replaced.
      await release(get().session, session.id);
      if (await overtaken()) return;
      set({
        session,
        away: away ?? null,
        entries: linkDelegates(
          interrupted
            ? unknownOutcomes(
                entriesFromMessages(messages, switches, turns, planEdits, unattendedMarks),
              )
            : entriesFromMessages(messages, switches, turns, planEdits, unattendedMarks),
          delegates,
        ),
        interrupted: interrupted ?? null,
        changed: [],
        opening: null,
        wrote: null,
        // As in `startSession`. `attach` puts back the one this conversation
        // is running, if it is.
        busy: false,
        turn: null,
        stopping: false,
        leaving: null,
        queued: null,
        sent: null,
        unattended: false,
        context: null,
        agents: NO_AGENTS,
        delegates,
        error: null,
        // The backend's word on it, which outlives the window: a conversation
        // left waiting on a plan's approval reopens still waiting.
        planning: { ...get().planning, [session.id]: planning },
      });
      // Its changed files, and not the list it was opened from.
      void get().refreshChanged();
      // And the turn it may be in the middle of. Not awaited: the transcript
      // is already on screen, and what this adds is the part still being
      // written.
      void get().attach(session.id);
    } catch (e) {
      // Nobody is waiting on an answer that was overtaken.
      if (ticket === openTicket) throw e;
    } finally {
      if (ticket === openTicket) set({ resuming: false });
    }
  },

  attach: async (sessionId) => {
    // Registered before the call, because the catch-up is sent during it: the
    // events of the round in progress arrive on this channel before the answer
    // saying there was one.
    const stream = turnStream(sessionId, get, set, false, true);
    let attached;
    try {
      attached = await api.attachSession(sessionId, stream.push);
    } catch (e) {
      // Not a banner. What the user asked for was to open the conversation,
      // and it is open; this is the part that says whether it is working.
      console.warn("could not attach to the turn in this conversation", e);
      return;
    }

    // Opened, then left again before the answer came back.
    if (get().session?.id !== sessionId) return;

    set({
      busy: Boolean(attached.turn),
      turn: attached.turn ?? null,
      // A conversation's own answer, which is why it is read on every open
      // rather than kept as the window's: two conversations can disagree, and
      // the one being left keeps whatever it was told.
      unattended: attached.unattended,
    });

    if (attached.dropped > 0) {
      set((s) => ({
        entries: [
          ...s.entries,
          {
            kind: "notice",
            id: nextId(),
            tone: "info",
            text:
              "The start of what the model is saying now isn't shown: this round " +
              "ran on longer than is kept for a window that wasn't watching it. " +
              "Reopen this conversation once the turn ends to read all of it.",
          },
        ],
      }));
    }
  },

  remove: async (sessionId) => {
    const open = get().session;
    try {
      await api.deleteSession(sessionId);
    } catch (e) {
      // The backend refuses to delete a conversation mid-turn, which is the one
      // failure a user can actually provoke. It belongs in the banner rather
      // than thrown at a click handler in the rail.
      return set({ error: String(e) });
    }
    // What was waiting on it goes with it, as the backend's copy did.
    set((s) => {
      const { [sessionId]: _planning, ...planning } = s.planning;
      const { [sessionId]: _remarks, ...remarks } = s.remarks;
      return { planning, remarks };
    });

    if (open?.id !== sessionId) return get().reload();

    // The conversation on screen is the one that just went. Replacing it beats
    // leaving the transcript showing a conversation that no longer exists, and
    // its provider and model were both working a moment ago.
    set({
      session: null,
      entries: [],
      changed: [],
  opening: null,
  wrote: null,
      queued: null,
      sent: null,
      context: null,
      agents: NO_AGENTS,
      delegates: [],
    });
    try {
      await get().startSession(open.provider_id, open.model);
    } catch (e) {
      // A provider that has since gone away. The rail, the first-run screen and
      // Settings all work with no session, so this is a message, not a dead end.
      set({ error: String(e) });
    }
    await get().reload();
  },

  rename: async (sessionId, title) => {
    const before = get().sessions;
    /*
     * Shown before it has landed, and only when there is something to show.
     *
     * The announcement comes back on `EVENT_SESSION`, a round trip later, so
     * until this the committed name flicked back to the old one for a frame —
     * which reads as the rename having been refused. An empty title is the one
     * case left alone: it restores the name derived from the conversation's
     * first question, which only the backend knows, and guessing at it would
     * be inventing a title rather than echoing one.
     */
    const wanted = title.trim();
    if (wanted) {
      set((s) => ({
        sessions: s.sessions.map((session) =>
          session.id === sessionId ? { ...session, title: wanted } : session,
        ),
      }));
    }

    try {
      // The result is ignored: the backend announces the rename on the same
      // event every other change to a listing entry arrives on, so taking it
      // from the return value as well would be the same news by two routes,
      // with two chances to disagree about the order they landed in.
      await api.renameSession(sessionId, title);
    } catch (e) {
      // Put the list back as it was rather than leaving a name on screen that
      // is not the one on disk.
      set({ sessions: before, error: String(e) });
    }
  },

  switchModel: async (providerId, model) => {
    const current = get().session;
    if (!current) return;
    if (current.provider_id === providerId && current.model === model) return;

    let session: CreatedSession;
    try {
      session = await api.switchModel(current.id, providerId, model);
    } catch (e) {
      // The backend refuses this mid-turn, and refuses a model the provider
      // will not serve. Both leave the conversation exactly where it was, so
      // this belongs in the banner rather than thrown at a `<select>`.
      return set({ error: String(e) });
    }

    set((s) => ({
      session,
      error: null,
      entries: [...s.entries, switchNotice(session)],
    }));
  },

  editPlan: async (seen, steps) => {
    const session = get().session;
    if (!session) return null;
    const result = await api.editPlan(session.id, seen, steps);
    // Drawn into the conversation it was made in, and only that one: the
    // window may have moved on while the call was out.
    if (result.outcome === "saved" && get().session?.id === session.id) {
      set((s) => ({ entries: [...s.entries, planEditNotice(result.mark)] }));
    }
    return result;
  },

  send: async (
    text,
    images = [],
    onScreen = null,
    continuing = false,
    commenting = true,
    approving = false,
  ) => {
    const { session, busy } = get();
    // Waiting comments go with whatever is sent next — except a continuation,
    // which carries no message, and a retry, whose text already holds the
    // comments it was first sent with.
    const remarks =
      session && commenting && !continuing
        ? (get().remarks[session.id] ?? NO_REMARKS)
        : NO_REMARKS;
    // Text is still required with an image attached. "What is wrong with this?"
    // is a question; a bare screenshot is a guess about what was wanted.
    // Comments are the exception: they say what they want on their own.
    if (!session || (!text.trim() && remarks.length === 0)) return false;

    // Held rather than refused. The composer stays typeable through a turn on
    // purpose — thinking of the next thing while the model works is most of
    // how this gets used — and the previous behaviour was to swallow the Enter
    // that ended that thought. See `queued` for why there is only ever one.
    //
    // Comments are not copied into the held message. They stay where they
    // are, and whichever send actually starts the next turn takes them.
    if (busy) {
      if (text.trim()) set({ queued: { text, images, onScreen } });
      return false;
    }

    if (remarks.length > 0) {
      const typed = text;
      let composed: string | null = null;
      try {
        composed = await api.composeMessage(typed, remarks);
      } catch (e) {
        set({ error: String(e) });
      }
      // Refused, or something else started a turn or moved the window to
      // another conversation while that was asked. Either way this send is
      // not the one that goes: the comments stay for the one that is, and
      // what was typed goes back where it was typed.
      const here = get().session?.id === session.id;
      if (composed === null || get().busy || !here) {
        if (here && get().busy && typed.trim()) {
          set({ queued: { text: typed, images, onScreen } });
        } else if (typed.trim() || images.length > 0) {
          set({ returned: { sessionId: session.id, text: typed, images } });
        }
        return false;
      }
      text = composed;
      // Only the ones composed into it: a comment added while that was out
      // has not been sent, and goes with the next message instead.
      set((s) => ({
        remarks: {
          ...s.remarks,
          [session.id]: (s.remarks[session.id] ?? NO_REMARKS).filter((r) => !remarks.includes(r)),
        },
      }));
    }

    set((s) => ({
      busy: true,
      stopping: false,
      error: null,
      // Cleared here rather than by the caller: this *is* the send the queue
      // was waiting for, whether it arrived from the box or from the drain
      // below.
      queued: null,
      // A continuation isn't a message to try again: its retry is another
      // continuation, which the banner offers while there are turns left.
      sent: continuing ? null : { text, images, onScreen },
      // Any turn that starts ends the interrupted one. A typed message
      // carries the unknown outcomes with it, just as a continuation does.
      interrupted: null,
      entries: [
        ...s.entries,
        continuing
          ? {
              kind: "notice",
              id: nextId(),
              tone: "info",
              text: continuingText(s.interrupted),
            }
          : { kind: "user", id: nextId(), text, images },
      ],
    }));

    // Whatever was being read, the last reply or one picked out, is over: a
    // voice going on about the old answer while the new one arrives is noise.
    speech.startTurn();
    const stream = turnStream(session.id, get, set, true);

    let died = false;
    try {
      await api.sendMessage(session.id, text, stream.push, images, onScreen, continuing, approving);
    } catch (e) {
      died = true;
      // Before the notice, so it reads after whatever the turn had already
      // streamed rather than in front of it.
      stream.flush();
      // Drawn only if this is still the conversation on screen. A turn left
      // running in another one says how it ended in its own transcript, and a
      // banner over somebody else's conversation would be the wrong place for
      // it — the same rule the `finally` below follows.
      if (get().session?.id === session.id) {
        set((s) => ({
          entries: [
            ...s.entries,
            {
              kind: "notice",
              id: nextId(),
              tone: "error",
              text: String(e),
              failed: true,
            },
          ],
        }));
      }
    } finally {
      stream.flush();
      speech.endTurn();
      // Whether planning ended depends on how far the turn got: the backend
      // ends it as the turn is built. So it is asked, not assumed.
      if (approving) {
        const still = await api.isPlanning(session.id).catch(() => true);
        set((s) => ({ planning: { ...s.planning, [session.id]: still } }));
      }
      // Everything past here is about the conversation on screen — the
      // composer, the open bubble, a message typed ahead. A turn can now be
      // left running while the window moves to another conversation, and this
      // is the moment that turn ends: none of it belongs to whatever is being
      // shown instead. Its own state is put back when it is reopened, by
      // `attach`.
      if (get().session?.id !== session.id) return true;
      // Read before the `set` below clears it. A turn the user stopped is not
      // a turn that finished, and the difference decides the drain.
      const stopped = get().stopping;
      set((s) => ({
        busy: false,
        stopping: false,
        // A turn that has ended has nothing waiting on a permission prompt:
        // Stop withdraws the question, and an answer to a dialog left up would
        // go nowhere. Another conversation's prompt is still waiting, though.
        permission:
          s.permission?.session && s.permission.session !== session.id ? s.permission : null,
        // Close the open assistant entry so the next turn starts a new bubble.
        entries: closeOpen(s.entries),
      }));

      /*
       * A message typed ahead goes now — but only after a turn that ran to the
       * end on its own.
       *
       * Stopping is the clearer of the two: pressing Stop and then watching
       * the thing you typed while it worked fire anyway is the opposite of
       * what the button said. A turn that died is the same argument at one
       * remove — whatever broke is still broken a millisecond later, and an
       * automatic resend would spend the rate limit rather than report it.
       *
       * Both leave the message where it is, and the composer draws it with a
       * way to send or drop it by hand. Nothing typed is thrown away by the
       * app deciding for you; that rule is the same one `withDraft` follows.
       */
      const { queued } = get();
      if (queued && !died && !stopped) {
        void get().send(queued.text, queued.images, queued.onScreen);
      }
      // Nothing is re-read here. The conversation's listing entry arrives on
      // `EVENT_SESSION` — pushed when its transcript first lands and again when
      // the turn ends — and the files it changed arrived on the turn's own
      // stream as it changed them. Asking again would be the same two answers,
      // a round trip and a directory scan later, at the one moment there is
      // nothing left to watch.
    }
    // A turn was started, however it went: the message is in the transcript.
    return true;
  },

  takeReturned: () => set({ returned: null }),

  retry: async () => {
    const { sent, busy } = get();
    // Guarded rather than trusted to the button being hidden: `send` would
    // otherwise queue this behind the running turn, and a retry that fires a
    // minute later is not one anybody asked for.
    if (!sent || busy) return;
    await get().send(sent.text, sent.images, sent.onScreen, false, false);
  },

  continueInterrupted: async () => {
    const { interrupted, busy } = get();
    if (!interrupted || busy) return;
    await get().send(continuePrompt(interrupted), [], null, true);
  },

  fork: async (sessionId, turn) => openFork(get, await api.forkTurn(sessionId, turn)),

  forkBefore: async (sessionId, turnId) =>
    openFork(get, await api.forkBefore(sessionId, turnId)),

  switchHere: async () => {
    const { session, away } = get();
    if (!session || !away) return;
    try {
      await api.switchTo(session.id);
      if (get().session?.id === session.id) set({ away: null });
      await get().reload();
    } catch (e) {
      set({ error: String(e) });
    }
  },

  restoreAgents: async () => {
    const session = get().session;
    if (!session) return;
    // In turn rather than all at once: a conversation that delegated thirty
    // times is thirty files, and the panel fills as they arrive.
    for (const meta of get().delegates) {
      // The card `linkDelegates` gave this delegate to, whose own id is what the
      // panel looks a run up by. Two delegations can share a call id.
      const call =
        get().entries.find(
          (e) => e.kind === "tool" && e.transcript?.session === meta.id,
        )?.id ?? meta.call;
      if (!call || get().agents[call] || get().session?.id !== session.id) continue;
      let run: AgentRun;
      try {
        run = runFromMessages(call, meta, await api.readSubagentTranscript(session.id, meta.id));
      } catch (e) {
        run = { ...runFromMessages(call, meta, []), error: `Couldn't read its transcript: ${e}` };
      }
      // A live run that arrived meanwhile wins: it's the fuller account.
      if (get().session?.id !== session.id || get().agents[call]) continue;
      set((s) => ({ agents: { ...s.agents, [call]: run } }));
    }
  },

  unqueue: () => set({ queued: null }),

  setPlanning: async (sessionId, planning) => {
    const was = !!get().planning[sessionId];
    try {
      await api.setPlanning(sessionId, planning);
    } catch (e) {
      set({ error: String(e) });
      return;
    }
    set((s) => ({
      planning: { ...s.planning, [sessionId]: planning },
      // A line where it changed, in the conversation it changed in.
      entries:
        was !== planning && s.session?.id === sessionId
          ? [...s.entries, planningNotice(planning)]
          : s.entries,
    }));
  },

  approvePlan: async () => {
    const { session, busy } = get();
    if (!session || busy) return;
    let text: string;
    try {
      text = await api.planApproval();
    } catch (e) {
      set({ error: String(e) });
      return;
    }
    if (get().session?.id !== session.id) return;
    // Planning ends with the turn this starts, in the backend, or not at all:
    // a send that doesn't start one leaves the conversation planning, so the
    // next message anyone types isn't handed every tool with nothing approved.
    // The pill says so from the moment the turn begins.
    set((s) => ({ planning: { ...s.planning, [session.id]: false } }));
    const started = await get().send(text, [], null, false, true, true);
    if (started) return;
    set((s) => ({ planning: { ...s.planning, [session.id]: true } }));
    // Nobody typed the approval, so it isn't handed back to the box: Approve
    // is, by planning being on again.
    if (get().returned?.text === text) get().takeReturned();
  },

  addRemark: (sessionId, remark) =>
    set((s) => ({
      remarks: { ...s.remarks, [sessionId]: [...(s.remarks[sessionId] ?? NO_REMARKS), remark] },
    })),

  dropRemarksFrom: (sessionId, turn) =>
    set((s) => ({
      remarks: {
        ...s.remarks,
        [sessionId]: (s.remarks[sessionId] ?? NO_REMARKS).filter(
          (r) => r.anchor.kind !== "diff" || r.anchor.turn < turn,
        ),
      },
    })),

  removeRemark: (sessionId, index) =>
    set((s) => ({
      remarks: {
        ...s.remarks,
        [sessionId]: (s.remarks[sessionId] ?? NO_REMARKS).filter((_, i) => i !== index),
      },
    })),

  stop: async () => {
    const { session } = get();
    if (!session) return;
    // Set before the call, not after it: the whole point is to say something
    // during the wait. Cleared by the turn ending, in `send`'s `finally` —
    // which is the only thing that knows the cancel actually took.
    set({ stopping: true });
    try {
      await api.cancelSession(session.id);
    } catch (e) {
      // The turn is still running, so the button has to become pressable
      // again. Anything else leaves a conversation that cannot be stopped and
      // does not say why.
      set({ stopping: false, error: String(e) });
    }
  },

  setUnattended: async (unattended) => {
    const { session, permission } = get();
    if (!session) return;

    // Optimistic, and not put back on failure: what this sets is a switch on
    // the conversation, and a window showing "asks you" while the harness
    // refuses everything would be worse than the banner.
    set({ unattended });
    try {
      const mark = await api.setUnattended(session.id, unattended);
      // Only when the setting actually changed and the transcript took it, so
      // the line on screen is the line a reopen will draw.
      if (mark && get().session?.id === session.id) {
        set((s) => ({ entries: [...s.entries, unattendedNotice(mark)] }));
      }
    } catch (e) {
      set({ unattended: !unattended, error: String(e) });
      return;
    }

    // A question already on screen is the thing that would hold the turn for
    // as long as somebody is away, so leaving answers it. Refused, because
    // that is the only answer this switch ever gives — see `set_unattended`.
    // The switch belongs to this conversation, so another's question stays up.
    const ours = permission && (!permission.session || permission.session === session.id);
    if (unattended && ours) await get().answerPermission("deny");
    if (!unattended) return set({ leaving: null });

    // What was allowed once is what the run is about to be refused, so this
    // is the moment to offer making it standing. The switch itself widens
    // nothing — the offer is a separate, deliberate press, and declining it
    // leaves the conversation unattended all the same.
    try {
      const rules = await api.onceAllowedRules(session.id);
      if (rules.length && get().session?.id === session.id) {
        set({ leaving: rules });
      }
    } catch (e) {
      console.warn("could not list what this conversation allowed once", e);
    }
  },

  grantLeaving: async (rules) => {
    set({ leaving: null });
    try {
      await api.grantPermissionRules(rules);
    } catch (e) {
      set({ error: String(e) });
    }
  },

  dismissLeaving: () => set({ leaving: null }),

  answerPermission: async (decision) => {
    const { permission } = get();
    if (!permission) return;
    // Cleared first, so the dialog goes the moment a button is pressed rather
    // than a round trip later.
    set({ permission: null });
    promptInFlight = permission.id;
    try {
      await api.respondPermission(permission.id, decision);
      promptInFlight = null;
      await get().syncPermission();
    } catch (e) {
      promptInFlight = null;
      // Put back exactly what was taken away. The turn is still parked on this
      // decision — the call that would have released it is the one that just
      // failed — so a dialog that stayed dismissed would leave the conversation
      // waiting forever on an answer with nothing on screen to give it, and no
      // sign that anything had gone wrong.
      set({ permission, error: String(e) });
    }
  },

  syncProposals: async () => {
    let skills: SkillProposal[];
    let agents: AgentProposal[];
    try {
      const [listed, listedAgents] = await Promise.all([
        api.listProposals(),
        api.listAgentProposals(),
      ]);
      skills = listed ?? [];
      agents = listedAgents ?? [];
    } catch (e) {
      console.warn("could not read which proposals are waiting", e);
      return;
    }
    // Merged with what arrived while this was being read, by id.
    set((s) => ({
      proposals: [
        ...s.proposals,
        ...skills.filter((p) => !s.proposals.some((have) => have.id === p.id)),
      ],
      agentProposals: [
        ...s.agentProposals,
        ...agents.filter((p) => !s.agentProposals.some((have) => have.id === p.id)),
      ],
    }));
  },

  syncPermission: async () => {
    const before = get().permission;
    let waiting: PermissionRequest[];
    try {
      waiting = (await api.pendingPermissions()) ?? [];
    } catch (e) {
      console.warn("could not read which permission prompts are waiting", e);
      return;
    }
    // Something else put a prompt in the slot while this was being read, and
    // it's newer than this answer. Emptied meanwhile is different: a turn
    // ending clears its own prompt from the slot, and bailing then left
    // another conversation's prompt waiting with nothing on screen.
    const now = get().permission;
    if (now !== before && now !== null) return;
    if (now && waiting.some((request) => request.id === now.id)) return;
    // Emptied by a turn ending, the list may have been read just before that
    // turn's own prompt was withdrawn: only a running turn's prompt is put up.
    const running = get().running;
    const cleared = now !== before;
    const live = (request: PermissionRequest) =>
      request.id !== promptInFlight &&
      (!cleared || !request.session || running.includes(request.session));
    set({ permission: waiting.find(live) ?? null });
  },

  answerQuestions: async (id, answers) => {
    // No optimistic update: the card reads its own state from the call it
    // belongs to, and that call turns from running to done when the harness
    // releases it. Marking it answered here would show it as settled a beat
    // before the turn had actually resumed.
    try {
      await api.answerQuestions(id, answers);
    } catch (e) {
      // Both, and neither on its own is enough. The banner is the only thing
      // that says anything happened; the rethrow is what hands the card back,
      // since the turn is still parked on an answer it never received.
      set({ error: String(e) });
      throw e;
    }
  },

  resolveProposal: async (id, approve, target = "project", edited) => {
    await api.respondSkillProposal(id, approve, approve ? target : undefined, edited);
    set((s) => ({
      proposals: s.proposals.filter((p) => p.id !== id),
      entries: [
        ...s.entries,
        {
          kind: "notice",
          id: nextId(),
          tone: "info",
          text: approve ? `Skill saved.` : `Skill discarded.`,
        },
      ],
    }));
    // Nothing is re-read. Saving a skill reloads the catalog on the backend,
    // which pushes the new count with everything else on `EVENT_STATUS`.
  },

  resolveAgentProposal: async (id, approve, target = "project", edited) => {
    await api.respondAgentProposal(id, approve, approve ? target : undefined, edited);
    set((s) => ({
      agentProposals: s.agentProposals.filter((p) => p.id !== id),
      entries: [
        ...s.entries,
        {
          kind: "notice",
          id: nextId(),
          tone: "info",
          text: approve ? `Sub-agent saved.` : `Sub-agent discarded.`,
        },
      ],
    }));
    // As above: the rescan the backend does on saving pushes the new roster
    // size, so there is nothing to ask for here.
  },

  setWorkspace: async (path) => {
    // Refused rather than queued. The switch restarts every MCP server the new
    // folder configures differently, so the tools a running turn is holding
    // could start failing mid-call — and the turn would go on editing the
    // folder being left while the app claimed to be in the new one.
    //
    // Any turn, not only this conversation's. A turn left running in another
    // conversation is just as dead when the servers go, and it is not on
    // screen to say so. The backend refuses this too — see `set_workspace`.
    if (get().busy || get().running.length > 0) {
      return set({
        error:
          "Taurus is in the middle of a turn. Stop it before switching workspace.",
      });
    }

    speech.leave();

    // Everything on screen belongs to the folder being left, and none of it
    // survives the move: the transcript is written under the old workspace's
    // directory, the changed-file list is read from checkpoints keyed by it,
    // and a permission prompt or a proposal is about work in it. Cleared
    // before the switch rather than after, so nothing that follows can address
    // a conversation the backend has stopped answering for.
    const previous = get().session;
    set({
      session: null,
      sessions: [],
      entries: [],
      changed: [],
  opening: null,
  wrote: null,
      queued: null,
      sent: null,
      context: null,
      agents: NO_AGENTS,
      delegates: [],
      permission: null,
      proposals: [],
      agentProposals: [],
      error: null,
    });
    await release(previous);

    // The switch answers with the new folder's status, trust and listing, all
    // at once. The status is taken from the answer rather than left to a push
    // because `adoptWorkspace` below reads `status.settings` to decide which
    // provider and model this folder was last worked in, and a pushed status is
    // delivered on a later tick — so it would still hold the *previous*
    // folder's settings at the moment that decision is made, and the new folder
    // would open on the old one's model. A push is for state nothing is waiting
    // on; this is sequenced.
    let switched;
    try {
      switched = await api.setWorkspace(path);
    } catch (e) {
      // Refused: the folder is gone, isn't one, or a turn started there in
      // the meantime. The window was already cleared for the move, so the
      // folder it's still on is opened again rather than left blank. The
      // reason is set after, because reopening a conversation clears the
      // banner.
      await get().adoptWorkspace();
      set({ error: `Couldn't open ${path}: ${e}` });
      return;
    }
    const { status, trust, sessions } = switched;
    // Emptied rather than left standing: the previous folder's datasets are
    // not this one's, and a pane drawn from them would name files that are not
    // here. Refilled by the fetch below.
    set({ status, trust, datasets: [] });
    void get().refreshDatasets();
    await get().adoptWorkspace(Promise.resolve(sessions));
  },

  refresh: async () => {
    const [status, trust] = await Promise.all([api.getStatus(), api.workspaceTrust()]);
    set({ status, trust });
    void get().refreshDatasets();
  },

  recheck: async () => {
    set({ trust: await api.workspaceTrust() });
    void get().refreshDatasets();
  },

  decideTrust: async (trusted) => {
    // Can fail for real: a trust.json that won't parse is refused rather than
    // overwritten, and the file may not be writable. Unreported, the banner
    // just stayed up after the click.
    try {
      set({
        trust: trusted
          ? await api.trustWorkspace()
          : await api.revokeWorkspaceTrust(),
      });
    } catch (e) {
      set({ error: String(e) });
    }
  },

  reload: async () => {
    // Neither list is load-bearing: a rail with a stale entry beats an error
    // banner over a working conversation, so both failures are swallowed. And
    // neither waits on the other — they are two requests to two files.
    await Promise.all([
      api.listSessions().then(
        (sessions) => set({ sessions }),
        (e) => console.warn("could not list conversations", e),
      ),
      get().refreshChanged(),
    ]);
  },

  refreshChanged: async () => {
    const { session } = get();
    if (!session) return set({ changed: [] });
    try {
      const turns = await api.listCheckpoints(session.id);
      // An answer about a conversation that is no longer on screen describes
      // somebody else's files.
      if (get().session?.id !== session.id) return;
      set({ changed: [...new Set(turns.flatMap((t) => t.files))] });
    } catch (e) {
      console.warn("could not list changed files", e);
    }
  },

  refreshDatasets: async () => {
    try {
      set({ datasets: await api.listDatasets() });
    } catch (e) {
      console.warn("could not list datasets", e);
    }
  },

  forgetDataset: async (name) => {
    try {
      set({ datasets: await api.forgetDataset(name) });
    } catch (e) {
      set({ error: `could not forget ${name}: ${e}` });
    }
  },

  noteError: (message) => set({ error: message, errorIsNotice: false }),
  noteNotice: (message) => set({ error: message, errorIsNotice: true }),
  dismissError: () => set({ error: null }),
}));

/**
 * Rebuilds the transcript view from a saved conversation.
 *
 * The saved form is the model's, not the view's: a tool call and the result
 * that answers it are two blocks in two different messages, and the view shows
 * them as one entry. So calls are opened as they are met and completed when
 * their result turns up, which is the same shape the live event reducer
 * produces — a resumed conversation has to be indistinguishable from one that
 * was streamed.
 *
 * `switches` are the points where the conversation changed model, each carrying
 * how many messages came before it. They are drawn where they happened rather
 * than listed at the end, because the reason to want one is to explain the
 * answers *after* it — a conversation whose replies change character halfway
 * down. Defaulted, so a delegate's transcript, which never moves, can be
 * rebuilt without passing an empty list to say so.
 */
/**
 * What a continuation says, the same words as `CONTINUE_PROMPT` in
 * `crates/taurus-core/src/session.rs`. Drawn as a notice on a reopened
 * conversation: it's the harness speaking, not the user.
 */
export const CONTINUE_PROMPT =
  "Your previous run was interrupted. Continue from where you left off.";

/**
 * What continuing a turn that ran out of round trips says, the same words as
 * `CEILING_CONTINUE_PROMPT` in `crates/taurus-core/src/session.rs`.
 */
export const CEILING_CONTINUE_PROMPT =
  "You've been given more tool round trips, so don't summarize yet. Continue the task from where you left off.";

/** What the backend will say to the model when this turn is continued. */
export function continuePrompt(interrupted: InterruptedTurn): string {
  return interrupted.cause === "ceiling" ? CEILING_CONTINUE_PROMPT : CONTINUE_PROMPT;
}

/** The notice a continuation is drawn as while it runs. */
function continuingText(interrupted: InterruptedTurn | null): string {
  return interrupted?.cause === "ceiling"
    ? "Continuing the turn past its round-trip limit."
    : "Continuing the turn Taurus stopped in.";
}

/**
 * Puts each delegate's transcript back on the card of the call that started
 * it, as `tool_transcript` did while the turn ran. Nothing in the parent's own
 * messages says where a child was written; the child's header does.
 */
export function linkDelegates(entries: Entry[], delegates: SessionMeta[]): Entry[] {
  // Only a delegation's card, and each delegate once, newest to the latest card.
  // A repeated id can name a delegation and a file read in the same transcript.
  const byCall = new Map<string, SessionMeta[]>();
  for (const delegate of [...delegates].sort((a, b) => a.started - b.started)) {
    if (delegate.call) byCall.set(delegate.call, [...(byCall.get(delegate.call) ?? []), delegate]);
  }
  if (byCall.size === 0) return entries;
  const out = [...entries];
  for (let i = out.length - 1; i >= 0; i--) {
    const e = out[i];
    if (e.kind !== "tool" || e.name !== "spawn_subagent") continue;
    const delegate = byCall.get(wireId(e))?.pop();
    if (delegate) {
      out[i] = { ...e, transcript: { session: delegate.id, agent: delegate.agent ?? "" } };
    }
  }
  return out;
}

type ToolEntry = Extract<Entry, { kind: "tool" }>;

/**
 * The id a call goes by on the wire, as opposed to its card's own.
 *
 * Those can differ because an id isn't unique across a transcript: the prompted
 * fallback used to count from `ptc_1` on every request, and a server can reuse
 * one. Most things that name a call name it by this. A later card under a used
 * id gets `{id}_{n}`, the spelling `with_unique_tool_ids` sends to the model.
 */
export const wireId = (entry: ToolEntry): string => entry.call ?? entry.id;

/** `id` as a card's own, and what it goes by on the wire if that had to change. */
function cardId(id: string, taken: (id: string) => boolean): { id: string; call?: string } {
  if (!taken(id)) return { id };
  let n = 2;
  while (taken(`${id}_${n}`)) n += 1;
  return { id: `${id}_${n}`, call: id };
}

/**
 * The card a result for `id` answers, or -1.
 *
 * The nearest earlier call under that id with no answer yet. Not the first: an
 * old call left unanswered must not take the result of a new one. And within one
 * batch of calls, the earliest of them, because results come back in the order
 * the calls went out. `pair_tool_results` in `taurus_provider` is the same rule.
 *
 * `inBatch(i, at)` says whether the scan back from the card at `at` goes on past
 * entry `i`. Live, a batch is a run of cards with nothing between them, which is
 * the default. A rebuild knows which message made each card, and says so.
 */
export function answering(
  entries: Entry[],
  id: string,
  inBatch: (i: number, at: number) => boolean = (i) => entries[i].kind === "tool",
  name?: string,
): number {
  const waiting = (e: Entry) =>
    e.kind === "tool" &&
    e.status === "running" &&
    wireId(e) === id &&
    (name === undefined || e.name === name);
  let at = entries.length - 1;
  while (at >= 0 && !waiting(entries[at])) at -= 1;
  if (at < 0) return -1;
  const nearest = at;
  for (let i = nearest - 1; i >= 0 && inBatch(i, nearest); i -= 1) {
    if (waiting(entries[i])) at = i;
  }
  return at;
}

/** The latest card under `id`, or the latest that also passes `prefer`, or -1. */
function latestCall(entries: Entry[], id: string, prefer?: (e: ToolEntry) => boolean): number {
  let latest = -1;
  for (let i = entries.length - 1; i >= 0; i -= 1) {
    const e = entries[i];
    if (e.kind !== "tool" || wireId(e) !== id) continue;
    if (!prefer || prefer(e)) return i;
    if (latest < 0) latest = i;
  }
  return latest;
}

/**
 * The card something said about the delegation under `id` belongs to.
 *
 * `answering`'s rule, for delegations: the one still running. Then, because a
 * background delegation's result only said it started, the one still owed a
 * report. Then the latest. New calls get unique ids before they reach here, so
 * a repeat is an old transcript's, and nothing of those is still running. A report looks first
 * for a background delegation, which is the one that reports long after its call.
 */
function delegateCard(entries: Entry[], id: string, report = false): number {
  const spawned = (e: ToolEntry) => e.name === "spawn_subagent";
  const latest = (wanted: (e: ToolEntry) => boolean) => {
    const at = latestCall(entries, id, wanted);
    const card = entries[at];
    return card?.kind === "tool" && wanted(card) ? at : -1;
  };
  const background = report ? latest((e) => spawned(e) && !!e.detached && !e.report) : -1;
  if (background >= 0) return background;
  const running = answering(entries, id, undefined, "spawn_subagent");
  if (running >= 0) return running;
  const owed = latest((e) => spawned(e) && !e.report);
  return owed >= 0 ? owed : latest(spawned);
}

/** `delegateCard`, or the latest card under `id` when no delegation has it. */
function delegateOrLatest(entries: Entry[], id: string, report = false): number {
  const at = delegateCard(entries, id, report);
  return at >= 0 ? at : latestCall(entries, id);
}

/**
 * A batch of a turn's events, folded into the entries and the agents together.
 *
 * Together because the agents are keyed by card, and which card an event means
 * depends on the cards as they stood when it arrived, which a batch can change
 * halfway through. An event with no card yet stays under its own id, which is the
 * id the card takes unless that one is already used.
 */
export function foldTurn(
  events: UiEvent[],
  entries: Entry[],
  agents: Agents,
): { entries: Entry[]; agents: Agents } {
  let cards = entries;
  let runs = agents;
  let from = 0;
  for (const [i, event] of events.entries()) {
    const nextAgents = mergeAgents(runs, event);
    if (nextAgents === runs) continue;
    if (i > from) cards = foldEvents(events.slice(from, i), cards);
    from = i;
    const id = (event as { id: string }).id;
    const at = delegateCard(cards, id, event.type === "delegate_report");
    runs = at < 0 ? nextAgents : mergeAgents(runs, { ...event, id: cards[at].id } as UiEvent);
  }
  return { entries: from < events.length ? foldEvents(events.slice(from), cards) : cards, agents: runs };
}

/** `entries` with the tool card at `at` changed, or as they were if there is none. */
function onCard(entries: Entry[], at: number, change: (e: ToolEntry) => ToolEntry): Entry[] {
  if (at < 0) return entries;
  const out = [...entries];
  out[at] = change(out[at] as ToolEntry);
  return out;
}

/**
 * Marks the calls a stopped process never answered.
 *
 * Their results aren't on disk, so a rebuilt transcript would draw them
 * running forever. The backend answers them "outcome unknown" when the next
 * turn starts; until then, this says the same.
 */
export function unknownOutcomes(entries: Entry[]): Entry[] {
  return entries.map((e) =>
    e.kind === "tool" && e.status === "running"
      ? {
          ...e,
          status: "error",
          output: "Outcome unknown: Taurus stopped while this was running.",
        }
      : e,
  );
}

export function entriesFromMessages(
  messages: Message[],
  switches: Switch[] = [],
  turns: TurnMark[] = [],
  planEdits: PlanEditMark[] = [],
  unattended: UnattendedMark[] = [],
): Entry[] {
  const entries: Entry[] = [];
  /** Card ids in use, so a repeated id gets one of its own. */
  const used = new Set<string>();
  /** Which message made each card. On disk, that is what a batch of calls is. */
  const batchOf = new Map<number, number>();

  for (const [index, message] of messages.entries()) {
    // The turn this message is the question of, if it's one.
    let started = turns.find((mark) => mark.after === index)?.id;
    // Before the message it precedes. More than one can land in the same place:
    // two switches with no turn between them are two clicks of the picker.
    for (const moved of switches.filter((s) => s.after === index)) {
      entries.push(switchNotice(moved));
    }
    for (const edit of planEdits.filter((e) => e.after === index)) {
      entries.push(planEditNotice(edit));
    }
    for (const mark of unattended.filter((m) => m.after === index)) {
      entries.push(unattendedNotice(mark));
    }

    if (message.role === "user") {
      // Images precede the text they belong to, so they are collected first and
      // attached to the bubble that follows. A resumed conversation therefore
      // shows the screenshot that was asked about, not a message referring to
      // one that is no longer on screen.
      const attached: Attachment[] = message.content
        .filter((b) => b.type === "image")
        .map((b) =>
          b.type === "image" ? { mime_type: b.mime_type, data: b.data } : null!,
        );

      for (const block of message.content) {
        if (block.type === "text") {
          // A report the harness delivered goes back on its delegation's card.
          // It was never something the user said.
          const { reports, rest } = takeBackgroundReports(block.text);
          for (const report of reports) {
            // The delegation still owed one, since other calls may share its id.
            const index = latestCall(
              entries,
              report.call,
              (e) => e.name === "spawn_subagent" && !e.report,
            );
            if (index < 0) continue;
            const call = entries[index] as Extract<Entry, { kind: "tool" }>;
            entries[index] = {
              ...call,
              output: report.text,
              report: reportFromText(report.text),
            };
          }
          if (rest === "") continue;
          if (rest === CONTINUE_PROMPT || rest === CEILING_CONTINUE_PROMPT) {
            entries.push({
              kind: "notice",
              id: nextId(),
              tone: "info",
              text:
                rest === CONTINUE_PROMPT
                  ? "Continued the turn Taurus stopped in."
                  : "Continued the turn past its round-trip limit.",
            });
            continue;
          }
          entries.push({
            kind: "user",
            id: nextId(),
            text: rest,
            turn: started,
            // On the first text block only. A user message has one, but a
            // hand-written transcript could have two, and repeating the images
            // under each would double them.
            images: attached.length > 0 ? attached.splice(0) : undefined,
          });
          // On the first text block only, like the images.
          started = undefined;
        } else if (block.type === "tool_result") {
          const index = answering(
            entries,
            block.tool_use_id,
            // An entry that isn't a card has no message here, and doesn't end one.
            (i, at) => !batchOf.has(i) || batchOf.get(i) === batchOf.get(at),
          );
          if (index >= 0) {
            const call = entries[index] as Extract<Entry, { kind: "tool" }>;
            const output = toolText(block.content);
            entries[index] = {
              ...call,
              status: block.is_error ? "error" : "ok",
              output,
              // A background delegation's own report may already be on the
              // card, if it arrived in the same message as this result.
              report:
                call.report ??
                (call.name === "spawn_subagent" && !block.is_error
                  ? reportFromText(output)
                  : undefined),
              images: toolImages(block.content),
              // The same rule the live reducer applies: a call the harness
              // refused drew nothing, so a reopened conversation must not
              // show it having drawn something.
              view: block.is_error ? undefined : call.view,
            };
          }
        }
      }
      continue;
    }

    // An assistant turn is one bubble plus one entry per tool it called, in
    // that order — text is always what precedes the call that follows it.
    const text = message.content
      .filter((b) => b.type === "text")
      .map((b) => (b.type === "text" ? b.text : ""))
      .join("");
    const thinking = message.content
      .filter((b) => b.type === "thinking")
      .map((b) => (b.type === "thinking" ? b.text : ""))
      .join("");

    if (text || thinking) {
      entries.push({
        kind: "assistant",
        id: nextId(),
        text,
        thinking,
        open: false,
      });
    }

    for (const block of message.content) {
      if (block.type !== "tool_use") continue;
      const card = cardId(block.id, (id) => used.has(id));
      used.add(card.id);
      batchOf.set(entries.length, index);
      entries.push({
        kind: "tool",
        ...card,
        name: block.name,
        // The live preview is composed by the tool itself and is not part of
        // the transcript, so the arguments stand in for it.
        preview: preview(block.input),
        // Nothing to replay: progress is live-only, and a transcript records
        // what a call did, not what it said while doing it.
        steps: [],
        view: viewFromCall(block.id, block.name, block.input),
        // Overwritten by the result below. A call left running is one whose
        // result never made it to disk — the turn the process died in.
        status: "running",
      });
    }
  }

  // A conversation moved and then closed without being asked anything since.
  for (const moved of switches.filter((s) => s.after >= messages.length)) {
    entries.push(switchNotice(moved));
  }
  // Edited after the last round on disk, which mid-turn is the ordinary case.
  for (const edit of planEdits.filter((e) => e.after >= messages.length)) {
    entries.push(planEditNotice(edit));
  }
  for (const mark of unattended.filter((m) => m.after >= messages.length)) {
    entries.push(unattendedNotice(mark));
  }

  // Applied once at the end rather than per call: the rule is about the whole
  // conversation, and a resumed transcript has every update in it at once.
  return supersedePlans(entries);
}

/**
 * The hairline drawn where a conversation changed model.
 *
 * One function for both routes — the live switch and the reopened transcript —
 * because a resumed conversation has to be indistinguishable from one that was
 * streamed, and two of these that had drifted apart would be the one place it
 * visibly was not.
 *
 * Says what the conversation moved *to* rather than what it moved from. What it
 * moved from is on screen directly above the line, and recording it as well
 * would be a second copy of that, written to disk, able to disagree with it.
 */
/**
 * What a tool result reads as, when a transcript is rebuilt from disk.
 *
 * An image leaves a line saying it was there rather than nothing. A result
 * whose only block was a picture would otherwise redraw as a call that
 * returned empty, which is indistinguishable from one that failed.
 */
function toolText(content: ToolOutput): string {
  return content
    .map((block) => {
      if (block.type === "text") return block.text;
      if (block.type === "json") return JSON.stringify(block.value);
      return `[image: ${block.mime_type}]`;
    })
    .join("\n");
}

/** The pictures in a tool result, in the order the tool returned them. */
function toolImages(content: ToolOutput): Attachment[] | undefined {
  const images = content
    .filter((block) => block.type === "image")
    .map((block) =>
      block.type === "image"
        ? { mime_type: block.mime_type, data: block.data }
        : null!,
    );
  return images.length > 0 ? images : undefined;
}

function switchNotice(moved: {
  provider?: string;
  provider_id?: string;
  model: string;
}): Entry {
  const provider = moved.provider ?? moved.provider_id;
  return {
    kind: "notice",
    id: nextId(),
    tone: "info",
    text: `This conversation moved to ${moved.model}. Everything said before it was kept, and goes to it as context.`,
    rule: {
      label: "Model changed",
      note: provider ? `${provider} · ${moved.model}` : moved.model,
    },
  };
}

/**
 * The hairline drawn where the person edited the plan.
 *
 * One function for the live edit and the reopened transcript, for the reason
 * `switchNotice` is. Counts rather than the steps themselves: the panel above
 * the composer is where the steps are read, and a line quoting three of them
 * would be a second copy of the plan in the transcript.
 */
/**
 * The hairline drawn where a conversation was left to run unattended, or came
 * back. One function for the live switch and the reopened transcript, for the
 * reason `switchNotice` is: so a turn that refused its own tools says why,
 * whether you watched it happen or read it back a week later.
 */
/** The line drawn where a conversation starts or stops planning. */
export function planningNotice(on: boolean): Entry {
  return on
    ? {
        kind: "notice",
        id: nextId(),
        tone: "info",
        text: "Planning. The next turn reads and writes a plan, with nothing that changes anything offered to it, and waits for you to approve it.",
        rule: { label: "Planning", note: "changes nothing until you approve" },
        planning: true,
      }
    : {
        kind: "notice",
        id: nextId(),
        tone: "info",
        text: "Back to doing. The next turn has its tools again.",
        rule: { label: "Doing", note: "tools back" },
      };
}

export function unattendedNotice(mark: Pick<UnattendedMark, "on">): Entry {
  return mark.on
    ? {
        kind: "notice",
        id: nextId(),
        tone: "info",
        text: "Left to run unattended. Anything that would have asked for permission is refused instead.",
        rule: { label: "Unattended", note: "asks nothing, refuses instead" },
      }
    : {
        kind: "notice",
        id: nextId(),
        tone: "info",
        text: "Back to asking. Tools that need permission ask before they run.",
        rule: { label: "Attended", note: "asks you again" },
      };
}

export function planEditNotice(mark: PlanEditMark): Entry {
  const parts = [
    mark.added.length > 0 && `${mark.added.length} added`,
    mark.removed.length > 0 && `${mark.removed.length} removed`,
    mark.reordered && "reordered",
  ].filter((part): part is string => typeof part === "string");
  return {
    kind: "notice",
    id: nextId(),
    tone: "info",
    text: "You edited the plan. Taurus reads the change before its next step.",
    rule: { label: "Plan edited", note: parts.join(" · ") },
    plan: { type: "plan", steps: mark.steps },
    edit: { added: mark.added, removed: mark.removed },
  };
}

/**
 * The view a saved call drew, rebuilt from the call itself.
 *
 * A transcript on disk records the model's messages and nothing about how they
 * were drawn, so this is only possible because the three drawing tools take
 * their view payload *as* their input, unchanged — see `taurus_tools::view`,
 * where that identity is the stated reason for the shape. Reopening a
 * conversation therefore redraws a table rather than showing a row saying one
 * was drawn once.
 *
 * The payload is checked rather than trusted. It was written by whichever build
 * of Taurus was running at the time, and a card that throws mid-render takes the
 * whole transcript with it, including the parts that were fine.
 */
export function viewFromCall(
  id: string,
  name: string,
  input: unknown,
): TranscriptView | undefined {
  if (typeof input !== "object" || input === null) return undefined;
  const payload = input as Record<string, unknown>;

  switch (name) {
    case "show_table":
      return typeof payload.title === "string" &&
        Array.isArray(payload.columns) &&
        Array.isArray(payload.rows) &&
        payload.rows.every(Array.isArray)
        ? {
            type: "table",
            title: payload.title,
            caption: asCaption(payload.caption),
            columns: payload.columns,
            rows: payload.rows,
          }
        : undefined;

    case "show_chart":
      return typeof payload.title === "string" &&
        Array.isArray(payload.labels) &&
        Array.isArray(payload.series)
        ? {
            type: "chart",
            title: payload.title,
            caption: asCaption(payload.caption),
            labels: payload.labels,
            series: payload.series,
          }
        : undefined;

    case "show_sequence":
      // Arrows naming a lane that was never declared are dropped rather than
      // failing the diagram, which is the one place this is looser than the
      // Rust check that refuses them outright. By the time a transcript is
      // being replayed the call has already succeeded, so a payload that fails
      // here came from a build whose rules differed — and a diagram missing one
      // arrow is worth more than a blank where the answer was.
      return Array.isArray(payload.participants) &&
        payload.participants.every((p: unknown) => typeof p === "string") &&
        payload.participants.length > 0 &&
        Array.isArray(payload.messages)
        ? {
            type: "sequence",
            title: typeof payload.title === "string" ? payload.title : "",
            caption: asCaption(payload.caption),
            participants: payload.participants,
            messages: payload.messages
              .map(asMessage)
              .filter(isMessage)
              .filter(
                (m: SequenceMessage) =>
                  (payload.participants as string[]).includes(m.from) &&
                  (payload.participants as string[]).includes(m.to),
              ),
          }
        : undefined;

    case "show_flow": {
      if (!Array.isArray(payload.stages) || !Array.isArray(payload.edges)) {
        return undefined;
      }
      const stages = payload.stages.map(asStage).filter(isStage);
      if (stages.length !== payload.stages.length || stages.length === 0) {
        return undefined;
      }
      // Same rule the sequence diagram replays under: an edge naming a node
      // that is not there is dropped rather than failing the whole card. The
      // Rust check refuses these on the way in, so one here came from a build
      // whose rules differed.
      const labels = new Set(
        stages.flatMap((stage) => stage.nodes.map((node) => node.label)),
      );
      return {
        type: "flow",
        title: typeof payload.title === "string" ? payload.title : "",
        caption: asCaption(payload.caption),
        stages,
        edges: payload.edges
          .map(asEdge)
          .filter(isEdge)
          .filter((e: FlowEdge) => labels.has(e.from) && labels.has(e.to)),
      };
    }

    case "ask_user":
      // Keyed to the call, exactly as the live event was — though nothing is
      // waiting on it any more, and the card knows to draw itself read-only
      // from the call's own finished status.
      return Array.isArray(payload.questions)
        ? { type: "questions", id, questions: payload.questions }
        : undefined;

    case "update_plan": {
      // Only the last one drawn — see `supersedePlans`, which the callers of
      // this apply once they have the whole conversation.
      if (!Array.isArray(payload.steps)) return undefined;
      const steps = payload.steps.map(asStep).filter(isStep);
      return steps.length === payload.steps.length
        ? { type: "plan", steps }
        : undefined;
    }

    case "load_dataset":
      // Derived, not read back, because `name` is optional to the model — see
      // `datasetName`, which mirrors the Rust the live card is drawn from.
      return typeof payload.path === "string"
        ? { type: "dataset", name: datasetName(payload.path, payload.name) }
        : undefined;

    case "profile_dataset":
      return typeof payload.name === "string"
        ? { type: "dataset", name: payload.name }
        : undefined;

    case "query_data":
      // The one card whose payload is literally the input field, unchanged.
      // Blank is dropped for the same reason the Rust side drops it: the card
      // is a button that runs this, and there is nothing to run.
      return typeof payload.sql === "string" && payload.sql.trim()
        ? { type: "query", sql: payload.sql }
        : undefined;

    default:
      return undefined;
  }
}

/**
 * What `load_dataset` will have called a file.
 *
 * A mirror of `taurus_data::catalog::suggest_name` and `normalize_name`, and
 * the one piece of logic in the app deliberately written twice. The Rust side
 * draws the card for a conversation happening now, off the tool call's
 * announcement; this side draws it for a conversation being reopened, off the
 * call recorded in the transcript. Both have only the call's input to go on,
 * which is exactly why that derivation is a pure function of the path on the
 * Rust side.
 *
 * `sanitizes_a_name_the_way_the_backend_does` in `store.test.ts` covers the
 * same cases as `catalog.rs`'s own tests. The cost of the two drifting is a
 * card that points at a dataset by a name nothing has, which draws as "not
 * loaded" rather than as anything broken — so this is a correctness worth
 * pinning with a test rather than a boundary worth redesigning around.
 */
export function datasetName(path: string, chosen: unknown): string {
  if (typeof chosen === "string") {
    const named = sanitizeName(chosen);
    // An unusable name is refused by the backend, so there is no dataset for
    // the card to point at and no card worth drawing.
    return named;
  }
  const file = path.split(/[\\/]/).pop() ?? "";
  // The last extension only, matching Rust's `file_stem`.
  const stem = file.includes(".") ? file.slice(0, file.lastIndexOf(".")) : file;
  const named = sanitizeName(stem);
  return named === "" ? "dataset" : named;
}

/** Lowercase, word characters only, no run of underscores longer than one. */
function sanitizeName(raw: string): string {
  let out = "";
  for (const c of raw) {
    if (/[a-zA-Z0-9]/.test(c)) {
      out += c.toLowerCase();
    } else if (!out.endsWith("_")) {
      out += "_";
    }
  }
  return out.replace(/^_+|_+$/g, "");
}

/**
 * Whether a batch of events includes a `load_dataset` call that succeeded.
 *
 * The tool name is not on the finish event, only the call id, so it is found
 * on the entry the announcement opened — which is in `entries` by the time
 * this runs, because the reduce above has already been applied.
 */
function loadedADataset(events: UiEvent[], entries: Entry[]): boolean {
  return events.some(
    (event) =>
      event.type === "tool_call_finished" &&
      event.ok &&
      entries.some(
        (entry) =>
          entry.kind === "tool" &&
          wireId(entry) === event.id &&
          entry.name === "load_dataset",
      ),
  );
}

/**
 * The last file an `open_file` call in this batch asked for, if any.
 *
 * Read off the *view* rather than the tool name, because the view is the
 * payload and the payload is the call's own input — so this needs no lookup
 * against the entry list the way `loadedADataset` does.
 *
 * The last rather than the first: a turn that opens two files in one batch has
 * changed its mind, and the one it ended on is the one it means.
 */
function opened(events: UiEvent[]): { path: string; lines: LineRange | null } | null {
  let found: { path: string; lines: LineRange | null } | null = null;
  for (const event of events) {
    if (event.type === "tool_call_started" && event.view?.type === "document") {
      found = { path: event.view.path, lines: event.view.lines ?? null };
    }
  }
  return found;
}

/** `caption` is optional to the model and nullable across the boundary. */
function asCaption(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

/**
 * One saved arrow in the shape the card reads, or `undefined` if it is not one.
 *
 * `kind` defaults the way Rust defaults it — an omitted kind is a call — so a
 * transcript written by a model that never set the field replays as the
 * diagram it drew rather than as one with no arrows in it.
 */
function asMessage(value: unknown): SequenceMessage | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const message = value as Record<string, unknown>;
  if (
    typeof message.from !== "string" ||
    typeof message.to !== "string" ||
    typeof message.text !== "string"
  ) {
    return undefined;
  }
  return {
    from: message.from,
    to: message.to,
    text: message.text,
    kind: message.kind === "return" ? "return" : "call",
  };
}

function isMessage(message: SequenceMessage | undefined): message is SequenceMessage {
  return message !== undefined;
}

/** One saved stage of a flow diagram, or `undefined` if it is not one. */
function asStage(value: unknown): FlowStage | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const stage = value as Record<string, unknown>;
  if (!Array.isArray(stage.nodes)) return undefined;
  const nodes = stage.nodes.map(asNode).filter(isNode);
  // A stage that lost a node would draw a column with a gap where a box was,
  // and every arrow into it would be missing too — so the whole card goes back
  // rather than a diagram that is quietly wrong about the shape.
  if (nodes.length !== stage.nodes.length || nodes.length === 0) return undefined;
  return {
    name: typeof stage.name === "string" ? stage.name : null,
    nodes,
  };
}

function isStage(stage: FlowStage | undefined): stage is FlowStage {
  return stage !== undefined;
}

function asNode(value: unknown): FlowNode | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const node = value as Record<string, unknown>;
  if (typeof node.label !== "string" || !node.label.trim()) return undefined;
  return {
    label: node.label,
    note: typeof node.note === "string" ? node.note : null,
  };
}

function isNode(node: FlowNode | undefined): node is FlowNode {
  return node !== undefined;
}

function asEdge(value: unknown): FlowEdge | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const edge = value as Record<string, unknown>;
  if (typeof edge.from !== "string" || typeof edge.to !== "string") return undefined;
  return {
    from: edge.from,
    to: edge.to,
    label: typeof edge.label === "string" ? edge.label : null,
  };
}

function isEdge(edge: FlowEdge | undefined): edge is FlowEdge {
  return edge !== undefined;
}

/**
 * The field names a model reaches for when it means `text`, `state`, and
 * `active_form`, in the same order Rust tries them.
 *
 * This is the half of `Step::from_json` that replay needs, and it has to exist
 * because of *where* the two paths get their steps. A live call is drawn from
 * the view the tool built, which is a `Step` — normalized, because Rust already
 * read it. A reopened conversation is drawn from the raw arguments the model
 * sent, which is whatever it typed: `{"content": "...", "status": "active"}` is
 * a plan Rust accepts and this file, reading `.text` and `.state`, would render
 * as three blank rows and a progress bar stuck at zero.
 *
 * Kept deliberately as a copy rather than generated, since the cost of the two
 * drifting is a plan card that looks broken rather than one that fails — see
 * `taurus_tools::view`, which is the list to keep this in step with.
 */
const TEXT_KEYS = [
  "text",
  "step",
  "task",
  "title",
  "name",
  "description",
  "content",
];
const STATE_KEYS = ["state", "status"];
const ACTIVE_FORM_KEYS = ["active_form", "activeForm", "active_text"];

/** The aliases each state answers to, flattened into what it means. */
const STATE_ALIASES: Record<string, Step["state"]> = {
  todo: "todo",
  pending: "todo",
  not_started: "todo",
  open: "todo",
  waiting: "todo",
  active: "active",
  in_progress: "active",
  "in-progress": "active",
  doing: "active",
  current: "active",
  running: "active",
  done: "done",
  completed: "done",
  complete: "done",
  finished: "done",
};

/**
 * One saved step in the shape the panel reads, or `undefined` if it is not one.
 *
 * A step with no usable text is the only thing rejected. An unreadable *state*
 * is not: it can only have come from a build whose alias list differed from
 * this one, and reading it as `todo` — the same default an absent state gets —
 * costs one wrong word on one row, where blanking the card costs the whole
 * plan.
 */
function asStep(value: unknown): Step | undefined {
  if (typeof value === "string") {
    return value.trim() ? { text: value, state: "todo" } : undefined;
  }
  if (typeof value !== "object" || value === null) return undefined;
  const step = value as Record<string, unknown>;

  const text = TEXT_KEYS.map((key) => step[key]).find(
    (v) => typeof v === "string" && v.trim(),
  );
  if (typeof text !== "string") return undefined;

  const state = STATE_KEYS.map((key) => step[key]).find(
    (v) => typeof v === "string",
  );
  const activeForm = ACTIVE_FORM_KEYS.map((key) => step[key]).find(
    (v) => typeof v === "string" && v.trim(),
  );

  return {
    text,
    state: (typeof state === "string" && STATE_ALIASES[state]) || "todo",
    ...(typeof activeForm === "string" ? { active_form: activeForm } : {}),
  };
}

function isStep(step: Step | undefined): step is Step {
  return step !== undefined;
}

export type PlanView = Extract<TranscriptView, { type: "plan" }>;

/**
 * The checklist to pin above the composer, or `null` when there is none.
 *
 * Derived rather than held, so it is right by construction on every route into
 * the transcript — a live turn, a resumed conversation, a rewind — instead of
 * being a second copy of the plan that each of those has to remember to update.
 *
 * A finished plan stays up until the user asks for something else. That is the
 * one rule here worth stating: it is what makes "done" a thing you get to see,
 * while stopping last hour's completed checklist from sitting over an unrelated
 * question. An unfinished one keeps showing regardless — work left undone is
 * exactly what a pinned panel is for.
 */
export function pinnedPlan(entries: Entry[]): PlanView | null {
  return cached(PINNED, entries, findPinnedPlan);
}

/**
 * Answers worked out once per transcript, keyed on the array itself.
 *
 * The pinned panel's selectors run on every store write, not only on writes
 * that touch the transcript — a status push, a session listing, a file opened
 * — and each one walked every entry of the conversation. The reducer never
 * edits `entries` in place, so the same array is the same answer.
 */
function cached<T>(cache: WeakMap<Entry[], T>, entries: Entry[], find: (entries: Entry[]) => T): T {
  if (cache.has(entries)) return cache.get(entries) as T;
  const found = find(entries);
  cache.set(entries, found);
  return found;
}
const PINNED = new WeakMap<Entry[], PlanView | null>();
const YOURS = new WeakMap<Entry[], string[]>();

function findPinnedPlan(entries: Entry[]): PlanView | null {
  let plan: PlanView | null = null;
  let at = -1;
  for (let i = entries.length - 1; i >= 0; i--) {
    // Planning started here, and dropped whatever plan came before it.
    const entry = entries[i];
    if (entry.kind === "notice" && entry.planning) break;
    const found = planOf(entry);
    if (found) {
      plan = found;
      at = i;
      break;
    }
  }
  // An empty plan is legal on the wire and says nothing worth a panel — and
  // every proportion drawn from it would be a division by zero.
  if (!plan || plan.steps.length === 0) return null;

  if (!plan.steps.every((step) => step.state === "done")) return plan;
  return entries.some((e, i) => i > at && e.kind === "user") ? null : plan;
}

/** The plan an entry carries: a model's `update_plan` view, or a person's edit. */
function planOf(entry: Entry): PlanView | undefined {
  if (entry.kind === "tool" && entry.view?.type === "plan") return entry.view;
  if (entry.kind === "notice") return entry.plan;
  return undefined;
}

/**
 * The steps on the pinned plan that the person wrote, by text.
 *
 * Every edit's additions, less what a later edit took off, kept to what is
 * still on the plan. The backend holds the same set to stop the model's next
 * list dropping them (see `taurus_tools::plan`), and this is how the panel
 * says which ones those are. It doesn't follow the backend's one other rule —
 * a new plan with nothing in common leaves the old marks behind — because a
 * new plan with nothing in common has none of those steps on it anyway, short
 * of reusing the exact wording.
 */
export function yourSteps(entries: Entry[]): string[] {
  return cached(YOURS, entries, findYourSteps);
}

function findYourSteps(entries: Entry[]): string[] {
  const plan = pinnedPlan(entries);
  if (!plan) return [];
  const yours = new Set<string>();
  for (const entry of entries) {
    if (entry.kind !== "notice" || !entry.edit) continue;
    for (const text of entry.edit.added) yours.add(text);
    for (const text of entry.edit.removed) yours.delete(text);
  }
  return plan.steps.map((s) => s.text.trim()).filter((text) => yours.has(text));
}

/**
 * Leaves only the newest plan's steps in the transcript.
 *
 * Every other view is a thing that happened once — a table of the numbers as
 * they were, a question that was asked and answered — so two of them are two
 * facts and both belong on screen. A plan is not that. It is one evolving
 * object, and the model rewrites the whole list every time a step starts or
 * finishes, so a six-step task ends with seven `update_plan` calls.
 *
 * Nothing draws them in the transcript any more — the newest is pinned above
 * the composer by `pinnedPlan`, which reads the view left here. Dropping the
 * superseded ones is still what makes that read a single unambiguous answer.
 * Their rows stay either way: they happened, and the run header still counts
 * them.
 */
function supersedePlans(entries: Entry[]): Entry[] {
  // Walked backwards rather than with `findLastIndex`, which needs a newer
  // lib target than this project sets — not worth moving for one call.
  let last = -1;
  for (let i = entries.length - 1; i >= 0; i--) {
    const entry = entries[i];
    if (entry.kind === "tool" && entry.view?.type === "plan") {
      last = i;
      break;
    }
  }
  if (last < 0) return entries;
  return entries.map((e, i) =>
    i !== last && e.kind === "tool" && e.view?.type === "plan"
      ? { ...e, view: undefined, superseded: e.view }
      : e,
  );
}

/**
 * Puts back the plan a failed `update_plan` replaced. The new card's view goes
 * out as the call starts, which retires the one before it; a call the harness
 * then refused leaves no plan of its own, and without this, none at all.
 */
function reinstatePlan(entries: Entry[]): Entry[] {
  for (let i = entries.length - 1; i >= 0; i--) {
    const e = entries[i];
    if (e.kind === "tool" && e.view?.type === "plan") return entries;
    if (e.kind === "tool" && e.superseded?.type === "plan") {
      return entries.map((x, j) =>
        j === i && x.kind === "tool" ? { ...x, view: x.superseded, superseded: undefined } : x,
      );
    }
  }
  return entries;
}

const PREVIEW_MAX_CHARS = 120;

/**
 * A delegate's run, read back from its own transcript, for a reopened
 * conversation's agents panel.
 *
 * What a transcript holds: its rounds, its calls and how each came out, and
 * what it wrote. Not when each call ran or what the delegate spent, which is
 * why the result is marked `restored` and its calls carry no times. Its
 * bounds are the transcript file's: started when its header was written,
 * finished when it was last written to.
 */
export function runFromMessages(call: string, meta: SessionMeta, messages: Message[]): AgentRun {
  const tools: AgentRun["tools"] = [];
  const said: string[] = [];
  let round = 0;
  for (const message of messages) {
    if (message.role === "assistant") {
      round += 1;
      for (const block of message.content) {
        if (block.type === "text" && block.text.trim()) said.push(block.text.trim());
        if (block.type === "tool_use") {
          tools.push({ call: block.id, name: block.name, preview: preview(block.input), round });
        }
      }
    } else {
      for (const block of message.content) {
        if (block.type !== "tool_result") continue;
        const at = answeringTool(tools, block.tool_use_id);
        if (at >= 0) tools[at].ok = !block.is_error;
      }
    }
  }
  const text = said.join("\n\n");
  return {
    id: call,
    agent: meta.agent ?? undefined,
    model: meta.model,
    session: meta.id,
    startedAt: meta.started * 1000,
    finishedAt: meta.updated * 1000,
    round,
    tools: tools.slice(-MAX_AGENT_TOOLS),
    text: text.length > MAX_AGENT_TEXT ? text.slice(text.length - MAX_AGENT_TEXT) : text,
    thinking: "",
    detached: false,
    restored: true,
  };
}

function preview(input: unknown): string {
  let text: string;
  try {
    text = JSON.stringify(input) ?? "";
  } catch {
    return "";
  }
  return text.length > PREVIEW_MAX_CHARS
    ? `${clip(text, PREVIEW_MAX_CHARS - 1)}…`
    : text;
}

/**
 * How many progress batches one call keeps.
 *
 * A build can emit tens of thousands of lines, and every one of them would
 * otherwise be held in memory and re-rendered on the next. A terminal keeps a
 * scrollback rather than the whole history, for the same reason.
 */
const MAX_SCROLLBACK = 200;

/** Keeps the tail, which for a running command is the part being watched. */
export function trimScrollback(steps: string[]): string[] {
  return steps.length > MAX_SCROLLBACK ? steps.slice(-MAX_SCROLLBACK) : steps;
}

/**
 * How long stream events are held before they reach the store.
 *
 * A local model sends a token every few milliseconds, and every one of them
 * used to be its own store write — which is a render of the whole app, the
 * transcript above it included, for one word appended to the last line. Held
 * for a frame they arrive thirty-odd times a second instead of hundreds, and
 * nothing on screen can tell the difference: `Markdown` already coalesces its
 * own parses at 60ms for exactly this reason, so half of those renders were
 * being thrown away before they reached a parser anyway.
 */
const STREAM_FRAME_MS = 30;

/**
 * Collects stream events and applies them a frame at a time.
 *
 * Order is preserved exactly — one queue, drained in order through the same
 * reducer — so a batch is indistinguishable from the events arriving one by
 * one, apart from when the screen catches up. What that buys is one render per
 * frame instead of one per token.
 *
 * `flush` is what the end of a turn calls, so the last few tokens do not sit
 * out a frame with nothing behind them to trigger it, and so anything appended
 * after the stream — an error, the closing of the open bubble — lands after
 * what the stream had already sent rather than in front of it.
 */
export function batchEvents(apply: (events: UiEvent[]) => void) {
  let queued: UiEvent[] = [];
  let timer: ReturnType<typeof setTimeout> | null = null;

  const drain = () => {
    timer = null;
    if (queued.length === 0) return;
    const events = queued;
    queued = [];
    apply(events);
  };

  return {
    push(event: UiEvent) {
      queued.push(event);
      if (timer === null) timer = setTimeout(drain, STREAM_FRAME_MS);
    },
    flush() {
      if (timer !== null) clearTimeout(timer);
      drain();
    },
  };
}

/**
 * Puts one pushed listing entry into the list, newest first.
 *
 * Scoped to the open workspace. The event is an application-wide one, and a
 * turn that was still finishing when the window moved to another folder would
 * otherwise put a conversation belonging to the old one into the new one's
 * rail. `status` being null is startup, before any workspace is known, where
 * there is nothing yet to disagree with.
 *
 * Sorted here rather than trusted to arrive in order: `updated` is the
 * transcript's own mtime, and this list is drawn grouped by it.
 */
export function mergeSession(
  sessions: SessionMeta[],
  session: SessionMeta,
  status: AppStatus | null,
): SessionMeta[] {
  if (status && session.workspace !== status.workspace) return sessions;
  return [session, ...sessions.filter((s) => s.id !== session.id)].sort(
    (a, b) => b.updated - a.updated,
  );
}

/**
 * Folds a file-change report into the set this conversation has touched.
 *
 * A union, because the report covers the running turn and the set on screen
 * covers the conversation — every turn of it, including the ones restored from
 * checkpoints when it was reopened.
 *
 * Returns the array it was given when nothing is new. The header reads this on
 * every frame of a turn, and a fresh array each time would redraw it a few
 * dozen times a second to say the same number.
 */
/** The latest context reading, or what was already known. */
export function mergeContext(
  context: Store["context"],
  event: UiEvent,
): Store["context"] {
  if (event.type !== "context_used") return context;
  if (
    context?.used === event.used &&
    context.window === event.window &&
    context.budget === event.budget
  ) {
    return context;
  }
  return { used: event.used, window: event.window, budget: event.budget };
}

export function mergeChanged(changed: string[], event: UiEvent): string[] {
  if (event.type !== "files_changed") return changed;
  const merged = new Set([...changed, ...event.paths]);
  return merged.size === changed.length ? changed : [...merged].sort();
}

/** Folds one event into the transcript. */
export function reduce(entries: Entry[], event: UiEvent): Entry[] {
  switch (event.type) {
    case "text_delta":
      return appendAssistant(entries, (e) => ({
        ...e,
        text: e.text + event.text,
      }));

    case "thinking_delta":
      return appendAssistant(entries, (e) => ({
        ...e,
        thinking: e.thinking + event.text,
      }));

    case "tool_call_started": {
      // Calls go on disk before they run, so a conversation reopened mid-round
      // has this one from its transcript as well as from the replay. It's one
      // call, and a question card drawn twice would be two places to answer it.
      // Only a running card read from disk, which has no start time because
      // nothing there records one. A finished call can share an id with a later
      // one, and so can a live one, on a model that reuses its ids.
      const held = entries.findIndex(
        (e) =>
          e.kind === "tool" &&
          e.status === "running" &&
          e.startedAt === undefined &&
          wireId(e) === event.id,
      );
      if (held >= 0) {
        return supersedePlans(
          onCard(closeOpen(entries), held, (e) => ({
            ...e,
            preview: event.preview,
            view: event.view ?? e.view,
            startedAt: Date.now(),
          })),
        );
      }
      return supersedePlans([
        // Any streaming text before a tool call is finished text.
        ...closeOpen(entries),
        {
          kind: "tool",
          ...cardId(event.id, (id) => entries.some((e) => e.kind === "tool" && e.id === id)),
          name: event.name,
          preview: event.preview,
          status: "running",
          steps: [],
          view: event.view,
          startedAt: Date.now(),
        },
      ]);
    }

    case "tool_transcript":
      return onCard(entries, delegateOrLatest(entries, event.id), (e) => ({
        ...e,
        transcript: { session: event.session, agent: event.agent },
      }));

    case "tool_detached":
      return onCard(entries, delegateOrLatest(entries, event.id), (e) => ({ ...e, detached: true }));

    case "delegate_report":
      // Possibly long after the call, so to the delegation still owed one.
      return onCard(
        entries,
        delegateOrLatest(entries, event.id, true),
        (e) => ({
          ...e,
          report: event.report,
          // A background delegation's result only said it started. What
          // it found is this, and it's what opening the row should show.
          output: e.detached
            ? `Status: ${event.report.disposition}.\n\n${event.report.summary}`
            : e.output,
        }),
      );

    case "tool_progress":
      return addProgress(entries, event.id, [event.label]);

    // A delegate's run is the agents panel's (see `mergeAgents`). The
    // transcript keeps the call and its report, as it always has.
    case "delegate_activity":
      return entries;

    case "tool_call_finished": {
      const at = answering(entries, event.id);
      const card = at >= 0 ? entries[at] : undefined;
      const failedPlan = !event.ok && card?.kind === "tool" && card.view?.type === "plan";
      const finished = onCard(entries, at, (e) => ({
        ...e,
        status: event.ok ? "ok" : "error",
        output: event.output,
        // Its progress lines were what it said while running. Once there is a
        // result the row shows that instead, so they would only be held — up
        // to two hundred batches of a build's output per call, for the life of
        // the conversation.
        steps: event.output ? [] : e.steps,
        images: event.images?.length ? event.images : undefined,
        // A refused call leaves nothing behind. The view went out before
        // the call ran, so a chart whose series did not line up is on
        // screen by the time the harness says so — and a wrong chart
        // beside the word "failed" is still a wrong chart.
        view: event.ok ? e.view : undefined,
        endedAt: Date.now(),
      }));
      return failedPlan ? reinstatePlan(finished) : finished;
    }

    case "context_trimmed":
      return [
        ...entries,
        {
          kind: "notice",
          id: nextId(),
          tone: "info",
          text: `Shortened ${event.results} older tool results, recovering about ${event.tokens_saved.toLocaleString()} tokens.`,
          rule: {
            label: "Context trimmed",
            note: `~${event.tokens_saved.toLocaleString()} tokens`,
          },
        },
      ];

    case "compacted":
      return [
        ...entries,
        {
          kind: "notice",
          id: nextId(),
          tone: "info",
          text: `Summarized ${event.messages_removed} earlier messages to stay within the context window.`,
          rule: {
            label: "Context compacted",
            note: `${event.messages_removed} messages`,
          },
        },
      ];

    case "relayed":
      return [
        ...entries,
        {
          kind: "notice",
          id: nextId(),
          tone: "info",
          text: event.notes
            ? `Handed the task to a fresh context with a brief, replacing ${event.messages_removed} messages.`
            : `Handed the task to a fresh context with a brief, replacing ${event.messages_removed} messages. The model's notes couldn't be written, so the brief has only what Taurus recorded.`,
          rule: {
            label: `Leg ${event.leg}`,
            note: `${event.messages_removed} messages`,
          },
        },
      ];

    // Informational, not an error: nothing has gone wrong yet. If the retries
    // run out, the failure arrives on its own as `error`.
    case "retrying":
      return [
        ...entries,
        {
          kind: "notice",
          id: nextId(),
          tone: "info",
          text: event.reason,
          rule: {
            label: "Retrying",
            note: `attempt ${event.attempt} of ${event.of}`,
          },
        },
      ];

    // Follows the `error` that said the turn stopped. That turn is continued,
    // not sent again — sending the message again starts the whole request
    // over — so the notice loses its retry and the composer's strip offers
    // Continue instead. See `turnStream`.
    case "out_of_rounds": {
      for (let i = entries.length - 1; i >= 0; i--) {
        const entry = entries[i];
        if (entry.kind !== "notice" || !entry.failed) continue;
        const next = entries.slice();
        next[i] = { ...entry, failed: false };
        return next;
      }
      return entries;
    }

    case "error":
      // `failed`, like the notice `send` writes when the call itself throws:
      // the harness emits this when the turn cannot go on, so the message that
      // produced it is the one to send again. See the field on `Entry`.
      return [
        ...entries,
        {
          kind: "notice",
          id: nextId(),
          tone: "error",
          text: event.message,
          failed: true,
        },
      ];

    // Iteration boundaries and the final usage report are not shown per-entry;
    // the header's token counter covers the latter. File changes are not a
    // thing that happened *in* the conversation either — they are the state of
    // the workspace, drawn in the header by `mergeChanged`.
    // The question this send just drew is the one this turn answers. Only
    // the newest question, and only one that has no turn yet: a continuation
    // asks nothing new.
    case "turn_started": {
      if (event.continues) return entries;
      for (let i = entries.length - 1; i >= 0; i--) {
        const entry = entries[i];
        if (entry.kind !== "user") continue;
        if (entry.turn) return entries;
        const next = entries.slice();
        next[i] = { ...entry, turn: event.id };
        return next;
      }
      return entries;
    }

    case "iteration_started":
    case "turn_finished":
    case "files_changed":
    // Not a thing that happened *in* the conversation: it is the state of the
    // window, drawn above the composer by `mergeContext`.
    case "context_used":
      return entries;
  }
}

/**
 * The same entries with the open answer closed, and nothing else touched.
 *
 * Only the open one is replaced, and the list itself comes back when there is
 * none. Closing every assistant entry, which is what this did, gave each
 * finished answer in the conversation a new object on every tool call and at
 * the end of every turn — and a new object is what the transcript's memo reads
 * as "draw this again". Only the last entry is ever open; see
 * `appendAssistant`.
 */
export function closeOpen(entries: Entry[]): Entry[] {
  if (!entries.some((e) => e.kind === "assistant" && e.open)) return entries;
  return entries.map((e) =>
    e.kind === "assistant" && e.open ? { ...e, open: false } : e,
  );
}

/** A call's new progress lines, on its card and nowhere else. */
function addProgress(entries: Entry[], id: string, labels: string[]): Entry[] {
  return onCard(entries, latestCall(entries, id), (e) => ({
    ...e,
    steps: trimScrollback([...e.steps, ...labels]),
  }));
}

/**
 * A frame's events folded into the entries, as `reduce` would one at a time.
 *
 * With one difference, in cost only: a run of progress events for the same
 * call is applied as one. A build streams many lines a frame, and each used to
 * walk the whole conversation to find its card and copy the card again, so a
 * long conversation made every line of output dearer. The steps come out the
 * same, because `trimScrollback` keeps the tail however many times it runs.
 */
export function foldEvents(events: UiEvent[], entries: Entry[]): Entry[] {
  let out = entries;
  for (let i = 0; i < events.length; i++) {
    const event = events[i];
    // A run of deltas of one kind is one delta. Each folded on its own copied
    // the whole conversation once per piece — the reducer's one cost that is
    // conversation length times token rate — and a batch is often dozens of
    // pieces of the same sentence. Concatenated first, it's one copy a batch.
    if (event.type === "text_delta" || event.type === "thinking_delta") {
      let text = event.text;
      while (i + 1 < events.length && events[i + 1].type === event.type) {
        text += (events[i + 1] as typeof event).text;
        i += 1;
      }
      out = reduce(out, { ...event, text });
      continue;
    }
    if (event.type !== "tool_progress") {
      out = reduce(out, event);
      continue;
    }
    const labels = [event.label];
    while (i + 1 < events.length) {
      const next = events[i + 1];
      if (next.type !== "tool_progress" || next.id !== event.id) break;
      labels.push(next.label);
      i += 1;
    }
    out = addProgress(out, event.id, labels);
  }
  return out;
}

/** Appends to the open assistant entry, opening one if needed. */
function appendAssistant(
  entries: Entry[],
  update: (entry: Extract<Entry, { kind: "assistant" }>) => Entry,
): Entry[] {
  const last = entries[entries.length - 1];
  if (last?.kind === "assistant" && last.open) {
    // Copied once, not twice. `[...entries.slice(0, -1), x]` builds an
    // intermediate array and then spreads it into another, and this runs on
    // every delta that reaches the store — the one place in the reducer whose
    // cost is (conversation length × token rate) rather than either alone.
    const next = entries.slice();
    next[next.length - 1] = update(last);
    return next;
  }
  return [
    ...entries,
    update({ kind: "assistant", id: nextId(), text: "", thinking: "", open: true }),
  ];
}

// A hot reload of this module starts a new store; the old one's listeners go
// with the old module. See `listeners`.
// Typed here rather than by pulling in all of `vite/client` for one field.
const hot = (import.meta as ImportMeta & { hot?: { dispose(done: () => void): void } }).hot;
if (hot) {
  hot.dispose(() => {
    for (const listening of listeners.splice(0)) void listening.then((off) => off());
  });
}
