//! Everything both frontends need, and nothing either one owns alone.
//!
//! `src-tauri` and `taurus-cli` differ in how they talk to a person. They do
//! not differ in what a Taurus session *is* — same config files, same system
//! prompt, same tool registry, same skill library. That shared part lives here
//! so the two cannot drift apart.

pub mod attach;
pub mod command;
pub mod config;
pub mod credentials;
pub mod desktop;
pub mod document;
pub mod fork;
pub mod freshness;
pub mod git;
pub mod host;
pub mod inspect;
pub mod instructions;
pub mod library;
pub mod mcp_seen;
pub mod mcp_view;
pub mod memory;
pub mod notebook;
pub mod onscreen;
pub mod planning;
pub mod plugins;
pub mod problem;
pub mod profile;
pub mod prompt;
pub mod remarks;
pub mod review;
pub mod search;
pub mod secrets;
pub mod sessions;
#[cfg(test)]
mod testing;
pub mod theme;
pub mod traces;
pub mod trust;
pub mod usage;
pub mod worktree;

pub use attach::Attachment;
pub use command::{CommandError, CommandKind, CommandSummary, Invocation};
pub use config::{ModelRoute, ModelRoutes, ProviderConfig, ProviderKind, Scope, Settings, Theme};
pub use document::{Document, Saved, WorkspaceFiles};
pub use fork::{Comparison, Forked, Side, Switched};
pub use git::{Commit, Repo, RepoStatus};
pub use host::{
    BuiltinEmbeddingModel, Host, PermissionPromptFactory, PreparedTurn, RouteJob, TurnEnd, TurnRef,
    TurnRequest, MAX_CONCURRENT_SUBAGENTS, MAX_CONCURRENT_SUBAGENTS_LIMIT,
};
pub use instructions::{Instructions, InstructionsOrigin, InstructionsSource, InstructionsTier};
pub use mcp_view::{McpServerDraft, McpServerRef, McpServerView, McpTransport, McpValue};
pub use memory::Note;
pub use notebook::{FoundIn, Page, PageHit, PageKind, PageRef, PageSaved};
pub use onscreen::{DataOnScreen, DocumentOnScreen, NoteOnScreen, OnScreen, Selection};
pub use plugins::{PluginSource, PluginSummary, Unsupported};
pub use problem::{Problem, ProblemSource};
pub use remarks::{Anchor, Remark};
pub use search::{Match, SearchResults, SessionHit};
pub use secrets::KeyStatus;
pub use sessions::{
    ForkedFrom, PlanEditMark, SessionLog, SessionMeta, SubagentLogs, Switch, TurnMark,
    UnattendedMark,
};
pub use taurus_tools::{Checkpoint, Restored, Rewind, TurnChange};
pub use theme::{CustomTheme, ThemeFile, ThemeModes};
pub use traces::{ModelLatency, ToolLatency, TraceReport, TraceStep, TurnTrace};
pub use trust::PendingConfig;
pub use usage::{SchemaCost, ToolUsage, UsageReport};
// Re-exported so a frontend can edit search config without depending on the
// crate that runs the searches — the same reason `Checkpoint` comes through
// here rather than from `taurus-tools`. `IndexProgress` is here for the same
// reason once removed: the desktop app implements it to draw a progress bar,
// and has no other business with the indexer.
pub use taurus_index::IndexProgress;
pub use taurus_web::{BackendEntry, BackendKind, SearchFile};
