//! Host-wide durable reminders and their model-facing management tools.
//!
//! Port of the pinned oracle `@deepseek-ai/dsh-schedule` and
//! `@deepseek-ai/dsh-tool-schedule`: the bounded RFC 5545 recurrence model,
//! task validation, the durable task catalog, and the four model-facing tools.

#![forbid(unsafe_code)]

pub mod domain;
pub mod instant;
pub mod rrule;
pub mod runtime;
pub mod service;
pub mod store;
pub mod tools;

pub use domain::{
    MAX_TITLE_LENGTH, MIN_EVERY_INTERVAL_SECONDS, REQUIRED_TITLE_MESSAGE, ScheduleInputError,
    ScheduleRecord, ScheduleTiming, TaskStatus, format_schedule_local_time, normalize_clock_time,
    normalize_rrule, render_reminder_framing,
};
pub use rrule::{MAX_RRULE_COUNT, RRule, RRuleRejection, Rejection, ResolvedOccurrence};
pub use runtime::{DeliveredMessage, ScheduleRuntime, ScheduleRuntimeConfig, ScheduleSink};
pub use service::{
    CatalogEntry, CreateRequest, DEFAULT_LIST_LIMIT, EditRequest, EditResult, ListRequest,
    ListResult, MAX_LIST_LIMIT, NoTargets, ScheduleError, SchedulePatch, ScheduleService,
    TargetRequest, TargetSession, TargetSessions, ViewResult,
};
pub use store::{
    CreateSpec, DEFAULT_DELIVERY_HISTORY_DAYS, DEFAULT_DELIVERY_HISTORY_RECORDS, DeliveryHistory,
    DeliveryHistoryRecord, DeliveryReceipt, JsonFileStore, MemoryStore, ScheduleStore,
    ScheduleTarget, ScheduleTask, append_delivery, delivery_history_page,
};
pub use tools::{
    CREATE_DESCRIPTION, EDIT_DESCRIPTION, LIST_DESCRIPTION, MANAGEMENT_AUTHORIZATION, RRULE_HELP,
    ScheduleCaller, ScheduleCreateTool, ScheduleEditTool, ScheduleListTool, ScheduleTools,
    ScheduleViewTool, TARGET_CHOICES, VIEW_DESCRIPTION, internal_error, target_help, title_help,
};
