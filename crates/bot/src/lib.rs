//! nia-bot — the Bot model, its files and its ledger.
//!
//! A Bot is a folder of files plus one row in a ledger:
//!
//! * `SOUL.md` is who it is. It is the only truth about that, and the engine
//!   reads it fresh on every turn, so editing it takes effect on the next
//!   one.
//! * `MEMORY.md` is one fact per line, newest first. It is an index, not a
//!   database: the detail behind a line lives in `memory/<topic>.md`, and the
//!   Bot opens that file when it needs it.
//! * The ledger (`bots.sqlite3`) holds what needs querying: which Bots
//!   exist, which projects they may touch, and the tickets they opened.
//!
//! This crate knows nothing about the engine, the harnesses or the UI. It
//! only knows the model, so both sides can agree on it.

pub mod completion;
pub mod channel;
pub mod delivery;
pub mod files;
pub mod ids;
pub mod intake;
pub mod model;
pub mod memory;
pub mod projection;
pub mod memory_index;
pub mod skills;
pub mod state;
pub mod store;
pub mod skill;

pub const MAX_REPAIR_ATTEMPTS_PER_GOAL: u32 = 2;

pub use channel::{AttachmentRef, ChannelBinding, ChannelCapabilities, ChannelKind, ChannelMode, ChannelReplyRoute,
    ChannelSession, ChannelTurn, ChannelUser, InboundEvent, OutboxItem, OutboundCard, OutboundChoice,
    OutboundContent, OutboundMessage, ReplyTarget, TopicBinding};
pub use delivery::{DeliveryEvent, DeliveryRecord, DeliveryStage};
pub use memory::{MemoryCandidate, MemoryKind, MemoryMeta, MemoryReview, TaskSummaryRecord};
pub use memory_index::{IndexedMemory, MemoryIndex, RecalledMemory, RecallMeta, RecallOptions, estimate_tokens as estimate_memory_tokens, memory_id, render_recalled, tokenize};

pub use completion::{check_completion, is_human_actor, manual_verified_result};
pub use files::{
    BotFiles, FileError, HistoryEntry, MemoryLine, agent_guide_template, bot_guide_template,
    soul_template, worker_guide_template,
};
pub use ids::{
    branch_slug, folder_slug, new_bot_id, new_ulid, task_id, ticket_id, title_slug, unique_folder_slug,
};
pub use model::{
    Bot, BotPolicy, BotSummary, BotTask, BotTaskStatus, BotTaskSummary, CheckoutMode,
    ControlStage, HeartbeatPolicy, HeartbeatResult, HeartbeatRun, HeartbeatSuggestion, InboxItem,
    Need, NeedKind, NeedSource, NewBotTask, NewTicket, ProjectBinding, ReportPolicy,
    StoredSuggestion, SuggestionAction, Ticket, TicketCompletionPolicy, TicketEvent, TicketResult,
    TicketStatus, TicketSummary, TicketView, VerifyRetryState, VerifyRetryUpdate,
    WorkerSnapshot, WorkerView, WorktreeRef,
    DEFAULT_HEARTBEAT_INTERVAL_MS, DEFAULT_MAX_CONCURRENT_TICKETS, DEFAULT_PROGRESS_QUIET_MS,
    MAX_CONCURRENT_TICKETS_LIMIT,
};
pub use projection::{SessionFact, TicketProjection, completion_met, project};
pub use state::{TicketAction, TransitionError, MAX_ATTEMPTS};
pub use store::{
    BotStore, BotWorktree, DispatchLease, MergeReviewClaim, MergeReviewRecord, Recovery, StoreError, DISPATCH_CLAIMED,
    DISPATCH_DISPATCHED, DISPATCH_FAILED, DISPATCH_FINISHED, DISPATCH_LOST, DISPATCH_RELEASED,
    WORKTREE_ACTIVE, WORKTREE_CLEANED, WORKTREE_PENDING_CLEANUP, ticket_intent,
    NewScheduledRun, NewScheduledTask, ScheduledTaskPatch,
};
