use std::collections::BTreeMap;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;

use board_core::{
    channel_matches, normalize_channel, BoardError, BoardStore, ClaimTaskInput, CreateTaskInput,
    EditMessageInput, EventFilter, EventKind, PostMessageInput, TaskFilter, TaskState,
    ThreadFilter,
};
use uuid::Uuid;

fn labels(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn channels_normalize_validate_and_auto_create() {
    let store = BoardStore::open_in_memory().unwrap();
    assert!(store.list_channels().unwrap().is_empty());

    let ch = store.create_channel(" /Dev/Rust/ ", "planner").unwrap();
    assert_eq!(ch.path, "dev/rust");

    // Idempotent creation does not emit a duplicate channel_created event.
    let ch2 = store.create_channel("dev/rust", "planner").unwrap();
    assert_eq!(ch, ch2);

    let events = store.list_events(0, EventFilter::default(), 50).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, EventKind::ChannelCreated);

    // Invalid paths rejected.
    for bad in ["", "   ", "a//b", "../secret", "dev/.", "-bad", "dev/has space"] {
        assert!(normalize_channel(bad).is_err(), "expected error for {bad:?}");
        assert!(matches!(
            store.create_channel(bad, "planner"),
            Err(BoardError::InvalidInput(_))
        ));
    }

    assert!(channel_matches("dev/rust", "dev", true));
    assert!(channel_matches("dev", "dev", true));
    assert!(!channel_matches("devops", "dev", true));
    assert!(!channel_matches("dev/rust", "dev", false));

    // Posting auto-creates missing channel.
    store
        .post_message(PostMessageInput {
            channel: "ops/deploys".into(),
            text: "hello".into(),
            re: None,
            labels: BTreeMap::new(),
            by: "bot".into(),
        })
        .unwrap();

    let paths: Vec<String> = store
        .list_channels()
        .unwrap()
        .into_iter()
        .map(|c| c.path)
        .collect();
    assert_eq!(paths, vec!["dev/rust", "ops/deploys"]);
}

#[test]
fn file_backed_store_persists_across_reopen() {
    let path = std::env::temp_dir().join(format!("board-core-test-{}.db", Uuid::new_v4()));
    let msg_id = {
        let store = BoardStore::open(&path).unwrap();
        let msg = store
            .post_message(PostMessageInput {
                channel: "general".into(),
                text: "persisted hello @worker-1".into(),
                re: None,
                labels: labels(&[("env", "test")]),
                by: "planner".into(),
            })
            .unwrap();
        msg.id
    };

    let reopened = BoardStore::open(&path).unwrap();
    let msg = reopened.get_message(&msg_id).unwrap();
    assert_eq!(msg.text, "persisted hello @worker-1");
    assert_eq!(msg.mentions, vec!["worker-1"]);
    assert_eq!(msg.labels.get("env").map(String::as_str), Some("test"));

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn threads_mentions_edit_and_soft_delete() {
    let store = BoardStore::open_in_memory().unwrap();
    let root = store
        .post_message(PostMessageInput {
            channel: "dev/rust".into(),
            text: "Kickoff for @Worker-1 and @worker-2 (not foo@bar.com)".into(),
            re: None,
            labels: labels(&[("area", "core"), ("prio", "high")]),
            by: "planner".into(),
        })
        .unwrap();
    assert_eq!(root.mentions, vec!["worker-1", "worker-2"]);

    let reply1 = store
        .post_message(PostMessageInput {
            channel: "dev/rust".into(),
            text: "Taking a look @planner".into(),
            re: Some(root.id.clone()),
            labels: BTreeMap::new(),
            by: "worker-1".into(),
        })
        .unwrap();
    assert_eq!(reply1.re.as_deref(), Some(root.id.as_str()));

    // Replying to a reply flattens to the root thread.
    let reply2 = store
        .post_message(PostMessageInput {
            channel: "dev/rust".into(),
            text: "Agreed".into(),
            re: Some(reply1.id.clone()),
            labels: BTreeMap::new(),
            by: "worker-2".into(),
        })
        .unwrap();
    assert_eq!(reply2.re.as_deref(), Some(root.id.as_str()));

    // Replying with a wrong channel is rejected.
    let wrong_ch = store.post_message(PostMessageInput {
        channel: "other".into(),
        text: "wrong".into(),
        re: Some(root.id.clone()),
        labels: BTreeMap::new(),
        by: "worker-2".into(),
    });
    assert!(matches!(wrong_ch, Err(BoardError::InvalidInput(_))));

    // get_thread works with either root or reply ID.
    let thread = store.get_thread(&reply2.id).unwrap();
    assert_eq!(thread.root.id, root.id);
    assert_eq!(thread.replies.len(), 2);

    // Edit updates text, re-extracts mentions, sets & unsets labels.
    let edited = store
        .edit_message(
            &root.id,
            EditMessageInput {
                text: Some("Updated kickoff for @verifier!".into()),
                set_labels: labels(&[("prio", "urgent"), ("phase", "review")]),
                unset_labels: vec!["area".into()],
            },
            "planner",
        )
        .unwrap();
    assert_eq!(edited.mentions, vec!["verifier"]);
    assert_eq!(
        edited.labels,
        labels(&[("prio", "urgent"), ("phase", "review")])
    );

    // Soft-delete reply1: clears text/mentions, idempotent, cannot edit afterward.
    let deleted = store.delete_message(&reply1.id, "worker-1").unwrap();
    assert!(deleted.deleted_at.is_some());
    assert_eq!(deleted.text, "");
    assert!(deleted.mentions.is_empty());

    let deleted_again = store.delete_message(&reply1.id, "worker-1").unwrap();
    assert_eq!(deleted.deleted_at, deleted_again.deleted_at);

    assert!(matches!(
        store.edit_message(
            &reply1.id,
            EditMessageInput {
                text: Some("resurrect".into()),
                ..Default::default()
            },
            "worker-1"
        ),
        Err(BoardError::Conflict(_))
    ));

    // Thread summary reply_count excludes soft-deleted reply.
    let list = store
        .list_threads(ThreadFilter {
            channel: Some("dev".into()),
            subtree: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].reply_count, 1);
}

#[test]
fn thread_filters_and_pagination() {
    let store = BoardStore::open_in_memory().unwrap();

    let m1 = store
        .post_message(PostMessageInput {
            channel: "dev".into(),
            text: "root dev 100% done @alpha".into(),
            re: None,
            labels: labels(&[("kind", "note")]),
            by: "alice".into(),
        })
        .unwrap();
    thread::sleep(Duration::from_millis(5));
    let m2 = store
        .post_message(PostMessageInput {
            channel: "dev/rust".into(),
            text: "rust parser @beta".into(),
            re: None,
            labels: labels(&[("kind", "rfc"), ("lang", "rs")]),
            by: "bob".into(),
        })
        .unwrap();
    thread::sleep(Duration::from_millis(5));
    let m3 = store
        .post_message(PostMessageInput {
            channel: "devops".into(),
            text: "deploy checklist @alpha".into(),
            re: None,
            labels: labels(&[("kind", "note")]),
            by: "alice".into(),
        })
        .unwrap();

    // Exact vs subtree channel filter (dev must not match devops).
    let exact = store
        .list_threads(ThreadFilter {
            channel: Some("dev".into()),
            subtree: false,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ids(&exact), vec![m1.id.as_str()]);

    let subtree = store
        .list_threads(ThreadFilter {
            channel: Some("dev".into()),
            subtree: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ids(&subtree), vec![m2.id.as_str(), m1.id.as_str()]);

    // by + mentions.
    let by_alice = store
        .list_threads(ThreadFilter {
            by: Some("ALICE".into()),
            mentions: Some("@alpha".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ids(&by_alice), vec![m3.id.as_str(), m1.id.as_str()]);

    // label key+value and key-only.
    let label_kv = store
        .list_threads(ThreadFilter {
            label: Some(("kind".into(), Some("rfc".into()))),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ids(&label_kv), vec![m2.id.as_str()]);

    let label_key = store
        .list_threads(ThreadFilter {
            label: Some(("lang".into(), None)),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ids(&label_key), vec![m2.id.as_str()]);

    // LIKE wildcard escaping (`100%` matches literally).
    let text_match = store
        .list_threads(ThreadFilter {
            text: Some("100%".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ids(&text_match), vec![m1.id.as_str()]);

    // Pagination using message ID cursor.
    let older = store
        .list_threads(ThreadFilter {
            before: Some(m3.id.clone()),
            limit: Some(1),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ids(&older), vec![m2.id.as_str()]);

    let newer = store
        .list_threads(ThreadFilter {
            after: Some(m1.id.clone()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ids(&newer), vec![m3.id.as_str(), m2.id.as_str()]);
}

#[test]
fn events_stream_in_order_and_never_leak_tokens() {
    let store = BoardStore::open_in_memory().unwrap();
    let mut rx = store.subscribe();

    let task = store
        .create_task(CreateTaskInput {
            channel: "swarm/run-1".into(),
            text: "build crate @worker-1".into(),
            needs: vec![],
            labels: BTreeMap::new(),
            by: "planner".into(),
        })
        .unwrap();

    let claimed = store
        .claim_task(ClaimTaskInput {
            task_id: Some(task.id.clone()),
            holder: "worker-1".into(),
            lease_secs: 60,
            ..Default::default()
        })
        .unwrap()
        .unwrap();
    let secret = claimed.token.clone();
    assert!(!secret.is_empty());

    // Live broadcast order matches sequential seqs.
    let e1 = rx.try_recv().unwrap();
    let e2 = rx.try_recv().unwrap();
    let e3 = rx.try_recv().unwrap();
    assert_eq!((e1.seq, e1.kind), (1, EventKind::ChannelCreated));
    assert_eq!((e2.seq, e2.kind), (2, EventKind::TaskCreated));
    assert_eq!((e3.seq, e3.kind), (3, EventKind::TaskClaimed));

    // Filter events by subtree & mention.
    let filtered = store
        .list_events(
            1,
            EventFilter {
                channel: Some("swarm".into()),
                subtree: true,
                mentions: Some("worker-1".into()),
            },
            10,
        )
        .unwrap();
    assert_eq!(filtered.len(), 2);

    // Ensure fencing token never appears in any public structure or event payload.
    let all_events = store.list_events(0, EventFilter::default(), 50).unwrap();
    assert!(!serde_json::to_string(&all_events).unwrap().contains(&secret));
    let all_tasks = store.list_tasks(TaskFilter::default()).unwrap();
    assert!(!serde_json::to_string(&all_tasks).unwrap().contains(&secret));
    let thread = store.get_thread(&task.id).unwrap();
    assert!(!serde_json::to_string(&thread).unwrap().contains(&secret));
}

#[test]
fn task_dag_diamond_promotion() {
    let store = BoardStore::open_in_memory().unwrap();

    let a = store
        .create_task(CreateTaskInput {
            channel: "swarm".into(),
            text: "Task A".into(),
            needs: vec![],
            labels: BTreeMap::new(),
            by: "planner".into(),
        })
        .unwrap();
    let b = store
        .create_task(CreateTaskInput {
            channel: "swarm".into(),
            text: "Task B".into(),
            needs: vec![],
            labels: BTreeMap::new(),
            by: "planner".into(),
        })
        .unwrap();
    let c = store
        .create_task(CreateTaskInput {
            channel: "swarm".into(),
            text: "Task C (join) @worker-3".into(),
            needs: vec![a.id.clone(), b.id.clone(), a.id.clone()],
            labels: BTreeMap::new(),
            by: "planner".into(),
        })
        .unwrap();

    assert_eq!(a.state, TaskState::Ready);
    assert_eq!(b.state, TaskState::Ready);
    assert_eq!(c.state, TaskState::Pending);
    assert_eq!(c.needs, vec![a.id.clone(), b.id.clone()]);

    // Cannot create task depending on unknown task.
    assert!(matches!(
        store.create_task(CreateTaskInput {
            channel: "swarm".into(),
            text: "bad".into(),
            needs: vec!["m_missing".into()],
            labels: BTreeMap::new(),
            by: "planner".into(),
        }),
        Err(BoardError::NotFound(_))
    ));

    // Cannot claim pending task C yet.
    assert!(matches!(
        store.claim_task(ClaimTaskInput {
            task_id: Some(c.id.clone()),
            holder: "worker-3".into(),
            lease_secs: 60,
            ..Default::default()
        }),
        Err(BoardError::Conflict(_))
    ));

    // Claim and complete A -> C must stay pending (B still not done).
    let claim_a = store
        .claim_task(ClaimTaskInput {
            task_id: Some(a.id.clone()),
            holder: "worker-1".into(),
            lease_secs: 60,
            ..Default::default()
        })
        .unwrap()
        .unwrap();
    store
        .complete_task(&a.id, &claim_a.token, Some("A finished".into()), "worker-1")
        .unwrap();
    assert_eq!(store.get_task(&c.id).unwrap().state, TaskState::Pending);

    // Note was posted as a reply in task A's thread.
    let thread_a = store.get_thread(&a.id).unwrap();
    assert_eq!(thread_a.replies.len(), 1);
    assert_eq!(thread_a.replies[0].text, "A finished");

    // Claim next ready (must be B) and complete -> C promotes to ready!
    let claim_b = store
        .claim_task(ClaimTaskInput {
            channel: Some("swarm".into()),
            holder: "worker-2".into(),
            lease_secs: 60,
            ..Default::default()
        })
        .unwrap()
        .unwrap();
    assert_eq!(claim_b.task.id, b.id);
    store
        .complete_task(&b.id, &claim_b.token, None, "worker-2")
        .unwrap();
    assert_eq!(store.get_task(&c.id).unwrap().state, TaskState::Ready);

    // New task depending on already-done A starts `ready`.
    let d = store
        .create_task(CreateTaskInput {
            channel: "swarm".into(),
            text: "Task D".into(),
            needs: vec![a.id.clone()],
            labels: BTreeMap::new(),
            by: "planner".into(),
        })
        .unwrap();
    assert_eq!(d.state, TaskState::Ready);

    // Verify TaskPromoted event was emitted for C.
    let promoted = store
        .list_events(0, EventFilter::default(), 100)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == EventKind::TaskPromoted)
        .collect::<Vec<_>>();
    assert_eq!(promoted.len(), 1);
    assert_eq!(promoted[0].message_id.as_deref(), Some(c.id.as_str()));
    assert_eq!(promoted[0].mentions, vec!["worker-3"]);
}

#[test]
fn fencing_tokens_renew_fail_block_release() {
    let store = BoardStore::open_in_memory().unwrap();
    let t = store
        .create_task(CreateTaskInput {
            channel: "swarm".into(),
            text: "fenced work".into(),
            needs: vec![],
            labels: BTreeMap::new(),
            by: "planner".into(),
        })
        .unwrap();

    let c1 = store
        .claim_task(ClaimTaskInput {
            task_id: Some(t.id.clone()),
            holder: "w1".into(),
            lease_secs: 30,
            ..Default::default()
        })
        .unwrap()
        .unwrap();

    // Wrong token rejected on every mutating operation.
    assert!(matches!(
        store.renew_task(&t.id, "wrong", 30, "w1"),
        Err(BoardError::Conflict(_))
    ));
    assert!(matches!(
        store.complete_task(&t.id, "wrong", None, "w1"),
        Err(BoardError::Conflict(_))
    ));
    assert!(matches!(
        store.fail_task(&t.id, "wrong", None, "w1"),
        Err(BoardError::Conflict(_))
    ));
    assert!(matches!(
        store.block_task(&t.id, "wrong", None, "w1"),
        Err(BoardError::Conflict(_))
    ));
    assert!(matches!(
        store.release_task(&t.id, "wrong", "w1"),
        Err(BoardError::Conflict(_))
    ));

    // Renew extends expiry and keeps same token.
    let renewed = store.renew_task(&t.id, &c1.token, 120, "w1").unwrap();
    assert_eq!(renewed.token, c1.token);
    assert!(renewed.expires_at > c1.expires_at);

    // Release returns task to ready and invalidates c1's token.
    let released = store.release_task(&t.id, &c1.token, "w1").unwrap();
    assert_eq!(released.state, TaskState::Ready);
    assert!(released.holder.is_none());
    assert!(matches!(
        store.complete_task(&t.id, &c1.token, None, "w1"),
        Err(BoardError::Conflict(_))
    ));

    // Reclaim and block.
    let c2 = store
        .claim_task(ClaimTaskInput {
            task_id: Some(t.id.clone()),
            holder: "w2".into(),
            lease_secs: 30,
            ..Default::default()
        })
        .unwrap()
        .unwrap();
    let blocked = store
        .block_task(&t.id, &c2.token, Some("waiting on API".into()), "w2")
        .unwrap();
    assert_eq!(blocked.state, TaskState::Blocked);
    assert_eq!(blocked.note.as_deref(), Some("waiting on API"));

    // Fail path on a separate task.
    let t2 = store
        .create_task(CreateTaskInput {
            channel: "swarm".into(),
            text: "will fail".into(),
            needs: vec![],
            labels: BTreeMap::new(),
            by: "planner".into(),
        })
        .unwrap();
    let c3 = store
        .claim_task(ClaimTaskInput {
            task_id: Some(t2.id.clone()),
            holder: "w3".into(),
            lease_secs: 30,
            ..Default::default()
        })
        .unwrap()
        .unwrap();
    let failed = store
        .fail_task(&t2.id, &c3.token, Some("boom".into()), "w3")
        .unwrap();
    assert_eq!(failed.state, TaskState::Failed);
    assert_eq!(failed.note.as_deref(), Some("boom"));
}

#[test]
fn expired_lease_auto_reclaims_and_rejects_old_token() {
    let store = BoardStore::open_in_memory().unwrap();
    let task = store
        .create_task(CreateTaskInput {
            channel: "swarm".into(),
            text: "short lease task".into(),
            needs: vec![],
            labels: BTreeMap::new(),
            by: "planner".into(),
        })
        .unwrap();

    let first = store
        .claim_task(ClaimTaskInput {
            task_id: Some(task.id.clone()),
            holder: "worker-1".into(),
            lease_secs: 1,
            ..Default::default()
        })
        .unwrap()
        .unwrap();

    thread::sleep(Duration::from_millis(1150));

    // Old token fails immediately because lease expired.
    assert!(matches!(
        store.complete_task(&task.id, &first.token, None, "worker-1"),
        Err(BoardError::Conflict(_))
    ));
    assert!(matches!(
        store.renew_task(&task.id, &first.token, 60, "worker-1"),
        Err(BoardError::Conflict(_))
    ));

    // Worker-2 atomically reclaims expired lease and receives a new token.
    let second = store
        .claim_task(ClaimTaskInput {
            task_id: Some(task.id.clone()),
            holder: "worker-2".into(),
            lease_secs: 60,
            ..Default::default()
        })
        .unwrap()
        .unwrap();
    assert_ne!(second.token, first.token);
    assert_eq!(second.task.holder.as_deref(), Some("worker-2"));

    // Old token still rejected after reclaim.
    assert!(matches!(
        store.complete_task(&task.id, &first.token, None, "worker-1"),
        Err(BoardError::Conflict(_))
    ));

    // New token succeeds.
    let done = store
        .complete_task(&task.id, &second.token, Some("recovered".into()), "worker-2")
        .unwrap();
    assert_eq!(done.state, TaskState::Done);

    // TaskReclaimed event was recorded.
    let events = store.list_events(0, EventFilter::default(), 50).unwrap();
    assert!(events.iter().any(|e| e.kind == EventKind::TaskReclaimed));
}

#[test]
fn concurrent_claims_allow_only_one_winner() {
    let store = BoardStore::open_in_memory().unwrap();
    let task = store
        .create_task(CreateTaskInput {
            channel: "swarm".into(),
            text: "contested task".into(),
            needs: vec![],
            labels: BTreeMap::new(),
            by: "planner".into(),
        })
        .unwrap();

    let n = 8;
    let barrier = Arc::new(Barrier::new(n));
    let mut handles = Vec::new();
    for i in 0..n {
        let s = store.clone();
        let b = Arc::clone(&barrier);
        let tid = task.id.clone();
        handles.push(thread::spawn(move || {
            b.wait();
            s.claim_task(ClaimTaskInput {
                task_id: Some(tid),
                holder: format!("worker-{i}"),
                lease_secs: 60,
                ..Default::default()
            })
        }));
    }

    let mut wins = 0;
    let mut conflicts = 0;
    for h in handles {
        match h.join().unwrap() {
            Ok(Some(_)) => wins += 1,
            Err(BoardError::Conflict(_)) => conflicts += 1,
            other => panic!("unexpected claim result: {other:?}"),
        }
    }
    assert_eq!(wins, 1);
    assert_eq!(conflicts, n - 1);
}

fn ids(threads: &[board_core::ThreadSummary]) -> Vec<&str> {
    threads.iter().map(|t| t.root.id.as_str()).collect()
}
