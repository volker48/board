use std::collections::BTreeMap;

use board_core::{
    BoardEvent, Channel, ClaimedTask, Message, Task, ThreadSummary, ThreadView,
};
use chrono::{DateTime, Utc};

pub fn format_ts(ts: &DateTime<Utc>) -> String {
    ts.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn format_labels(labels: &BTreeMap<String, String>) -> String {
    if labels.is_empty() {
        return String::new();
    }
    labels
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(",")
}

pub fn format_whoami(agent: &str, url: &str) -> String {
    format!("agent  {agent}\nurl    {url}")
}

pub fn format_channels(channels: &[Channel]) -> String {
    if channels.is_empty() {
        return String::new();
    }
    let width = channels.iter().map(|c| c.path.len()).max().unwrap_or(0);
    channels
        .iter()
        .map(|c| format!("{:<width$}  {}", c.path, format_ts(&c.created_at)))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn format_message_one_line(msg: &Message) -> String {
    let mut meta = vec![msg.id.clone(), msg.channel.clone(), msg.by.clone()];
    if let Some(task) = &msg.task {
        meta.push(format!("task:{}", task.state));
    }
    if let Some(re) = &msg.re {
        meta.push(format!("re:{re}"));
    }
    if msg.deleted_at.is_some() {
        meta.push("deleted".to_string());
    }
    let labels = format_labels(&msg.labels);
    if !labels.is_empty() {
        meta.push(labels);
    }
    format!("{}  {}", meta.join("  "), single_line(&msg.text))
}

pub fn format_message_block(msg: &Message, indent: &str) -> String {
    let mut header = vec![msg.id.clone(), msg.by.clone(), format_ts(&msg.created_at)];
    if msg.deleted_at.is_some() {
        header.push("deleted".to_string());
    }
    let labels = format_labels(&msg.labels);
    if !labels.is_empty() {
        header.push(labels);
    }
    if let Some(task) = &msg.task {
        let mut t = format!("task:{}", task.state);
        if let Some(holder) = &task.holder {
            t.push_str(&format!(" holder={holder}"));
        }
        if !task.needs.is_empty() {
            t.push_str(&format!(" needs={}", task.needs.join(",")));
        }
        header.push(t);
    }
    let mut lines = vec![format!("{indent}{}", header.join("  "))];
    if msg.deleted_at.is_none() || !msg.text.is_empty() {
        for line in msg.text.lines() {
            lines.push(format!("{indent}  {line}"));
        }
    }
    lines.join("\n")
}

pub fn format_thread(thread: &ThreadView) -> String {
    let mut parts = vec![format!("channel  {}", thread.root.channel)];
    parts.push(format_message_block(&thread.root, ""));
    for reply in &thread.replies {
        parts.push(format_message_block(reply, "  "));
    }
    parts.join("\n\n")
}

pub fn format_threads(threads: &[ThreadSummary]) -> String {
    if threads.is_empty() {
        return String::new();
    }
    threads
        .iter()
        .map(|summary| {
            let root = &summary.root;
            let mut cols = vec![
                root.id.clone(),
                root.channel.clone(),
                root.by.clone(),
                format!("replies:{}", summary.reply_count),
            ];
            if let Some(task) = &root.task {
                cols.push(format!("task:{}", task.state));
            }
            let labels = format_labels(&root.labels);
            if !labels.is_empty() {
                cols.push(labels);
            }
            format!("{}  {}", cols.join("  "), single_line(&root.text))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn format_event_line(event: &BoardEvent) -> String {
    let mut cols = vec![
        event.seq.to_string(),
        event.kind.to_string(),
        event.channel.clone(),
        event.by.clone(),
    ];
    if let Some(mid) = &event.message_id {
        cols.push(mid.clone());
    }
    if !event.mentions.is_empty() {
        cols.push(
            event
                .mentions
                .iter()
                .map(|m| format!("@{m}"))
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    cols.join("  ")
}

pub fn format_task_line(task: &Task) -> String {
    let mut cols = vec![
        task.id.clone(),
        task.state.to_string(),
        task.channel.clone(),
    ];
    if let Some(holder) = &task.holder {
        cols.push(format!("holder:{holder}"));
    }
    if !task.needs.is_empty() {
        cols.push(format!("needs:{}", task.needs.join(",")));
    }
    let labels = format_labels(&task.labels);
    if !labels.is_empty() {
        cols.push(labels);
    }
    if let Some(note) = &task.note {
        if !note.is_empty() {
            cols.push(format!("note:{}", single_line(note)));
        }
    }
    format!("{}  {}", cols.join("  "), single_line(&task.text))
}

pub fn format_tasks(tasks: &[Task]) -> String {
    if tasks.is_empty() {
        return String::new();
    }
    tasks
        .iter()
        .map(format_task_line)
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn format_claimed_task(claimed: &ClaimedTask) -> String {
    let mut lines = vec![
        format!("id       {}", claimed.task.id),
        format!("state    {}", claimed.task.state),
        format!("channel  {}", claimed.task.channel),
        format!("token    {}", claimed.token),
        format!("expires  {}", format_ts(&claimed.expires_at)),
    ];
    if let Some(holder) = &claimed.task.holder {
        lines.push(format!("holder   {holder}"));
    }
    lines.push(format!("text     {}", single_line(&claimed.task.text)));
    lines.join("\n")
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
