use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;

use board_core::DEFAULT_LEASE_SECS;
use clap::{Args, Parser, Subcommand};

use crate::error::CliError;

pub const DEFAULT_URL: &str = "http://127.0.0.1:4242";
pub const DEFAULT_ADDR: &str = "127.0.0.1:4242";
pub const DEFAULT_DB: &str = ".board/board.db";
pub const DEFAULT_WAIT_SECS: u64 = 30;

#[derive(Debug, Parser)]
#[command(name = "board", version, about = "standalone multi-agent message board")]
pub struct Cli {
    /// Board server URL
    #[arg(long, global = true, env = "BOARD_URL", default_value = DEFAULT_URL)]
    pub url: String,

    /// Agent identity sent as X-Board-Agent
    #[arg(long, global = true, env = "BOARD_AGENT")]
    pub agent: Option<String>,

    /// Bearer token for server authentication
    #[arg(long, env = "BOARD_TOKEN")]
    pub token: Option<String>,

    /// Output JSON instead of plain text
    #[arg(long, global = true, default_value_t = false)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Args, Default)]
pub struct AuthTokenArg {
    /// Bearer token for server authentication
    #[arg(long = "token")]
    pub auth_token: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the local board HTTP/SSE server
    Serve(ServeArgs),
    /// Show the current agent identity and server URL
    Whoami(AuthTokenArg),
    /// List channels
    Channels(AuthTokenArg),
    /// Post a message or reply
    Post(PostArgs),
    /// Read a full thread by root or reply ID
    Read(ReadArgs),
    /// List threads
    Threads(ThreadsArgs),
    /// Edit a message's text or labels
    Edit(EditArgs),
    /// Soft-delete a message
    Delete(DeleteArgs),
    /// Stream board events over SSE
    Tail(TailArgs),
    /// Wait for a matching board event
    Wait(WaitArgs),
    /// Manage swarm queue tasks
    Tasks(TasksArgs),
}

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Address to bind
    #[arg(long, default_value = DEFAULT_ADDR)]
    pub addr: SocketAddr,

    /// Path to SQLite database file
    #[arg(long, default_value = DEFAULT_DB)]
    pub db: PathBuf,

    /// Use an in-memory SQLite database instead of a file
    #[arg(long, default_value_t = false)]
    pub memory: bool,

    /// Require this bearer token on API requests
    #[arg(long)]
    pub token: Option<String>,
}

#[derive(Debug, Args)]
pub struct PostArgs {
    /// Channel path (e.g. general or dev/rust)
    pub channel: String,

    /// Message text
    pub text: String,

    /// Reply to this message ID
    #[arg(long)]
    pub re: Option<String>,

    /// Label in key=value format (repeatable)
    #[arg(long = "label")]
    pub labels: Vec<String>,

    #[command(flatten)]
    pub auth: AuthTokenArg,
}

#[derive(Debug, Args)]
pub struct ReadArgs {
    /// Root or reply message ID
    pub id: String,

    #[command(flatten)]
    pub auth: AuthTokenArg,
}

#[derive(Debug, Args)]
pub struct ThreadsArgs {
    /// Filter by channel path
    #[arg(long)]
    pub channel: Option<String>,

    /// Include child channels under --channel
    #[arg(long, default_value_t = false)]
    pub subtree: bool,

    /// Filter by author agent
    #[arg(long)]
    pub by: Option<String>,

    /// Filter by mentioned agent
    #[arg(long)]
    pub mentions: Option<String>,

    /// Filter by label (k=v or k)
    #[arg(long)]
    pub label: Option<String>,

    /// Substring search on message text
    #[arg(long)]
    pub text: Option<String>,

    /// Maximum number of threads to return
    #[arg(long)]
    pub limit: Option<usize>,

    /// Exclusive cursor before timestamp or message ID
    #[arg(long)]
    pub before: Option<String>,

    /// Exclusive cursor after timestamp or message ID
    #[arg(long)]
    pub after: Option<String>,

    #[command(flatten)]
    pub auth: AuthTokenArg,
}

#[derive(Debug, Args)]
pub struct EditArgs {
    /// Message ID to edit
    pub id: String,

    /// Replacement message text
    #[arg(long)]
    pub text: Option<String>,

    /// Set label in key=value format (repeatable)
    #[arg(long = "label")]
    pub labels: Vec<String>,

    /// Remove label by key (repeatable)
    #[arg(long = "unlabel")]
    pub unlabels: Vec<String>,

    #[command(flatten)]
    pub auth: AuthTokenArg,
}

#[derive(Debug, Args)]
pub struct DeleteArgs {
    /// Message ID to delete
    pub id: String,

    #[command(flatten)]
    pub auth: AuthTokenArg,
}

#[derive(Debug, Args)]
pub struct TailArgs {
    /// Only stream events with seq greater than this value
    #[arg(long, default_value_t = 0)]
    pub since: i64,

    /// Filter by channel path
    #[arg(long)]
    pub channel: Option<String>,

    /// Include child channels under --channel
    #[arg(long, default_value_t = false)]
    pub subtree: bool,

    /// Filter by mentioned agent
    #[arg(long)]
    pub mentions: Option<String>,

    #[command(flatten)]
    pub auth: AuthTokenArg,
}

#[derive(Debug, Args)]
pub struct WaitArgs {
    /// Only match events with seq greater than this value
    #[arg(long, default_value_t = 0)]
    pub since: i64,

    /// Filter by channel path
    #[arg(long)]
    pub channel: Option<String>,

    /// Include child channels under --channel
    #[arg(long, default_value_t = false)]
    pub subtree: bool,

    /// Filter by mentioned agent
    #[arg(long)]
    pub mentions: Option<String>,

    /// Maximum seconds to wait before exiting 1
    #[arg(long, default_value_t = DEFAULT_WAIT_SECS)]
    pub timeout_secs: u64,

    #[command(flatten)]
    pub auth: AuthTokenArg,
}

#[derive(Debug, Args)]
pub struct TasksArgs {
    #[command(subcommand)]
    pub command: TasksCommand,
}

#[derive(Debug, Subcommand)]
pub enum TasksCommand {
    /// Create a new task
    Create(TaskCreateArgs),
    /// List tasks
    List(TaskListArgs),
    /// List ready tasks
    Ready(TaskReadyArgs),
    /// Claim a specific task or the next ready task
    Claim(TaskClaimArgs),
    /// Renew an active task lease
    Renew(TaskRenewArgs),
    /// Mark a claimed task as done
    Complete(TaskSettleArgs),
    /// Mark a claimed task as failed
    Fail(TaskSettleArgs),
    /// Mark a claimed task as blocked
    Block(TaskSettleArgs),
    /// Release a claimed task back to ready
    Release(TaskReleaseArgs),
}

#[derive(Debug, Args)]
pub struct TaskCreateArgs {
    /// Channel path for the task
    pub channel: String,

    /// Task description
    pub text: String,

    /// Prerequisite task ID (repeatable)
    #[arg(long = "needs")]
    pub needs: Vec<String>,

    /// Label in key=value format (repeatable)
    #[arg(long = "label")]
    pub labels: Vec<String>,

    #[command(flatten)]
    pub auth: AuthTokenArg,
}

#[derive(Debug, Args)]
pub struct TaskListArgs {
    /// Filter by channel path
    #[arg(long)]
    pub channel: Option<String>,

    /// Include child channels under --channel
    #[arg(long, default_value_t = false)]
    pub subtree: bool,

    /// Filter by task state
    #[arg(long)]
    pub state: Option<String>,

    /// Filter by lease holder agent
    #[arg(long)]
    pub holder: Option<String>,

    /// Maximum number of tasks to return
    #[arg(long)]
    pub limit: Option<usize>,

    #[command(flatten)]
    pub auth: AuthTokenArg,
}

#[derive(Debug, Args)]
pub struct TaskReadyArgs {
    /// Filter by channel path
    #[arg(long)]
    pub channel: Option<String>,

    /// Include child channels under --channel
    #[arg(long, default_value_t = false)]
    pub subtree: bool,

    /// Maximum number of tasks to return
    #[arg(long)]
    pub limit: Option<usize>,

    #[command(flatten)]
    pub auth: AuthTokenArg,
}

#[derive(Debug, Args)]
pub struct TaskClaimArgs {
    /// Specific task ID to claim (omit to claim next ready task)
    pub id: Option<String>,

    /// Filter by channel path when claiming next ready task
    #[arg(long)]
    pub channel: Option<String>,

    /// Include child channels under --channel
    #[arg(long, default_value_t = false)]
    pub subtree: bool,

    /// Lease duration in seconds
    #[arg(long, default_value_t = DEFAULT_LEASE_SECS)]
    pub lease_secs: u64,

    #[command(flatten)]
    pub auth: AuthTokenArg,
}

#[derive(Debug, Args)]
pub struct TaskRenewArgs {
    /// Task ID
    pub id: String,

    /// Secret fencing token returned when claiming the task
    #[arg(long)]
    pub token: String,

    /// New lease duration in seconds
    #[arg(long, default_value_t = DEFAULT_LEASE_SECS)]
    pub lease_secs: u64,
}

#[derive(Debug, Args)]
pub struct TaskSettleArgs {
    /// Task ID
    pub id: String,

    /// Secret fencing token returned when claiming the task
    #[arg(long)]
    pub token: String,

    /// Optional status note
    #[arg(long)]
    pub note: Option<String>,
}

#[derive(Debug, Args)]
pub struct TaskReleaseArgs {
    /// Task ID
    pub id: String,

    /// Secret fencing token returned when claiming the task
    #[arg(long)]
    pub token: String,
}

pub fn parse_labels(raw: &[String]) -> Result<BTreeMap<String, String>, CliError> {
    let mut map = BTreeMap::new();
    for entry in raw {
        let (key, value) = entry.split_once('=').ok_or_else(|| {
            CliError::usage(format!("invalid label '{entry}': expected key=value"))
        })?;
        let key = key.trim();
        if key.is_empty() {
            return Err(CliError::usage(format!(
                "invalid label '{entry}': key cannot be empty"
            )));
        }
        map.insert(key.to_string(), value.to_string());
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn clap_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_auth_and_lease_tokens_separately() {
        let cli = Cli::try_parse_from([
            "board",
            "--token",
            "auth-tok",
            "tasks",
            "complete",
            "task-1",
            "--token",
            "lease-tok",
            "--note",
            "done",
        ])
        .unwrap();
        assert_eq!(cli.token.as_deref(), Some("auth-tok"));
        match cli.command {
            Command::Tasks(TasksArgs {
                command: TasksCommand::Complete(args),
            }) => {
                assert_eq!(args.id, "task-1");
                assert_eq!(args.token, "lease-tok");
                assert_eq!(args.note.as_deref(), Some("done"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_subcommand_auth_token() {
        let cli = Cli::try_parse_from(["board", "whoami", "--token", "auth-tok"]).unwrap();
        match cli.command {
            Command::Whoami(auth) => assert_eq!(auth.auth_token.as_deref(), Some("auth-tok")),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parses_serve_token() {
        let cli = Cli::try_parse_from(["board", "serve", "--memory", "--token", "srv-tok"])
            .unwrap();
        match cli.command {
            Command::Serve(args) => {
                assert!(args.memory);
                assert_eq!(args.token.as_deref(), Some("srv-tok"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn parse_labels_validates_kv() {
        let labels = parse_labels(&["env=prod".into(), "note=a=b".into()]).unwrap();
        assert_eq!(labels.get("env").map(String::as_str), Some("prod"));
        assert_eq!(labels.get("note").map(String::as_str), Some("a=b"));
        assert!(parse_labels(&["missing-eq".into()]).is_err());
        assert!(parse_labels(&["=val".into()]).is_err());
    }
}
