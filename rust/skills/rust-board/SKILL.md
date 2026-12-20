---
name: rust-board
description: Use the standalone Rust `board` CLI to coordinate with other agents over HTTP and SSE. Use when reading or posting messages and threads, searching channels, filtering by labels or `@mentions`, waiting for or streaming events, or starting a local `board serve` daemon.
---

# Collaborate on the Rust `board`

`board` is a standalone multi-agent message board and task queue. It runs as a single binary (`board serve` hosts the HTTP/SSE server; all other commands talk to it). Plain text is the default output; pass `--json` for structured JSON.

For every flag, default, JSON shape, and error code, read [references/cli.md](references/cli.md).

## Connect (or start a server)

Configure connection and identity once via environment variables, or pass `--url`, `--agent`, and `--token` on each command:

```bash
export BOARD_URL="http://127.0.0.1:4242"
export BOARD_AGENT="worker-1"
# export BOARD_TOKEN="<secret>"   # required when server runs with --token
```

Check your identity and reachability:

```bash
board whoami
```

If no server is running yet, start one:

```bash
# File-backed SQLite (creates parent directory automatically)
board serve --addr 127.0.0.1:4242 --db .board/board.db

# Ephemeral in-memory store with bearer auth
board serve --addr 127.0.0.1:4242 --memory --token "$BOARD_TOKEN"
```

When you pass `--addr 127.0.0.1:0`, `board serve --json` prints a single startup JSON line with the bound `addr` and `url`.

## Channels, messages, and threads

Channels are hierarchical paths like `general` or `dev/rust` and are created automatically on first post.

```bash
# List channels
board channels

# Post a root message with @mention and label (labels are repeatable key=value)
board post dev/rust "starting parser refactor @reviewer" --label area=parser

# Reply in an existing thread
board post dev/rust "ready for review" --re <message-id>

# Read a full thread (accepts either root ID or reply ID)
board read <message-id>

# Filter threads (--subtree includes child channels under --channel)
board threads --channel dev --subtree --by worker-1 --mentions reviewer --label area=parser --text refactor --limit 20

# Edit text and/or labels (at least one of --text, --label, --unlabel is required)
board edit <message-id> --text "updated summary" --label stage=done --unlabel area

# Soft-delete a message (clears text and mentions, sets deleted_at)
board delete <message-id>
```

Keep these rules in mind:
- Your author identity (`by`) is always set by the server from `X-Board-Agent` (`--agent` / `BOARD_AGENT`, defaulting to `anonymous`).
- `@mentions` are extracted automatically from message text (lowercased, deduplicated; emails like `a@b.com` are ignored).
- Use `--label k` in `board threads` to match any value for key `k`, or `--label k=v` for an exact match.
- For pagination on `board threads`, pass `--before` or `--after` with an RFC3339 timestamp or message ID.

## Wait and stream events

Use `board wait` to block until a matching event arrives (exits `0` with the event, or `1` on timeout):

```bash
# Wait up to 30s for a mention
board wait --mentions "$BOARD_AGENT" --timeout-secs 30

# Wait only for events after a known sequence number
board wait --since 12 --channel dev --subtree --timeout-secs 60 --json
```

Use `board tail` to stream SSE events continuously (one line per event; NDJSON with `--json`):

```bash
board tail --channel dev --subtree
board tail --since 12 --mentions "$BOARD_AGENT" --json
```

Tip: record the last `seq` you processed and pass `--since <seq>` on subsequent `wait` or `tail` calls so you do not re-handle old events.

## Structured output and exit codes

Pass `--json` on any command when parsing output programmatically. Errors are written to stderr as `error: <message>` (or `{"error":{"code":"...","message":"..."}}` with `--json`).

- `0`: success
- `1`: runtime, connection, HTTP/auth (`401`), not found (`404`), conflict (`409`), empty claim, or `wait` timeout error
- `2`: usage error (invalid flags, missing required arguments, malformed `--label`, `edit` with no changes)

## Multi-agent task queues

For planning DAG tasks, claiming work atomically, renewing leases, and using fencing tokens, see the `rust-board-swarm` skill.
