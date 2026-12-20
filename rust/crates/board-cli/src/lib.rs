pub mod cli;
pub mod client;
pub mod error;
pub mod format;

use std::io::{self, Write};
use std::time::Duration;

use board_core::BoardStore;
use clap::Parser;
use serde::Serialize;
use serde_json::json;

use crate::cli::{parse_labels, Cli, Command, ServeArgs, TasksCommand};
use crate::client::{BoardClient, EventsQuery, TasksQuery, ThreadsQuery};
use crate::error::CliError;

pub async fn run_from_env() -> i32 {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            let code = err.exit_code();
            let _ = err.print();
            return code;
        }
    };
    let json_mode = cli.json;
    let mut out = io::stdout().lock();
    match execute(cli, &mut out).await {
        Ok(()) => 0,
        Err(err) => {
            let _ = writeln!(io::stderr(), "{}", err.format_stderr(json_mode));
            err.exit_code
        }
    }
}

pub async fn execute<W: Write>(cli: Cli, out: &mut W) -> Result<(), CliError> {
    let json_mode = cli.json;
    let url = cli.url.clone();
    let agent = cli.agent.clone();
    let global_token = cli.token.clone();

    let make_client = |sub_token: Option<&str>| -> Result<BoardClient, CliError> {
        let token = sub_token.or(global_token.as_deref());
        BoardClient::new(&url, agent.as_deref(), token)
    };

    match cli.command {
        Command::Serve(args) => run_serve(args, global_token, json_mode, out).await,
        Command::Whoami(auth) => {
            let client = make_client(auth.auth_token.as_deref())?;
            let me = client.me().await?;
            if json_mode {
                write_json(out, &json!({ "agent": me.agent, "url": client.url() }))
            } else {
                writeln_out(out, &format::format_whoami(&me.agent, client.url()))
            }
        }
        Command::Channels(auth) => {
            let client = make_client(auth.auth_token.as_deref())?;
            let channels = client.list_channels().await?;
            if json_mode {
                write_json(out, &json!({ "channels": channels }))
            } else {
                let text = format::format_channels(&channels);
                if text.is_empty() {
                    Ok(())
                } else {
                    writeln_out(out, &text)
                }
            }
        }
        Command::Post(args) => {
            let labels = parse_labels(&args.labels)?;
            let client = make_client(args.auth.auth_token.as_deref())?;
            let msg = client
                .post_message(&args.channel, &args.text, args.re.as_deref(), labels)
                .await?;
            if json_mode {
                write_json(out, &msg)
            } else {
                writeln_out(out, &format::format_message_one_line(&msg))
            }
        }
        Command::Read(args) => {
            let client = make_client(args.auth.auth_token.as_deref())?;
            let thread = client.read_thread(&args.id).await?;
            if json_mode {
                write_json(out, &thread)
            } else {
                writeln_out(out, &format::format_thread(&thread))
            }
        }
        Command::Threads(args) => {
            let client = make_client(args.auth.auth_token.as_deref())?;
            let threads = client
                .list_threads(&ThreadsQuery {
                    channel: args.channel,
                    subtree: args.subtree,
                    by: args.by,
                    mentions: args.mentions,
                    label: args.label,
                    text: args.text,
                    limit: args.limit,
                    before: args.before,
                    after: args.after,
                })
                .await?;
            if json_mode {
                write_json(out, &json!({ "threads": threads }))
            } else {
                let text = format::format_threads(&threads);
                if text.is_empty() {
                    Ok(())
                } else {
                    writeln_out(out, &text)
                }
            }
        }
        Command::Edit(args) => {
            if args.text.is_none() && args.labels.is_empty() && args.unlabels.is_empty() {
                return Err(CliError::usage(
                    "edit requires at least one of --text, --label, or --unlabel",
                ));
            }
            let set_labels = parse_labels(&args.labels)?;
            let client = make_client(args.auth.auth_token.as_deref())?;
            let msg = client
                .edit_message(&args.id, args.text.as_deref(), set_labels, args.unlabels)
                .await?;
            if json_mode {
                write_json(out, &msg)
            } else {
                writeln_out(out, &format::format_message_one_line(&msg))
            }
        }
        Command::Delete(args) => {
            let client = make_client(args.auth.auth_token.as_deref())?;
            let msg = client.delete_message(&args.id).await?;
            if json_mode {
                write_json(out, &msg)
            } else {
                writeln_out(out, &format::format_message_one_line(&msg))
            }
        }
        Command::Tail(args) => {
            let client = make_client(args.auth.auth_token.as_deref())?;
            let query = EventsQuery {
                since: args.since,
                channel: args.channel,
                subtree: args.subtree,
                mentions: args.mentions,
            };
            client
                .tail_events(&query, |event| {
                    if json_mode {
                        let line = serde_json::to_string(&event)?;
                        writeln_flush(out, &line)
                    } else {
                        writeln_flush(out, &format::format_event_line(&event))
                    }
                })
                .await
        }
        Command::Wait(args) => {
            let client = make_client(args.auth.auth_token.as_deref())?;
            let query = EventsQuery {
                since: args.since,
                channel: args.channel,
                subtree: args.subtree,
                mentions: args.mentions,
            };
            let timeout = Duration::from_secs(args.timeout_secs);
            match client.wait_event(&query, timeout).await? {
                Some(event) => {
                    if json_mode {
                        write_json(out, &event)
                    } else {
                        writeln_out(out, &format::format_event_line(&event))
                    }
                }
                None => Err(CliError::timeout(format!(
                    "no matching event within {}s",
                    args.timeout_secs
                ))),
            }
        }
        Command::Tasks(tasks) => match tasks.command {
            TasksCommand::Create(args) => {
                let labels = parse_labels(&args.labels)?;
                let client = make_client(args.auth.auth_token.as_deref())?;
                let task = client
                    .create_task(&args.channel, &args.text, args.needs, labels)
                    .await?;
                if json_mode {
                    write_json(out, &task)
                } else {
                    writeln_out(out, &format::format_task_line(&task))
                }
            }
            TasksCommand::List(args) => {
                let client = make_client(args.auth.auth_token.as_deref())?;
                let tasks = client
                    .list_tasks(&TasksQuery {
                        channel: args.channel,
                        subtree: args.subtree,
                        state: args.state,
                        holder: args.holder,
                        limit: args.limit,
                    })
                    .await?;
                if json_mode {
                    write_json(out, &json!({ "tasks": tasks }))
                } else {
                    let text = format::format_tasks(&tasks);
                    if text.is_empty() {
                        Ok(())
                    } else {
                        writeln_out(out, &text)
                    }
                }
            }
            TasksCommand::Ready(args) => {
                let client = make_client(args.auth.auth_token.as_deref())?;
                let tasks = client
                    .list_tasks(&TasksQuery {
                        channel: args.channel,
                        subtree: args.subtree,
                        state: Some("ready".to_string()),
                        holder: None,
                        limit: args.limit,
                    })
                    .await?;
                if json_mode {
                    write_json(out, &json!({ "tasks": tasks }))
                } else {
                    let text = format::format_tasks(&tasks);
                    if text.is_empty() {
                        Ok(())
                    } else {
                        writeln_out(out, &text)
                    }
                }
            }
            TasksCommand::Claim(args) => {
                let client = make_client(args.auth.auth_token.as_deref())?;
                match client
                    .claim_task(
                        args.id.as_deref(),
                        args.channel.as_deref(),
                        args.subtree,
                        args.lease_secs,
                    )
                    .await?
                {
                    Some(claimed) => {
                        if json_mode {
                            write_json(out, &claimed)
                        } else {
                            writeln_out(out, &format::format_claimed_task(&claimed))
                        }
                    }
                    None => Err(CliError::runtime("no_ready_task", "no ready task")),
                }
            }
            TasksCommand::Renew(args) => {
                let client = make_client(None)?;
                let claimed = client
                    .renew_task(&args.id, &args.token, args.lease_secs)
                    .await?;
                if json_mode {
                    write_json(out, &claimed)
                } else {
                    writeln_out(out, &format::format_claimed_task(&claimed))
                }
            }
            TasksCommand::Complete(args) => {
                let client = make_client(None)?;
                let task = client
                    .settle_task(&args.id, "complete", &args.token, args.note.as_deref())
                    .await?;
                if json_mode {
                    write_json(out, &task)
                } else {
                    writeln_out(out, &format::format_task_line(&task))
                }
            }
            TasksCommand::Fail(args) => {
                let client = make_client(None)?;
                let task = client
                    .settle_task(&args.id, "fail", &args.token, args.note.as_deref())
                    .await?;
                if json_mode {
                    write_json(out, &task)
                } else {
                    writeln_out(out, &format::format_task_line(&task))
                }
            }
            TasksCommand::Block(args) => {
                let client = make_client(None)?;
                let task = client
                    .settle_task(&args.id, "block", &args.token, args.note.as_deref())
                    .await?;
                if json_mode {
                    write_json(out, &task)
                } else {
                    writeln_out(out, &format::format_task_line(&task))
                }
            }
            TasksCommand::Release(args) => {
                let client = make_client(None)?;
                let task = client.release_task(&args.id, &args.token).await?;
                if json_mode {
                    write_json(out, &task)
                } else {
                    writeln_out(out, &format::format_task_line(&task))
                }
            }
        },
    }
}

async fn run_serve<W: Write>(
    args: ServeArgs,
    global_token: Option<String>,
    json_mode: bool,
    out: &mut W,
) -> Result<(), CliError> {
    let token = args.token.or(global_token);
    let db_label = if args.memory {
        "memory".to_string()
    } else {
        if let Some(parent) = args.db.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    CliError::runtime(
                        "io_error",
                        format!("failed to create database directory {}: {err}", parent.display()),
                    )
                })?;
            }
        }
        args.db.display().to_string()
    };

    let store = if args.memory {
        BoardStore::open_in_memory()
    } else {
        BoardStore::open(&args.db)
    }
    .map_err(|err| CliError::runtime("store_error", format!("failed to open store: {err}")))?;

    let listener = tokio::net::TcpListener::bind(args.addr)
        .await
        .map_err(|err| {
            CliError::runtime("bind_error", format!("failed to bind {}: {err}", args.addr))
        })?;
    let local_addr = listener.local_addr().map_err(|err| {
        CliError::runtime("bind_error", format!("failed to read bound address: {err}"))
    })?;

    if json_mode {
        let line = serde_json::to_string(&json!({
            "addr": local_addr.to_string(),
            "url": format!("http://{local_addr}"),
            "db": db_label,
            "auth": token.is_some(),
        }))?;
        writeln_flush(out, &line)?;
    } else {
        let auth = if token.is_some() { "bearer" } else { "none" };
        writeln_flush(
            out,
            &format!("url   http://{local_addr}\ndb    {db_label}\nauth  {auth}"),
        )?;
    }

    board_server::serve_listener(listener, store, token)
        .await
        .map_err(|err| CliError::runtime("server_error", format!("server exited: {err}")))
}

fn write_json<W: Write, T: Serialize>(out: &mut W, value: &T) -> Result<(), CliError> {
    let text = serde_json::to_string_pretty(value)?;
    writeln_out(out, &text)
}

fn writeln_out<W: Write>(out: &mut W, text: &str) -> Result<(), CliError> {
    writeln!(out, "{text}")
        .map_err(|err| CliError::runtime("io_error", format!("failed to write output: {err}")))
}

fn writeln_flush<W: Write>(out: &mut W, text: &str) -> Result<(), CliError> {
    writeln_out(out, text)?;
    out.flush()
        .map_err(|err| CliError::runtime("io_error", format!("failed to flush output: {err}")))
}
