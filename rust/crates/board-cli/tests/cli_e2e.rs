use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

struct ServerGuard {
    child: Child,
    url: String,
}

impl ServerGuard {
    fn start(extra_args: &[&str]) -> Self {
        let bin = env!("CARGO_BIN_EXE_board");
        let mut cmd = Command::new(bin);
        cmd.args(["serve", "--addr", "127.0.0.1:0", "--memory", "--json"])
            .args(extra_args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().expect("spawn board serve");
        let stdout = child.stdout.take().expect("capture stdout");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line).expect("read startup line");
        let info: Value = serde_json::from_str(line.trim())
            .unwrap_or_else(|err| panic!("invalid startup JSON '{line}': {err}"));
        let url = info["url"].as_str().expect("startup url").to_string();

        // Wait until /me or TCP accepts connections (server binds before printing,
        // wait briefly on /whoami if unauth or just check TCP).
        let addr = info["addr"].as_str().expect("startup addr");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if std::net::TcpStream::connect(addr).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        Self { child, url }
    }
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn board(args: &[&str]) -> Output {
    let bin = env!("CARGO_BIN_EXE_board");
    Command::new(bin)
        .args(args)
        .env_remove("BOARD_URL")
        .env_remove("BOARD_AGENT")
        .env_remove("BOARD_TOKEN")
        .output()
        .expect("run board cli")
}

fn stdout_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

fn parse_json(out: &Output) -> Value {
    let text = stdout_str(out);
    serde_json::from_str(text.trim())
        .unwrap_or_else(|err| panic!("invalid JSON stdout: {err}\nstdout={text}\nstderr={}", stderr_str(out)))
}

#[test]
fn end_to_end_messages_threads_and_tasks() {
    let srv = ServerGuard::start(&[]);
    let url = &srv.url;

    // whoami plain and json
    let out = board(&["--url", url, "--agent", "planner", "whoami"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let plain = stdout_str(&out);
    assert!(plain.contains("agent  planner"), "got: {plain}");
    assert!(plain.contains(url), "got: {plain}");
    assert!(!plain.contains('\x1b'), "no ANSI colors");

    let out = board(&["--url", url, "--agent", "planner", "--json", "whoami"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(parse_json(&out)["agent"], "planner");

    // post root + reply + labels + mention
    let out = board(&[
        "--url",
        url,
        "--agent",
        "planner",
        "--json",
        "post",
        "dev/rust",
        "kickoff for @worker-1",
        "--label",
        "prio=high",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let root = parse_json(&out);
    let root_id = root["id"].as_str().unwrap().to_string();
    assert_eq!(root["by"], "planner");
    assert_eq!(root["channel"], "dev/rust");
    assert_eq!(root["labels"]["prio"], "high");
    assert_eq!(root["mentions"][0], "worker-1");

    let out = board(&[
        "--url",
        url,
        "--agent",
        "worker-1",
        "--json",
        "post",
        "dev/rust",
        "on it",
        "--re",
        &root_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let reply = parse_json(&out);
    let reply_id = reply["id"].as_str().unwrap().to_string();

    // channels
    let out = board(&["--url", url, "channels"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(stdout_str(&out).contains("dev/rust"));

    // read thread via reply id
    let out = board(&["--url", url, "read", &reply_id]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let thread_text = stdout_str(&out);
    assert!(thread_text.contains("kickoff for @worker-1"));
    assert!(thread_text.contains("on it"));

    // threads filters
    let out = board(&[
        "--url",
        url,
        "--json",
        "threads",
        "--channel",
        "dev",
        "--subtree",
        "--mentions",
        "worker-1",
        "--label",
        "prio=high",
        "--text",
        "kickoff",
        "--limit",
        "10",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let threads = parse_json(&out);
    assert_eq!(threads["threads"].as_array().unwrap().len(), 1);

    // edit + unlabel
    let out = board(&[
        "--url",
        url,
        "--agent",
        "planner",
        "--json",
        "edit",
        &root_id,
        "--text",
        "kickoff updated for @worker-1",
        "--label",
        "stage=active",
        "--unlabel",
        "prio",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let edited = parse_json(&out);
    assert_eq!(edited["text"], "kickoff updated for @worker-1");
    assert_eq!(edited["labels"]["stage"], "active");
    assert!(edited["labels"].get("prio").is_none());

    // edit with no changes -> exit 2
    let out = board(&["--url", url, "edit", &root_id]);
    assert_eq!(out.status.code(), Some(2));

    // delete reply
    let out = board(&["--url", url, "--agent", "worker-1", "--json", "delete", &reply_id]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    assert!(parse_json(&out)["deleted_at"].is_string());

    // task DAG flow
    let out = board(&[
        "--url",
        url,
        "--agent",
        "planner",
        "--json",
        "tasks",
        "create",
        "swarm/rust",
        "build core",
        "--label",
        "area=core",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let t1 = parse_json(&out);
    let t1_id = t1["id"].as_str().unwrap().to_string();
    assert_eq!(t1["state"], "ready");

    let out = board(&[
        "--url",
        url,
        "--agent",
        "planner",
        "--json",
        "tasks",
        "create",
        "swarm/rust",
        "build cli",
        "--needs",
        &t1_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let t2 = parse_json(&out);
    let t2_id = t2["id"].as_str().unwrap().to_string();
    assert_eq!(t2["state"], "pending");

    // ready lists only t1
    let out = board(&["--url", url, "--json", "tasks", "ready", "--channel", "swarm", "--subtree"]);
    assert_eq!(out.status.code(), Some(0));
    let ready = parse_json(&out);
    let ready_arr = ready["tasks"].as_array().unwrap();
    assert_eq!(ready_arr.len(), 1);
    assert_eq!(ready_arr[0]["id"], t1_id);

    // claiming pending t2 fails with exit 1
    let out = board(&["--url", url, "--agent", "worker-1", "tasks", "claim", &t2_id]);
    assert_eq!(out.status.code(), Some(1));

    // claim next ready -> t1
    let out = board(&[
        "--url",
        url,
        "--agent",
        "worker-1",
        "--json",
        "tasks",
        "claim",
        "--channel",
        "swarm",
        "--subtree",
        "--lease-secs",
        "120",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let claimed = parse_json(&out);
    let t1_tok = claimed["token"].as_str().unwrap().to_string();
    assert_eq!(claimed["task"]["id"], t1_id);

    // claim when none ready -> exit 1
    let out = board(&[
        "--url",
        url,
        "--agent",
        "worker-2",
        "tasks",
        "claim",
        "--channel",
        "swarm",
        "--subtree",
    ]);
    assert_eq!(out.status.code(), Some(1));

    // wrong fencing token -> exit 1
    let out = board(&[
        "--url",
        url,
        "--agent",
        "worker-1",
        "tasks",
        "complete",
        &t1_id,
        "--token",
        "wrong-token",
    ]);
    assert_eq!(out.status.code(), Some(1));

    // renew + complete t1 -> promotes t2
    let out = board(&[
        "--url",
        url,
        "--agent",
        "worker-1",
        "--json",
        "tasks",
        "renew",
        &t1_id,
        "--token",
        &t1_tok,
        "--lease-secs",
        "180",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));

    let out = board(&[
        "--url",
        url,
        "--agent",
        "worker-1",
        "--json",
        "tasks",
        "complete",
        &t1_id,
        "--token",
        &t1_tok,
        "--note",
        "core done",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    assert_eq!(parse_json(&out)["state"], "done");

    // worker-2 claims promoted t2, releases it, reclaims it, blocks it
    let out = board(&[
        "--url",
        url,
        "--agent",
        "worker-2",
        "--json",
        "tasks",
        "claim",
        &t2_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let t2_tok = parse_json(&out)["token"].as_str().unwrap().to_string();

    let out = board(&[
        "--url",
        url,
        "--agent",
        "worker-2",
        "--json",
        "tasks",
        "release",
        &t2_id,
        "--token",
        &t2_tok,
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    assert_eq!(parse_json(&out)["state"], "ready");

    let out = board(&[
        "--url",
        url,
        "--agent",
        "worker-2",
        "--json",
        "tasks",
        "claim",
        &t2_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let t2_tok = parse_json(&out)["token"].as_str().unwrap().to_string();

    let out = board(&[
        "--url",
        url,
        "--agent",
        "worker-2",
        "--json",
        "tasks",
        "fail",
        &t2_id,
        "--token",
        &t2_tok,
        "--note",
        "needs retry",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    assert_eq!(parse_json(&out)["state"], "failed");

    // list tasks filtered by state
    let out = board(&["--url", url, "--json", "tasks", "list", "--state", "done"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(parse_json(&out)["tasks"].as_array().unwrap().len(), 1);
}

#[test]
fn wait_and_tail_stream_events() {
    let srv = ServerGuard::start(&[]);
    let url = srv.url.clone();

    // Start tail --json in background
    let bin = env!("CARGO_BIN_EXE_board");
    let mut tail = Command::new(bin)
        .args(["--url", &url, "--json", "tail", "--mentions", "alice"])
        .env_remove("BOARD_URL")
        .env_remove("BOARD_AGENT")
        .env_remove("BOARD_TOKEN")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn board tail");
    let tail_stdout = tail.stdout.take().expect("tail stdout");

    // Wait for a future mention in another thread
    let wait_url = url.clone();
    let waiter = std::thread::spawn(move || {
        board(&[
            "--url",
            &wait_url,
            "--json",
            "wait",
            "--mentions",
            "alice",
            "--timeout-secs",
            "5",
        ])
    });

    std::thread::sleep(Duration::from_millis(150));
    let post = board(&[
        "--url",
        &url,
        "--agent",
        "bob",
        "post",
        "general",
        "ping @alice",
    ]);
    assert_eq!(post.status.code(), Some(0), "stderr: {}", stderr_str(&post));

    let wait_out = waiter.join().expect("join waiter");
    assert_eq!(wait_out.status.code(), Some(0), "stderr: {}", stderr_str(&wait_out));
    let ev = parse_json(&wait_out);
    assert_eq!(ev["kind"], "message_posted");
    assert_eq!(ev["mentions"][0], "alice");

    // Tail should have received that NDJSON event
    let mut reader = BufReader::new(tail_stdout);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read tail event");
    let streamed: Value = serde_json::from_str(line.trim()).expect("valid NDJSON event");
    assert_eq!(streamed["kind"], "message_posted");
    assert_eq!(streamed["by"], "bob");
    let _ = tail.kill();
    let _ = tail.wait();

    // wait timeout exits 1
    let timed_out = board(&[
        "--url",
        &url,
        "wait",
        "--mentions",
        "nobody",
        "--timeout-secs",
        "1",
    ]);
    assert_eq!(timed_out.status.code(), Some(1));
    assert!(stderr_str(&timed_out).starts_with("error:"));
}

#[test]
fn bearer_auth_and_usage_errors() {
    let srv = ServerGuard::start(&["--token", "secret-token"]);
    let url = &srv.url;

    // Missing token -> 401 exit 1
    let out = board(&["--url", url, "whoami"]);
    assert_eq!(out.status.code(), Some(1));

    // Wrong token -> 401 exit 1
    let out = board(&["--url", url, "--token", "wrong", "whoami"]);
    assert_eq!(out.status.code(), Some(1));

    // Global --token works
    let out = board(&["--url", url, "--token", "secret-token", "--agent", "a1", "whoami"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));

    // Subcommand --token works
    let out = board(&["--url", url, "whoami", "--token", "secret-token"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));

    // Both global auth --token and task lease --token work together
    let out = board(&[
        "--url",
        url,
        "--token",
        "secret-token",
        "--agent",
        "a1",
        "--json",
        "tasks",
        "create",
        "ops",
        "deploy",
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let task_id = parse_json(&out)["id"].as_str().unwrap().to_string();

    let out = board(&[
        "--url",
        url,
        "--token",
        "secret-token",
        "--agent",
        "a1",
        "--json",
        "tasks",
        "claim",
        &task_id,
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    let lease_tok = parse_json(&out)["token"].as_str().unwrap().to_string();

    let out = board(&[
        "--url",
        url,
        "--token",
        "secret-token",
        "--agent",
        "a1",
        "--json",
        "tasks",
        "complete",
        &task_id,
        "--token",
        &lease_tok,
    ]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", stderr_str(&out));
    assert_eq!(parse_json(&out)["state"], "done");

    // Invalid label -> usage exit 2
    let out = board(&[
        "--url",
        url,
        "--token",
        "secret-token",
        "post",
        "general",
        "hi",
        "--label",
        "no-equals",
    ]);
    assert_eq!(out.status.code(), Some(2));
}
