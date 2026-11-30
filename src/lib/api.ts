/**
 * Typed wrappers over the Tauri command surface.
 *
 * Every payload type here is generated from Rust by ts-rs, so a change to a
 * command's shape breaks the type check rather than the running app.
 */
import { Channel, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import type { AgentProposalResponse } from "../bindings/AgentProposalResponse";
import type { AgentSummary } from "../bindings/AgentSummary";
import type { ProposalResponse } from "../bindings/ProposalResponse";
import type { AgentTier } from "../bindings/AgentTier";
import type { AllowedRule } from "../bindings/AllowedRule";
import type { Answer } from "../bindings/Answer";
import type { AppStatus } from "../bindings/AppStatus";
import type { Attached } from "../bindings/Attached";
import type { ContextStrategy } from "../bindings/ContextStrategy";
import type { Attachment } from "../bindings/Attachment";
import type { Background } from "../bindings/Background";
import type { BackgroundJob } from "../bindings/BackgroundJob";
import type { LookRequest } from "../bindings/LookRequest";
import type { LookAnswer } from "./preview";
import type { DelegateDisposition } from "../bindings/DelegateDisposition";
import type { DelegateReport } from "../bindings/DelegateReport";
import type { DelegateStep } from "../bindings/DelegateStep";
import type { Kept } from "../bindings/Kept";
import type { ApplyAction } from "../bindings/ApplyAction";
import type { ApplyFile } from "../bindings/ApplyFile";
import type { ApplyPlan } from "../bindings/ApplyPlan";
import type { RunSummary } from "../bindings/RunSummary";
import type { InterruptedTurn } from "../bindings/InterruptedTurn";
import type { JobOutput } from "../bindings/JobOutput";
import type { ChangedFiles } from "../bindings/ChangedFiles";
import type { Checkpoint } from "../bindings/Checkpoint";
import type { CommandKind } from "../bindings/CommandKind";
import type { CommandSummary } from "../bindings/CommandSummary";
import type { DataColumn } from "../bindings/DataColumn";
import type { DataColumnKind } from "../bindings/DataColumnKind";
import type { DataColumnProfile } from "../bindings/DataColumnProfile";
import type { DataDistinct } from "../bindings/DataDistinct";
import type { DataFormat } from "../bindings/DataFormat";
import type { DataPage } from "../bindings/DataPage";
import type { DataProfile } from "../bindings/DataProfile";
import type { DataTable } from "../bindings/DataTable";
import type { DataQueryResult } from "../bindings/DataQueryResult";
import type { DataRun } from "../bindings/DataRun";
import type { DataStep } from "../bindings/DataStep";
import type { DataValueCount } from "../bindings/DataValueCount";
import type { Dataset } from "../bindings/Dataset";
import type { Document } from "../bindings/Document";
import type { Saved } from "../bindings/Saved";
import type { WorkspaceFiles } from "../bindings/WorkspaceFiles";
import type { LineRange } from "../bindings/LineRange";
import type { Recipe } from "../bindings/Recipe";
import type { RecipeStep } from "../bindings/RecipeStep";
import type { RecipeTable } from "../bindings/RecipeTable";
import type { Recipes } from "../bindings/Recipes";
import type { Commit } from "../bindings/Commit";
import type { ContentBlock } from "../bindings/ContentBlock";
import type { DiffHunk } from "../bindings/DiffHunk";
import type { DiffLine } from "../bindings/DiffLine";
import type { DiffLineKind } from "../bindings/DiffLineKind";
import type { FileDiff } from "../bindings/FileDiff";
import type { SchemaCost } from "../bindings/SchemaCost";
import type { ToolSwitch } from "../bindings/ToolSwitch";
import type { HookView } from "../bindings/HookView";
import type { HookLayer } from "../bindings/HookLayer";
import type { HookEvent } from "../bindings/HookEvent";
import type { TraceExport } from "../bindings/TraceExport";
import type { SearchResults } from "../bindings/SearchResults";
import type { SessionHit } from "../bindings/SessionHit";
import type { TranscriptMatch } from "../bindings/TranscriptMatch";
import type { ToolUsage } from "../bindings/ToolUsage";
import type { UsageReport } from "../bindings/UsageReport";
import type { FlowEdge } from "../bindings/FlowEdge";
import type { FlowNode } from "../bindings/FlowNode";
import type { FlowStage } from "../bindings/FlowStage";
import type { CreatedSession } from "../bindings/CreatedSession";
import type { IndexProgress } from "../bindings/IndexProgress";
import type { Instructions } from "../bindings/Instructions";
import type { InstructionsTier } from "../bindings/InstructionsTier";
import type { KeyStatus } from "../bindings/KeyStatus";
import type { McpEnvironment } from "../bindings/McpEnvironment";
import type { McpServerDraft } from "../bindings/McpServerDraft";
import type { McpServerRef } from "../bindings/McpServerRef";
import type { Catalog } from "../bindings/Catalog";
import type { CatalogEntry } from "../bindings/CatalogEntry";
import type { CatalogInput } from "../bindings/CatalogInput";
import type { InputKind } from "../bindings/InputKind";
import type { McpServerView } from "../bindings/McpServerView";
import type { McpTransport } from "../bindings/McpTransport";
import type { McpValue } from "../bindings/McpValue";
import type { Message } from "../bindings/Message";
import type { MessageKind } from "../bindings/MessageKind";
import type { ModelInfo } from "../bindings/ModelInfo";
import type { FoundIn } from "../bindings/FoundIn";
import type { Note } from "../bindings/Note";
import type { Page } from "../bindings/Page";
import type { PageHit } from "../bindings/PageHit";
import type { PageKind } from "../bindings/PageKind";
import type { PageRef } from "../bindings/PageRef";
import type { PageSaved } from "../bindings/PageSaved";
import type { DataOnScreen } from "../bindings/DataOnScreen";
import type { DocumentOnScreen } from "../bindings/DocumentOnScreen";
import type { NoteOnScreen } from "../bindings/NoteOnScreen";
import type { OnScreen } from "../bindings/OnScreen";
import type { Anchor } from "../bindings/Anchor";
import type { Remark } from "../bindings/Remark";
import type { Selection } from "../bindings/Selection";
import type { PermissionDecision } from "../bindings/PermissionDecision";
import type { PermissionRequest } from "../bindings/PermissionRequest";
import type { Problem } from "../bindings/Problem";
import type { ProblemSource } from "../bindings/ProblemSource";
import type { Profile } from "../bindings/Profile";
import type { ProfileView } from "../bindings/ProfileView";
import type { CredentialView } from "../bindings/CredentialView";
import type { ProviderConfig } from "../bindings/ProviderConfig";
import type { AgentProposal } from "../bindings/AgentProposal";
import type { AgentSaveTarget } from "../bindings/AgentSaveTarget";
import type { ProviderKind } from "../bindings/ProviderKind";
import type { RepoStatus } from "../bindings/RepoStatus";
import type { Restored } from "../bindings/Restored";
import type { Rewind } from "../bindings/Rewind";
import type { ResumedSession } from "../bindings/ResumedSession";
import type { SaveTarget } from "../bindings/SaveTarget";
import type { Scope } from "../bindings/Scope";
import type { SearchBackend } from "../bindings/SearchBackend";
import type { SearchSettings } from "../bindings/SearchSettings";
import type { SequenceMessage } from "../bindings/SequenceMessage";
import type { ServerStatus } from "../bindings/ServerStatus";
import type { ModelEntry } from "../bindings/ModelEntry";
import type { ModelRoute } from "../bindings/ModelRoute";
import type { ModelRoutes } from "../bindings/ModelRoutes";
import type { ModelSpend } from "../bindings/ModelSpend";
import type { SessionMeta } from "../bindings/SessionMeta";
import type { SkillProposal } from "../bindings/SkillProposal";
import type { SkillSummary } from "../bindings/SkillSummary";
import type { Skipped } from "../bindings/Skipped";
import type { PlanEditMark } from "../bindings/PlanEditMark";
import type { UnattendedMark } from "../bindings/UnattendedMark";
import type { PlanEdited } from "../bindings/PlanEdited";
import type { Step } from "../bindings/Step";
import type { Switch } from "../bindings/Switch";
import type { StepState } from "../bindings/StepState";
import type { TerminalEvent } from "../bindings/TerminalEvent";
import type { Forked } from "../bindings/Forked";
import type { PluginSummary } from "../bindings/PluginSummary";
import type { PluginSource } from "../bindings/PluginSource";
import type { Unsupported } from "../bindings/Unsupported";
import type { Comparison } from "../bindings/Comparison";
import type { Side } from "../bindings/Side";
import type { ForkedFrom } from "../bindings/ForkedFrom";
import type { TurnMark } from "../bindings/TurnMark";
import type { Switched } from "../bindings/Switched";
import type { TerminalBlock } from "../bindings/TerminalBlock";
import type { TerminalShell } from "../bindings/TerminalShell";
import type { Block } from "../bindings/Block";
import type { Theme } from "../bindings/Theme";
import type { CustomTheme } from "../bindings/CustomTheme";
import type { ThemeFile } from "../bindings/ThemeFile";
import type { ThemeModes } from "../bindings/ThemeModes";
import type { Fonts } from "../bindings/Fonts";
import type { Brand } from "../bindings/Brand";
import type { Shape } from "../bindings/Shape";
import type { ToolOutput } from "../bindings/ToolOutput";
import type { ToolResultBlock } from "../bindings/ToolResultBlock";
import type { ModelLatency } from "../bindings/ModelLatency";
import type { SpanKind } from "../bindings/SpanKind";
import type { ToolLatency } from "../bindings/ToolLatency";
import type { TraceReport } from "../bindings/TraceReport";
import type { TraceStep } from "../bindings/TraceStep";
import type { TurnTrace } from "../bindings/TurnTrace";
import type { TranscriptView } from "../bindings/TranscriptView";
import type { Finding } from "../bindings/Finding";
import type { ReviewReport } from "../bindings/ReviewReport";
import type { PendingConfig } from "../bindings/PendingConfig";
import type { TrustStatus } from "../bindings/TrustStatus";
import type { WorkspaceOpened } from "../bindings/WorkspaceOpened";
import type { RunningTurn } from "../bindings/RunningTurn";
import type { TurnChange } from "../bindings/TurnChange";
import type { TurnState } from "../bindings/TurnState";
import type { UiEvent } from "../bindings/UiEvent";
import type { VoiceDownload } from "../bindings/VoiceDownload";
import type { EmbeddingDownload } from "../bindings/EmbeddingDownload";
import type { EmbeddingModel } from "../bindings/EmbeddingModel";
import type { EmbeddingModels } from "../bindings/EmbeddingModels";
import type { VoiceModel } from "../bindings/VoiceModel";
import type { VoiceStatus } from "../bindings/VoiceStatus";
import type { DictationEngine } from "../bindings/DictationEngine";
import type { DictationSettings } from "../bindings/DictationSettings";
import type { DictationStatus } from "../bindings/DictationStatus";
import type { SpeechEngine } from "../bindings/SpeechEngine";
import type { SpeechSettings } from "../bindings/SpeechSettings";
import type { SpeechState } from "../bindings/SpeechState";
import type { SpeechStatus } from "../bindings/SpeechStatus";
import type { VoiceInfo } from "../bindings/VoiceInfo";
import type { AvailableUpdate } from "../bindings/AvailableUpdate";
import type { UpdateCheck } from "../bindings/UpdateCheck";
import type { UpdateDownload } from "../bindings/UpdateDownload";
import type { CliStatus } from "../bindings/CliStatus";

export type { VoiceDownload, VoiceModel, VoiceStatus };
export type { DictationEngine, DictationSettings, DictationStatus };
export type { EmbeddingDownload, EmbeddingModel, EmbeddingModels };
export type { SpeechEngine, SpeechSettings, SpeechState, SpeechStatus, VoiceInfo };
export type { AvailableUpdate, UpdateCheck, UpdateDownload };
export type { CliStatus };
export type { Anchor, Remark };

export type {
  ModelLatency,
  SpanKind,
  ToolLatency,
  TraceReport,
  TraceStep,
  TurnTrace,
  AgentProposal,
  AgentSaveTarget,
  AgentSummary,
  AgentTier,
  AllowedRule,
  Answer,
  AppStatus,
  Attachment,
  Background,
  BackgroundJob,
  ChangedFiles,
  DelegateDisposition,
  DelegateReport,
  DelegateStep,
  Kept,
  ApplyAction,
  ApplyFile,
  ApplyPlan,
  RunSummary,
  InterruptedTurn,
  Checkpoint,
  CommandKind,
  CommandSummary,
  Commit,
  CustomTheme,
  ThemeFile,
  ThemeModes,
  Fonts,
  Brand,
  Shape,
  DataColumn,
  DataColumnKind,
  DataColumnProfile,
  DataDistinct,
  DataFormat,
  DataPage,
  DataProfile,
  DataTable,
  DataQueryResult,
  DataRun,
  DataStep,
  DataValueCount,
  Dataset,
  Document,
  LineRange,
  Saved,
  Recipe,
  RecipeStep,
  RecipeTable,
  Recipes,
  ContentBlock,
  CreatedSession,
  DiffHunk,
  DiffLine,
  DiffLineKind,
  FileDiff,
  SchemaCost,
  ToolSwitch,
  TraceExport,
  HookView,
  HookLayer,
  HookEvent,
  SearchResults,
  SessionHit,
  TranscriptMatch,
  ToolUsage,
  UsageReport,
  FlowEdge,
  FlowNode,
  FlowStage,
  IndexProgress,
  Instructions,
  InstructionsTier,
  JobOutput,
  KeyStatus,
  McpEnvironment,
  McpServerDraft,
  McpServerRef,
  Catalog,
  CatalogEntry,
  CatalogInput,
  InputKind,
  McpServerView,
  McpTransport,
  McpValue,
  Message,
  MessageKind,
  ModelEntry,
  ModelInfo,
  ModelRoute,
  ModelRoutes,
  ModelSpend,
  FoundIn,
  Note,
  Page,
  PageHit,
  PageKind,
  PageRef,
  PageSaved,
  DataOnScreen,
  DocumentOnScreen,
  NoteOnScreen,
  OnScreen,
  Selection,
  PermissionDecision,
  PermissionRequest,
  Problem,
  ProblemSource,
  Profile,
  ProfileView,
  CredentialView,
  ProviderConfig,
  ProviderKind,
  RepoStatus,
  Restored,
  Rewind,
  ResumedSession,
  SaveTarget,
  Scope,
  SearchBackend,
  SearchSettings,
  SequenceMessage,
  ServerStatus,
  SessionMeta,
  SkillProposal,
  SkillSummary,
  Skipped,
  PlanEditMark,
  PlanEdited,
  UnattendedMark,
  Step,
  StepState,
  Switch,
  TerminalEvent,
  Forked,
  PluginSummary,
  PluginSource,
  Unsupported,
  Comparison,
  Side,
  ForkedFrom,
  TurnMark,
  Switched,
  TerminalBlock,
  TerminalShell,
  Block,
  Theme,
  Finding,
  PendingConfig,
  ReviewReport,
  ToolOutput,
  ToolResultBlock,
  TranscriptView,
  TrustStatus,
  WorkspaceOpened,
  RunningTurn,
  TurnChange,
  TurnState,
  UiEvent,
};

export const EVENT_PERMISSION_REQUEST = "taurus://permission-request";
export const EVENT_SKILL_PROPOSAL = "taurus://skill-proposal";
export const EVENT_AGENT_PROPOSAL = "taurus://agent-proposal";

/**
 * The whole of {@link AppStatus}, pushed whenever any of it moves.
 *
 * The frontend asks for status once, on mount. Everything after that arrives
 * here — a reload, a workspace switch, a settings write, a turn that left a
 * note behind. Before this, the shell found out by asking after whatever the
 * user had last clicked, so every count on the rail was as old as their last
 * unrelated action.
 */
export const EVENT_STATUS = "taurus://status";

/**
 * One conversation's listing entry, when it appears or changes.
 *
 * Singular, and merged into the list already held: a turn ending costs one
 * file read on the backend rather than a scan of every transcript in the
 * workspace.
 */
export const EVENT_SESSION = "taurus://session";

/**
 * Every file one conversation has changed, when something cut the set back.
 *
 * A turn reports what it changes on its own event stream as it changes them,
 * so this is for the one thing that moves the count the other way: a rewind.
 */
/**
 * Whether one conversation is mid-turn, when that changes.
 *
 * A turn is no longer something this window can infer from a call it happens
 * to be waiting on: it can reload, or move to another conversation, and the
 * turn carries on regardless. Sent when a turn starts and again when it ends.
 */
export const EVENT_TURN = "taurus://turn";

export const EVENT_CHANGED = "taurus://changed";

export const getStatus = () => invoke<AppStatus>("get_status");

/**
 * Moves to another folder, and answers with what drawing it needs: its status,
 * whether its config is trusted, and its conversations.
 */
export const setWorkspace = (path: string) =>
  invoke<WorkspaceOpened>("set_workspace", { path });

/** Takes a folder off the recent ones. The folder itself is untouched. */
export const forgetWorkspace = (path: string) => invoke<void>("forget_workspace", { path });

/**
 * Whether this workspace's own config is being read, and what it holds.
 *
 * Asked for rather than pushed, unlike everything else the shell shows: the
 * answer changes when a file appears in a directory nothing is watching — a
 * `git pull` that adds `.taurus/mcp.json` is the case this exists for, and it
 * arrives with no event attached to it. So it is re-asked at the two moments
 * that stand in for one: opening a folder, and coming back to the window.
 */
export const workspaceTrust = () => invoke<TrustStatus>("workspace_trust");

/** Lets this workspace's config take effect, and answers with the new state. */
export const trustWorkspace = () => invoke<TrustStatus>("trust_workspace");

/** Stops reading it, and answers with the new state. */
export const revokeWorkspaceTrust = () =>
  invoke<TrustStatus>("revoke_workspace_trust");

export const listModels = (providerId: string) =>
  invoke<ModelInfo[]>("list_models", { providerId });

export const createSession = (providerId: string, model: string) =>
  invoke<CreatedSession>("create_session", { providerId, model });

/**
 * What a message says once the comments waiting to go with it are added.
 *
 * Asked for before the send rather than done inside it, because the composed
 * text is what the transcript keeps: the message on screen has to be the one a
 * reopened conversation will replay. See `taurus_host::remarks`.
 */
export const composeMessage = (text: string, remarks: Remark[]) =>
  invoke<string>("compose_message", { text, remarks });

/**
 * Runs one turn. Resolves when the turn is over; progress arrives on the
 * channel in order.
 */
export function sendMessage(
  sessionId: string,
  text: string,
  onEvent: (event: UiEvent) => void,
  images: Attachment[] = [],
  /**
   * What the Data pane was showing, when the message was sent from it.
   *
   * Reaches the model and not the transcript, which is the same split a
   * `/command` expansion makes — see `taurus_host::onscreen` for why, and for
   * what it costs a conversation reopened later.
   */
  onScreen: OnScreen | null = null,
  /**
   * Continue the turn this conversation was interrupted in, instead of
   * sending `text`. Refused by the backend when there's nothing to continue
   * or the request is out of turns.
   */
  continueInterrupted = false,
  /**
   * This message approves the conversation's plan. Planning ends as the turn
   * is built, so a send that never gets that far leaves it planning.
   */
  approvePlan = false,
): Promise<void> {
  const channel = new Channel<UiEvent>();
  channel.onmessage = onEvent;
  return invoke("send_message", {
    sessionId,
    text,
    images,
    onScreen,
    continueInterrupted,
    approvePlan,
    onEvent: channel,
  });
}

/**
 * Sets whether a conversation runs with nobody to answer it.
 *
 * On, a call that needs a decision is refused instead of waiting for one, and
 * a question card is skipped rather than parked. It allows nothing extra:
 * everything a standing grant already permits never reaches a prompt, so this
 * only decides what becomes of the calls that would have been asked about.
 *
 * Not persisted. A conversation reopened in a new window asks again.
 */
export const setUnattended = (sessionId: string, unattended: boolean) =>
  invoke<UnattendedMark | null>("set_unattended", { sessionId, unattended });

/**
 * Starts or stops planning in a conversation, from its next turn: the model
 * reads and writes a plan, with nothing that changes anything offered to it.
 * See `taurus_host::planning`. Not persisted.
 */
export const setPlanning = (sessionId: string, planning: boolean) =>
  invoke<void>("set_planning", { sessionId, planning });

/**
 * The message that approves a plan, to be sent as the person's own with
 * `approvePlan` set. The words are the backend's, so the CLI and the app
 * approve a plan in the same sentence.
 */
export const planApproval = () => invoke<string>("plan_approval");

/** Whether the backend has a conversation planning. */
export const isPlanning = (sessionId: string) => invoke<boolean>("is_planning", { sessionId });

/**
 * Which conversations have a turn running in them.
 *
 * Asked when the window starts and when it re-reads the rail; every change
 * after that arrives on {@link EVENT_TURN}. A window that has just opened has
 * no other way to know about work it did not start.
 */
export const runningSessions = () => invoke<string[]>("running_sessions");

/**
 * Watches the turn running in a conversation, if one is.
 *
 * Called after every open of a conversation, not only when something looks
 * like it is running — this window is the one thing that cannot know. What
 * comes back says whether there is a turn, when it started, and how much of
 * the round in progress was too old to be kept for a late arrival.
 *
 * The transcript handed back by {@link resumeSession} is complete to the end
 * of the last recorded round; this covers the round after it.
 */
export function attachSession(
  sessionId: string,
  onEvent: (event: UiEvent) => void,
): Promise<Attached> {
  const channel = new Channel<UiEvent>();
  channel.onmessage = onEvent;
  return invoke<Attached>("attach_session", { sessionId, onEvent: channel });
}

/**
 * Moves this conversation to another model, or another backend, keeping
 * everything said in it.
 *
 * Answers with the live conversation's new shape, capabilities included: the
 * model being moved to may read images where the last one did not, or have a
 * different context window, and both change what the composer offers.
 *
 * Refused mid-turn. A turn reads the model out of the session on every attempt,
 * so moving it underneath one would send half an answer to one backend and half
 * to another.
 */
export const switchModel = (
  sessionId: string,
  providerId: string,
  model: string,
) => invoke<CreatedSession>("switch_model", { sessionId, providerId, model });

/**
 * Replaces the plan with one the person edited. `seen` is the plan they
 * started from, so an edit drawn from a plan the model has since rewritten is
 * refused rather than undoing what it did.
 */
export const editPlan = (sessionId: string, seen: Step[], steps: Step[]) =>
  invoke<PlanEdited>("edit_plan", { sessionId, seen, steps });

export const cancelSession = (sessionId: string) =>
  invoke<void>("cancel_session", { sessionId });

/**
 * Drops a live session from the backend, cancelling anything still running in
 * it.
 *
 * The conversation itself is untouched — it is on disk and reopens from the
 * rail. This releases only the in-memory copy, which the backend otherwise
 * holds, transcript and attached images included, for the life of the process.
 */
export const closeSession = (sessionId: string) =>
  invoke<void>("close_session", { sessionId });

/** Saved conversations, newest first. `all` crosses workspaces. */
export const listSessions = (all = false) =>
  invoke<SessionMeta[]>("list_sessions", { all });

/**
 * Gives a conversation a title of its own, and answers with how it now reads.
 *
 * An empty title is a clear rather than an error: the field starts out holding
 * the title derived from the first question, and emptying it is how you ask for
 * that back. The answer is the authority on how the text was shortened, so a
 * caller never has to reproduce that rule to know what it will show.
 *
 * Allowed mid-turn, unlike deleting: it touches the transcript's header and not
 * anything a running turn is appending to.
 */
export const renameSession = (sessionId: string, title: string) =>
  invoke<SessionMeta>("rename_session", { sessionId, title });

export const resumeSession = (sessionId: string, providerId?: string) =>
  invoke<ResumedSession>("resume_session", {
    sessionId,
    providerId: providerId ?? null,
  });

/**
 * The conversation one delegation had, read-only.
 *
 * Scoped to the conversation that spawned it, which is what a delegate's id is
 * unique within. Rejects rather than returning an empty list when there is no
 * such transcript, so a stale reference reads as the error it is.
 */
export const readSubagentTranscript = (sessionId: string, subagentId: string) =>
  invoke<Message[]>("read_subagent_transcript", { sessionId, subagentId });

/**
 * Erases a saved conversation — its transcript, and the checkpoints that made
 * its turns undoable. The workspace itself is untouched.
 *
 * Rejected while that conversation is mid-turn, so the UI must be prepared for
 * a failure it did not ask a question about.
 */
export const deleteSession = (sessionId: string) =>
  invoke<void>("delete_session", { sessionId });

/** Every prompt still waiting for an answer, oldest first. */
export const pendingPermissions = () => invoke<PermissionRequest[]>("pending_permissions");

export const respondPermission = (id: string, decision: PermissionDecision) =>
  invoke<void>("respond_permission", { response: { id, decision } });

/**
 * Answers a question card, releasing the tool call waiting behind it.
 *
 * `id` is the call's own id, which is what the card was drawn from. One answer
 * per question, in the order they were asked; an empty one is a skip.
 */
export const answerQuestions = (id: string, answers: Answer[]) =>
  invoke<void>("answer_questions", { id, answers });

export const listPermissionRules = () =>
  invoke<AllowedRule[]>("list_permission_rules");

/** Removes a rule from one layer; the same rule may be granted in both. */
export const revokePermissionRule = (rule: string, scope: Scope) =>
  invoke<void>("revoke_permission_rule", { rule, scope });

/**
 * The rules this conversation said "allow once" to that nothing permits yet —
 * what an unattended run is about to be refused.
 */
export const onceAllowedRules = (sessionId: string) =>
  invoke<string[]>("once_allowed_rules", { sessionId });

/** Makes rules standing for this workspace, as "Always here" would have. */
export const grantPermissionRules = (rules: string[]) =>
  invoke<void>("grant_permission_rules", { rules });

/**
 * What earlier conversations in this workspace wrote down for the next one.
 *
 * Newest first, which is the order they are worth reading in and the order they
 * reach the model's prompt.
 */
export const listNotes = () => invoke<Note[]>("list_notes");

/** Drops one note and answers with what is left, so the drawer redraws from
 *  the file rather than from its own guess about what the file now says. */
export const forgetNote = (id: string) => invoke<Note[]>("forget_note", { id });

/** Writes a note of your own. Answers with every note, newest first. */
export const addNote = (text: string) => invoke<Note[]>("add_note", { text });

/** Changes one note's text. Answers with every note, newest first. */
export const editNote = (id: string, text: string) =>
  invoke<Note[]>("edit_note", { id, text });

/**
 * Where the context window went — for one conversation, or for all of them.
 *
 * `null` accounts for every saved conversation in the workspace. A live
 * conversation is read from memory rather than from its transcript, so the
 * answer includes the turn that is still running.
 *
 * Not cached here. The whole point of the panel is what the window holds *now*,
 * and a figure held over from when the drawer was last opened is the one thing
 * it must not show.
 */
export const usageReport = (sessionId: string | null) =>
  invoke<UsageReport>("usage_report", { sessionId });

/**
 * Where a turn's time went, from the spans this process has finished.
 *
 * `sessionId` names one conversation; `null` reports on everything the window
 * has run since it launched — which, unlike the usage account, includes
 * conversations that have since been closed, because the source is a ring in
 * memory rather than a file on disk.
 */
export const traceReport = (sessionId: string | null) =>
  invoke<TraceReport>("trace_report", { sessionId });

/** Forgets every span recorded so far, so the next reading is of what happens
 *  next. An OTLP collector, if one is configured, keeps what it already got. */
export const clearTraces = () => invoke<void>("clear_traces");

/**
 * Conversations mentioning `query`, newest first.
 *
 * Prose only — what was typed and what the model wrote back, not tool calls
 * and not their results. Searching those would match nearly every conversation
 * for nearly every query: they are file contents and build logs. See
 * `taurus_host::search`.
 *
 * `everywhere` reaches past the open workspace, which is the question "where
 * did I do that" rather than "which conversation was that".
 */
export const searchSessions = (query: string, everywhere: boolean) =>
  invoke<SearchResults>("search_sessions", { query, everywhere });

/**
 * The data files loaded in this workspace, in the order they were loaded.
 *
 * Pointers, not contents. Everything about what is actually in one is asked
 * for separately and computed when asked — see `datasetProfile`.
 */
export const listDatasets = () => invoke<Dataset[]>("list_datasets");

/**
 * Reads a dataset in full and describes every column.
 *
 * The one call in this file that can take real time: it is a scan of the whole
 * file, and on a large one that is seconds rather than milliseconds. Callers
 * show a reading state over it rather than waiting in silence.
 */
export const datasetProfile = (name: string) =>
  invoke<DataProfile>("dataset_profile", { name });

/**
 * Every table a query here can name, with its columns and nothing counted.
 *
 * The query box's own schema, and cheap on purpose: a Parquet footer or a CSV
 * header, where `datasetProfile` is a full scan. That difference is what lets
 * completion ask for this every time the box is opened.
 *
 * A dataset whose file has moved is left out rather than failing the call.
 */
export const datasetTables = () => invoke<DataTable[]>("dataset_tables");

/** A window of a dataset's rows. The backend caps `limit`; asking for the
 *  whole file gets a page rather than a hang. */
export const datasetPage = (name: string, offset: number, limit: number) =>
  invoke<DataPage>("dataset_page", { name, offset, limit });

/**
 * Answers one read-only SQL question over every dataset loaded here.
 *
 * Every dataset is a table under its own name, so a query can join two of
 * them. The engine refuses anything that is not a SELECT, which is what lets
 * this be an ordinary call rather than one behind a confirmation — the box
 * this comes from takes arbitrary text.
 */
export const queryData = (sql: string) =>
  invoke<DataQueryResult>("query_data", { sql });

/** Drops a dataset from the list and answers with what is left. The file it
 *  pointed at is not touched. */
export const forgetDataset = (name: string) =>
  invoke<Dataset[]>("forget_dataset", { name });

/**
 * The recipes this workspace has, with anything wrong with the rest.
 *
 * Read from `.taurus/recipes` every time rather than cached: a recipe is a
 * file in the project that the agent, an editor, or a `git pull` can change,
 * and the pane showing yesterday's steps beside a Run button is the one
 * failure this list can have.
 */
export const listRecipes = () => invoke<Recipes>("list_recipes");

/**
 * Runs a recipe and writes the file it names.
 *
 * The one call in this file that changes the workspace. It asks nothing first,
 * for the same reason `queryData` does not — the person clicked a button that
 * says where it writes. What is still refused, one layer down, is a *step*
 * that writes somewhere other than that path.
 */
export const runRecipe = (name: string) => invoke<DataRun>("run_recipe", { name });

export const listSkills = () => invoke<SkillSummary[]>("list_skills");

/** The standing brief in force, in the order it reaches the prompt. */
export const listInstructions = () =>
  invoke<Instructions[]>("list_instructions");

/** Skills and sub-agents runnable as `/name`, for completion in the composer. */
export const listCommands = () => invoke<CommandSummary[]>("list_commands");

/**
 * The sub-agent roster. Rescans the agent directories first, so what comes back
 * is what is on disk rather than what was there at startup — the whole
 * authoring surface for an agent is a text editor.
 */
export const listAgents = () => invoke<AgentSummary[]>("list_agents");

/** Characters of every request the roster costs. */
export const agentRosterCost = () => invoke<number>("agent_roster_cost");

/** Every tool this session has, for the agent editor's picker. */
export const listTools = () => invoke<string[]>("list_tools");

/**
 * Writes an agent from the editor. `draft` is an `AgentProposal` minus the
 * fields only a model-made proposal carries — the backend fills in the id and
 * the review-card metadata.
 */
export const saveAgent = (
  draft: Pick<
    AgentProposal,
    "name" | "description" | "prompt" | "tools" | "max_iterations"
  >,
  target: AgentSaveTarget,
  /** A plugin you made, to save it into instead of `target`. */
  plugin?: string,
) => invoke<string>("save_agent", { draft, target, plugin: plugin ?? null });

/**
 * The file to open to change an agent. Writes a copy of your own first when
 * the agent is built in, another tool's, or a fetched plugin's — the card says
 * which before the click.
 */
export const agentFile = (name: string) => invoke<string>("agent_file", { name });

/** Deletes an agent file Taurus owns. Resolves to the file that went. */
export const deleteAgent = (name: string) => invoke<string>("delete_agent", { name });

/**
 * Writes a skill from the editor. Refuses a name already there: the editor
 * makes new skills, and an existing one is changed by opening its file.
 */
export const createSkill = (
  draft: Pick<SkillProposal, "name" | "description" | "when_to_use" | "body">,
  target: SaveTarget,
  plugin?: string,
) =>
  invoke<string>("create_skill", {
    // The backend's type, filled out: the editor writes no scripts or files,
    // and the review-card fields mean nothing for a skill nobody proposed.
    draft: {
      id: "",
      scripts: [],
      files: [],
      rationale: "",
      replaces_existing: false,
      ...draft,
    } satisfies SkillProposal,
    target,
    plugin: plugin ?? null,
  });

/** Drafts a skill from a description, for the editor to fill in. */
export const generateSkill = (description: string, providerId: string, model: string) =>
  invoke<SkillProposal>("generate_skill", { description, providerId, model });

/** Ends a draft `generateSkill` is still waiting on. Safe when none is. */
export const stopSkillDraft = () => invoke<void>("stop_skill_draft");

/** Deletes a skill Taurus wrote. Resolves to the folder that went. */
export const deleteSkill = (name: string) => invoke<string>("delete_skill", { name });

/** Copies a skill into your own folder of its tier. Resolves to the copy. */
export const copySkill = (name: string) => invoke<string>("copy_skill", { name });

/** The `TAURUS.md` for a tier, created empty if absent. Resolves to its path. */
export const startBrief = (tier: InstructionsTier) =>
  invoke<string>("start_brief", { tier });

/** Drafts an agent from a description, for the editor to fill in. */
export const generateAgent = (
  description: string,
  providerId: string,
  model: string,
) =>
  invoke<AgentProposal>("generate_agent", { description, providerId, model });

/** Ends a draft `generateAgent` is still waiting on. Safe when none is. */
export const stopAgentDraft = () => invoke<void>("stop_agent_draft");

/**
 * Opens a layer's `mcp.json`, creating it if absent, and returns its path.
 *
 * The file stays the authority even with the panel there: the format is the one
 * Claude Desktop uses and entries get moved between the two, so anything the
 * panel cannot express is edited here. Every write the panel makes preserves
 * what it does not understand, so the two routes mix freely.
 */
export const openMcpConfig = (scope: Scope) =>
  invoke<string>("open_mcp_config", { scope });

/** Every configured server, merged across layers, with how it is doing. */
export const listMcpServers = () => invoke<McpServerView[]>("list_mcp_servers");

/**
 * The servers the panel offers to add, and the ones it explains instead.
 *
 * Shipped in the binary rather than fetched, so this never fails and never
 * waits on a network. See `taurus_mcp::catalog` for why the list is reviewed in
 * a commit instead of pulled from a registry.
 */
export const mcpCatalog = () => invoke<Catalog>("mcp_catalog");

/**
 * Signs in to an MCP server that wants OAuth.
 *
 * Does not resolve until the browser has come back, which for a consent screen
 * somebody has to read can be a minute or more — the panel shows that it is
 * waiting rather than treating it as a hang. Answers with the server list after
 * the reconnect, like every other write in this panel.
 *
 * Rejects with the authorization server's own words where there are any: a
 * refused consent and an unregisterable client fail differently and are worth
 * telling apart.
 */
export const mcpSignIn = (name: string) =>
  invoke<McpServerView[]>("mcp_sign_in", { name });

/**
 * Forgets one server's sign-in.
 *
 * Taurus's copy only. The grant still exists at the authorization server until
 * it is removed there.
 */
export const mcpSignOut = (name: string) =>
  invoke<McpServerView[]>("mcp_sign_out", { name });

/**
 * Which of these programs are on the PATH Taurus inherited.
 *
 * Returns the subset that resolves. Asked before a catalogue entry is filled
 * in, so "needs uvx" arrives before somebody has typed a connection string
 * rather than after the server refuses to start.
 */
export const programsOnPath = (names: string[]) =>
  invoke<string[]>("programs_on_path", { names });

/**
 * Where the app looks for a stdio server's program.
 *
 * The panel shows this because "command not found" for a command that plainly
 * exists is otherwise unexplainable from inside the app — a window started from
 * the Dock has the launcher's PATH, not the shell's.
 */
export const mcpEnvironment = () => invoke<McpEnvironment>("mcp_environment");

/**
 * Writes one server to its layer's `mcp.json` and reconnects.
 *
 * `previous` is the entry being edited, and is sent whenever this is an edit
 * rather than an add. It is what a rename or a move between layers resolves
 * against: the stored secrets come from there, and it is removed afterwards if
 * the draft no longer lives at that name and scope.
 *
 * All of these return the fresh listing, so a caller never has to follow a
 * write with a read that could disagree with it.
 */
export const saveMcpServer = (
  draft: McpServerDraft,
  previous?: McpServerRef,
) => invoke<McpServerView[]>("save_mcp_server", { draft, previous });

export const deleteMcpServer = (scope: Scope, name: string) =>
  invoke<McpServerView[]>("delete_mcp_server", { scope, name });

export const setMcpServerDisabled = (
  scope: Scope,
  name: string,
  disabled: boolean,
) =>
  invoke<McpServerView[]>("set_mcp_server_disabled", { scope, name, disabled });

/**
 * Connects to one entry, reports the tools it offers, and disconnects.
 *
 * Takes the draft rather than a saved name, so an edit can be checked before it
 * is written — and nothing is registered, so testing cannot disturb a server
 * that is currently working.
 */
export const testMcpServer = (
  draft: McpServerDraft,
  previous?: McpServerRef,
) => invoke<string[]>("test_mcp_server", { draft, previous });

/**
 * Reconnects every MCP server without rescanning skills, agents, or providers.
 *
 * Narrower than {@link reloadConfig} on purpose: a change to `mcp.json` cannot
 * affect any of those, and restarting them costs a visible pause.
 */
export const reloadMcp = () => invoke<McpServerView[]>("reload_mcp");

/**
 * Advertises every MCP server's tools with compacted schemas, or as the
 * servers wrote them. Answers with the listing priced the new way.
 */
export const setCompactMcpSchemas = (enabled: boolean) =>
  invoke<McpServerView[]>("set_compact_mcp_schemas", { enabled });

/**
 * Re-reads every config layer, rescans skills and agents, and reconnects MCP
 * servers. Named for what it does: as `reloadSkills` it promised less, so
 * nobody who had edited an agent would think to press it.
 */
export const reloadConfig = () => invoke<void>("reload_config");

/** Skill proposals raised and not yet answered, for a window that missed the event. */
export const listProposals = () => invoke<SkillProposal[]>("list_proposals");

/** The same, for proposed sub-agents. */
export const listAgentProposals = () => invoke<AgentProposal[]>("list_agent_proposals");

export const respondSkillProposal = (
  id: string,
  approve: boolean,
  target?: SaveTarget,
  edited?: SkillProposal,
) =>
  invoke<string | null>("respond_skill_proposal", {
    // Checked against the Rust type, so a renamed field fails here rather than
    // at the command.
    response: {
      id,
      approve,
      target: target ?? null,
      edited: edited ?? null,
    } satisfies ProposalResponse,
  });

export const setSkillSynthesis = (enabled: boolean) =>
  invoke<void>("set_skill_synthesis", { enabled });

/** Model turns one message may take. Clamped by the host. */
export const setMaxIterations = (limit: number) =>
  invoke<void>("set_max_iterations", { limit });

/** Sub-agents one turn may run at once. Clamped by the host. */
export const setMaxConcurrentAgents = (count: number) =>
  invoke<void>("set_max_concurrent_agents", { count });

/** Tokens of a model's window a turn fills before compacting; 0 is all of it. Clamped by the host. */
export const setContextLimit = (limit: number) =>
  invoke<void>("set_context_limit", { limit });

/**
 * Retunes one agent's iteration limit in place, preserving everything else in
 * its file. Resolves to the file that now holds it — for a built-in that is a
 * user-tier override which did not exist before the call.
 */
export const setAgentIterations = (name: string, limit: number) =>
  invoke<string>("set_agent_iterations", { name, limit });

export const respondAgentProposal = (
  id: string,
  approve: boolean,
  target?: AgentSaveTarget,
  edited?: AgentProposal,
) =>
  invoke<string | null>("respond_agent_proposal", {
    response: {
      id,
      approve,
      target: target ?? null,
      edited: edited ?? null,
    } satisfies AgentProposalResponse,
  });

export const setAgentSynthesis = (enabled: boolean) =>
  invoke<void>("set_agent_synthesis", { enabled });
export const setShellIntegration = (enabled: boolean) =>
  invoke<void>("set_shell_integration", { enabled });
export const setContextStrategy = (strategy: ContextStrategy) =>
  invoke<void>("set_context_strategy", { strategy });

export const setTheme = (theme: Theme) => invoke<void>("set_theme", { theme });

/** Picks the custom theme painting over that palette. Empty is the built-in. */
export const setThemeId = (id: string) => invoke<void>("set_theme_id", { id });

/**
 * Every custom theme on the machine.
 *
 * Asked for when the picker opens rather than carried on the status, because
 * each theme brings its logo inlined and the status is pushed after anything
 * that moves a number on screen.
 */
export const listThemes = () => invoke<CustomTheme[]>("list_themes");

export const saveTheme = (scope: Scope, id: string, theme: ThemeFile) =>
  invoke<string>("save_theme", { scope, id, theme });

export const deleteTheme = (scope: Scope, id: string) =>
  invoke<void>("delete_theme", { scope, id });

/** Creates the themes folder if it is not there, and says where it is. */
export const themesDir = (scope: Scope) => invoke<string>("themes_dir", { scope });

/**
 * Repaints the native window behind the webview.
 *
 * The window's own ground is the platform's, not the stylesheet's — it is what
 * shows for the frame before the document paints and in the corners a webview
 * does not cover. `paint_window` sets it at launch from the settings file, and
 * this is the other half: a theme picked while the app is running has to move
 * it too, or the ink around the edges stays the colour of a palette nobody is
 * looking at any more.
 */
export const setWindowBackground = (color: string) =>
  invoke<void>("set_window_background", { color });

/**
 * Which embedding model semantic search runs on, and which backend serves it.
 * An empty model turns search off; an empty provider means the one the
 * conversation is using.
 *
 * Both at once because they are one decision — a model saved without a provider
 * embeds on whichever backend the conversation is on, and Anthropic has no
 * embedding endpoint at all.
 */
export const setEmbeddingModel = (model: string, provider = "") =>
  invoke<void>("set_embedding_model", { model, provider });

/**
 * The embedding models Taurus can run itself, which are downloaded, and the
 * `embedding_provider` value that picks that engine.
 */
export const embeddingModels = () => invoke<EmbeddingModels>("embedding_models");

/**
 * Downloads an embedding model, resolving once every file's checksum matches
 * and search has been reloaded to use it. A second call replaces the first.
 */
export const downloadEmbeddingModel = (
  model: string,
  onProgress: (p: EmbeddingDownload) => void,
) => {
  const channel = new Channel<EmbeddingDownload>();
  channel.onmessage = onProgress;
  return invoke<void>("embedding_download", { model, onProgress: channel });
};

/** Stops a download. Partial files are removed. */
export const stopEmbeddingDownload = () => invoke<void>("stop_embedding_download");

export const deleteEmbeddingModel = (model: string) =>
  invoke<void>("delete_embedding_model", { model });

/**
 * The optional second stage that reorders search results before the model
 * reads them. An empty model turns it off; an empty provider means the one the
 * index already embeds on.
 *
 * Both at once because they are one decision — a model saved without a
 * provider would rerank on whichever backend the conversation is using, which
 * for a local Ollama is one that cannot rerank at all.
 */
export const setRerank = (model: string, provider: string) =>
  invoke<void>("set_rerank", { model, provider });

/** Every tool, on or off, with what its schema costs on each request. */
export const toolSwitches = () => invoke<ToolSwitch[]>("tool_switches");

/**
 * Which tools to leave out, in every workspace. The whole list, not a change
 * to it: what's sent is what the setting becomes.
 */
export const setDisabledTools = (names: string[]) =>
  invoke<void>("set_disabled_tools", { names });

/** Where this run of the app is exporting traces, as decided when it started. */
export const traceExport = () => invoke<TraceExport>("trace_export");

/** Where traces go from the next launch on. Empty sends them nowhere. */
export const setOtlpEndpoint = (endpoint: string) =>
  invoke<void>("set_otlp_endpoint", { endpoint });

/** Whether a turn finishing while you're elsewhere sends a notification. */
export const setNotifyWhenDone = (on: boolean) => invoke<void>("set_notify_when_done", { on });
export const setVerifyChanges = (on: boolean) => invoke<void>("set_verify_changes", { on });

/** How large the interface is drawn, in percent; applied to the window at once. */
export const setUiScale = (percent: number) => invoke<void>("set_ui_scale", { percent });

/** The program the terminal starts. Empty is the login shell. */
/** Which model each kind of job runs on. See `ModelRoutes`. */
export const setRoutes = (routes: ModelRoutes) =>
  invoke<void>("set_routes", { routes });

export const setTerminalShell = (program: string) =>
  invoke<void>("set_terminal_shell", { program });

/** The shell the dock would start, by name, and whether it can be marked. */
export const terminalShell = () => invoke<TerminalShell>("terminal_shell");

/** The terminal's font family (empty for the app's own) and size. */
export const setTerminalFont = (family: string, size: number) =>
  invoke<void>("set_terminal_font", { family, size });

/** The active profile: who you are, and whether the model is told. */
export const getProfile = () => invoke<ProfileView>("get_profile");

/** Saves the active profile and returns what was written. */
export const saveProfile = (profile: Profile) =>
  invoke<ProfileView>("save_profile", { profile });

/** The active profile's saved credentials, and the servers using each. */
export const listCredentials = () => invoke<CredentialView[]>("list_credentials");

/**
 * Saves a credential to the keychain. `value` null changes only the hosts.
 * Restarts the servers that use it.
 */
export const saveCredential = (name: string, hosts: string[], value: string | null) =>
  invoke<CredentialView>("save_credential", { name, hosts, value });

/** Removes a saved credential from the keychain and the profile. */
export const removeCredential = (name: string) => invoke<void>("remove_credential", { name });

/** Every hook the layers define, on or off, and which layer decided each. */
export const hookList = () => invoke<HookView[]>("hook_list");

/** Switches a hook on or off in one layer's hooks.json. */
export const setHook = (name: string, scope: Scope, enabled: boolean) =>
  invoke<void>("set_hook", { name, scope, enabled });

/** Whether exported traces carry the messages, from the next turn on. */
export const setOtlpCaptureContent = (capture: boolean) =>
  invoke<void>("set_otlp_capture_content", { capture });

/**
 * Builds this workspace's code index now, resolving to its one-line summary.
 *
 * The alternative is paying for it inside the first turn that reaches for
 * `search_code`, where it is a tool call that does not return for most of a
 * minute. `onProgress` fires about twenty times over a build.
 */
export const buildIndex = (onProgress: (p: IndexProgress) => void) => {
  const channel = new Channel<IndexProgress>();
  channel.onmessage = onProgress;
  return invoke<string>("build_index", { onProgress: channel });
};

export const stopIndexBuild = () => invoke<void>("stop_index_build");

export const saveProviders = (providers: ProviderConfig[]) =>
  invoke<void>("save_providers", { providers });

/**
 * The global provider layer, which is what the settings editor must edit.
 *
 * `AppStatus.providers` is the *effective* list with this workspace's
 * overrides folded in; saving that back would write one project's settings
 * into every project's config.
 */
export const listGlobalProviders = () =>
  invoke<ProviderConfig[]>("list_global_providers");

/**
 * Where each provider's API key comes from, as `[providerId, status]` pairs.
 *
 * Status only. The key itself never crosses into the frontend: a secret handed
 * to the webview lives in JavaScript memory and in whatever the DOM does with
 * it, and the settings screen has no use for the old value — the field is a
 * place to type a new key, not to review the current one.
 */
export const listKeyStatuses = () =>
  invoke<[string, KeyStatus][]>("list_key_statuses");

/** Whether this machine has a credential store to save keys into at all. */
export const keychainAvailable = () => invoke<boolean>("keychain_available");

export const setProviderKey = (providerId: string, key: string) =>
  invoke<void>("set_provider_key", { providerId, key });

export const clearProviderKey = (providerId: string) =>
  invoke<void>("clear_provider_key", { providerId });

/**
 * The global `search.json`, plus where each backend's key comes from and
 * whether search is actually running.
 *
 * `active` is not the same as "a backend is selected": a selection with no key
 * resolves to nothing and registers no tools.
 */
export const getSearchSettings = () =>
  invoke<SearchSettings>("get_search_settings");

/** Saves the global search layer. Selecting `null` turns web search off. */
export const saveSearchSettings = (
  selected: string | null,
  backends: SearchBackend[],
) => invoke<void>("save_search_settings", { selected, backends });

export const setSearchKey = (backendId: string, key: string) =>
  invoke<void>("set_search_key", { backendId, key });

export const clearSearchKey = (backendId: string) =>
  invoke<void>("clear_search_key", { backendId });

/** Turns in this conversation that changed files, oldest first. */
export const listCheckpoints = (sessionId: string) =>
  invoke<Checkpoint[]>("list_checkpoints", { sessionId });

/**
 * Restores the workspace to just before `turn`, undoing it and every turn
 * after it.
 *
 * `dryRun` reports what that would do and writes nothing, which is how the UI
 * shows the plan before asking. It returns the same warnings a real rewind
 * does, because the moment they are worth reading is the moment before the
 * button.
 */
export const rewindTo = (sessionId: string, turn: number, dryRun: boolean) =>
  invoke<Rewind>("rewind_to", { sessionId, turn, dryRun });

/**
 * Starts a new conversation from just before `turn`, keeping this one. The
 * workspace goes back to that point; this conversation's files are set aside,
 * and `switchTo` puts them back. See `taurus_host::fork`.
 */
export const forkTurn = (sessionId: string, turn: number) =>
  invoke<Forked>("fork_turn", { sessionId, turn });

/**
 * `forkTurn`, by the transcript's own id for the turn rather than its number
 * in Changes, so it can fork before a question that changed no files.
 */
export const forkBefore = (sessionId: string, turnId: string) =>
  invoke<Forked>("fork_before", { sessionId, turnId });

/** Every installed plugin, yours and this project's. See `taurus_host::plugins`. */
export const listPlugins = () => invoke<PluginSummary[]>("list_plugins");

/**
 * Installs a plugin from a folder or a git URL, into yours (or with `project`,
 * this project's `.taurus/plugins/`). Returns the list it changed.
 */
export const addPlugin = (from: string, project: boolean, gitRef?: string) =>
  invoke<PluginSummary[]>("add_plugin", { from, project, gitRef: gitRef || null });

/** Makes an empty plugin of your own. Returns the list it changed. */
export const newPlugin = (name: string, description: string, project: boolean) =>
  invoke<PluginSummary[]>("new_plugin", { name, description, project });

/** Fetches a plugin again from where it was added from. */
export const updatePlugin = (name: string, project: boolean) =>
  invoke<PluginSummary[]>("update_plugin", { name, project });

/** Deletes an installed plugin. */
export const removePlugin = (name: string, project: boolean) =>
  invoke<PluginSummary[]>("remove_plugin", { name, project });

/** Switches a plugin on or off, in your settings or the project's. */
export const setPluginEnabled = (name: string, project: boolean, enabled: boolean) =>
  invoke<PluginSummary[]>("set_plugin_enabled", { name, project, enabled });

/**
 * Applies what a delegate kept in its own copy of the workspace, or with
 * `dryRun` says what that would do. A plan with a conflict in it wasn't
 * applied: nothing is, unless everything can be.
 */
export const applyDelegate = (sessionId: string, run: string, dryRun: boolean) =>
  invoke<ApplyPlan>("apply_delegate", { sessionId, run, dryRun });

/** Lets go of what a delegate kept, without applying it. */
export const discardDelegate = (sessionId: string, run: string) =>
  invoke<void>("discard_delegate", { sessionId, run });

/** Where one delegate run stands, applied or discarded included; `null` if it's gone. */
export const delegateRun = (run: string) => invoke<RunSummary | null>("delegate_run", { run });

/** Delegates' work still waiting to be applied or discarded, on this machine. */
export const delegateRuns = () => invoke<RunSummary[]>("delegate_runs");

/**
 * Two branches of one conversation side by side, without switching: what
 * each did since they parted, and their files' differences from this one's
 * to `other`'s. See `taurus_host::fork::compare`.
 */
export const compareBranches = (sessionId: string, other: string) =>
  invoke<Comparison>("compare_branches", { sessionId, other });

/** Puts a conversation's files back, setting aside the branch of it that's
 *  in the workspace now. */
export const switchTo = (sessionId: string) =>
  invoke<Switched>("switch_to", { sessionId });

/**
 * What one turn changed, file by file, as a diff.
 *
 * Fetched per turn rather than with the listing: a long conversation would
 * otherwise ship every diff it ever made to draw a drawer showing one.
 */
export const turnChanges = (sessionId: string, turn: number) =>
  invoke<TurnChange[]>("turn_changes", { sessionId, turn });

/**
 * Reads one turn back to an agent that did not write it.
 *
 * A model round trip, on this conversation's own provider — minutes on a local
 * model — so the button that calls it says so before it is pressed. The answer
 * comes back here and goes nowhere near the transcript: a review in the
 * conversation is a review in the context window of every request after it,
 * which is the cost the whole design exists to avoid. See `taurus_host::review`.
 */
/**
 * Reviews one turn. Returns the review already made of the same diff, claims
 * and model unless `again` is set; that one comes back marked `cached`.
 */
export const reviewTurn = (sessionId: string, turn: number, again = false) =>
  invoke<ReviewReport>("review_turn", { sessionId, turn, again });

/** Ends a review `reviewTurn` is still waiting on. Safe when none is. */
export const stopReview = (sessionId: string, turn: number) =>
  invoke<void>("stop_review", { sessionId, turn });

/**
 * What the whole conversation changed, file by file, as one diff each.
 *
 * The question asked before a commit — what is different about this file now,
 * against what it held when the conversation started — which the per-turn view
 * structurally cannot answer for a file edited more than once.
 */
export const conversationChanges = (sessionId: string) =>
  invoke<TurnChange[]>("conversation_changes", { sessionId });

/**
 * Tells the desktop that the turn is waiting on a person.
 *
 * `waiting` is a count and it persists as a badge on the dock icon; `ring` is
 * an event and fires once, as a bounce or a taskbar flash. Sending the count
 * on every change and the ring only on the transition into needing somebody is
 * what keeps the second from becoming noise — see the Rust side for the
 * per-platform detail, including that Windows has no badge.
 *
 * Never throws: a dock badge that could not be set is not worth failing the
 * thing that noticed.
 */
export const attention = (waiting: number, ring: boolean) =>
  invoke<void>("attention", { waiting, ring }).catch(() => {});

/** Where the workspace stands with git. Never throws for "not a repository". */
export const repoStatus = () => invoke<RepoStatus>("repo_status");

/**
 * Commits exactly the files one turn changed, leaving the index and every
 * other path alone.
 *
 * The turn is named rather than the paths: the checkpoint log is the only
 * thing that decides what goes in.
 */
export const commitTurn = (sessionId: string, turn: number, message: string) =>
  invoke<Commit>("commit_turn", { sessionId, turn, message });

/**
 * Re-reads the files a person edits in an editor: instructions, skills,
 * sub-agents, hooks.
 *
 * Called when the window regains focus, which is when somebody has most likely
 * just been in an editor writing one of them. Nothing watches those directories
 * — see the backend's `refresh_config` for why — so returning to the window is
 * the closest thing to an event their arrival has.
 *
 * The same fingerprint check a turn makes, so this is a `stat` per file when
 * nothing moved. Not called while a turn is running: a turn runs against the
 * brief, roster and catalog it started with, and the turn will refresh on its
 * own boundary anyway.
 */
export const rescanLibrary = () => invoke<void>("rescan_library");

/* ----------------------------------------------------------------- canvas */

/**
 * One text file, for the editor beside the conversation.
 *
 * Called when a document is opened, and again whenever what is held might be
 * stale — the model wrote to it, the window came back into focus. Cheap enough
 * to be the answer to both: a file small enough to edit is one read.
 *
 * The path is workspace-relative and goes through the same guard every tool
 * read does, because it arrives from a transcript that may have been reopened
 * or hand-edited.
 */
export const workspaceFiles = () => invoke<WorkspaceFiles>("workspace_files");

export const openDocument = (path: string) =>
  invoke<Document>("open_document", { path });

/**
 * Writes what the editor holds back to the file.
 *
 * `fingerprint` is the one the last read handed over, and it is the whole of
 * the guarantee: a save that does not match what is on disk writes nothing and
 * comes back as `{ type: "stale" }` carrying the other version, in the same
 * round trip. That is not an error — being beaten to a file is an ordinary
 * thing when two writers share a workspace, and the answer to it is a decision
 * the person makes.
 *
 * No permission prompt. This is a person typing in an editor they opened, not
 * the model changing a file; see `taurus_host::document`.
 */
export const saveDocument = (path: string, text: string, fingerprint: string) =>
  invoke<Saved>("save_document", { path, text, fingerprint });

/**
 * Asks the host to watch a file the canvas has open, under `id`, until
 * {@link unwatchDocument} lets go of the same id. Ids rather than paths
 * because one file can be held twice for a moment, as a tab moves from one
 * folder to the next, and letting go of the old hold mustn't drop the new.
 *
 * Never fails for a file that can't be watched: the canvas still looks again
 * on focus, as it did before there was a watch.
 */
export const watchDocument = (id: string, path: string) =>
  invoke<void>("watch_document", { id, path });

export const unwatchDocument = (id: string) => invoke<void>("unwatch_document", { id });

/** An open file changed on disk, named as the canvas asked for it. See
 *  `src-tauri/src/canvas_watch.rs`. */
export const EVENT_DOCUMENT_CHANGED = "taurus://document-changed";
export const onDocumentChanged = (handler: (path: string) => void): Promise<UnlistenFn> =>
  listen<string>(EVENT_DOCUMENT_CHANGED, (e) => handler(e.payload));

/* --------------------------------------------------------------- notebook */

/**
 * Every note and sketch somebody has written here, in both scopes.
 *
 * Not [`listNotes`] above, which is the model's memory. These are Markdown
 * files in `.taurus/notes/` and `~/.taurus/notes/`, written by hand and
 * committed with the project.
 *
 * Carries no text, for the reason a dataset is a handle rather than a payload: a
 * list of every note's contents would be the most expensive read in the app, and
 * a remembered copy is wrong the moment anything else writes the file.
 */
export const listPages = () => invoke<PageRef[]>("list_pages");

/**
 * The notes and sketches that mention `query` — in the name, the prose, a
 * `mermaid` block, or the words on a sketch — each with the line it was found
 * on. Read off disk per call, so it is asked once typing pauses, as
 * `searchSessions` is.
 */
export const searchPages = (query: string) => invoke<PageHit[]>("search_pages", { query });

/** One note, as it is on disk right now. */
/**
 * The sketch editor's library file, as text, or `null` before a shape has been
 * added. One for every sketch everywhere — see `SketchEditor`.
 */
export const readSketchLibrary = () => invoke<string | null>("read_sketch_library");

/** Replaces the sketch library. Refused unless it's an Excalidraw library. */
export const saveSketchLibrary = (text: string) => invoke<void>("save_sketch_library", { text });

export const readPage = (scope: Scope, kind: PageKind, name: string) =>
  invoke<Page>("read_page", { scope, kind, name });

/**
 * Writes what the editor holds back to the note.
 *
 * `fingerprint` is the one the last read handed over, and the whole of the
 * guarantee: a save that no longer matches the file writes nothing and comes
 * back as `stale` carrying what is there instead. Both versions are then kept
 * and neither is chosen — the same trade the canvas makes.
 */
export const savePage = (
  scope: Scope,
  kind: PageKind,
  name: string,
  text: string,
  fingerprint: string,
) => invoke<PageSaved>("save_page", { scope, kind, name, text, fingerprint });

/** Starts a note or a sketch. Refuses a name that is taken rather than picking
 *  another — a note and a sketch may share one, two of either may not.
 *  Answers with the page and the list it now belongs to, so the pane redraws
 *  from one answer rather than asking for the list again — as `forgetPage`
 *  does. */
export const createPage = (scope: Scope, kind: PageKind, name: string) =>
  invoke<[Page, PageRef[]]>("create_page", { scope, kind, name });

/** Renames a note, which moves its file: the name is the filename. Answers
 *  with the page under its new name and the list, as `createPage` does. */
export const renamePage = (scope: Scope, kind: PageKind, name: string, to: string) =>
  invoke<[Page, PageRef[]]>("rename_page", { scope, kind, name, to });

/** Deletes a note and answers with what is left, so the pane redraws from the
 *  directory rather than from its own guess about it. */
export const forgetPage = (scope: Scope, kind: PageKind, name: string) =>
  invoke<PageRef[]>("forget_page", { scope, kind, name });

/* ------------------------------------------------------------- background */

/**
 * One look at the commands running in the background.
 *
 * Polled rather than pushed, and that is a decision rather than a shortcut. The
 * alternative is a subscription per job with a lifetime to get right at both
 * ends — and the thing being subscribed to is a buffer that is the record
 * anyway, so a missed message would cost nothing a later read does not repair.
 * A tab that is not on screen asks for nothing; a tab that is asks four times a
 * second, which for text nobody types into is well under what anyone can see.
 *
 * `cursor` is the pane's own place in the output — `0` for a first look, and
 * otherwise whatever the last answer carried. `check_command` keeps a separate
 * one, so the model and the window never take lines from each other.
 */
export const background = (watching: number | null, cursor: number) =>
  invoke<Background>("background", { watching, cursor });

/** Ends one background command, the same way `stop_command` does for the model. */
export const stopBackground = (id: number) =>
  invoke<string>("background_stop", { id });

/* --------------------------------------------------------------- terminal */

/**
 * Starts a shell in the dock, streaming what it prints to `onEvent`.
 *
 * Resolves with the id every other call here takes. The size is the pane's real
 * one, measured after layout: a shell told the wrong geometry wraps its first
 * prompt at the wrong column, and no later resize redraws a line that has
 * already been printed.
 */
export function openTerminal(
  rows: number,
  cols: number,
  onEvent: (event: TerminalEvent) => void,
  cwd?: string,
): Promise<string> {
  const channel = new Channel<TerminalEvent>();
  channel.onmessage = onEvent;
  return invoke<string>("terminal_open", { cwd, rows, cols, onEvent: channel });
}

/**
 * Sends keystrokes to a shell.
 *
 * `data` is what the emulator produced rather than what was typed: an arrow key
 * arrives here as the escape sequence a terminal would have sent, and a paste
 * arrives as its whole text at once.
 */
export const writeTerminal = (id: string, data: string) =>
  invoke<void>("terminal_write", { id, data });

/**
 * Tells a shell the pane has drawn `bytes` of its output, so it may send more.
 * See `Credit` in `src-tauri/src/terminal.rs` for why the pane has to say so.
 */
export const ackTerminal = (id: string, bytes: number) =>
  invoke<void>("terminal_ack", { id, bytes });

/** Tells a shell how big its window is now, so full-screen programs redraw. */
export const resizeTerminal = (id: string, rows: number, cols: number) =>
  invoke<void>("terminal_resize", { id, rows, cols });

/** Ends a shell, and anything it is running. */
export const closeTerminal = (id: string) => invoke<void>("terminal_close", { id });

/**
 * One command a shell ran, with what it printed (escape sequences stripped).
 * Rejects with a sentence when the shell no longer remembers it.
 */
export const terminalBlock = (id: string, block: number) =>
  invoke<TerminalBlock>("terminal_block", { id, block });

/* ------------------------------------------------------------------ voice */

/**
 * The speech models, which are downloaded, which one settings name, and the
 * microphone a recording would use. Asked when the mic is pressed and when
 * Settings › Voice opens, so a model downloaded in one shows in the other.
 */
export const voiceStatus = () => invoke<VoiceStatus>("voice_status");

/** Rejects with the list of known names when `model` isn't one of them. */
export const setVoiceModel = (model: string) => invoke<void>("set_voice_model", { model });

/** A code such as `en`, or `auto`. Rejects a language whisper.cpp doesn't know. */
export const setVoiceLanguage = (language: string) =>
  invoke<void>("set_voice_language", { language });

/**
 * Where dictation is transcribed, and where the service's key comes from.
 * Settings only: the key's status is a read of the credential store.
 */
export const dictationStatus = () => invoke<DictationStatus>("dictation_status");

/** Rejects an address that isn't one, naming it. */
export const saveDictationSettings = (settings: DictationSettings) =>
  invoke<void>("save_dictation_settings", { settings });

/** Stored apart from reading aloud's key, so neither service gets the other's. */
export const setDictationKey = (key: string) => invoke<void>("set_dictation_key", { key });

export const clearDictationKey = () => invoke<void>("clear_dictation_key");

/**
 * Downloads a speech model, resolving once its checksum matches and it's in
 * place. `onProgress` fires up to a couple of hundred times. A second call
 * replaces the first.
 */
export const downloadVoiceModel = (
  model: string,
  onProgress: (p: VoiceDownload) => void,
) => {
  const channel = new Channel<VoiceDownload>();
  channel.onmessage = onProgress;
  return invoke<void>("voice_download", { model, onProgress: channel });
};

/** Stops a download. The partial file is removed. */
export const stopVoiceDownload = () => invoke<void>("stop_voice_download");

export const deleteVoiceModel = (model: string) =>
  invoke<void>("delete_voice_model", { model });

/**
 * Opens the microphone. `onLevel` gets 0–1 about twenty times a second until
 * `stopListening` or `cancelListening`. Rejects before opening anything when
 * the model isn't downloaded.
 */
export const startListening = (onLevel: (level: number) => void) => {
  const channel = new Channel<number>();
  channel.onmessage = onLevel;
  return invoke<void>("voice_start", { onLevel: channel });
};

/** Closes the microphone and resolves with what was said. */
export const stopListening = () => invoke<string>("voice_stop");

/** Closes the microphone and drops the audio, or stops a transcription. */
export const cancelListening = () => invoke<void>("voice_cancel");

/* ---------------------------------------------------------------- updates */

/**
 * Asks the newest release whether there's a later version. Only ever called
 * when someone presses the button; nothing checks in the background.
 */
export const checkForUpdate = () => invoke<UpdateCheck>("check_for_update");

/**
 * Downloads the update the last check found, verifies its signature, installs
 * it and restarts the app. Resolves only when it fails: on success the window
 * goes away.
 */
export const installUpdate = (onProgress: (p: UpdateDownload) => void) => {
  const channel = new Channel<UpdateDownload>();
  channel.onmessage = onProgress;
  return invoke<void>("install_update", { onProgress: channel });
};

/* ------------------------------------------------------------ the command */

/**
 * Whether the `taurus` command the app ships is on the PATH, and where it
 * would go. Reads the filesystem; changes nothing.
 */
export const cliStatus = () => invoke<CliStatus>("cli_status");

/**
 * Puts the bundled `taurus` command on the PATH, and resolves with what
 * Settings should show next. On macOS this may show the system's password
 * prompt, and resolves only when it's answered.
 */
export const installCli = () => invoke<CliStatus>("install_cli");

/* ----------------------------------------------------------------- speech */

/**
 * Whether the speaker is talking, and why it gave up when it did. Sent on
 * every change, from the speaker's own thread.
 */
export const EVENT_SPEECH = "taurus://speech";

export const onSpeech = (handler: (state: SpeechState) => void): Promise<UnlistenFn> =>
  listen<SpeechState>(EVENT_SPEECH, (e) => handler(e.payload));

export const speechStatus = () => invoke<SpeechStatus>("speech_status");

export const saveSpeechSettings = (settings: SpeechSettings) =>
  invoke<void>("save_speech_settings", { settings });

export const setSpeechKey = (engine: SpeechEngine, key: string) =>
  invoke<void>("set_speech_key", { engine, key });

export const clearSpeechKey = (engine: SpeechEngine) =>
  invoke<void>("clear_speech_key", { engine });

/** The voices an engine offers. ElevenLabs's come from the account. */
export const speechVoices = (engine: SpeechEngine) =>
  invoke<VoiceInfo[]>("speech_voices", { engine });

/** Stops whatever is being read and reads `text` from the start. */
export const speechSay = (text: string) => invoke<void>("speech_say", { text });

/**
 * The next piece of a reply as it streams. Send one at a time: two in flight
 * can arrive in either order. See `useSpeech`, which queues them.
 */
export const speechFeed = (text: string) => invoke<void>("speech_feed", { text });

/** Says what the reply has held back: it finished, or paused for a tool. */
export const speechFlush = () => invoke<void>("speech_flush");

export const speechStop = () => invoke<void>("speech_stop");

export const onPermissionRequest = (
  handler: (request: PermissionRequest) => void,
): Promise<UnlistenFn> =>
  listen<PermissionRequest>(EVENT_PERMISSION_REQUEST, (e) => handler(e.payload));

export const onSkillProposal = (
  handler: (proposal: SkillProposal) => void,
): Promise<UnlistenFn> =>
  listen<SkillProposal>(EVENT_SKILL_PROPOSAL, (e) => handler(e.payload));

export const onAgentProposal = (
  handler: (proposal: AgentProposal) => void,
): Promise<UnlistenFn> =>
  listen<AgentProposal>(EVENT_AGENT_PROPOSAL, (e) => handler(e.payload));

export const onStatus = (handler: (status: AppStatus) => void): Promise<UnlistenFn> =>
  listen<AppStatus>(EVENT_STATUS, (e) => handler(e.payload));

export const onSession = (handler: (session: SessionMeta) => void): Promise<UnlistenFn> =>
  listen<SessionMeta>(EVENT_SESSION, (e) => handler(e.payload));

export const onTurn = (handler: (turn: TurnState) => void): Promise<UnlistenFn> =>
  listen<TurnState>(EVENT_TURN, (e) => handler(e.payload));

export const onChanged = (
  handler: (changed: ChangedFiles) => void,
): Promise<UnlistenFn> =>
  listen<ChangedFiles>(EVENT_CHANGED, (e) => handler(e.payload));

/** A picture of a box of this page, as a PNG `data:` URL. The box is in
 *  CSS pixels, with `innerWidth` so the interface zoom can be undone. macOS
 *  only for now. See `src-tauri/src/preview.rs`. */
export const previewSnapshot = (area: {
  x: number;
  y: number;
  width: number;
  height: number;
  viewport: number;
}) => invoke<string>("preview_snapshot", { area });

/** The host asking for a look at the preview. See `lib/preview`. */
export const EVENT_PREVIEW_LOOK = "preview-look";
export const onPreviewLook = (handler: (request: LookRequest) => void) =>
  listen<LookRequest>(EVENT_PREVIEW_LOOK, (e) => handler(e.payload));
/** The window's answer to one: what it showed, or why it couldn't. */
export const previewLookAnswer = (id: string, answer: LookAnswer | null, error: string | null) =>
  invoke<void>("preview_look_answer", { id, answer, error });
