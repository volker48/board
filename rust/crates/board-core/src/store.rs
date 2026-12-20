use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use rusqlite::{params, params_from_iter, types::Value as SqlValue, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};
use serde_json::json;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::error::{BoardError, Result};
use crate::mentions::extract_mentions;
use crate::types::{
    channel_matches, normalize_channel, BoardEvent, Channel, ClaimTaskInput, ClaimedTask,
    CreateTaskInput, EditMessageInput, EventFilter, EventKind, Message, PostMessageInput, Task,
    TaskFilter, TaskInfo, TaskState, ThreadFilter, ThreadSummary, ThreadView, DEFAULT_LIST_LIMIT,
    MAX_LIST_LIMIT,
};

const BROADCAST_CAPACITY: usize = 1024;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS channels (
    path TEXT PRIMARY KEY,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS messages (
    id TEXT PRIMARY KEY,
    channel TEXT NOT NULL REFERENCES channels(path),
    re TEXT REFERENCES messages(id),
    by_agent TEXT NOT NULL,
    text TEXT NOT NULL,
    mentions_json TEXT NOT NULL,
    labels_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    deleted_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_messages_channel ON messages(channel);
CREATE INDEX IF NOT EXISTS idx_messages_re ON messages(re);
CREATE INDEX IF NOT EXISTS idx_messages_by ON messages(by_agent);
CREATE INDEX IF NOT EXISTS idx_messages_created ON messages(created_at);

CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY REFERENCES messages(id),
    state TEXT NOT NULL CHECK (state IN ('pending', 'ready', 'claimed', 'done', 'failed', 'blocked', 'canceled')),
    holder TEXT,
    claim_token TEXT,
    lease_expires_at TEXT,
    note TEXT,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_tasks_state ON tasks(state);
CREATE INDEX IF NOT EXISTS idx_tasks_holder ON tasks(holder);
CREATE INDEX IF NOT EXISTS idx_tasks_lease ON tasks(state, lease_expires_at);

CREATE TABLE IF NOT EXISTS task_dependencies (
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    needs_task_id TEXT NOT NULL REFERENCES tasks(id),
    PRIMARY KEY (task_id, needs_task_id)
);
CREATE INDEX IF NOT EXISTS idx_task_deps_needs ON task_dependencies(needs_task_id);

CREATE TABLE IF NOT EXISTS events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    channel TEXT NOT NULL,
    message_id TEXT,
    thread_id TEXT,
    by_agent TEXT NOT NULL,
    mentions_json TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_events_channel ON events(channel);
CREATE INDEX IF NOT EXISTS idx_events_seq ON events(seq);
"#;

#[derive(Clone)]
pub struct BoardStore {
    inner: Arc<BoardStoreInner>,
}

struct BoardStoreInner {
    conn: Mutex<Connection>,
    events_tx: broadcast::Sender<BoardEvent>,
}

impl BoardStore {
    /// Opens (or creates) a file-backed SQLite board database in WAL mode.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    BoardError::InvalidInput(format!(
                        "failed to create database directory {}: {e}",
                        parent.display()
                    ))
                })?;
            }
        }
        let conn = Connection::open(path)?;
        Self::from_connection(conn)
    }

    /// Opens an isolated in-memory SQLite board database.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )?;
        conn.execute_batch(SCHEMA_SQL)?;
        let (events_tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        Ok(Self {
            inner: Arc::new(BoardStoreInner {
                conn: Mutex::new(conn),
                events_tx,
            }),
        })
    }

    /// Subscribes to live board events emitted after commits.
    pub fn subscribe(&self) -> broadcast::Receiver<BoardEvent> {
        self.inner.events_tx.subscribe()
    }

    fn lock_conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.inner.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn publish(&self, events: Vec<BoardEvent>) {
        for event in events {
            let _ = self.inner.events_tx.send(event);
        }
    }

    /// Lists all channels ordered by path.
    pub fn list_channels(&self) -> Result<Vec<Channel>> {
        let conn = self.lock_conn();
        let mut stmt = conn.prepare("SELECT path, created_at FROM channels ORDER BY path ASC")?;
        let rows = stmt.query_map([], |row| {
            let path: String = row.get(0)?;
            let created_at_str: String = row.get(1)?;
            Ok((path, created_at_str))
        })?;
        let mut channels = Vec::new();
        for row in rows {
            let (path, ts) = row?;
            channels.push(Channel {
                path,
                created_at: parse_ts(&ts)?,
            });
        }
        Ok(channels)
    }

    /// Creates a channel if it does not already exist and returns it.
    pub fn create_channel(&self, raw_path: &str, by: &str) -> Result<Channel> {
        let path = normalize_channel(raw_path)?;
        let agent = normalize_agent(by)?;
        let mut conn = self.lock_conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut pending_events = Vec::new();
        let channel = ensure_channel_in_tx(&tx, &path, &agent, Utc::now(), &mut pending_events)?;
        tx.commit()?;
        self.publish(pending_events);
        Ok(channel)
    }

    /// Posts a root message or a reply (`re`) into a channel, auto-creating the channel.
    pub fn post_message(&self, input: PostMessageInput) -> Result<Message> {
        let agent = normalize_agent(&input.by)?;
        if input.text.trim().is_empty() {
            return Err(BoardError::InvalidInput("message text cannot be empty".into()));
        }

        let mut conn = self.lock_conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        let now_str = format_ts(now);
        let mut pending_events = Vec::new();

        let (channel, root_id) = match input.re.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(re_id) => {
                let row: Option<(String, Option<String>)> = tx
                    .query_row(
                        "SELECT channel, re FROM messages WHERE id = ?1",
                        params![re_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let Some((parent_channel, parent_re)) = row else {
                    return Err(BoardError::NotFound(format!("message {re_id}")));
                };
                if !input.channel.trim().is_empty() {
                    let requested = normalize_channel(&input.channel)?;
                    if requested != parent_channel {
                        return Err(BoardError::InvalidInput(format!(
                            "reply channel '{requested}' does not match thread channel '{parent_channel}'"
                        )));
                    }
                }
                let root = parent_re.unwrap_or_else(|| re_id.to_string());
                (parent_channel, Some(root))
            }
            None => {
                let ch = normalize_channel(&input.channel)?;
                ensure_channel_in_tx(&tx, &ch, &agent, now, &mut pending_events)?;
                (ch, None)
            }
        };

        let id = new_msg_id();
        let mentions = extract_mentions(&input.text);
        let mentions_json = serde_json::to_string(&mentions)?;
        let labels_json = serde_json::to_string(&input.labels)?;
        let thread_id = root_id.clone().unwrap_or_else(|| id.clone());

        tx.execute(
            "INSERT INTO messages (id, channel, re, by_agent, text, mentions_json, labels_json, created_at, updated_at, deleted_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL)",
            params![
                id,
                channel,
                root_id,
                agent,
                input.text,
                mentions_json,
                labels_json,
                now_str,
                now_str
            ],
        )?;

        let event = insert_event_in_tx(
            &tx,
            EventKind::MessagePosted,
            &channel,
            Some(&id),
            Some(&thread_id),
            &agent,
            &mentions,
            json!({
                "re": root_id,
                "text": input.text,
                "labels": input.labels,
            }),
            now,
        )?;
        pending_events.push(event);

        tx.commit()?;
        self.publish(pending_events);

        Ok(Message {
            id,
            channel,
            re: root_id,
            by: agent,
            text: input.text,
            mentions,
            labels: input.labels,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            task: None,
        })
    }

    /// Fetches a single message by ID.
    pub fn get_message(&self, id: &str) -> Result<Message> {
        let conn = self.lock_conn();
        load_message(&conn, id)
    }

    /// Fetches a full thread (root + replies ordered chronologically).
    /// Accepts either the root message ID or any reply ID in the thread.
    pub fn get_thread(&self, id: &str) -> Result<ThreadView> {
        let conn = self.lock_conn();
        let target: Option<(String, Option<String>)> = conn
            .query_row(
                "SELECT id, re FROM messages WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((msg_id, re)) = target else {
            return Err(BoardError::NotFound(format!("message {id}")));
        };
        let root_id = re.unwrap_or(msg_id);
        let root = load_message(&conn, &root_id)?;

        let mut stmt = conn.prepare(
            "SELECT id, channel, re, by_agent, text, mentions_json, labels_json, created_at, updated_at, deleted_at
             FROM messages
             WHERE re = ?1
             ORDER BY created_at ASC, id ASC",
        )?;
        let raw_replies = stmt.query_map(params![root_id], read_raw_message_row)?;
        let mut replies = Vec::new();
        for row in raw_replies {
            replies.push(raw_to_message(row?, None)?);
        }

        Ok(ThreadView { root, replies })
    }

    /// Lists thread roots matching the given filter, ordered newest activity first.
    pub fn list_threads(&self, filter: ThreadFilter) -> Result<Vec<ThreadSummary>> {
        let conn = self.lock_conn();
        let limit = clamp_limit(filter.limit);

        let before_ts = match filter.before.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(v) => Some(resolve_cursor_ts(&conn, v)?),
            None => None,
        };
        let after_ts = match filter.after.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(v) => Some(resolve_cursor_ts(&conn, v)?),
            None => None,
        };

        let mut sql = String::from(
            "SELECT
                m.id, m.channel, m.re, m.by_agent, m.text, m.mentions_json, m.labels_json,
                m.created_at, m.updated_at, m.deleted_at,
                (SELECT COUNT(*) FROM messages r WHERE r.re = m.id AND r.deleted_at IS NULL) AS reply_count,
                COALESCE(
                    (SELECT MAX(r.created_at) FROM messages r WHERE r.re = m.id AND r.deleted_at IS NULL),
                    m.created_at
                ) AS last_activity_at
             FROM messages m
             WHERE m.re IS NULL AND m.deleted_at IS NULL",
        );
        let mut args: Vec<SqlValue> = Vec::new();

        if let Some(ch) = filter.channel.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let norm = normalize_channel(ch)?;
            if filter.subtree {
                sql.push_str(" AND (m.channel = ? OR m.channel LIKE ? ESCAPE '\\')");
                args.push(SqlValue::Text(norm.clone()));
                args.push(SqlValue::Text(format!("{}/%", escape_like(&norm))));
            } else {
                sql.push_str(" AND m.channel = ?");
                args.push(SqlValue::Text(norm));
            }
        }

        if let Some(by) = filter.by.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND LOWER(m.by_agent) = LOWER(?)");
            args.push(SqlValue::Text(by.to_string()));
        }

        if let Some(mention) = filter.mentions.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let target = mention.trim_start_matches('@').to_ascii_lowercase();
            sql.push_str(
                " AND EXISTS (SELECT 1 FROM json_each(m.mentions_json) j WHERE LOWER(j.value) = ?)",
            );
            args.push(SqlValue::Text(target));
        }

        if let Some((key, value)) = filter.label.as_ref() {
            let key = key.trim();
            if !key.is_empty() {
                let json_path = format!("$.\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\""));
                match value {
                    Some(v) => {
                        sql.push_str(" AND json_extract(m.labels_json, ?) = ?");
                        args.push(SqlValue::Text(json_path));
                        args.push(SqlValue::Text(v.clone()));
                    }
                    None => {
                        sql.push_str(" AND json_type(m.labels_json, ?) IS NOT NULL");
                        args.push(SqlValue::Text(json_path));
                    }
                }
            }
        }

        if let Some(text) = filter.text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND LOWER(m.text) LIKE ? ESCAPE '\\'");
            args.push(SqlValue::Text(format!("%{}%", escape_like(&text.to_ascii_lowercase()))));
        }

        if let Some(ts) = before_ts {
            sql.push_str(
                " AND COALESCE((SELECT MAX(r.created_at) FROM messages r WHERE r.re = m.id AND r.deleted_at IS NULL), m.created_at) < ?",
            );
            args.push(SqlValue::Text(format_ts(ts)));
        }

        if let Some(ts) = after_ts {
            sql.push_str(
                " AND COALESCE((SELECT MAX(r.created_at) FROM messages r WHERE r.re = m.id AND r.deleted_at IS NULL), m.created_at) > ?",
            );
            args.push(SqlValue::Text(format_ts(ts)));
        }

        sql.push_str(" ORDER BY last_activity_at DESC, m.id DESC LIMIT ?");
        args.push(SqlValue::Integer(limit as i64));

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(args), |row| {
            let raw = read_raw_message_row(row)?;
            let reply_count: i64 = row.get(10)?;
            let last_activity_str: String = row.get(11)?;
            Ok((raw, reply_count as usize, last_activity_str))
        })?;

        let mut summaries = Vec::new();
        for row in rows {
            let (raw, reply_count, last_activity_str) = row?;
            let task = load_task_info_opt(&conn, &raw.id)?;
            let root = raw_to_message(raw, task)?;
            summaries.push(ThreadSummary {
                root,
                reply_count,
                last_activity_at: parse_ts(&last_activity_str)?,
            });
        }

        Ok(summaries)
    }

    /// Edits a message's text and/or labels, re-extracting `@mentions` if text changed.
    pub fn edit_message(&self, id: &str, input: EditMessageInput, by: &str) -> Result<Message> {
        let agent = normalize_agent(by)?;
        let mut conn = self.lock_conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        let now_str = format_ts(now);

        let raw: Option<RawMessage> = tx
            .query_row(
                "SELECT id, channel, re, by_agent, text, mentions_json, labels_json, created_at, updated_at, deleted_at
                 FROM messages WHERE id = ?1",
                params![id],
                read_raw_message_row,
            )
            .optional()?;
        let Some(raw) = raw else {
            return Err(BoardError::NotFound(format!("message {id}")));
        };
        if raw.deleted_at.is_some() {
            return Err(BoardError::Conflict(format!("message {id} is deleted")));
        }

        let new_text = match input.text {
            Some(t) => {
                if t.trim().is_empty() {
                    return Err(BoardError::InvalidInput("message text cannot be empty".into()));
                }
                t
            }
            None => raw.text.clone(),
        };
        let new_mentions = extract_mentions(&new_text);
        let mut labels: BTreeMap<String, String> = serde_json::from_str(&raw.labels_json)?;
        for key in &input.unset_labels {
            labels.remove(key);
        }
        for (k, v) in &input.set_labels {
            labels.insert(k.clone(), v.clone());
        }

        let mentions_json = serde_json::to_string(&new_mentions)?;
        let labels_json = serde_json::to_string(&labels)?;
        let thread_id = raw.re.clone().unwrap_or_else(|| raw.id.clone());

        tx.execute(
            "UPDATE messages SET text = ?1, mentions_json = ?2, labels_json = ?3, updated_at = ?4 WHERE id = ?5",
            params![new_text, mentions_json, labels_json, now_str, id],
        )?;

        let event = insert_event_in_tx(
            &tx,
            EventKind::MessageEdited,
            &raw.channel,
            Some(id),
            Some(&thread_id),
            &agent,
            &new_mentions,
            json!({
                "text": new_text,
                "set_labels": input.set_labels,
                "unset_labels": input.unset_labels,
                "labels": labels,
            }),
            now,
        )?;

        let task = load_task_info_opt(&tx, id)?;
        tx.commit()?;
        self.publish(vec![event]);

        Ok(Message {
            id: raw.id,
            channel: raw.channel,
            re: raw.re,
            by: raw.by_agent,
            text: new_text,
            mentions: new_mentions,
            labels,
            created_at: parse_ts(&raw.created_at)?,
            updated_at: now,
            deleted_at: None,
            task,
        })
    }

    /// Soft-deletes a message, clearing its text and mentions while preserving thread structure.
    pub fn delete_message(&self, id: &str, by: &str) -> Result<Message> {
        let agent = normalize_agent(by)?;
        let mut conn = self.lock_conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        let now_str = format_ts(now);

        let raw: Option<RawMessage> = tx
            .query_row(
                "SELECT id, channel, re, by_agent, text, mentions_json, labels_json, created_at, updated_at, deleted_at
                 FROM messages WHERE id = ?1",
                params![id],
                read_raw_message_row,
            )
            .optional()?;
        let Some(raw) = raw else {
            return Err(BoardError::NotFound(format!("message {id}")));
        };

        if raw.deleted_at.is_some() {
            let task = load_task_info_opt(&tx, id)?;
            tx.commit()?;
            return raw_to_message(raw, task);
        }

        let thread_id = raw.re.clone().unwrap_or_else(|| raw.id.clone());
        tx.execute(
            "UPDATE messages SET text = '', mentions_json = '[]', updated_at = ?1, deleted_at = ?2 WHERE id = ?3",
            params![now_str, now_str, id],
        )?;

        let event = insert_event_in_tx(
            &tx,
            EventKind::MessageDeleted,
            &raw.channel,
            Some(id),
            Some(&thread_id),
            &agent,
            &[],
            json!({ "deleted": true }),
            now,
        )?;

        let task = load_task_info_opt(&tx, id)?;
        let labels: BTreeMap<String, String> = serde_json::from_str(&raw.labels_json)?;
        tx.commit()?;
        self.publish(vec![event]);

        Ok(Message {
            id: raw.id,
            channel: raw.channel,
            re: raw.re,
            by: raw.by_agent,
            text: String::new(),
            mentions: Vec::new(),
            labels,
            created_at: parse_ts(&raw.created_at)?,
            updated_at: now,
            deleted_at: Some(now),
            task,
        })
    }

    /// Reads sequential events with `seq > since` matching the filter.
    pub fn list_events(&self, since: i64, filter: EventFilter, limit: usize) -> Result<Vec<BoardEvent>> {
        let conn = self.lock_conn();
        let limit = if limit == 0 {
            DEFAULT_LIST_LIMIT
        } else {
            limit.min(MAX_LIST_LIMIT)
        };

        let mut sql = String::from(
            "SELECT seq, kind, channel, message_id, thread_id, by_agent, mentions_json, payload_json, created_at
             FROM events
             WHERE seq > ?",
        );
        let mut args: Vec<SqlValue> = vec![SqlValue::Integer(since)];

        if let Some(ch) = filter.channel.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let norm = normalize_channel(ch)?;
            if filter.subtree {
                sql.push_str(" AND (channel = ? OR channel LIKE ? ESCAPE '\\')");
                args.push(SqlValue::Text(norm.clone()));
                args.push(SqlValue::Text(format!("{}/%", escape_like(&norm))));
            } else {
                sql.push_str(" AND channel = ?");
                args.push(SqlValue::Text(norm));
            }
        }

        if let Some(mention) = filter.mentions.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let target = mention.trim_start_matches('@').to_ascii_lowercase();
            sql.push_str(
                " AND EXISTS (SELECT 1 FROM json_each(mentions_json) j WHERE LOWER(j.value) = ?)",
            );
            args.push(SqlValue::Text(target));
        }

        sql.push_str(" ORDER BY seq ASC LIMIT ?");
        args.push(SqlValue::Integer(limit as i64));

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(args), |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
            ))
        })?;

        let mut events = Vec::new();
        for row in rows {
            let (seq, kind_str, channel, message_id, thread_id, by, mentions_json, payload_json, created_at_str) = row?;
            let event = BoardEvent {
                seq,
                kind: kind_str.parse()?,
                channel,
                message_id,
                thread_id,
                by,
                mentions: serde_json::from_str(&mentions_json)?,
                payload: serde_json::from_str(&payload_json)?,
                created_at: parse_ts(&created_at_str)?,
            };
            debug_assert!(event.matches(&filter));
            events.push(event);
        }

        Ok(events)
    }

    /// Creates a task as a thread root. Starts `ready` if all `needs` are `done`, else `pending`.
    pub fn create_task(&self, input: CreateTaskInput) -> Result<Task> {
        let channel = normalize_channel(&input.channel)?;
        let agent = normalize_agent(&input.by)?;
        if input.text.trim().is_empty() {
            return Err(BoardError::InvalidInput("task text cannot be empty".into()));
        }

        let mut needs = Vec::new();
        for need in input.needs {
            let trimmed = need.trim();
            if !trimmed.is_empty() && !needs.iter().any(|n: &String| n == trimmed) {
                needs.push(trimmed.to_string());
            }
        }

        let mut conn = self.lock_conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        let now_str = format_ts(now);
        let mut pending_events = Vec::new();

        ensure_channel_in_tx(&tx, &channel, &agent, now, &mut pending_events)?;

        let mut all_done = true;
        for need_id in &needs {
            let state_opt: Option<String> = tx
                .query_row(
                    "SELECT state FROM tasks WHERE id = ?1",
                    params![need_id],
                    |r| r.get(0),
                )
                .optional()?;
            match state_opt {
                Some(s) => {
                    if s != TaskState::Done.as_str() {
                        all_done = false;
                    }
                }
                None => {
                    return Err(BoardError::NotFound(format!("dependency task {need_id}")));
                }
            }
        }

        let initial_state = if all_done {
            TaskState::Ready
        } else {
            TaskState::Pending
        };

        let id = new_msg_id();
        let mentions = extract_mentions(&input.text);
        let mentions_json = serde_json::to_string(&mentions)?;
        let labels_json = serde_json::to_string(&input.labels)?;

        tx.execute(
            "INSERT INTO messages (id, channel, re, by_agent, text, mentions_json, labels_json, created_at, updated_at, deleted_at)
             VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7, ?8, NULL)",
            params![id, channel, agent, input.text, mentions_json, labels_json, now_str, now_str],
        )?;

        tx.execute(
            "INSERT INTO tasks (id, state, holder, claim_token, lease_expires_at, note, updated_at)
             VALUES (?1, ?2, NULL, NULL, NULL, NULL, ?3)",
            params![id, initial_state.as_str(), now_str],
        )?;

        for need_id in &needs {
            tx.execute(
                "INSERT INTO task_dependencies (task_id, needs_task_id) VALUES (?1, ?2)",
                params![id, need_id],
            )?;
        }

        let event = insert_event_in_tx(
            &tx,
            EventKind::TaskCreated,
            &channel,
            Some(&id),
            Some(&id),
            &agent,
            &mentions,
            json!({
                "state": initial_state,
                "text": input.text,
                "needs": needs,
                "labels": input.labels,
            }),
            now,
        )?;
        pending_events.push(event);

        tx.commit()?;
        self.publish(pending_events);

        Ok(Task {
            id,
            channel,
            text: input.text,
            by: agent,
            mentions,
            labels: input.labels,
            state: initial_state,
            needs,
            holder: None,
            lease_expires_at: None,
            note: None,
            created_at: now,
            updated_at: now,
        })
    }

    /// Gets a task by ID, reclaiming expired leases first if any exist.
    pub fn get_task(&self, id: &str) -> Result<Task> {
        let mut conn = self.lock_conn();
        let now = Utc::now();
        let reclaimed = maybe_reclaim_expired(&mut conn, now)?;
        let task = load_task(&conn, id)?;
        self.publish(reclaimed);
        Ok(task)
    }

    /// Lists tasks matching the filter, reclaiming any expired leases first.
    pub fn list_tasks(&self, filter: TaskFilter) -> Result<Vec<Task>> {
        let mut conn = self.lock_conn();
        let now = Utc::now();
        let reclaimed = maybe_reclaim_expired(&mut conn, now)?;
        let limit = clamp_limit(filter.limit);

        let mut sql = String::from(
            "SELECT
                t.id, m.channel, m.text, m.by_agent, m.mentions_json, m.labels_json,
                t.state, t.holder, t.lease_expires_at, t.note, m.created_at, t.updated_at
             FROM tasks t
             JOIN messages m ON m.id = t.id
             WHERE m.deleted_at IS NULL",
        );
        let mut args: Vec<SqlValue> = Vec::new();

        if let Some(ch) = filter.channel.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let norm = normalize_channel(ch)?;
            if filter.subtree {
                sql.push_str(" AND (m.channel = ? OR m.channel LIKE ? ESCAPE '\\')");
                args.push(SqlValue::Text(norm.clone()));
                args.push(SqlValue::Text(format!("{}/%", escape_like(&norm))));
            } else {
                sql.push_str(" AND m.channel = ?");
                args.push(SqlValue::Text(norm));
            }
        }

        if let Some(state) = filter.state {
            sql.push_str(" AND t.state = ?");
            args.push(SqlValue::Text(state.as_str().to_string()));
        }

        if let Some(holder) = filter.holder.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND LOWER(t.holder) = LOWER(?)");
            args.push(SqlValue::Text(holder.to_string()));
        }

        sql.push_str(" ORDER BY m.created_at ASC, t.id ASC LIMIT ?");
        args.push(SqlValue::Integer(limit as i64));

        let mut stmt = conn.prepare(&sql)?;
        let raw_rows = stmt.query_map(params_from_iter(args), read_raw_task_row)?;
        let mut tasks = Vec::new();
        for row in raw_rows {
            let raw = row?;
            let needs = load_task_needs(&conn, &raw.id)?;
            tasks.push(raw_to_task(raw, needs)?);
        }

        drop(stmt);
        self.publish(reclaimed);
        Ok(tasks)
    }

    /// Reclaims any tasks whose lease has expired, returning how many were reclaimed.
    pub fn reclaim_expired_tasks(&self) -> Result<usize> {
        let mut conn = self.lock_conn();
        let events = maybe_reclaim_expired(&mut conn, Utc::now())?;
        let count = events.len();
        self.publish(events);
        Ok(count)
    }

    /// Atomically claims either a specific task (`task_id`) or the oldest `ready` task
    /// matching `channel`/`subtree`. Automatically reclaims expired leases first.
    ///
    /// Returns `Ok(None)` when `task_id` is `None` and no ready task matches.
    /// Returns `Err(BoardError::NotFound)` when `task_id` does not exist.
    /// Returns `Err(BoardError::Conflict)` when `task_id` exists but is not `ready`.
    pub fn claim_task(&self, input: ClaimTaskInput) -> Result<Option<ClaimedTask>> {
        let holder = normalize_agent(&input.holder)?;
        if input.lease_secs == 0 {
            return Err(BoardError::InvalidInput("lease_secs must be greater than 0".into()));
        }

        let mut conn = self.lock_conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        let now_str = format_ts(now);
        let mut pending_events = reclaim_expired_in_tx(&tx, now)?;

        let target_id = match input.task_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => {
                let row: Option<(String, Option<String>)> = tx
                    .query_row(
                        "SELECT t.state, t.holder
                         FROM tasks t
                         JOIN messages m ON m.id = t.id
                         WHERE t.id = ?1 AND m.deleted_at IS NULL",
                        params![id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let Some((state_str, current_holder)) = row else {
                    tx.commit()?;
                    self.publish(pending_events);
                    return Err(BoardError::NotFound(format!("task {id}")));
                };
                if state_str != TaskState::Ready.as_str() {
                    let msg = match current_holder {
                        Some(h) if state_str == TaskState::Claimed.as_str() => {
                            format!("task {id} is already claimed by {h}")
                        }
                        _ => format!("task {id} is {state_str}, not ready"),
                    };
                    tx.commit()?;
                    self.publish(pending_events);
                    return Err(BoardError::Conflict(msg));
                }
                id.to_string()
            }
            None => {
                let mut sql = String::from(
                    "SELECT t.id
                     FROM tasks t
                     JOIN messages m ON m.id = t.id
                     WHERE t.state = 'ready' AND m.deleted_at IS NULL",
                );
                let mut args: Vec<SqlValue> = Vec::new();
                if let Some(ch) = input.channel.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    let norm = normalize_channel(ch)?;
                    if input.subtree {
                        sql.push_str(" AND (m.channel = ? OR m.channel LIKE ? ESCAPE '\\')");
                        args.push(SqlValue::Text(norm.clone()));
                        args.push(SqlValue::Text(format!("{}/%", escape_like(&norm))));
                    } else {
                        sql.push_str(" AND m.channel = ?");
                        args.push(SqlValue::Text(norm));
                    }
                }
                sql.push_str(" ORDER BY m.created_at ASC, t.id ASC LIMIT 1");
                let next: Option<String> = tx
                    .query_row(&sql, params_from_iter(args), |r| r.get(0))
                    .optional()?;
                match next {
                    Some(id) => id,
                    None => {
                        tx.commit()?;
                        self.publish(pending_events);
                        return Ok(None);
                    }
                }
            }
        };

        let token = format!("clm_{}", Uuid::new_v4().simple());
        let expires_at = now + Duration::seconds(input.lease_secs.min(i64::MAX as u64) as i64);
        let expires_str = format_ts(expires_at);

        tx.execute(
            "UPDATE tasks
             SET state = 'claimed', holder = ?1, claim_token = ?2, lease_expires_at = ?3, updated_at = ?4
             WHERE id = ?5",
            params![holder, token, expires_str, now_str, target_id],
        )?;

        let task = load_task(&tx, &target_id)?;
        let event = insert_event_in_tx(
            &tx,
            EventKind::TaskClaimed,
            &task.channel,
            Some(&task.id),
            Some(&task.id),
            &holder,
            &task.mentions,
            json!({
                "state": TaskState::Claimed,
                "holder": holder,
                "lease_expires_at": expires_at,
            }),
            now,
        )?;
        pending_events.push(event);

        tx.commit()?;
        self.publish(pending_events);

        Ok(Some(ClaimedTask {
            task,
            token,
            expires_at,
        }))
    }

    /// Extends the active lease of a claimed task if the fencing token matches.
    pub fn renew_task(&self, id: &str, token: &str, lease_secs: u64, by: &str) -> Result<ClaimedTask> {
        let agent = normalize_agent(by)?;
        if lease_secs == 0 {
            return Err(BoardError::InvalidInput("lease_secs must be greater than 0".into()));
        }

        let mut conn = self.lock_conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        let now_str = format_ts(now);

        verify_claim_in_tx(&tx, id, token, now)?;

        let expires_at = now + Duration::seconds(lease_secs.min(i64::MAX as u64) as i64);
        let expires_str = format_ts(expires_at);

        tx.execute(
            "UPDATE tasks SET lease_expires_at = ?1, updated_at = ?2 WHERE id = ?3",
            params![expires_str, now_str, id],
        )?;

        let task = load_task(&tx, id)?;
        let event = insert_event_in_tx(
            &tx,
            EventKind::TaskRenewed,
            &task.channel,
            Some(&task.id),
            Some(&task.id),
            &agent,
            &task.mentions,
            json!({
                "holder": task.holder,
                "lease_expires_at": expires_at,
            }),
            now,
        )?;

        tx.commit()?;
        self.publish(vec![event]);

        Ok(ClaimedTask {
            task,
            token: token.to_string(),
            expires_at,
        })
    }

    /// Marks a claimed task `done` (verifying fencing token + active lease) and
    /// promotes any dependent `pending` tasks whose `needs` are now all `done` to `ready`.
    pub fn complete_task(&self, id: &str, token: &str, note: Option<String>, by: &str) -> Result<Task> {
        let agent = normalize_agent(by)?;
        let note = normalize_note(note);

        let mut conn = self.lock_conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        let now_str = format_ts(now);
        let mut pending_events = Vec::new();

        let channel = verify_claim_in_tx(&tx, id, token, now)?;

        tx.execute(
            "UPDATE tasks
             SET state = 'done', holder = NULL, claim_token = NULL, lease_expires_at = NULL,
                 note = COALESCE(?1, note), updated_at = ?2
             WHERE id = ?3",
            params![note, now_str, id],
        )?;

        if let Some(note_text) = note.as_deref() {
            append_task_note_reply(&tx, id, &channel, &agent, note_text, now, &mut pending_events)?;
        }

        // Promote dependent pending tasks whose dependencies are all now `done`.
        let mut dep_stmt = tx.prepare(
            "SELECT td.task_id
             FROM task_dependencies td
             JOIN tasks dt ON dt.id = td.task_id
             WHERE td.needs_task_id = ?1
               AND dt.state = 'pending'
               AND NOT EXISTS (
                   SELECT 1
                   FROM task_dependencies td2
                   JOIN tasks req ON req.id = td2.needs_task_id
                   WHERE td2.task_id = td.task_id AND req.state != 'done'
               )
             ORDER BY td.task_id ASC",
        )?;
        let ready_ids: Vec<String> = dep_stmt
            .query_map(params![id], |r| r.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(dep_stmt);

        let task = load_task(&tx, id)?;
        let completed_event = insert_event_in_tx(
            &tx,
            EventKind::TaskCompleted,
            &task.channel,
            Some(&task.id),
            Some(&task.id),
            &agent,
            &task.mentions,
            json!({
                "state": TaskState::Done,
                "note": note,
                "promoted": ready_ids,
            }),
            now,
        )?;
        pending_events.push(completed_event);

        for dep_id in ready_ids {
            tx.execute(
                "UPDATE tasks SET state = 'ready', updated_at = ?1 WHERE id = ?2",
                params![now_str, dep_id],
            )?;
            let dep_task = load_task(&tx, &dep_id)?;
            let promoted_event = insert_event_in_tx(
                &tx,
                EventKind::TaskPromoted,
                &dep_task.channel,
                Some(&dep_task.id),
                Some(&dep_task.id),
                &agent,
                &dep_task.mentions,
                json!({
                    "state": TaskState::Ready,
                    "promoted_by": id,
                }),
                now,
            )?;
            pending_events.push(promoted_event);
        }

        tx.commit()?;
        self.publish(pending_events);
        Ok(task)
    }

    /// Marks a claimed task `failed`, verifying fencing token and active lease.
    pub fn fail_task(&self, id: &str, token: &str, note: Option<String>, by: &str) -> Result<Task> {
        self.transition_claimed_task(id, token, TaskState::Failed, EventKind::TaskFailed, note, by)
    }

    /// Marks a claimed task `blocked`, verifying fencing token and active lease.
    pub fn block_task(&self, id: &str, token: &str, note: Option<String>, by: &str) -> Result<Task> {
        self.transition_claimed_task(id, token, TaskState::Blocked, EventKind::TaskBlocked, note, by)
    }

    /// Releases a claimed task back to `ready`, verifying fencing token and active lease.
    pub fn release_task(&self, id: &str, token: &str, by: &str) -> Result<Task> {
        self.transition_claimed_task(id, token, TaskState::Ready, EventKind::TaskReleased, None, by)
    }

    fn transition_claimed_task(
        &self,
        id: &str,
        token: &str,
        next_state: TaskState,
        event_kind: EventKind,
        note: Option<String>,
        by: &str,
    ) -> Result<Task> {
        let agent = normalize_agent(by)?;
        let note = normalize_note(note);

        let mut conn = self.lock_conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now();
        let now_str = format_ts(now);
        let mut pending_events = Vec::new();

        let channel = verify_claim_in_tx(&tx, id, token, now)?;

        tx.execute(
            "UPDATE tasks
             SET state = ?1, holder = NULL, claim_token = NULL, lease_expires_at = NULL,
                 note = COALESCE(?2, note), updated_at = ?3
             WHERE id = ?4",
            params![next_state.as_str(), note, now_str, id],
        )?;

        if let Some(note_text) = note.as_deref() {
            append_task_note_reply(&tx, id, &channel, &agent, note_text, now, &mut pending_events)?;
        }

        let task = load_task(&tx, id)?;
        let event = insert_event_in_tx(
            &tx,
            event_kind,
            &task.channel,
            Some(&task.id),
            Some(&task.id),
            &agent,
            &task.mentions,
            json!({
                "state": next_state,
                "note": note,
            }),
            now,
        )?;
        pending_events.push(event);

        tx.commit()?;
        self.publish(pending_events);
        Ok(task)
    }
}

struct RawMessage {
    id: String,
    channel: String,
    re: Option<String>,
    by_agent: String,
    text: String,
    mentions_json: String,
    labels_json: String,
    created_at: String,
    updated_at: String,
    deleted_at: Option<String>,
}

struct RawTask {
    id: String,
    channel: String,
    text: String,
    by_agent: String,
    mentions_json: String,
    labels_json: String,
    state: String,
    holder: Option<String>,
    lease_expires_at: Option<String>,
    note: Option<String>,
    created_at: String,
    updated_at: String,
}

fn read_raw_message_row(row: &Row<'_>) -> rusqlite::Result<RawMessage> {
    Ok(RawMessage {
        id: row.get(0)?,
        channel: row.get(1)?,
        re: row.get(2)?,
        by_agent: row.get(3)?,
        text: row.get(4)?,
        mentions_json: row.get(5)?,
        labels_json: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
        deleted_at: row.get(9)?,
    })
}

fn read_raw_task_row(row: &Row<'_>) -> rusqlite::Result<RawTask> {
    Ok(RawTask {
        id: row.get(0)?,
        channel: row.get(1)?,
        text: row.get(2)?,
        by_agent: row.get(3)?,
        mentions_json: row.get(4)?,
        labels_json: row.get(5)?,
        state: row.get(6)?,
        holder: row.get(7)?,
        lease_expires_at: row.get(8)?,
        note: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

fn raw_to_message(raw: RawMessage, task: Option<TaskInfo>) -> Result<Message> {
    Ok(Message {
        id: raw.id,
        channel: raw.channel,
        re: raw.re,
        by: raw.by_agent,
        text: raw.text,
        mentions: serde_json::from_str(&raw.mentions_json)?,
        labels: serde_json::from_str(&raw.labels_json)?,
        created_at: parse_ts(&raw.created_at)?,
        updated_at: parse_ts(&raw.updated_at)?,
        deleted_at: raw.deleted_at.as_deref().map(parse_ts).transpose()?,
        task,
    })
}

fn raw_to_task(raw: RawTask, needs: Vec<String>) -> Result<Task> {
    Ok(Task {
        id: raw.id,
        channel: raw.channel,
        text: raw.text,
        by: raw.by_agent,
        mentions: serde_json::from_str(&raw.mentions_json)?,
        labels: serde_json::from_str(&raw.labels_json)?,
        state: raw.state.parse()?,
        needs,
        holder: raw.holder,
        lease_expires_at: raw.lease_expires_at.as_deref().map(parse_ts).transpose()?,
        note: raw.note,
        created_at: parse_ts(&raw.created_at)?,
        updated_at: parse_ts(&raw.updated_at)?,
    })
}

fn load_message(conn: &Connection, id: &str) -> Result<Message> {
    let raw: Option<RawMessage> = conn
        .query_row(
            "SELECT id, channel, re, by_agent, text, mentions_json, labels_json, created_at, updated_at, deleted_at
             FROM messages WHERE id = ?1",
            params![id],
            read_raw_message_row,
        )
        .optional()?;
    let Some(raw) = raw else {
        return Err(BoardError::NotFound(format!("message {id}")));
    };
    let task = load_task_info_opt(conn, &raw.id)?;
    raw_to_message(raw, task)
}

fn load_task_info_opt(conn: &Connection, id: &str) -> Result<Option<TaskInfo>> {
    struct TaskInfoRow {
        state: String,
        holder: Option<String>,
        lease_expires_at: Option<String>,
        note: Option<String>,
        updated_at: String,
    }
    let row: Option<TaskInfoRow> = conn
        .query_row(
            "SELECT state, holder, lease_expires_at, note, updated_at FROM tasks WHERE id = ?1",
            params![id],
            |r| {
                Ok(TaskInfoRow {
                    state: r.get(0)?,
                    holder: r.get(1)?,
                    lease_expires_at: r.get(2)?,
                    note: r.get(3)?,
                    updated_at: r.get(4)?,
                })
            },
        )
        .optional()?;
    let Some(row) = row else {
        return Ok(None);
    };
    let needs = load_task_needs(conn, id)?;
    Ok(Some(TaskInfo {
        id: id.to_string(),
        state: row.state.parse()?,
        needs,
        holder: row.holder,
        lease_expires_at: row.lease_expires_at.as_deref().map(parse_ts).transpose()?,
        note: row.note,
        updated_at: parse_ts(&row.updated_at)?,
    }))
}

fn load_task(conn: &Connection, id: &str) -> Result<Task> {
    let raw: Option<RawTask> = conn
        .query_row(
            "SELECT
                t.id, m.channel, m.text, m.by_agent, m.mentions_json, m.labels_json,
                t.state, t.holder, t.lease_expires_at, t.note, m.created_at, t.updated_at
             FROM tasks t
             JOIN messages m ON m.id = t.id
             WHERE t.id = ?1 AND m.deleted_at IS NULL",
            params![id],
            read_raw_task_row,
        )
        .optional()?;
    let Some(raw) = raw else {
        return Err(BoardError::NotFound(format!("task {id}")));
    };
    let needs = load_task_needs(conn, id)?;
    raw_to_task(raw, needs)
}

fn load_task_needs(conn: &Connection, id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT needs_task_id FROM task_dependencies WHERE task_id = ?1 ORDER BY rowid ASC",
    )?;
    let rows = stmt.query_map(params![id], |r| r.get::<_, String>(0))?;
    let mut needs = Vec::new();
    for row in rows {
        needs.push(row?);
    }
    Ok(needs)
}

fn ensure_channel_in_tx(
    tx: &Transaction<'_>,
    path: &str,
    by: &str,
    now: DateTime<Utc>,
    events: &mut Vec<BoardEvent>,
) -> Result<Channel> {
    let existing: Option<String> = tx
        .query_row(
            "SELECT created_at FROM channels WHERE path = ?1",
            params![path],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(ts) = existing {
        return Ok(Channel {
            path: path.to_string(),
            created_at: parse_ts(&ts)?,
        });
    }
    let now_str = format_ts(now);
    tx.execute(
        "INSERT INTO channels (path, created_at) VALUES (?1, ?2)",
        params![path, now_str],
    )?;
    let event = insert_event_in_tx(
        tx,
        EventKind::ChannelCreated,
        path,
        None,
        None,
        by,
        &[],
        json!({ "path": path }),
        now,
    )?;
    events.push(event);
    Ok(Channel {
        path: path.to_string(),
        created_at: now,
    })
}

#[allow(clippy::too_many_arguments)]
fn insert_event_in_tx(
    tx: &Transaction<'_>,
    kind: EventKind,
    channel: &str,
    message_id: Option<&str>,
    thread_id: Option<&str>,
    by: &str,
    mentions: &[String],
    payload: serde_json::Value,
    now: DateTime<Utc>,
) -> Result<BoardEvent> {
    let mentions_json = serde_json::to_string(mentions)?;
    let payload_json = serde_json::to_string(&payload)?;
    let now_str = format_ts(now);
    tx.execute(
        "INSERT INTO events (kind, channel, message_id, thread_id, by_agent, mentions_json, payload_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            kind.as_str(),
            channel,
            message_id,
            thread_id,
            by,
            mentions_json,
            payload_json,
            now_str
        ],
    )?;
    let seq = tx.last_insert_rowid();
    Ok(BoardEvent {
        seq,
        kind,
        channel: channel.to_string(),
        message_id: message_id.map(str::to_string),
        thread_id: thread_id.map(str::to_string),
        by: by.to_string(),
        mentions: mentions.to_vec(),
        payload,
        created_at: now,
    })
}

fn append_task_note_reply(
    tx: &Transaction<'_>,
    task_id: &str,
    channel: &str,
    by: &str,
    note_text: &str,
    now: DateTime<Utc>,
    events: &mut Vec<BoardEvent>,
) -> Result<()> {
    let reply_id = new_msg_id();
    let mentions = extract_mentions(note_text);
    let mentions_json = serde_json::to_string(&mentions)?;
    let now_str = format_ts(now);
    tx.execute(
        "INSERT INTO messages (id, channel, re, by_agent, text, mentions_json, labels_json, created_at, updated_at, deleted_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, '{}', ?7, ?8, NULL)",
        params![reply_id, channel, task_id, by, note_text, mentions_json, now_str, now_str],
    )?;
    let event = insert_event_in_tx(
        tx,
        EventKind::MessagePosted,
        channel,
        Some(&reply_id),
        Some(task_id),
        by,
        &mentions,
        json!({
            "re": task_id,
            "text": note_text,
            "labels": {},
        }),
        now,
    )?;
    events.push(event);
    Ok(())
}

fn maybe_reclaim_expired(conn: &mut Connection, now: DateTime<Utc>) -> Result<Vec<BoardEvent>> {
    let now_str = format_ts(now);
    let has_expired: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM tasks WHERE state = 'claimed' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?1)",
        params![now_str],
        |r| r.get(0),
    )?;
    if !has_expired {
        return Ok(Vec::new());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let events = reclaim_expired_in_tx(&tx, now)?;
    tx.commit()?;
    Ok(events)
}

fn reclaim_expired_in_tx(tx: &Transaction<'_>, now: DateTime<Utc>) -> Result<Vec<BoardEvent>> {
    struct ExpiredRow {
        id: String,
        channel: String,
        mentions_json: String,
        prev_holder: Option<String>,
        expired_at: Option<String>,
    }
    let now_str = format_ts(now);
    let mut stmt = tx.prepare(
        "SELECT t.id, m.channel, m.mentions_json, t.holder, t.lease_expires_at
         FROM tasks t
         JOIN messages m ON m.id = t.id
         WHERE t.state = 'claimed' AND t.lease_expires_at IS NOT NULL AND t.lease_expires_at <= ?1
         ORDER BY t.lease_expires_at ASC, t.id ASC",
    )?;
    let expired: Vec<ExpiredRow> = stmt
        .query_map(params![now_str], |r| {
            Ok(ExpiredRow {
                id: r.get(0)?,
                channel: r.get(1)?,
                mentions_json: r.get(2)?,
                prev_holder: r.get(3)?,
                expired_at: r.get(4)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    let mut events = Vec::new();
    for row in expired {
        tx.execute(
            "UPDATE tasks
             SET state = 'ready', holder = NULL, claim_token = NULL, lease_expires_at = NULL, updated_at = ?1
             WHERE id = ?2",
            params![now_str, row.id],
        )?;
        let mentions: Vec<String> = serde_json::from_str(&row.mentions_json)?;
        let event = insert_event_in_tx(
            tx,
            EventKind::TaskReclaimed,
            &row.channel,
            Some(&row.id),
            Some(&row.id),
            "system",
            &mentions,
            json!({
                "state": TaskState::Ready,
                "previous_holder": row.prev_holder,
                "expired_at": row.expired_at,
            }),
            now,
        )?;
        events.push(event);
    }
    Ok(events)
}

fn verify_claim_in_tx(
    tx: &Transaction<'_>,
    id: &str,
    token: &str,
    now: DateTime<Utc>,
) -> Result<String> {
    let row: Option<(String, Option<String>, Option<String>, String)> = tx
        .query_row(
            "SELECT t.state, t.claim_token, t.lease_expires_at, m.channel
             FROM tasks t
             JOIN messages m ON m.id = t.id
             WHERE t.id = ?1 AND m.deleted_at IS NULL",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((state_str, stored_token, lease_expires_at, channel)) = row else {
        return Err(BoardError::NotFound(format!("task {id}")));
    };
    if state_str != TaskState::Claimed.as_str() {
        return Err(BoardError::Conflict(format!("task {id} is {state_str}, not claimed")));
    }
    let Some(expected) = stored_token.as_deref() else {
        return Err(BoardError::Conflict(format!("task {id} has no active claim token")));
    };
    if !constant_time_eq(expected.as_bytes(), token.as_bytes()) {
        return Err(BoardError::Conflict("invalid fencing token".into()));
    }
    if let Some(exp_str) = lease_expires_at.as_deref() {
        let exp = parse_ts(exp_str)?;
        if exp <= now {
            return Err(BoardError::Conflict("task lease has expired".into()));
        }
    }
    Ok(channel)
}

fn resolve_cursor_ts(conn: &Connection, cursor: &str) -> Result<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(cursor) {
        return Ok(dt.with_timezone(&Utc));
    }
    let ts_opt: Option<String> = conn
        .query_row(
            "SELECT COALESCE(
                (SELECT MAX(r.created_at) FROM messages r WHERE r.re = m.id AND r.deleted_at IS NULL),
                m.created_at
             )
             FROM messages m WHERE m.id = ?1",
            params![cursor],
            |r| r.get(0),
        )
        .optional()?;
    match ts_opt {
        Some(ts) => parse_ts(&ts),
        None => Err(BoardError::InvalidInput(format!(
            "cursor '{cursor}' is neither a valid RFC3339 timestamp nor an existing message ID"
        ))),
    }
}

fn format_ts(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn parse_ts(s: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| BoardError::InvalidInput(format!("invalid timestamp '{s}': {e}")))
}

fn normalize_agent(by: &str) -> Result<String> {
    let trimmed = by.trim();
    if trimmed.is_empty() {
        return Err(BoardError::InvalidInput("agent identity cannot be empty".into()));
    }
    Ok(trimmed.to_string())
}

fn normalize_note(note: Option<String>) -> Option<String> {
    note.and_then(|n| {
        let trimmed = n.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn clamp_limit(limit: Option<usize>) -> usize {
    match limit {
        Some(0) | None => DEFAULT_LIST_LIMIT,
        Some(n) => n.min(MAX_LIST_LIMIT),
    }
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn new_msg_id() -> String {
    format!("m_{}", &Uuid::new_v4().simple().to_string()[..12])
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

// Re-export helper so callers can check channel matching consistently.
#[allow(dead_code)]
fn _assert_sync_send() {
    fn assert<T: Clone + Send + Sync>() {}
    assert::<BoardStore>();
    let _ = channel_matches;
}
