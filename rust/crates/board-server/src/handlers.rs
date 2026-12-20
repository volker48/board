use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::time::Duration;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Extension, Json,
};
use board_core::{
    BoardEvent, BoardStore, ClaimTaskInput, CreateTaskInput, EditMessageInput, EventFilter,
    PostMessageInput, TaskFilter, TaskState, ThreadFilter, DEFAULT_LEASE_SECS, DEFAULT_LIST_LIMIT,
    MAX_LIST_LIMIT,
};
use futures_util::stream::{self, Stream};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::broadcast::{error::RecvError, Receiver};

use crate::{
    auth::Agent,
    error::{json_response, ApiError, AppJson, AppOptionalJson, AppQuery},
    AppState,
};

pub const MAX_WAIT_MS: u64 = 300_000;

fn default_lease_secs() -> u64 {
    DEFAULT_LEASE_SECS
}

fn default_limit() -> usize {
    DEFAULT_LIST_LIMIT
}

fn parse_label_query(raw: Option<String>) -> Result<Option<(String, Option<String>)>, ApiError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let (key, val) = match raw.split_once('=') {
        Some((k, v)) => (k, Some(v.to_owned())),
        None => (raw.as_str(), None),
    };
    let key = key.trim();
    if key.is_empty() {
        return Err(ApiError::invalid_input("label key cannot be empty"));
    }
    Ok(Some((key.to_owned(), val)))
}

fn event_to_sse(ev: BoardEvent) -> Event {
    let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_owned());
    Event::default()
        .event(ev.kind.as_str())
        .id(ev.seq.to_string())
        .data(data)
}

// --- Request bodies & query params ---

#[derive(Debug, Deserialize)]
pub struct CreateChannelBody {
    pub path: String,
}

#[derive(Debug, Deserialize)]
pub struct PostMessageBody {
    pub channel: String,
    pub text: String,
    #[serde(default)]
    pub re: Option<String>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
pub struct EditMessageBody {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub set_labels: BTreeMap<String, String>,
    #[serde(default)]
    pub unset_labels: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ThreadsQuery {
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub subtree: bool,
    #[serde(default)]
    pub by: Option<String>,
    #[serde(default)]
    pub mentions: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct EventsQuery {
    #[serde(default)]
    pub since: i64,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub subtree: bool,
    #[serde(default)]
    pub mentions: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub wait_ms: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct EventStreamQuery {
    #[serde(default)]
    pub since: Option<i64>,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub subtree: bool,
    #[serde(default)]
    pub mentions: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateTaskBody {
    pub channel: String,
    pub text: String,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct TasksQuery {
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub subtree: bool,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub holder: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct ClaimNextBody {
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub subtree: bool,
    #[serde(default = "default_lease_secs")]
    pub lease_secs: u64,
}

impl Default for ClaimNextBody {
    fn default() -> Self {
        Self {
            channel: None,
            subtree: false,
            lease_secs: DEFAULT_LEASE_SECS,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct ClaimByIdBody {
    #[serde(default = "default_lease_secs")]
    pub lease_secs: u64,
}

impl Default for ClaimByIdBody {
    fn default() -> Self {
        Self {
            lease_secs: DEFAULT_LEASE_SECS,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct RenewTaskBody {
    pub token: String,
    #[serde(default = "default_lease_secs")]
    pub lease_secs: u64,
}

#[derive(Debug, Deserialize)]
pub struct FinishTaskBody {
    pub token: String,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ReleaseTaskBody {
    pub token: String,
}

// --- Handlers ---

pub async fn health() -> impl IntoResponse {
    Json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

pub async fn me(Extension(agent): Extension<Agent>) -> impl IntoResponse {
    Json(json!({
        "agent": agent.as_str(),
    }))
}

pub async fn list_channels(State(state): State<AppState>) -> Result<Response, ApiError> {
    let channels = state.store.list_channels()?;
    Ok(json_response(StatusCode::OK, json!({ "channels": channels })))
}

pub async fn create_channel(
    State(state): State<AppState>,
    Extension(agent): Extension<Agent>,
    AppJson(body): AppJson<CreateChannelBody>,
) -> Result<Response, ApiError> {
    let channel = state.store.create_channel(&body.path, agent.as_str())?;
    Ok(json_response(StatusCode::CREATED, channel))
}

pub async fn post_message(
    State(state): State<AppState>,
    Extension(agent): Extension<Agent>,
    AppJson(body): AppJson<PostMessageBody>,
) -> Result<Response, ApiError> {
    let msg = state.store.post_message(PostMessageInput {
        channel: body.channel,
        text: body.text,
        re: body.re,
        labels: body.labels,
        by: agent.0,
    })?;
    Ok(json_response(StatusCode::CREATED, msg))
}

pub async fn get_message(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let thread = state.store.get_thread(&id)?;
    Ok(json_response(StatusCode::OK, thread))
}

pub async fn edit_message(
    State(state): State<AppState>,
    Extension(agent): Extension<Agent>,
    Path(id): Path<String>,
    AppJson(body): AppJson<EditMessageBody>,
) -> Result<Response, ApiError> {
    let msg = state.store.edit_message(
        &id,
        EditMessageInput {
            text: body.text,
            set_labels: body.set_labels,
            unset_labels: body.unset_labels,
        },
        agent.as_str(),
    )?;
    Ok(json_response(StatusCode::OK, msg))
}

pub async fn delete_message(
    State(state): State<AppState>,
    Extension(agent): Extension<Agent>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let msg = state.store.delete_message(&id, agent.as_str())?;
    Ok(json_response(StatusCode::OK, msg))
}

pub async fn list_threads(
    State(state): State<AppState>,
    AppQuery(query): AppQuery<ThreadsQuery>,
) -> Result<Response, ApiError> {
    let label = parse_label_query(query.label)?;
    let threads = state.store.list_threads(ThreadFilter {
        channel: query.channel,
        subtree: query.subtree,
        by: query.by,
        mentions: query.mentions,
        label,
        text: query.text,
        limit: query.limit,
        before: query.before,
        after: query.after,
    })?;
    Ok(json_response(StatusCode::OK, json!({ "threads": threads })))
}

pub async fn list_events(
    State(state): State<AppState>,
    AppQuery(query): AppQuery<EventsQuery>,
) -> Result<Response, ApiError> {
    let filter = EventFilter {
        channel: query.channel,
        subtree: query.subtree,
        mentions: query.mentions,
    };
    let since = query.since.max(0);
    let limit = query.limit.clamp(1, MAX_LIST_LIMIT);

    // Subscribe before reading the DB so no event can slip between check and await.
    let mut rx = state.store.subscribe();
    let initial = state.store.list_events(since, filter.clone(), limit)?;
    let wait_ms = query.wait_ms.unwrap_or(0).min(MAX_WAIT_MS);

    if !initial.is_empty() || wait_ms == 0 {
        return Ok(json_response(StatusCode::OK, json!({ "events": initial })));
    }

    let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);

    loop {
        let recv_result = tokio::time::timeout_at(deadline, rx.recv()).await;
        match recv_result {
            Err(_) => {
                // Timeout reached: return empty list (or any missed event just committed).
                let events = state.store.list_events(since, filter, limit)?;
                return Ok(json_response(StatusCode::OK, json!({ "events": events })));
            }
            Ok(Ok(ev)) => {
                if ev.seq > since && ev.matches(&filter) {
                    let events = state.store.list_events(since, filter, limit)?;
                    return Ok(json_response(StatusCode::OK, json!({ "events": events })));
                }
            }
            Ok(Err(RecvError::Lagged(_))) => {
                let events = state.store.list_events(since, filter.clone(), limit)?;
                if !events.is_empty() {
                    return Ok(json_response(StatusCode::OK, json!({ "events": events })));
                }
            }
            Ok(Err(RecvError::Closed)) => {
                let events = state.store.list_events(since, filter, limit)?;
                return Ok(json_response(StatusCode::OK, json!({ "events": events })));
            }
        }
    }
}

struct EventStreamState {
    store: BoardStore,
    filter: EventFilter,
    rx: Receiver<BoardEvent>,
    pending: VecDeque<BoardEvent>,
    last_seq: i64,
    track_seq: bool,
    closed: bool,
}

pub async fn stream_events(
    State(state): State<AppState>,
    AppQuery(query): AppQuery<EventStreamQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let filter = EventFilter {
        channel: query.channel,
        subtree: query.subtree,
        mentions: query.mentions,
    };

    // Subscribe before querying backlog so we never miss events across the boundary.
    let rx = state.store.subscribe();
    let mut pending = VecDeque::new();
    let mut last_seq = query.since.map(|s| s.max(0)).unwrap_or(0);
    let mut has_more_backlog = false;

    if query.since.is_some() {
        let backlog = state
            .store
            .list_events(last_seq, filter.clone(), MAX_LIST_LIMIT)?;
        has_more_backlog = backlog.len() == MAX_LIST_LIMIT;
        for ev in backlog {
            if ev.seq > last_seq {
                last_seq = ev.seq;
            }
            pending.push_back(ev);
        }
    }

    let initial_state = EventStreamState {
        store: state.store,
        filter,
        rx,
        pending,
        last_seq,
        track_seq: has_more_backlog,
        closed: false,
    };

    let stream = stream::unfold(initial_state, |mut st| async move {
        loop {
            if let Some(ev) = st.pending.pop_front() {
                if ev.seq > st.last_seq {
                    st.last_seq = ev.seq;
                }
                return Some((Ok::<Event, Infallible>(event_to_sse(ev)), st));
            }
            if st.closed {
                return None;
            }

            // If we have a full backlog batch pending beyond MAX_LIST_LIMIT, pull more.
            if st.track_seq {
                match st
                    .store
                    .list_events(st.last_seq, st.filter.clone(), MAX_LIST_LIMIT)
                {
                    Ok(more) if !more.is_empty() => {
                        st.track_seq = more.len() == MAX_LIST_LIMIT;
                        for ev in more {
                            if ev.seq > st.last_seq {
                                st.last_seq = ev.seq;
                            }
                            st.pending.push_back(ev);
                        }
                        continue;
                    }
                    Ok(_) => {
                        st.track_seq = false;
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "failed to load backlog events");
                        st.track_seq = false;
                    }
                }
            }

            match st.rx.recv().await {
                Ok(ev) => {
                    if st.last_seq > 0 && ev.seq <= st.last_seq {
                        continue;
                    }
                    if ev.seq > st.last_seq {
                        st.last_seq = ev.seq;
                    }
                    if ev.matches(&st.filter) {
                        return Some((Ok::<Event, Infallible>(event_to_sse(ev)), st));
                    }
                }
                Err(RecvError::Lagged(_)) => {
                    match st
                        .store
                        .list_events(st.last_seq, st.filter.clone(), MAX_LIST_LIMIT)
                    {
                        Ok(missed) => {
                            let full_batch = missed.len() == MAX_LIST_LIMIT;
                            for ev in missed {
                                if ev.seq > st.last_seq {
                                    st.last_seq = ev.seq;
                                }
                                st.pending.push_back(ev);
                            }
                            if full_batch {
                                st.track_seq = true;
                            }
                        }
                        Err(e) => {
                            tracing::error!(error = %e, "failed to recover lagged events");
                        }
                    }
                }
                Err(RecvError::Closed) => {
                    st.closed = true;
                }
            }
        }
    });

    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

pub async fn create_task(
    State(state): State<AppState>,
    Extension(agent): Extension<Agent>,
    AppJson(body): AppJson<CreateTaskBody>,
) -> Result<Response, ApiError> {
    let task = state.store.create_task(CreateTaskInput {
        channel: body.channel,
        text: body.text,
        needs: body.needs,
        labels: body.labels,
        by: agent.0,
    })?;
    Ok(json_response(StatusCode::CREATED, task))
}

pub async fn list_tasks(
    State(state): State<AppState>,
    AppQuery(query): AppQuery<TasksQuery>,
) -> Result<Response, ApiError> {
    let task_state = match query.state.as_deref() {
        Some(s) => Some(s.parse::<TaskState>()?),
        None => None,
    };
    let tasks = state.store.list_tasks(TaskFilter {
        channel: query.channel,
        subtree: query.subtree,
        state: task_state,
        holder: query.holder,
        limit: query.limit,
    })?;
    Ok(json_response(StatusCode::OK, json!({ "tasks": tasks })))
}

pub async fn claim_next_task(
    State(state): State<AppState>,
    Extension(agent): Extension<Agent>,
    AppOptionalJson(body): AppOptionalJson<ClaimNextBody>,
) -> Result<Response, ApiError> {
    let claimed = state.store.claim_task(ClaimTaskInput {
        task_id: None,
        channel: body.channel,
        subtree: body.subtree,
        holder: agent.0,
        lease_secs: body.lease_secs,
    })?;
    match claimed {
        Some(task) => Ok(json_response(StatusCode::OK, task)),
        None => Ok(StatusCode::NO_CONTENT.into_response()),
    }
}

pub async fn claim_task_by_id(
    State(state): State<AppState>,
    Extension(agent): Extension<Agent>,
    Path(id): Path<String>,
    AppOptionalJson(body): AppOptionalJson<ClaimByIdBody>,
) -> Result<Response, ApiError> {
    let claimed = state.store.claim_task(ClaimTaskInput {
        task_id: Some(id),
        channel: None,
        subtree: false,
        holder: agent.0,
        lease_secs: body.lease_secs,
    })?;
    match claimed {
        Some(task) => Ok(json_response(StatusCode::OK, task)),
        None => Err(ApiError::not_found("task not found")),
    }
}

pub async fn renew_task(
    State(state): State<AppState>,
    Extension(agent): Extension<Agent>,
    Path(id): Path<String>,
    AppJson(body): AppJson<RenewTaskBody>,
) -> Result<Response, ApiError> {
    let claimed = state
        .store
        .renew_task(&id, &body.token, body.lease_secs, agent.as_str())?;
    Ok(json_response(StatusCode::OK, claimed))
}

pub async fn complete_task(
    State(state): State<AppState>,
    Extension(agent): Extension<Agent>,
    Path(id): Path<String>,
    AppJson(body): AppJson<FinishTaskBody>,
) -> Result<Response, ApiError> {
    let task = state
        .store
        .complete_task(&id, &body.token, body.note, agent.as_str())?;
    Ok(json_response(StatusCode::OK, task))
}

pub async fn fail_task(
    State(state): State<AppState>,
    Extension(agent): Extension<Agent>,
    Path(id): Path<String>,
    AppJson(body): AppJson<FinishTaskBody>,
) -> Result<Response, ApiError> {
    let task = state
        .store
        .fail_task(&id, &body.token, body.note, agent.as_str())?;
    Ok(json_response(StatusCode::OK, task))
}

pub async fn block_task(
    State(state): State<AppState>,
    Extension(agent): Extension<Agent>,
    Path(id): Path<String>,
    AppJson(body): AppJson<FinishTaskBody>,
) -> Result<Response, ApiError> {
    let task = state
        .store
        .block_task(&id, &body.token, body.note, agent.as_str())?;
    Ok(json_response(StatusCode::OK, task))
}

pub async fn release_task(
    State(state): State<AppState>,
    Extension(agent): Extension<Agent>,
    Path(id): Path<String>,
    AppJson(body): AppJson<ReleaseTaskBody>,
) -> Result<Response, ApiError> {
    let task = state
        .store
        .release_task(&id, &body.token, agent.as_str())?;
    Ok(json_response(StatusCode::OK, task))
}

pub async fn not_found_fallback() -> ApiError {
    ApiError::not_found("route not found")
}
