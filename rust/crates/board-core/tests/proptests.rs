use std::collections::{BTreeMap, BTreeSet};

use board_core::{
    channel_matches, extract_mentions, normalize_channel, BoardError, BoardEvent, BoardStore,
    ClaimTaskInput, CreateTaskInput, EditMessageInput, EventFilter, EventKind, PostMessageInput,
    TaskFilter, TaskState, ThreadFilter,
};
use proptest::prelude::*;

const CHANNELS: &[&str] = &["general", "dev", "dev/rust", "dev/ui", "devops", "swarm/run-1"];
const AGENTS: &[&str] = &["planner", "worker-1", "worker-2", "verifier"];
const LABEL_KEYS: &[&str] = &["prio", "kind", "area"];
const LABEL_VALS: &[&str] = &["high", "low", "bug", "feat"];
const TEXT_SNIPPETS: &[&str] = &[
    "kickoff @worker-1",
    "review needed @planner @verifier",
    "100% done!",
    "check foo@example.com (not a mention)",
    "update for @WORKER-2_test",
    "plain note without mentions",
    "underscore_word and %wild%",
];

fn valid_segment() -> impl Strategy<Value = String> {
    (
        prop::sample::select(vec![
            'a', 'b', 'c', 'x', 'y', 'z', 'A', 'B', '0', '1', '9',
        ]),
        prop::collection::vec(
            prop::sample::select(vec![
                'a', 'b', 'z', 'A', 'Z', '0', '9', '-', '_', '.',
            ]),
            0..8,
        ),
    )
        .prop_map(|(first, rest)| {
            let mut s = String::with_capacity(1 + rest.len());
            s.push(first);
            for ch in rest {
                s.push(ch);
            }
            s
        })
}

fn valid_channel_raw() -> impl Strategy<Value = String> {
    (
        prop::bool::ANY,
        prop::bool::ANY,
        prop::collection::vec(valid_segment(), 1..=4),
        prop::bool::ANY,
        prop::bool::ANY,
    )
        .prop_map(|(lead_space, lead_slash, segs, trail_slash, trail_space)| {
            let mut s = String::new();
            if lead_space {
                s.push_str("  ");
            }
            if lead_slash {
                s.push('/');
            }
            s.push_str(&segs.join("/"));
            if trail_slash {
                s.push('/');
            }
            if trail_space {
                s.push_str("  ");
            }
            s
        })
}

fn handle_strategy() -> impl Strategy<Value = String> {
    (
        prop::sample::select(vec!['a', 'b', 'm', 'w', 'z', 'A', 'Z', '0', '9']),
        prop::collection::vec(
            prop::sample::select(vec!['a', 'b', 'z', 'A', 'Z', '0', '9', '-', '_', '.']),
            0..8,
        ),
        prop::sample::select(vec!['a', 'z', '0', '9', 'X']),
    )
        .prop_map(|(first, mid, last)| {
            let mut s = String::with_capacity(2 + mid.len());
            s.push(first);
            for ch in mid {
                s.push(ch);
            }
            s.push(last);
            s
        })
}

fn labels_strategy() -> impl Strategy<Value = BTreeMap<String, String>> {
    prop::collection::btree_map(
        prop::sample::select(LABEL_KEYS).prop_map(str::to_string),
        prop::sample::select(LABEL_VALS).prop_map(str::to_string),
        0..=3,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn normalize_channel_is_idempotent_and_canonical(raw in valid_channel_raw()) {
        let norm = normalize_channel(&raw).expect("valid channel should normalize");
        prop_assert!(!norm.is_empty());
        prop_assert_eq!(&norm, &norm.to_ascii_lowercase());
        prop_assert!(!norm.starts_with('/') && !norm.ends_with('/'));
        prop_assert_eq!(&normalize_channel(&norm).unwrap(), &norm);

        for seg in norm.split('/') {
            prop_assert!(!seg.is_empty());
            prop_assert!(seg != "." && seg != "..");
            let mut chars = seg.chars();
            let first = chars.next().unwrap();
            prop_assert!(first.is_ascii_alphanumeric());
            prop_assert!(chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')));
        }
    }

    #[test]
    fn normalize_channel_rejects_invalid_shapes(
        prefix in valid_segment(),
        bad_seg in prop::sample::select(vec!["", ".", "..", "-bad", "_bad", ".hidden", "has space", "a$b", "a:b"]),
        suffix in valid_segment(),
    ) {
        let path = format!("{prefix}/{bad_seg}/{suffix}");
        prop_assert!(normalize_channel(&path).is_err(), "expected error for {path:?}");
        prop_assert!(normalize_channel("   /   ").is_err());
    }

    #[test]
    fn channel_matches_respects_subtree_boundary(
        base in valid_segment(),
        child in valid_segment(),
        sibling_suffix in valid_segment(),
    ) {
        let base_norm = base.to_ascii_lowercase();
        let child_path = format!("{base_norm}/{}", child.to_ascii_lowercase());
        let sibling_path = format!("{base_norm}{}", sibling_suffix.to_ascii_lowercase());

        // Reflexive in both modes.
        prop_assert!(channel_matches(&base_norm, &base_norm, false));
        prop_assert!(channel_matches(&base_norm, &base_norm, true));
        // Case-insensitive exact match.
        prop_assert!(channel_matches(&base_norm, &base.to_ascii_uppercase(), false));

        // Child matches only in subtree mode.
        prop_assert!(channel_matches(&child_path, &base_norm, true));
        prop_assert!(!channel_matches(&child_path, &base_norm, false));

        // Sibling sharing a raw string prefix without '/' never matches.
        prop_assert!(!channel_matches(&sibling_path, &base_norm, false));
        prop_assert!(!channel_matches(&sibling_path, &base_norm, true));
    }

    #[test]
    fn extract_mentions_unicode_safety_and_invariants(text in any::<String>()) {
        let mentions = extract_mentions(&text);
        let mut seen = BTreeSet::new();
        for m in &mentions {
            prop_assert!(!m.is_empty());
            prop_assert_eq!(m, &m.to_ascii_lowercase());
            prop_assert!(seen.insert(m.clone()), "duplicate mention {m:?}");
            let bytes = m.as_bytes();
            prop_assert!(bytes[0].is_ascii_alphanumeric());
            prop_assert!(!matches!(bytes[bytes.len() - 1], b'.' | b'-' | b'_'));
            prop_assert!(bytes.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')));
        }

        // Re-extracting from canonical mention list is idempotent.
        let roundtrip = mentions.iter().map(|m| format!("@{m}")).collect::<Vec<_>>().join(" ");
        prop_assert_eq!(extract_mentions(&roundtrip), mentions);
    }

    #[test]
    fn extract_mentions_finds_handles_and_skips_emails(
        handle in handle_strategy(),
        local in "[a-z0-9]{1,8}",
        domain in "[a-z]{2,6}",
        tld in "[a-z]{2,4}",
    ) {
        let text = format!("email {local}@{domain}.{tld} and ping @{handle}!");
        let mentions = extract_mentions(&text);
        let expected = handle.to_ascii_lowercase();
        let email_domain = format!("{domain}.{tld}");
        prop_assert!(mentions.contains(&expected), "missing @{expected} in {mentions:?} from {text:?}");
        if expected != email_domain {
            prop_assert!(!mentions.contains(&email_domain), "leaked email domain {email_domain:?} in {mentions:?}");
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum TokenChoice {
    Active,
    Stale,
    Wrong,
}

#[derive(Debug, Clone)]
enum Op {
    CreateChannel {
        channel_idx: usize,
        agent_idx: usize,
    },
    PostRoot {
        channel_idx: usize,
        agent_idx: usize,
        text: String,
        labels: BTreeMap<String, String>,
    },
    PostReply {
        target_msg_idx: usize,
        wrong_channel: bool,
        channel_idx: usize,
        agent_idx: usize,
        text: String,
        labels: BTreeMap<String, String>,
    },
    EditMessage {
        target_msg_idx: usize,
        new_text: Option<String>,
        set_labels: BTreeMap<String, String>,
        unset_labels: Vec<String>,
        agent_idx: usize,
    },
    DeleteMessage {
        target_msg_idx: usize,
        agent_idx: usize,
    },
    CreateTask {
        channel_idx: usize,
        agent_idx: usize,
        text: String,
        need_indices: Vec<usize>,
        labels: BTreeMap<String, String>,
    },
    ClaimSpecific {
        target_task_idx: usize,
        agent_idx: usize,
    },
    ClaimNext {
        channel_idx: Option<usize>,
        subtree: bool,
        agent_idx: usize,
    },
    RenewTask {
        target_task_idx: usize,
        token_choice: TokenChoice,
        lease_secs: u64,
        agent_idx: usize,
    },
    CompleteTask {
        target_task_idx: usize,
        token_choice: TokenChoice,
        note: Option<String>,
        agent_idx: usize,
    },
    FailTask {
        target_task_idx: usize,
        token_choice: TokenChoice,
        note: Option<String>,
        agent_idx: usize,
    },
    BlockTask {
        target_task_idx: usize,
        token_choice: TokenChoice,
        note: Option<String>,
        agent_idx: usize,
    },
    ReleaseTask {
        target_task_idx: usize,
        token_choice: TokenChoice,
        agent_idx: usize,
    },
    CheckThreadsFilter {
        channel_idx: Option<usize>,
        subtree: bool,
        by_idx: Option<usize>,
        mention_idx: Option<usize>,
        label_key_idx: Option<usize>,
        label_val_idx: Option<usize>,
        text_idx: Option<usize>,
    },
}

fn token_choice_strategy() -> impl Strategy<Value = TokenChoice> {
    prop::sample::select(vec![
        TokenChoice::Active,
        TokenChoice::Active,
        TokenChoice::Stale,
        TokenChoice::Wrong,
    ])
}

fn text_strategy() -> impl Strategy<Value = String> {
    prop::sample::select(TEXT_SNIPPETS).prop_map(str::to_string)
}

fn note_strategy() -> impl Strategy<Value = Option<String>> {
    prop::option::of(prop::sample::select(vec![
        "done ok".to_string(),
        "ping @planner".to_string(),
        "   ".to_string(),
    ]))
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        1 => (0..CHANNELS.len(), 0..AGENTS.len())
            .prop_map(|(channel_idx, agent_idx)| Op::CreateChannel { channel_idx, agent_idx }),
        3 => (0..CHANNELS.len(), 0..AGENTS.len(), text_strategy(), labels_strategy())
            .prop_map(|(channel_idx, agent_idx, text, labels)| Op::PostRoot { channel_idx, agent_idx, text, labels }),
        3 => (0usize..32, any::<bool>(), 0..CHANNELS.len(), 0..AGENTS.len(), text_strategy(), labels_strategy())
            .prop_map(|(target_msg_idx, wrong_channel, channel_idx, agent_idx, text, labels)| Op::PostReply {
                target_msg_idx, wrong_channel, channel_idx, agent_idx, text, labels
            }),
        2 => (
            0usize..32,
            prop::option::of(text_strategy()),
            labels_strategy(),
            prop::collection::vec(prop::sample::select(LABEL_KEYS).prop_map(str::to_string), 0..=2),
            0..AGENTS.len(),
        )
            .prop_map(|(target_msg_idx, new_text, set_labels, unset_labels, agent_idx)| Op::EditMessage {
                target_msg_idx, new_text, set_labels, unset_labels, agent_idx
            }),
        1 => (0usize..32, 0..AGENTS.len())
            .prop_map(|(target_msg_idx, agent_idx)| Op::DeleteMessage { target_msg_idx, agent_idx }),
        3 => (0..CHANNELS.len(), 0..AGENTS.len(), text_strategy(), prop::collection::vec(0usize..16, 0..=3), labels_strategy())
            .prop_map(|(channel_idx, agent_idx, text, need_indices, labels)| Op::CreateTask {
                channel_idx, agent_idx, text, need_indices, labels
            }),
        3 => (0usize..16, 0..AGENTS.len())
            .prop_map(|(target_task_idx, agent_idx)| Op::ClaimSpecific { target_task_idx, agent_idx }),
        2 => (prop::option::of(0..CHANNELS.len()), any::<bool>(), 0..AGENTS.len())
            .prop_map(|(channel_idx, subtree, agent_idx)| Op::ClaimNext { channel_idx, subtree, agent_idx }),
        2 => (0usize..16, token_choice_strategy(), 30u64..600, 0..AGENTS.len())
            .prop_map(|(target_task_idx, token_choice, lease_secs, agent_idx)| Op::RenewTask {
                target_task_idx, token_choice, lease_secs, agent_idx
            }),
        3 => (0usize..16, token_choice_strategy(), note_strategy(), 0..AGENTS.len())
            .prop_map(|(target_task_idx, token_choice, note, agent_idx)| Op::CompleteTask {
                target_task_idx, token_choice, note, agent_idx
            }),
        1 => (0usize..16, token_choice_strategy(), note_strategy(), 0..AGENTS.len())
            .prop_map(|(target_task_idx, token_choice, note, agent_idx)| Op::FailTask {
                target_task_idx, token_choice, note, agent_idx
            }),
        1 => (0usize..16, token_choice_strategy(), note_strategy(), 0..AGENTS.len())
            .prop_map(|(target_task_idx, token_choice, note, agent_idx)| Op::BlockTask {
                target_task_idx, token_choice, note, agent_idx
            }),
        2 => (0usize..16, token_choice_strategy(), 0..AGENTS.len())
            .prop_map(|(target_task_idx, token_choice, agent_idx)| Op::ReleaseTask {
                target_task_idx, token_choice, agent_idx
            }),
        2 => (
            prop::option::of(0..CHANNELS.len()),
            any::<bool>(),
            prop::option::of(0..AGENTS.len()),
            prop::option::of(0..AGENTS.len()),
            prop::option::of(0..LABEL_KEYS.len()),
            prop::option::of(0..LABEL_VALS.len()),
            prop::option::of(0..3usize),
        )
            .prop_map(|(channel_idx, subtree, by_idx, mention_idx, label_key_idx, label_val_idx, text_idx)| {
                Op::CheckThreadsFilter {
                    channel_idx, subtree, by_idx, mention_idx, label_key_idx, label_val_idx, text_idx
                }
            }),
    ]
}

#[derive(Debug, Clone)]
struct ModelMessage {
    id: String,
    channel: String,
    re: Option<String>,
    by: String,
    text: String,
    mentions: Vec<String>,
    labels: BTreeMap<String, String>,
    deleted: bool,
}

#[derive(Debug, Clone)]
struct ModelTask {
    id: String,
    channel: String,
    state: TaskState,
    needs: Vec<String>,
    holder: Option<String>,
    active_token: Option<String>,
    stale_tokens: Vec<String>,
    note: Option<String>,
}

#[derive(Default)]
struct Model {
    channels: BTreeSet<String>,
    messages: BTreeMap<String, ModelMessage>,
    msg_ids: Vec<String>,
    tasks: BTreeMap<String, ModelTask>,
    task_ids: Vec<String>,
    all_issued_tokens: Vec<String>,
    expected_events: usize,
}

impl Model {
    fn ensure_channel(&mut self, channel: &str) {
        if self.channels.insert(channel.to_string()) {
            self.expected_events += 1;
        }
    }

    fn is_task_deleted(&self, id: &str) -> bool {
        self.messages.get(id).is_some_and(|m| m.deleted)
    }

    fn pick_token(&self, task: &ModelTask, choice: TokenChoice) -> String {
        match choice {
            TokenChoice::Active => task
                .active_token
                .clone()
                .unwrap_or_else(|| "clm_none".to_string()),
            TokenChoice::Stale => task
                .stale_tokens
                .last()
                .cloned()
                .unwrap_or_else(|| "clm_stale_bogus".to_string()),
            TokenChoice::Wrong => "clm_wrong_token".to_string(),
        }
    }

    fn record_note_reply(&mut self, task_id: &str, channel: &str, by: &str, note: Option<&str>, reply_id: Option<String>) {
        if let Some(n) = note.map(str::trim).filter(|s| !s.is_empty()) {
            let id = reply_id.expect("reply message should exist for non-empty note");
            self.messages.insert(
                id.clone(),
                ModelMessage {
                    id: id.clone(),
                    channel: channel.to_string(),
                    re: Some(task_id.to_string()),
                    by: by.to_string(),
                    text: n.to_string(),
                    mentions: extract_mentions(n),
                    labels: BTreeMap::new(),
                    deleted: false,
                },
            );
            self.msg_ids.push(id);
            self.expected_events += 1;
        }
    }

    fn matching_thread_roots(&self, filter: &ThreadFilter) -> BTreeSet<String> {
        self.messages
            .values()
            .filter(|m| m.re.is_none() && !m.deleted)
            .filter(|m| {
                if let Some(ch) = filter.channel.as_deref() {
                    if !channel_matches(&m.channel, ch, filter.subtree) {
                        return false;
                    }
                }
                if let Some(by) = filter.by.as_deref() {
                    if !m.by.eq_ignore_ascii_case(by) {
                        return false;
                    }
                }
                if let Some(mention) = filter.mentions.as_deref() {
                    let target = mention.trim_start_matches('@').to_ascii_lowercase();
                    if !m.mentions.iter().any(|x| x.eq_ignore_ascii_case(&target)) {
                        return false;
                    }
                }
                if let Some((k, v)) = filter.label.as_ref() {
                    match v {
                        Some(val) => {
                            if m.labels.get(k) != Some(val) {
                                return false;
                            }
                        }
                        None => {
                            if !m.labels.contains_key(k) {
                                return false;
                            }
                        }
                    }
                }
                if let Some(t) = filter.text.as_deref() {
                    if !m.text.to_ascii_lowercase().contains(&t.to_ascii_lowercase()) {
                        return false;
                    }
                }
                true
            })
            .map(|m| m.id.clone())
            .collect()
    }

    fn reply_count(&self, root_id: &str) -> usize {
        self.messages
            .values()
            .filter(|m| m.re.as_deref() == Some(root_id) && !m.deleted)
            .count()
    }
}

fn fetch_all_events(store: &BoardStore) -> Vec<BoardEvent> {
    let mut all = Vec::new();
    let mut since = 0i64;
    loop {
        let batch = store
            .list_events(since, EventFilter::default(), 500)
            .unwrap();
        if batch.is_empty() {
            break;
        }
        since = batch.last().unwrap().seq;
        all.extend(batch);
    }
    all
}

fn run_ops(ops: Vec<Op>) {
    let store = BoardStore::open_in_memory().unwrap();
    let mut rx = store.subscribe();
    let mut model = Model::default();

    for op in ops {
        match op {
            Op::CreateChannel {
                channel_idx,
                agent_idx,
            } => {
                let ch = CHANNELS[channel_idx];
                let agent = AGENTS[agent_idx];
                let created = store.create_channel(ch, agent).unwrap();
                assert_eq!(created.path, ch);
                model.ensure_channel(ch);
            }
            Op::PostRoot {
                channel_idx,
                agent_idx,
                text,
                labels,
            } => {
                let ch = CHANNELS[channel_idx];
                let agent = AGENTS[agent_idx];
                let msg = store
                    .post_message(PostMessageInput {
                        channel: ch.into(),
                        text: text.clone(),
                        re: None,
                        labels: labels.clone(),
                        by: agent.into(),
                    })
                    .unwrap();
                assert_eq!(msg.mentions, extract_mentions(&text));
                assert_eq!(msg.by, agent);
                model.ensure_channel(ch);
                model.messages.insert(
                    msg.id.clone(),
                    ModelMessage {
                        id: msg.id.clone(),
                        channel: msg.channel,
                        re: None,
                        by: msg.by,
                        text: msg.text,
                        mentions: msg.mentions,
                        labels: msg.labels,
                        deleted: false,
                    },
                );
                model.msg_ids.push(msg.id);
                model.expected_events += 1;
            }
            Op::PostReply {
                target_msg_idx,
                wrong_channel,
                channel_idx,
                agent_idx,
                text,
                labels,
            } => {
                if model.msg_ids.is_empty() {
                    continue;
                }
                let target_id = model.msg_ids[target_msg_idx % model.msg_ids.len()].clone();
                let target = model.messages.get(&target_id).unwrap().clone();
                let root_id = target.re.clone().unwrap_or(target.id.clone());
                let ch = if wrong_channel {
                    CHANNELS[channel_idx]
                } else {
                    target.channel.as_str()
                };
                let agent = AGENTS[agent_idx];
                let res = store.post_message(PostMessageInput {
                    channel: ch.into(),
                    text: text.clone(),
                    re: Some(target_id),
                    labels: labels.clone(),
                    by: agent.into(),
                });
                if ch != target.channel {
                    assert!(matches!(res, Err(BoardError::InvalidInput(_))));
                } else {
                    let msg = res.unwrap();
                    assert_eq!(msg.re.as_deref(), Some(root_id.as_str()));
                    assert_eq!(msg.channel, target.channel);
                    assert_eq!(msg.mentions, extract_mentions(&text));
                    model.messages.insert(
                        msg.id.clone(),
                        ModelMessage {
                            id: msg.id.clone(),
                            channel: msg.channel,
                            re: Some(root_id),
                            by: msg.by,
                            text: msg.text,
                            mentions: msg.mentions,
                            labels: msg.labels,
                            deleted: false,
                        },
                    );
                    model.msg_ids.push(msg.id);
                    model.expected_events += 1;
                }
            }
            Op::EditMessage {
                target_msg_idx,
                new_text,
                set_labels,
                unset_labels,
                agent_idx,
            } => {
                if model.msg_ids.is_empty() {
                    continue;
                }
                let target_id = model.msg_ids[target_msg_idx % model.msg_ids.len()].clone();
                let agent = AGENTS[agent_idx];
                let res = store.edit_message(
                    &target_id,
                    EditMessageInput {
                        text: new_text.clone(),
                        set_labels: set_labels.clone(),
                        unset_labels: unset_labels.clone(),
                    },
                    agent,
                );
                let mm = model.messages.get_mut(&target_id).unwrap();
                if mm.deleted {
                    assert!(matches!(res, Err(BoardError::Conflict(_))));
                } else {
                    let edited = res.unwrap();
                    if let Some(t) = new_text {
                        mm.text = t;
                    }
                    mm.mentions = extract_mentions(&mm.text);
                    for k in &unset_labels {
                        mm.labels.remove(k);
                    }
                    for (k, v) in &set_labels {
                        mm.labels.insert(k.clone(), v.clone());
                    }
                    assert_eq!(edited.text, mm.text);
                    assert_eq!(edited.mentions, mm.mentions);
                    assert_eq!(edited.labels, mm.labels);
                    model.expected_events += 1;
                }
            }
            Op::DeleteMessage {
                target_msg_idx,
                agent_idx,
            } => {
                if model.msg_ids.is_empty() {
                    continue;
                }
                let target_id = model.msg_ids[target_msg_idx % model.msg_ids.len()].clone();
                let agent = AGENTS[agent_idx];
                let deleted = store.delete_message(&target_id, agent).unwrap();
                let mm = model.messages.get_mut(&target_id).unwrap();
                assert!(deleted.deleted_at.is_some());
                assert_eq!(deleted.text, "");
                assert!(deleted.mentions.is_empty());
                if !mm.deleted {
                    mm.deleted = true;
                    mm.text.clear();
                    mm.mentions.clear();
                    model.expected_events += 1;
                }
            }
            Op::CreateTask {
                channel_idx,
                agent_idx,
                text,
                need_indices,
                labels,
            } => {
                let ch = CHANNELS[channel_idx];
                let agent = AGENTS[agent_idx];
                let mut needs = Vec::new();
                if !model.task_ids.is_empty() {
                    for idx in need_indices {
                        let id = model.task_ids[idx % model.task_ids.len()].clone();
                        if !needs.contains(&id) {
                            needs.push(id);
                        }
                    }
                }
                let all_done = needs
                    .iter()
                    .all(|id| model.tasks.get(id).unwrap().state == TaskState::Done);
                let expected_state = if all_done {
                    TaskState::Ready
                } else {
                    TaskState::Pending
                };

                let task = store
                    .create_task(CreateTaskInput {
                        channel: ch.into(),
                        text: text.clone(),
                        needs: needs.clone(),
                        labels: labels.clone(),
                        by: agent.into(),
                    })
                    .unwrap();

                assert_eq!(task.state, expected_state);
                assert_eq!(task.needs, needs);
                assert_eq!(task.mentions, extract_mentions(&text));

                model.ensure_channel(ch);
                model.messages.insert(
                    task.id.clone(),
                    ModelMessage {
                        id: task.id.clone(),
                        channel: task.channel.clone(),
                        re: None,
                        by: task.by.clone(),
                        text: task.text.clone(),
                        mentions: task.mentions.clone(),
                        labels: task.labels.clone(),
                        deleted: false,
                    },
                );
                model.msg_ids.push(task.id.clone());
                model.tasks.insert(
                    task.id.clone(),
                    ModelTask {
                        id: task.id.clone(),
                        channel: task.channel,
                        state: expected_state,
                        needs,
                        holder: None,
                        active_token: None,
                        stale_tokens: Vec::new(),
                        note: None,
                    },
                );
                model.task_ids.push(task.id);
                model.expected_events += 1;
            }
            Op::ClaimSpecific {
                target_task_idx,
                agent_idx,
            } => {
                if model.task_ids.is_empty() {
                    continue;
                }
                let tid = model.task_ids[target_task_idx % model.task_ids.len()].clone();
                let agent = AGENTS[agent_idx];
                let deleted = model.is_task_deleted(&tid);
                let res = store.claim_task(ClaimTaskInput {
                    task_id: Some(tid.clone()),
                    holder: agent.into(),
                    lease_secs: 300,
                    ..Default::default()
                });
                let mt = model.tasks.get_mut(&tid).unwrap();
                if deleted {
                    assert!(matches!(res, Err(BoardError::NotFound(_))));
                } else if mt.state != TaskState::Ready {
                    assert!(matches!(res, Err(BoardError::Conflict(_))));
                } else {
                    let claimed = res.unwrap().expect("ready task must be claimable");
                    assert_eq!(claimed.task.id, tid);
                    assert_eq!(claimed.task.state, TaskState::Claimed);
                    assert_eq!(claimed.task.holder.as_deref(), Some(agent));
                    mt.state = TaskState::Claimed;
                    mt.holder = Some(agent.to_string());
                    mt.active_token = Some(claimed.token.clone());
                    model.all_issued_tokens.push(claimed.token);
                    model.expected_events += 1;
                }
            }
            Op::ClaimNext {
                channel_idx,
                subtree,
                agent_idx,
            } => {
                let channel = channel_idx.map(|i| CHANNELS[i]);
                let agent = AGENTS[agent_idx];
                let candidates: BTreeSet<String> = model
                    .tasks
                    .values()
                    .filter(|t| {
                        !model.is_task_deleted(&t.id)
                            && t.state == TaskState::Ready
                            && channel
                                .is_none_or(|ch| channel_matches(&t.channel, ch, subtree))
                    })
                    .map(|t| t.id.clone())
                    .collect();

                let res = store
                    .claim_task(ClaimTaskInput {
                        task_id: None,
                        channel: channel.map(str::to_string),
                        subtree,
                        holder: agent.into(),
                        lease_secs: 300,
                    })
                    .unwrap();

                match res {
                    None => {
                        assert!(
                            candidates.is_empty(),
                            "store returned None but model had ready candidates: {candidates:?}"
                        );
                    }
                    Some(claimed) => {
                        assert!(
                            candidates.contains(&claimed.task.id),
                            "store claimed {} which was not in ready candidates {candidates:?}",
                            claimed.task.id
                        );
                        let mt = model.tasks.get_mut(&claimed.task.id).unwrap();
                        mt.state = TaskState::Claimed;
                        mt.holder = Some(agent.to_string());
                        mt.active_token = Some(claimed.token.clone());
                        model.all_issued_tokens.push(claimed.token);
                        model.expected_events += 1;
                    }
                }
            }
            Op::RenewTask {
                target_task_idx,
                token_choice,
                lease_secs,
                agent_idx,
            } => {
                if model.task_ids.is_empty() {
                    continue;
                }
                let tid = model.task_ids[target_task_idx % model.task_ids.len()].clone();
                let deleted = model.is_task_deleted(&tid);
                let token = model.pick_token(model.tasks.get(&tid).unwrap(), token_choice);
                let agent = AGENTS[agent_idx];
                let res = store.renew_task(&tid, &token, lease_secs, agent);
                let mt = model.tasks.get(&tid).unwrap();
                if deleted {
                    assert!(matches!(res, Err(BoardError::NotFound(_))));
                } else if mt.state == TaskState::Claimed && mt.active_token.as_deref() == Some(&token) {
                    let renewed = res.unwrap();
                    assert_eq!(renewed.token, token);
                    assert_eq!(renewed.task.state, TaskState::Claimed);
                    model.expected_events += 1;
                } else {
                    assert!(matches!(res, Err(BoardError::Conflict(_))));
                }
            }
            Op::CompleteTask {
                target_task_idx,
                token_choice,
                note,
                agent_idx,
            } => {
                if model.task_ids.is_empty() {
                    continue;
                }
                let tid = model.task_ids[target_task_idx % model.task_ids.len()].clone();
                let deleted = model.is_task_deleted(&tid);
                let token = model.pick_token(model.tasks.get(&tid).unwrap(), token_choice);
                let agent = AGENTS[agent_idx];
                let res = store.complete_task(&tid, &token, note.clone(), agent);
                let mt = model.tasks.get(&tid).unwrap();
                if deleted {
                    assert!(matches!(res, Err(BoardError::NotFound(_))));
                } else if mt.state == TaskState::Claimed && mt.active_token.as_deref() == Some(&token) {
                    let done = res.unwrap();
                    assert_eq!(done.state, TaskState::Done);
                    assert!(done.holder.is_none());

                    let channel = mt.channel.clone();
                    let mt = model.tasks.get_mut(&tid).unwrap();
                    mt.state = TaskState::Done;
                    mt.holder = None;
                    if let Some(old) = mt.active_token.take() {
                        mt.stale_tokens.push(old);
                    }
                    let norm_note = note.as_deref().map(str::trim).filter(|s| !s.is_empty());
                    if let Some(n) = norm_note {
                        mt.note = Some(n.to_string());
                    }
                    model.expected_events += 1; // task_completed

                    let reply_id = store
                        .get_thread(&tid)
                        .unwrap()
                        .replies
                        .last()
                        .filter(|_| norm_note.is_some())
                        .map(|r| r.id.clone());
                    model.record_note_reply(&tid, &channel, agent, norm_note, reply_id);

                    // Mirror DAG promotion in reference model.
                    let mut to_promote = Vec::new();
                    for cand in model.tasks.values() {
                        if cand.state == TaskState::Pending
                            && cand.needs.iter().any(|n| n == &tid)
                            && cand
                                .needs
                                .iter()
                                .all(|n| model.tasks.get(n).unwrap().state == TaskState::Done)
                        {
                            to_promote.push(cand.id.clone());
                        }
                    }
                    for pid in to_promote {
                        model.tasks.get_mut(&pid).unwrap().state = TaskState::Ready;
                        model.expected_events += 1; // task_promoted
                    }
                } else {
                    assert!(matches!(res, Err(BoardError::Conflict(_))));
                }
            }
            Op::FailTask {
                target_task_idx,
                token_choice,
                note,
                agent_idx,
            } => {
                apply_terminal_or_release(
                    &store,
                    &mut model,
                    target_task_idx,
                    token_choice,
                    note,
                    agent_idx,
                    TaskState::Failed,
                );
            }
            Op::BlockTask {
                target_task_idx,
                token_choice,
                note,
                agent_idx,
            } => {
                apply_terminal_or_release(
                    &store,
                    &mut model,
                    target_task_idx,
                    token_choice,
                    note,
                    agent_idx,
                    TaskState::Blocked,
                );
            }
            Op::ReleaseTask {
                target_task_idx,
                token_choice,
                agent_idx,
            } => {
                apply_terminal_or_release(
                    &store,
                    &mut model,
                    target_task_idx,
                    token_choice,
                    None,
                    agent_idx,
                    TaskState::Ready,
                );
            }
            Op::CheckThreadsFilter {
                channel_idx,
                subtree,
                by_idx,
                mention_idx,
                label_key_idx,
                label_val_idx,
                text_idx,
            } => {
                let text_queries = ["100%", "kickoff", "plain"];
                let filter = ThreadFilter {
                    channel: channel_idx.map(|i| CHANNELS[i].to_string()),
                    subtree,
                    by: by_idx.map(|i| AGENTS[i].to_string()),
                    mentions: mention_idx.map(|i| format!("@{}", AGENTS[i])),
                    label: label_key_idx.map(|ki| {
                        (
                            LABEL_KEYS[ki].to_string(),
                            label_val_idx.map(|vi| LABEL_VALS[vi].to_string()),
                        )
                    }),
                    text: text_idx.map(|i| text_queries[i].to_string()),
                    limit: Some(500),
                    before: None,
                    after: None,
                };
                let got = store.list_threads(filter.clone()).unwrap();
                let got_ids: BTreeSet<String> = got.iter().map(|s| s.root.id.clone()).collect();
                let expected_ids = model.matching_thread_roots(&filter);
                assert_eq!(got_ids, expected_ids, "filter mismatch for {filter:?}");
                for pair in got.windows(2) {
                    assert!(pair[0].last_activity_at >= pair[1].last_activity_at);
                }
                for summary in &got {
                    assert_eq!(summary.reply_count, model.reply_count(&summary.root.id));
                }
            }
        }
    }

    // Final full-state invariants.
    // 1. Channels match.
    let actual_channels: BTreeSet<String> = store
        .list_channels()
        .unwrap()
        .into_iter()
        .map(|c| c.path)
        .collect();
    assert_eq!(actual_channels, model.channels);

    // 2. All non-deleted tasks match model state & satisfy DAG invariant.
    let actual_tasks = store
        .list_tasks(TaskFilter {
            limit: Some(500),
            ..Default::default()
        })
        .unwrap();
    let expected_live_tasks: BTreeSet<String> = model
        .tasks
        .keys()
        .filter(|id| !model.is_task_deleted(id))
        .cloned()
        .collect();
    let actual_task_ids: BTreeSet<String> = actual_tasks.iter().map(|t| t.id.clone()).collect();
    assert_eq!(actual_task_ids, expected_live_tasks);

    for t in &actual_tasks {
        let mt = model.tasks.get(&t.id).unwrap();
        assert_eq!(t.state, mt.state, "state mismatch for task {}", t.id);
        assert_eq!(t.needs, mt.needs);
        assert_eq!(t.holder, mt.holder);
        assert_eq!(t.note, mt.note);
        if matches!(t.state, TaskState::Ready | TaskState::Claimed) {
            for dep in &t.needs {
                assert_eq!(
                    model.tasks.get(dep).unwrap().state,
                    TaskState::Done,
                    "DAG invariant violated: task {} is {:?} while dep {} is {:?}",
                    t.id,
                    t.state,
                    dep,
                    model.tasks.get(dep).unwrap().state
                );
            }
        }
    }

    // 3. Threads match model (root + replies + soft-deletes).
    let mut threads_json = Vec::new();
    for root in model.messages.values().filter(|m| m.re.is_none()) {
        let tv = store.get_thread(&root.id).unwrap();
        assert_eq!(tv.root.id, root.id);
        assert_eq!(tv.root.text, root.text);
        assert_eq!(tv.root.mentions, root.mentions);
        assert_eq!(tv.root.labels, root.labels);
        assert_eq!(tv.root.deleted_at.is_some(), root.deleted);
        let expected_replies: Vec<&ModelMessage> = model
            .messages
            .values()
            .filter(|m| m.re.as_deref() == Some(root.id.as_str()))
            .collect();
        assert_eq!(tv.replies.len(), expected_replies.len());
        let actual_reply_ids: BTreeSet<&str> = tv.replies.iter().map(|r| r.id.as_str()).collect();
        let expected_reply_ids: BTreeSet<&str> =
            expected_replies.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(actual_reply_ids, expected_reply_ids);
        threads_json.push(serde_json::to_string(&tv).unwrap());
    }

    // 4. Event log is strictly sequential 1..=N with no gaps and matches broadcast stream.
    let all_events = fetch_all_events(&store);
    assert_eq!(all_events.len(), model.expected_events);
    for (idx, ev) in all_events.iter().enumerate() {
        assert_eq!(ev.seq, (idx as i64) + 1, "event seq gap at index {idx}");
        let live_ev = rx.try_recv().expect("missing broadcast event");
        assert_eq!(live_ev, *ev);
    }
    assert!(rx.try_recv().is_err(), "unexpected extra broadcast event");

    // Confirm TaskPromoted events only ever happen for tasks that actually existed.
    for ev in &all_events {
        if ev.kind == EventKind::TaskPromoted {
            assert!(model.tasks.contains_key(ev.message_id.as_deref().unwrap()));
        }
    }

    // 5. No issued fencing token ever leaks into any public view or event payload.
    let tasks_json = serde_json::to_string(&actual_tasks).unwrap();
    let events_json = serde_json::to_string(&all_events).unwrap();
    for tok in &model.all_issued_tokens {
        assert!(!tasks_json.contains(tok), "fencing token leaked in tasks");
        assert!(!events_json.contains(tok), "fencing token leaked in events");
        for tj in &threads_json {
            assert!(!tj.contains(tok), "fencing token leaked in thread view");
        }
    }
}

fn apply_terminal_or_release(
    store: &BoardStore,
    model: &mut Model,
    target_task_idx: usize,
    token_choice: TokenChoice,
    note: Option<String>,
    agent_idx: usize,
    target_state: TaskState,
) {
    if model.task_ids.is_empty() {
        return;
    }
    let tid = model.task_ids[target_task_idx % model.task_ids.len()].clone();
    let deleted = model.is_task_deleted(&tid);
    let token = model.pick_token(model.tasks.get(&tid).unwrap(), token_choice);
    let agent = AGENTS[agent_idx];
    let res = match target_state {
        TaskState::Failed => store.fail_task(&tid, &token, note.clone(), agent),
        TaskState::Blocked => store.block_task(&tid, &token, note.clone(), agent),
        TaskState::Ready => store.release_task(&tid, &token, agent),
        other => unreachable!("unexpected state {other:?}"),
    };
    let mt = model.tasks.get(&tid).unwrap();
    if deleted {
        assert!(matches!(res, Err(BoardError::NotFound(_))));
    } else if mt.state == TaskState::Claimed && mt.active_token.as_deref() == Some(&token) {
        let updated = res.unwrap();
        assert_eq!(updated.state, target_state);
        assert!(updated.holder.is_none());
        let channel = mt.channel.clone();
        let mt = model.tasks.get_mut(&tid).unwrap();
        mt.state = target_state;
        mt.holder = None;
        if let Some(old) = mt.active_token.take() {
            mt.stale_tokens.push(old);
        }
        let norm_note = note.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if let Some(n) = norm_note {
            mt.note = Some(n.to_string());
        }
        model.expected_events += 1;

        let reply_id = store
            .get_thread(&tid)
            .unwrap()
            .replies
            .last()
            .filter(|_| norm_note.is_some())
            .map(|r| r.id.clone());
        model.record_note_reply(&tid, &channel, agent, norm_note, reply_id);
    } else {
        assert!(matches!(res, Err(BoardError::Conflict(_))));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn stateful_board_store_matches_reference_model(ops in prop::collection::vec(op_strategy(), 1..=40)) {
        run_ops(ops);
    }
}
