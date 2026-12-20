use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::BoardError;

pub const DEFAULT_LEASE_SECS: u64 = 300;
pub const DEFAULT_LIST_LIMIT: usize = 50;
pub const MAX_LIST_LIMIT: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    pub path: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Pending,
    Ready,
    Claimed,
    Done,
    Failed,
    Blocked,
    Canceled,
}

impl TaskState {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskState::Pending => "pending",
            TaskState::Ready => "ready",
            TaskState::Claimed => "claimed",
            TaskState::Done => "done",
            TaskState::Failed => "failed",
            TaskState::Blocked => "blocked",
            TaskState::Canceled => "canceled",
        }
    }
}

impl fmt::Display for TaskState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TaskState {
    type Err = BoardError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "pending" => Ok(TaskState::Pending),
            "ready" => Ok(TaskState::Ready),
            "claimed" => Ok(TaskState::Claimed),
            "done" => Ok(TaskState::Done),
            "failed" => Ok(TaskState::Failed),
            "blocked" => Ok(TaskState::Blocked),
            "canceled" | "cancelled" => Ok(TaskState::Canceled),
            other => Err(BoardError::InvalidInput(format!("unknown task state: {other}"))),
        }
    }
}

/// Public task metadata embedded on a message that roots a task.
/// Never contains the secret fencing token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskInfo {
    pub id: String,
    pub state: TaskState,
    pub needs: Vec<String>,
    pub holder: Option<String>,
    pub lease_expires_at: Option<DateTime<Utc>>,
    pub note: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub channel: String,
    pub re: Option<String>,
    pub by: String,
    pub text: String,
    pub mentions: Vec<String>,
    pub labels: BTreeMap<String, String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub deleted_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadView {
    pub root: Message,
    pub replies: Vec<Message>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSummary {
    pub root: Message,
    pub reply_count: usize,
    pub last_activity_at: DateTime<Utc>,
}

/// Full public view of a task. Never contains the secret fencing token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub channel: String,
    pub text: String,
    pub by: String,
    pub mentions: Vec<String>,
    pub labels: BTreeMap<String, String>,
    pub state: TaskState,
    pub needs: Vec<String>,
    pub holder: Option<String>,
    pub lease_expires_at: Option<DateTime<Utc>>,
    pub note: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Returned exclusively by `claim_task` (and `renew_task`) to the lease holder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimedTask {
    pub task: Task,
    pub token: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    ChannelCreated,
    MessagePosted,
    MessageEdited,
    MessageDeleted,
    TaskCreated,
    TaskClaimed,
    TaskRenewed,
    TaskPromoted,
    TaskReclaimed,
    TaskCompleted,
    TaskFailed,
    TaskBlocked,
    TaskReleased,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EventKind::ChannelCreated => "channel_created",
            EventKind::MessagePosted => "message_posted",
            EventKind::MessageEdited => "message_edited",
            EventKind::MessageDeleted => "message_deleted",
            EventKind::TaskCreated => "task_created",
            EventKind::TaskClaimed => "task_claimed",
            EventKind::TaskRenewed => "task_renewed",
            EventKind::TaskPromoted => "task_promoted",
            EventKind::TaskReclaimed => "task_reclaimed",
            EventKind::TaskCompleted => "task_completed",
            EventKind::TaskFailed => "task_failed",
            EventKind::TaskBlocked => "task_blocked",
            EventKind::TaskReleased => "task_released",
        }
    }
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EventKind {
    type Err = BoardError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "channel_created" => Ok(EventKind::ChannelCreated),
            "message_posted" => Ok(EventKind::MessagePosted),
            "message_edited" => Ok(EventKind::MessageEdited),
            "message_deleted" => Ok(EventKind::MessageDeleted),
            "task_created" => Ok(EventKind::TaskCreated),
            "task_claimed" => Ok(EventKind::TaskClaimed),
            "task_renewed" => Ok(EventKind::TaskRenewed),
            "task_promoted" => Ok(EventKind::TaskPromoted),
            "task_reclaimed" => Ok(EventKind::TaskReclaimed),
            "task_completed" => Ok(EventKind::TaskCompleted),
            "task_failed" => Ok(EventKind::TaskFailed),
            "task_blocked" => Ok(EventKind::TaskBlocked),
            "task_released" => Ok(EventKind::TaskReleased),
            other => Err(BoardError::Database(rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                format!("unknown event kind: {other}").into(),
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardEvent {
    pub seq: i64,
    pub kind: EventKind,
    pub channel: String,
    pub message_id: Option<String>,
    pub thread_id: Option<String>,
    pub by: String,
    pub mentions: Vec<String>,
    pub payload: Value,
    pub created_at: DateTime<Utc>,
}

impl BoardEvent {
    /// Returns true if this event matches the given filter.
    pub fn matches(&self, filter: &EventFilter) -> bool {
        if let Some(ch) = filter.channel.as_deref() {
            if !channel_matches(&self.channel, ch, filter.subtree) {
                return false;
            }
        }
        if let Some(mention) = filter.mentions.as_deref() {
            let target = mention.trim().trim_start_matches('@').to_ascii_lowercase();
            if !target.is_empty() && !self.mentions.iter().any(|m| m.eq_ignore_ascii_case(&target)) {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PostMessageInput {
    pub channel: String,
    pub text: String,
    pub re: Option<String>,
    pub labels: BTreeMap<String, String>,
    pub by: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EditMessageInput {
    pub text: Option<String>,
    pub set_labels: BTreeMap<String, String>,
    pub unset_labels: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ThreadFilter {
    pub channel: Option<String>,
    pub subtree: bool,
    pub by: Option<String>,
    pub mentions: Option<String>,
    /// Optional label filter `(key, Some(value))` or `(key, None)` (key exists).
    pub label: Option<(String, Option<String>)>,
    pub text: Option<String>,
    pub limit: Option<usize>,
    /// Exclusive cursor: RFC3339 timestamp or message ID.
    pub before: Option<String>,
    /// Exclusive cursor: RFC3339 timestamp or message ID.
    pub after: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EventFilter {
    pub channel: Option<String>,
    pub subtree: bool,
    pub mentions: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateTaskInput {
    pub channel: String,
    pub text: String,
    pub needs: Vec<String>,
    pub labels: BTreeMap<String, String>,
    pub by: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskFilter {
    pub channel: Option<String>,
    pub subtree: bool,
    pub state: Option<TaskState>,
    pub holder: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClaimTaskInput {
    pub task_id: Option<String>,
    pub channel: Option<String>,
    pub subtree: bool,
    pub holder: String,
    pub lease_secs: u64,
}

/// Checks whether `channel` matches `filter_channel`, optionally including child paths.
pub fn channel_matches(channel: &str, filter_channel: &str, subtree: bool) -> bool {
    let filter = filter_channel.trim().trim_matches('/').to_ascii_lowercase();
    if filter.is_empty() {
        return true;
    }
    let ch = channel.to_ascii_lowercase();
    if subtree {
        ch == filter
            || ch
                .strip_prefix(&filter)
                .is_some_and(|rest| rest.starts_with('/'))
    } else {
        ch == filter
    }
}

/// Normalizes and validates a hierarchical channel path (e.g. `general`, `dev/rust`).
pub fn normalize_channel(raw: &str) -> Result<String, BoardError> {
    let trimmed = raw.trim().trim_matches('/').to_ascii_lowercase();
    if trimmed.is_empty() {
        return Err(BoardError::InvalidInput("channel path cannot be empty".into()));
    }
    for segment in trimmed.split('/') {
        if segment.is_empty() {
            return Err(BoardError::InvalidInput(format!(
                "channel path has empty segment: {raw}"
            )));
        }
        if segment == "." || segment == ".." {
            return Err(BoardError::InvalidInput(format!(
                "channel path cannot contain '.' or '..': {raw}"
            )));
        }
        let mut chars = segment.chars();
        match chars.next() {
            Some(c) if c.is_ascii_alphanumeric() => {}
            _ => {
                return Err(BoardError::InvalidInput(format!(
                    "channel segment must start with alphanumeric character: {segment}"
                )));
            }
        }
        if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
            return Err(BoardError::InvalidInput(format!(
                "channel segment contains invalid characters: {segment}"
            )));
        }
    }
    Ok(trimmed)
}
