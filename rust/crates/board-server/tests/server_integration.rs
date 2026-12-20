use std::collections::BTreeMap;
use std::time::Duration;

use board_core::BoardStore;
use board_server::{serve_listener, AGENT_HEADER};
use futures_util::StreamExt;
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

struct TestServer {
    base_url: String,
    client: Client,
    handle: JoinHandle<std::io::Result<()>>,
}

impl TestServer {
    async fn spawn(token: Option<&str>) -> Self {
        let store = BoardStore::open_in_memory().expect("in-memory store");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let tok = token.map(str::to_owned);
        let handle = tokio::spawn(async move { serve_listener(listener, store, tok).await });
        Self {
            base_url: format!("http://{addr}"),
            client: Client::new(),
            handle,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn assert_error_json(resp: reqwest::Response, expected_status: StatusCode, expected_code: &str) -> Value {
    assert_eq!(resp.status(), expected_status);
    let body: Value = resp.json().await.expect("json error body");
    assert_eq!(body["error"]["code"], expected_code);
    assert!(body["error"]["message"].as_str().is_some_and(|s| !s.is_empty()));
    body
}

#[tokio::test]
async fn health_auth_and_server_authored_identity() {
    let srv = TestServer::spawn(Some("secret-token")).await;

    // Health bypasses bearer auth.
    let health: Value = srv
        .client
        .get(srv.url("/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["ok"], true);
    assert_eq!(health["version"], env!("CARGO_PKG_VERSION"));

    // Missing token -> 401.
    let resp = srv.client.get(srv.url("/me")).send().await.unwrap();
    assert_error_json(resp, StatusCode::UNAUTHORIZED, "unauthorized").await;

    // Wrong token -> 401.
    let resp = srv
        .client
        .get(srv.url("/channels"))
        .bearer_auth("wrong-token")
        .send()
        .await
        .unwrap();
    assert_error_json(resp, StatusCode::UNAUTHORIZED, "unauthorized").await;

    // Default identity is anonymous.
    let me: Value = srv
        .client
        .get(srv.url("/me"))
        .bearer_auth("secret-token")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(me["agent"], "anonymous");

    // X-Board-Agent header sets identity.
    let me: Value = srv
        .client
        .get(srv.url("/me"))
        .bearer_auth("secret-token")
        .header(AGENT_HEADER, "  planner  ")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(me["agent"], "planner");

    // Spoofed `by` in body is ignored.
    let resp = srv
        .client
        .post(srv.url("/messages"))
        .bearer_auth("secret-token")
        .header(AGENT_HEADER, "planner")
        .json(&json!({
            "channel": "general",
            "text": "hello world",
            "by": "admin-spoof"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let msg: Value = resp.json().await.unwrap();
    assert_eq!(msg["by"], "planner");

    // Malformed JSON -> 400 JSON error shape.
    let resp = srv
        .client
        .post(srv.url("/messages"))
        .bearer_auth("secret-token")
        .header("content-type", "application/json")
        .body("{not valid json")
        .send()
        .await
        .unwrap();
    assert_error_json(resp, StatusCode::BAD_REQUEST, "invalid_input").await;

    // Unknown route -> 404 JSON error shape.
    let resp = srv
        .client
        .get(srv.url("/does-not-exist"))
        .bearer_auth("secret-token")
        .send()
        .await
        .unwrap();
    assert_error_json(resp, StatusCode::NOT_FOUND, "not_found").await;
}

#[tokio::test]
async fn channels_messages_threads_edit_delete_and_filters() {
    let srv = TestServer::spawn(None).await;

    // Create channel.
    let resp = srv
        .client
        .post(srv.url("/channels"))
        .header(AGENT_HEADER, "planner")
        .json(&json!({ "path": "dev/rust" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let ch: Value = resp.json().await.unwrap();
    assert_eq!(ch["path"], "dev/rust");

    // Post root message with mention and labels.
    let mut labels = BTreeMap::new();
    labels.insert("prio".to_owned(), "high".to_owned());
    let root: Value = srv
        .client
        .post(srv.url("/messages"))
        .header(AGENT_HEADER, "planner")
        .json(&json!({
            "channel": "dev/rust",
            "text": "hey @worker-1 please check axum",
            "labels": labels
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let root_id = root["id"].as_str().unwrap().to_owned();
    assert_eq!(root["mentions"], json!(["worker-1"]));
    assert_eq!(root["labels"]["prio"], "high");

    // Post reply.
    let reply: Value = srv
        .client
        .post(srv.url("/messages"))
        .header(AGENT_HEADER, "worker-1")
        .json(&json!({
            "channel": "dev/rust",
            "re": root_id,
            "text": "on it @planner"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let reply_id = reply["id"].as_str().unwrap().to_owned();

    // GET /messages/{id} returns ThreadView for both root and reply ids.
    let thread_from_root: Value = srv
        .client
        .get(srv.url(&format!("/messages/{root_id}")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(thread_from_root["root"]["id"], root_id);
    assert_eq!(thread_from_root["replies"].as_array().unwrap().len(), 1);

    let thread_from_reply: Value = srv
        .client
        .get(srv.url(&format!("/messages/{reply_id}")))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(thread_from_reply["root"]["id"], root_id);

    // Nonexistent message -> 404.
    let resp = srv
        .client
        .get(srv.url("/messages/does-not-exist"))
        .send()
        .await
        .unwrap();
    assert_error_json(resp, StatusCode::NOT_FOUND, "not_found").await;

    // Post an unrelated message in another channel.
    srv.client
        .post(srv.url("/messages"))
        .header(AGENT_HEADER, "other")
        .json(&json!({
            "channel": "ops",
            "text": "deploy done"
        }))
        .send()
        .await
        .unwrap();

    // Edit root message: update text and labels.
    let edited: Value = srv
        .client
        .patch(srv.url(&format!("/messages/{root_id}")))
        .header(AGENT_HEADER, "planner")
        .json(&json!({
            "text": "hey @worker-2 check axum router",
            "set_labels": { "area": "server" },
            "unset_labels": ["prio"]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(edited["mentions"], json!(["worker-2"]));
    assert_eq!(edited["labels"]["area"], "server");
    assert!(edited["labels"].get("prio").is_none());

    // Filter threads with subtree, mentions, label=k=v, label=k, text, by.
    let threads: Value = srv
        .client
        .get(srv.url("/threads"))
        .query(&[
            ("channel", "dev"),
            ("subtree", "true"),
            ("by", "planner"),
            ("mentions", "worker-2"),
            ("label", "area=server"),
            ("text", "router"),
            ("limit", "10"),
        ])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let list = threads["threads"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["root"]["id"], root_id);
    assert_eq!(list[0]["reply_count"], 1);

    // Label key-only filter.
    let threads: Value = srv
        .client
        .get(srv.url("/threads"))
        .query(&[("label", "area")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(threads["threads"].as_array().unwrap().len(), 1);

    // Channel list includes dev/rust and ops.
    let channels: Value = srv
        .client
        .get(srv.url("/channels"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let paths: Vec<&str> = channels["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&"dev/rust"));
    assert!(paths.contains(&"ops"));

    // Soft-delete reply.
    let deleted: Value = srv
        .client
        .delete(srv.url(&format!("/messages/{reply_id}")))
        .header(AGENT_HEADER, "worker-1")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(deleted["deleted_at"].is_string());
}

#[tokio::test]
async fn long_poll_wait_ms_times_out_and_wakes_on_match() {
    let srv = TestServer::spawn(None).await;

    // Timeout returns empty list.
    let start = tokio::time::Instant::now();
    let resp: Value = srv
        .client
        .get(srv.url("/events"))
        .query(&[("since", "0"), ("wait_ms", "100")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resp["events"].as_array().unwrap().len(), 0);
    assert!(start.elapsed() >= Duration::from_millis(80));

    // Spawn delayed non-matching event then matching event.
    let client = srv.client.clone();
    let url = srv.url("/messages");
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        client
            .post(&url)
            .header(AGENT_HEADER, "bob")
            .json(&json!({ "channel": "ops", "text": "ping @charlie" }))
            .send()
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        client
            .post(&url)
            .header(AGENT_HEADER, "bob")
            .json(&json!({ "channel": "dev/rust", "text": "ping @alice" }))
            .send()
            .await
            .unwrap();
    });

    let start = tokio::time::Instant::now();
    let resp: Value = srv
        .client
        .get(srv.url("/events"))
        .query(&[
            ("since", "0"),
            ("channel", "dev"),
            ("subtree", "true"),
            ("mentions", "alice"),
            ("wait_ms", "2000"),
        ])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let events = resp["events"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], "message_posted");
    assert_eq!(events[0]["channel"], "dev/rust");
    assert_eq!(events[0]["mentions"], json!(["alice"]));
    assert!(start.elapsed() < Duration::from_millis(1500));
}

#[tokio::test]
async fn sse_stream_replays_backlog_and_streams_live_events() {
    let srv = TestServer::spawn(None).await;

    // Seed one matching message before connecting.
    let first: Value = srv
        .client
        .post(srv.url("/messages"))
        .header(AGENT_HEADER, "planner")
        .json(&json!({ "channel": "dev/rust", "text": "backlog @worker" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    // Open SSE stream with since=0 filtered by mentions=worker.
    let resp = srv
        .client
        .get(srv.url("/events/stream"))
        .query(&[("since", "0"), ("mentions", "worker")])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(content_type.starts_with("text/event-stream"), "got {content_type}");

    let mut stream = resp.bytes_stream();

    // Post a non-matching message then a matching live message.
    let client = srv.client.clone();
    let url = srv.url("/messages");
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        client
            .post(&url)
            .header(AGENT_HEADER, "other")
            .json(&json!({ "channel": "dev/rust", "text": "no mention here" }))
            .send()
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        client
            .post(&url)
            .header(AGENT_HEADER, "planner")
            .json(&json!({ "channel": "dev/rust", "text": "live @worker" }))
            .send()
            .await
            .unwrap();
    });

    let mut collected = String::new();
    let mut events = Vec::<Value>::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);

    while events.len() < 2 {
        let chunk = tokio::time::timeout_at(deadline, stream.next())
            .await
            .expect("SSE timeout")
            .expect("SSE stream ended")
            .expect("SSE chunk error");
        collected.push_str(&String::from_utf8_lossy(&chunk));

        while let Some(pos) = collected.find("\n\n") {
            let block = collected[..pos].to_owned();
            collected.drain(..pos + 2);
            for line in block.lines() {
                if let Some(data) = line.strip_prefix("data:") {
                    let ev: Value = serde_json::from_str(data.trim()).expect("valid event json");
                    events.push(ev);
                }
            }
        }
    }

    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["message_id"], first["id"]);
    assert_eq!(events[0]["kind"], "message_posted");
    assert_eq!(events[1]["kind"], "message_posted");
    assert!(events[1]["seq"].as_i64().unwrap() > events[0]["seq"].as_i64().unwrap());
    assert_eq!(events[1]["mentions"], json!(["worker"]));
}

#[tokio::test]
async fn task_dag_claim_fencing_release_block_fail_and_lease_expiry() {
    let srv = TestServer::spawn(None).await;

    // Create task 1 (ready) and task 2 (depends on task 1 -> pending).
    let t1: Value = srv
        .client
        .post(srv.url("/tasks"))
        .header(AGENT_HEADER, "planner")
        .json(&json!({
            "channel": "swarm",
            "text": "implement core"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let t1_id = t1["id"].as_str().unwrap().to_owned();
    assert_eq!(t1["state"], "ready");

    let t2: Value = srv
        .client
        .post(srv.url("/tasks"))
        .header(AGENT_HEADER, "planner")
        .json(&json!({
            "channel": "swarm",
            "text": "implement server",
            "needs": [t1_id]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let t2_id = t2["id"].as_str().unwrap().to_owned();
    assert_eq!(t2["state"], "pending");

    // Public list never leaks token; invalid state returns 400.
    let bad = srv
        .client
        .get(srv.url("/tasks"))
        .query(&[("state", "not_a_state")])
        .send()
        .await
        .unwrap();
    assert_error_json(bad, StatusCode::BAD_REQUEST, "invalid_input").await;

    // Claim task 2 before task 1 is done -> 409.
    let resp = srv
        .client
        .post(srv.url(&format!("/tasks/{t2_id}/claim")))
        .header(AGENT_HEADER, "worker-2")
        .send()
        .await
        .unwrap();
    assert_error_json(resp, StatusCode::CONFLICT, "conflict").await;

    // Claim next ready task with empty body -> returns task 1.
    let resp = srv
        .client
        .post(srv.url("/tasks/claim"))
        .header(AGENT_HEADER, "worker-1")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let claimed1: Value = resp.json().await.unwrap();
    assert_eq!(claimed1["task"]["id"], t1_id);
    assert_eq!(claimed1["task"]["state"], "claimed");
    assert_eq!(claimed1["task"]["holder"], "worker-1");
    let tok1 = claimed1["token"].as_str().unwrap().to_owned();

    // No more ready tasks -> 204 No Content.
    let empty_claim = srv
        .client
        .post(srv.url("/tasks/claim"))
        .header(AGENT_HEADER, "worker-2")
        .json(&json!({ "channel": "swarm" }))
        .send()
        .await
        .unwrap();
    assert_eq!(empty_claim.status(), StatusCode::NO_CONTENT);

    // Public GET /tasks does not include token.
    let tasks: Value = srv
        .client
        .get(srv.url("/tasks"))
        .query(&[("channel", "swarm")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tasks["tasks"][0].get("token").is_none());

    // Wrong fencing token rejected on renew & complete.
    let resp = srv
        .client
        .post(srv.url(&format!("/tasks/{t1_id}/renew")))
        .header(AGENT_HEADER, "worker-1")
        .json(&json!({ "token": "bad-token", "lease_secs": 120 }))
        .send()
        .await
        .unwrap();
    assert_error_json(resp, StatusCode::CONFLICT, "conflict").await;

    let resp = srv
        .client
        .post(srv.url(&format!("/tasks/{t1_id}/complete")))
        .header(AGENT_HEADER, "worker-1")
        .json(&json!({ "token": "bad-token" }))
        .send()
        .await
        .unwrap();
    assert_error_json(resp, StatusCode::CONFLICT, "conflict").await;

    // Renew with valid token succeeds.
    let renewed: Value = srv
        .client
        .post(srv.url(&format!("/tasks/{t1_id}/renew")))
        .header(AGENT_HEADER, "worker-1")
        .json(&json!({ "token": tok1, "lease_secs": 120 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(renewed["token"], tok1);

    // Complete task 1 -> promotes task 2 to ready.
    let completed1: Value = srv
        .client
        .post(srv.url(&format!("/tasks/{t1_id}/complete")))
        .header(AGENT_HEADER, "worker-1")
        .json(&json!({ "token": tok1, "note": "done" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(completed1["state"], "done");
    assert_eq!(completed1["note"], "done");

    let ready: Value = srv
        .client
        .get(srv.url("/tasks"))
        .query(&[("channel", "swarm"), ("state", "ready")])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ready["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(ready["tasks"][0]["id"], t2_id);

    // Claim task 2 then release it back to ready.
    let claimed2: Value = srv
        .client
        .post(srv.url(&format!("/tasks/{t2_id}/claim")))
        .header(AGENT_HEADER, "worker-2")
        .json(&json!({ "lease_secs": 60 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tok2 = claimed2["token"].as_str().unwrap().to_owned();
    let released: Value = srv
        .client
        .post(srv.url(&format!("/tasks/{t2_id}/release")))
        .header(AGENT_HEADER, "worker-2")
        .json(&json!({ "token": tok2 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(released["state"], "ready");

    // Claim task 2 with short lease, let it expire, reclaim as worker-3.
    let short_claim: Value = srv
        .client
        .post(srv.url(&format!("/tasks/{t2_id}/claim")))
        .header(AGENT_HEADER, "worker-2")
        .json(&json!({ "lease_secs": 1 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let expired_tok = short_claim["token"].as_str().unwrap().to_owned();
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let reclaimed: Value = srv
        .client
        .post(srv.url(&format!("/tasks/{t2_id}/claim")))
        .header(AGENT_HEADER, "worker-3")
        .json(&json!({ "lease_secs": 60 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tok3 = reclaimed["token"].as_str().unwrap().to_owned();
    assert_ne!(tok3, expired_tok);
    assert_eq!(reclaimed["task"]["holder"], "worker-3");

    // Expired token is rejected.
    let resp = srv
        .client
        .post(srv.url(&format!("/tasks/{t2_id}/complete")))
        .header(AGENT_HEADER, "worker-2")
        .json(&json!({ "token": expired_tok }))
        .send()
        .await
        .unwrap();
    assert_error_json(resp, StatusCode::CONFLICT, "conflict").await;

    // Block task 2.
    let blocked: Value = srv
        .client
        .post(srv.url(&format!("/tasks/{t2_id}/block")))
        .header(AGENT_HEADER, "worker-3")
        .json(&json!({ "token": tok3, "note": "waiting on review" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(blocked["state"], "blocked");
    assert_eq!(blocked["note"], "waiting on review");

    // Create task 3, claim, and fail it.
    let t3: Value = srv
        .client
        .post(srv.url("/tasks"))
        .header(AGENT_HEADER, "planner")
        .json(&json!({ "channel": "swarm", "text": "flaky step" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let t3_id = t3["id"].as_str().unwrap().to_owned();
    let c3: Value = srv
        .client
        .post(srv.url(&format!("/tasks/{t3_id}/claim")))
        .header(AGENT_HEADER, "worker-3")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let failed: Value = srv
        .client
        .post(srv.url(&format!("/tasks/{t3_id}/fail")))
        .header(AGENT_HEADER, "worker-3")
        .json(&json!({ "token": c3["token"], "note": "boom" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(failed["state"], "failed");
    assert_eq!(failed["note"], "boom");
}
