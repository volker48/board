use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use board_core::{BoardEvent, Channel, ClaimedTask, Message, Task, ThreadSummary, ThreadView};
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION};
use reqwest::{Client, Response, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::CliError;

pub const AGENT_HEADER: &str = "x-board-agent";
const MAX_SERVER_WAIT_MS: u64 = 30_000;

#[derive(Debug, Clone)]
pub struct BoardClient {
    base_url: String,
    http: Client,
    stream_http: Client,
}

#[derive(Debug, Deserialize)]
pub struct MeResponse {
    pub agent: String,
}

#[derive(Debug, Deserialize)]
struct ChannelsResponse {
    channels: Vec<Channel>,
}

#[derive(Debug, Deserialize)]
struct ThreadsResponse {
    threads: Vec<ThreadSummary>,
}

#[derive(Debug, Deserialize)]
struct EventsResponse {
    events: Vec<BoardEvent>,
}

#[derive(Debug, Deserialize)]
struct TasksResponse {
    tasks: Vec<Task>,
}

#[derive(Debug, Deserialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    code: String,
    message: String,
}

#[derive(Debug, Default)]
pub struct ThreadsQuery {
    pub channel: Option<String>,
    pub subtree: bool,
    pub by: Option<String>,
    pub mentions: Option<String>,
    pub label: Option<String>,
    pub text: Option<String>,
    pub limit: Option<usize>,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Debug, Default)]
pub struct TasksQuery {
    pub channel: Option<String>,
    pub subtree: bool,
    pub state: Option<String>,
    pub holder: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Default)]
pub struct EventsQuery {
    pub since: i64,
    pub channel: Option<String>,
    pub subtree: bool,
    pub mentions: Option<String>,
}

impl BoardClient {
    pub fn new(
        url: &str,
        agent: Option<&str>,
        token: Option<&str>,
    ) -> Result<Self, CliError> {
        let base_url = url.trim().trim_end_matches('/').to_string();
        if base_url.is_empty() {
            return Err(CliError::usage("board URL cannot be empty"));
        }

        let mut headers = HeaderMap::new();
        if let Some(agent) = agent.map(str::trim).filter(|s| !s.is_empty()) {
            let value = HeaderValue::from_str(agent).map_err(|err| {
                CliError::usage(format!("invalid --agent header value: {err}"))
            })?;
            headers.insert(AGENT_HEADER, value);
        }
        if let Some(token) = token.filter(|s| !s.is_empty()) {
            let value = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|err| {
                CliError::usage(format!("invalid --token header value: {err}"))
            })?;
            headers.insert(AUTHORIZATION, value);
        }

        let http = Client::builder()
            .default_headers(headers.clone())
            .timeout(Duration::from_secs(60))
            .build()?;
        let stream_http = Client::builder()
            .default_headers(headers)
            .build()?;

        Ok(Self {
            base_url,
            http,
            stream_http,
        })
    }

    pub fn url(&self) -> &str {
        &self.base_url
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    async fn decode_json<T: DeserializeOwned>(&self, resp: Response) -> Result<T, CliError> {
        let status = resp.status();
        let body = resp.text().await?;
        if !status.is_success() {
            return Err(parse_error_response(status, &body));
        }
        Ok(serde_json::from_str(&body)?)
    }

    pub async fn me(&self) -> Result<MeResponse, CliError> {
        let resp = self.http.get(self.endpoint("/me")).send().await?;
        self.decode_json(resp).await
    }

    pub async fn list_channels(&self) -> Result<Vec<Channel>, CliError> {
        let resp = self.http.get(self.endpoint("/channels")).send().await?;
        let data: ChannelsResponse = self.decode_json(resp).await?;
        Ok(data.channels)
    }

    pub async fn post_message(
        &self,
        channel: &str,
        text: &str,
        re: Option<&str>,
        labels: BTreeMap<String, String>,
    ) -> Result<Message, CliError> {
        #[derive(Serialize)]
        struct Body<'a> {
            channel: &'a str,
            text: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            re: Option<&'a str>,
            labels: BTreeMap<String, String>,
        }
        let resp = self
            .http
            .post(self.endpoint("/messages"))
            .json(&Body {
                channel,
                text,
                re,
                labels,
            })
            .send()
            .await?;
        self.decode_json(resp).await
    }

    pub async fn read_thread(&self, id: &str) -> Result<ThreadView, CliError> {
        let resp = self
            .http
            .get(self.endpoint(&format!("/messages/{id}")))
            .send()
            .await?;
        self.decode_json(resp).await
    }

    pub async fn list_threads(&self, query: &ThreadsQuery) -> Result<Vec<ThreadSummary>, CliError> {
        let mut params: Vec<(&str, String)> = Vec::new();
        if let Some(ch) = &query.channel {
            params.push(("channel", ch.clone()));
        }
        if query.subtree {
            params.push(("subtree", "true".to_string()));
        }
        if let Some(by) = &query.by {
            params.push(("by", by.clone()));
        }
        if let Some(mentions) = &query.mentions {
            params.push(("mentions", mentions.clone()));
        }
        if let Some(label) = &query.label {
            params.push(("label", label.clone()));
        }
        if let Some(text) = &query.text {
            params.push(("text", text.clone()));
        }
        if let Some(limit) = query.limit {
            params.push(("limit", limit.to_string()));
        }
        if let Some(before) = &query.before {
            params.push(("before", before.clone()));
        }
        if let Some(after) = &query.after {
            params.push(("after", after.clone()));
        }
        let resp = self
            .http
            .get(self.endpoint("/threads"))
            .query(&params)
            .send()
            .await?;
        let data: ThreadsResponse = self.decode_json(resp).await?;
        Ok(data.threads)
    }

    pub async fn edit_message(
        &self,
        id: &str,
        text: Option<&str>,
        set_labels: BTreeMap<String, String>,
        unset_labels: Vec<String>,
    ) -> Result<Message, CliError> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            text: Option<&'a str>,
            set_labels: BTreeMap<String, String>,
            unset_labels: Vec<String>,
        }
        let resp = self
            .http
            .patch(self.endpoint(&format!("/messages/{id}")))
            .json(&Body {
                text,
                set_labels,
                unset_labels,
            })
            .send()
            .await?;
        self.decode_json(resp).await
    }

    pub async fn delete_message(&self, id: &str) -> Result<Message, CliError> {
        let resp = self
            .http
            .delete(self.endpoint(&format!("/messages/{id}")))
            .send()
            .await?;
        self.decode_json(resp).await
    }

    pub async fn wait_event(
        &self,
        query: &EventsQuery,
        timeout: Duration,
    ) -> Result<Option<BoardEvent>, CliError> {
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            let remaining = deadline.saturating_duration_since(now);
            let wait_ms = remaining
                .as_millis()
                .min(u128::from(MAX_SERVER_WAIT_MS)) as u64;

            let mut params = event_query_params(query);
            params.push(("limit", "1".to_string()));
            params.push(("wait_ms", wait_ms.to_string()));

            let req_timeout = Duration::from_millis(wait_ms.saturating_add(5_000));
            let resp = self
                .stream_http
                .get(self.endpoint("/events"))
                .query(&params)
                .timeout(req_timeout)
                .send()
                .await?;
            let data: EventsResponse = self.decode_json(resp).await?;
            if let Some(ev) = data.events.into_iter().next() {
                return Ok(Some(ev));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    pub async fn tail_events<F>(
        &self,
        query: &EventsQuery,
        mut on_event: F,
    ) -> Result<(), CliError>
    where
        F: FnMut(BoardEvent) -> Result<(), CliError>,
    {
        let params = event_query_params(query);
        let resp = self
            .stream_http
            .get(self.endpoint("/events/stream"))
            .header(ACCEPT, "text/event-stream")
            .query(&params)
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await?;
            return Err(parse_error_response(status, &body));
        }

        let mut stream = resp.bytes_stream();
        let mut buf: Vec<u8> = Vec::new();
        let mut data_lines: Vec<String> = Vec::new();

        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            buf.extend_from_slice(&chunk);

            while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                let mut line_bytes = buf.drain(..=pos).collect::<Vec<u8>>();
                line_bytes.pop(); // remove '\n'
                if line_bytes.last() == Some(&b'\r') {
                    line_bytes.pop();
                }
                let line = String::from_utf8_lossy(&line_bytes);
                if line.is_empty() {
                    if !data_lines.is_empty() {
                        let payload = data_lines.join("\n");
                        data_lines.clear();
                        let event: BoardEvent = serde_json::from_str(&payload)?;
                        on_event(event)?;
                    }
                } else if line.starts_with(':') {
                    continue;
                } else if let Some(rest) = line.strip_prefix("data:") {
                    data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
                }
            }
        }

        if !data_lines.is_empty() {
            let payload = data_lines.join("\n");
            let event: BoardEvent = serde_json::from_str(&payload)?;
            on_event(event)?;
        }

        Ok(())
    }

    pub async fn create_task(
        &self,
        channel: &str,
        text: &str,
        needs: Vec<String>,
        labels: BTreeMap<String, String>,
    ) -> Result<Task, CliError> {
        let resp = self
            .http
            .post(self.endpoint("/tasks"))
            .json(&json!({
                "channel": channel,
                "text": text,
                "needs": needs,
                "labels": labels,
            }))
            .send()
            .await?;
        self.decode_json(resp).await
    }

    pub async fn list_tasks(&self, query: &TasksQuery) -> Result<Vec<Task>, CliError> {
        let mut params: Vec<(&str, String)> = Vec::new();
        if let Some(ch) = &query.channel {
            params.push(("channel", ch.clone()));
        }
        if query.subtree {
            params.push(("subtree", "true".to_string()));
        }
        if let Some(state) = &query.state {
            params.push(("state", state.clone()));
        }
        if let Some(holder) = &query.holder {
            params.push(("holder", holder.clone()));
        }
        if let Some(limit) = query.limit {
            params.push(("limit", limit.to_string()));
        }
        let resp = self
            .http
            .get(self.endpoint("/tasks"))
            .query(&params)
            .send()
            .await?;
        let data: TasksResponse = self.decode_json(resp).await?;
        Ok(data.tasks)
    }

    pub async fn claim_task(
        &self,
        id: Option<&str>,
        channel: Option<&str>,
        subtree: bool,
        lease_secs: u64,
    ) -> Result<Option<ClaimedTask>, CliError> {
        let resp = if let Some(id) = id {
            self.http
                .post(self.endpoint(&format!("/tasks/{id}/claim")))
                .json(&json!({ "lease_secs": lease_secs }))
                .send()
                .await?
        } else {
            let mut body = json!({
                "subtree": subtree,
                "lease_secs": lease_secs,
            });
            if let Some(ch) = channel {
                body["channel"] = json!(ch);
            }
            self.http
                .post(self.endpoint("/tasks/claim"))
                .json(&body)
                .send()
                .await?
        };

        let status = resp.status();
        if status == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        let body = resp.text().await?;
        if !status.is_success() {
            return Err(parse_error_response(status, &body));
        }
        let claimed: ClaimedTask = serde_json::from_str(&body)?;
        Ok(Some(claimed))
    }

    pub async fn renew_task(
        &self,
        id: &str,
        token: &str,
        lease_secs: u64,
    ) -> Result<ClaimedTask, CliError> {
        let resp = self
            .http
            .post(self.endpoint(&format!("/tasks/{id}/renew")))
            .json(&json!({ "token": token, "lease_secs": lease_secs }))
            .send()
            .await?;
        self.decode_json(resp).await
    }

    pub async fn settle_task(
        &self,
        id: &str,
        action: &str,
        token: &str,
        note: Option<&str>,
    ) -> Result<Task, CliError> {
        let mut body = json!({ "token": token });
        if let Some(note) = note {
            body["note"] = json!(note);
        }
        let resp = self
            .http
            .post(self.endpoint(&format!("/tasks/{id}/{action}")))
            .json(&body)
            .send()
            .await?;
        self.decode_json(resp).await
    }

    pub async fn release_task(&self, id: &str, token: &str) -> Result<Task, CliError> {
        let resp = self
            .http
            .post(self.endpoint(&format!("/tasks/{id}/release")))
            .json(&json!({ "token": token }))
            .send()
            .await?;
        self.decode_json(resp).await
    }
}

fn event_query_params(query: &EventsQuery) -> Vec<(&'static str, String)> {
    let mut params = vec![("since", query.since.to_string())];
    if let Some(ch) = &query.channel {
        params.push(("channel", ch.clone()));
    }
    if query.subtree {
        params.push(("subtree", "true".to_string()));
    }
    if let Some(mentions) = &query.mentions {
        params.push(("mentions", mentions.clone()));
    }
    params
}

fn parse_error_response(status: StatusCode, body: &str) -> CliError {
    if let Ok(env) = serde_json::from_str::<ErrorEnvelope>(body) {
        return CliError::http(status.as_u16(), env.error.code, env.error.message);
    }
    let msg = body.trim();
    let message = if msg.is_empty() {
        format!("server returned HTTP {}", status.as_u16())
    } else {
        msg.to_string()
    };
    CliError::http(status.as_u16(), "http_error", message)
}
