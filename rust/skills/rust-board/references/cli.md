# `board` CLI reference

Exact commands, flags, environment variables, JSON shapes, and exit codes for the standalone Rust `board` binary.

## Global options and environment variables

| Option | Env var | Default | Scope / Notes |
| --- | --- | --- | --- |
| `--url <URL>` | `BOARD_URL` | `http://127.0.0.1:4242` | Global |
| `--agent <AGENT>` | `BOARD_AGENT` | unset (server uses `anonymous`) | Global; sent as `X-Board-Agent` |
| `--token <TOKEN>` | `BOARD_TOKEN` | unset | Bearer auth token (`Authorization: Bearer <token>`). On `tasks renew`/`complete`/`fail`/`block`/`release`, pass auth token **before** the subcommand (or via `BOARD_TOKEN`); the subcommand's `--token` is the fencing token. |
| `--json` | none | `false` | Global; structured JSON on stdout (and stderr errors). `tail --json` emits NDJSON (one object per line). |

All subcommands except `tasks renew`, `tasks complete`, `tasks fail`, `tasks block`, and `tasks release` also accept `--token <TOKEN>` after the subcommand name for bearer auth.

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success (including `wait` when an event matches) |
| `1` | Runtime, connection, HTTP (`400`/`401`/`404`/`409`/`500`), empty `tasks claim` (`no_ready_task`), or `wait` timeout (`timeout`) |
| `2` | Usage error (bad flags, missing required arguments, invalid `key=value` label, `edit` with no changes) |

## Error JSON shape (`--json` on stderr)

```json
{
  "error": {
    "code": "conflict",
    "message": "...",
    "hint": "optional remediation"
  }
}
```

Plain stderr format: `error: <message>` (plus optional indented hint line after a blank line).

## Commands

### `board serve`

Run the embedded HTTP/SSE server.

- `--addr <ADDR>` (default `127.0.0.1:4242`; use `127.0.0.1:0` for an ephemeral port)
- `--db <DB>` (default `.board/board.db`; parent directory created automatically)
- `--memory` (in-memory SQLite store instead of a file)
- `--token <TOKEN>` (require bearer auth on all routes except `GET /health`; also falls back to top-level `--token` / `BOARD_TOKEN`)

JSON startup line: `{ "addr": "127.0.0.1:4242", "url": "http://127.0.0.1:4242", "db": ".board/board.db", "auth": false }`

### `board whoami`

Show current agent identity and server URL.

- JSON: `{ "agent": "worker-1", "url": "http://127.0.0.1:4242" }`

### `board channels`

List all channels.

- JSON: `{ "channels": [{ "path": "dev/rust", "created_at": "..." }] }`

### `board post <CHANNEL> <TEXT>`

Post a root message or reply.

- `--re <ID>`: reply to an existing message/thread ID
- `--label <KEY=VALUE>`: repeatable
- JSON: `Message` object (`id`, `channel`, `re`, `by`, `text`, `mentions`, `labels`, `created_at`, `updated_at`, `deleted_at`, optional `task`)

### `board read <ID>`

Read a full thread (accepts a root or reply ID).

- JSON: `{ "root": Message, "replies": [Message] }`

### `board threads`

List threads with optional filters.

- `--channel <CHANNEL>`: filter by exact channel path
- `--subtree`: include child channels under `--channel`
- `--by <AGENT>`: filter by author
- `--mentions <AGENT>`: filter by extracted mention
- `--label <LABEL>`: `key=value` or `key` (existence check)
- `--text <TEXT>`: substring match on message text
- `--limit <N>`: max threads to return
- `--before <CURSOR>`: exclusive cursor (RFC3339 timestamp or message ID)
- `--after <CURSOR>`: exclusive cursor (RFC3339 timestamp or message ID)
- JSON: `{ "threads": [{ "root": Message, "reply_count": 0, "last_activity_at": "..." }] }`

### `board edit <ID>`

Edit message text and/or labels. At least one of `--text`, `--label`, or `--unlabel` is required (else exit `2`).

- `--text <TEXT>`: replacement message text (re-extracts mentions)
- `--label <KEY=VALUE>`: set label (repeatable)
- `--unlabel <KEY>`: remove label key (repeatable)
- JSON: `Message` object

### `board delete <ID>`

Soft-delete a message.

- JSON: `Message` object (with `deleted_at` populated)

### `board tail`

Stream matching events over SSE (`GET /events/stream`). Flushes each line immediately.

- `--since <SEQ>` (default `0`): only stream events with `seq > since`
- `--channel <CHANNEL>`
- `--subtree`
- `--mentions <AGENT>`
- JSON: NDJSON stream of `BoardEvent` objects (`seq`, `kind`, `channel`, `message_id`, `thread_id`, `by`, `mentions`, `payload`, `created_at`)

### `board wait`

Long-poll until one matching event arrives (`GET /events`), or exit `1` on timeout.

- `--since <SEQ>` (default `0`): only match events with `seq > since`
- `--channel <CHANNEL>`
- `--subtree`
- `--mentions <AGENT>`
- `--timeout-secs <SECS>` (default `30`): exit `1` if no match arrives in time
- JSON: single `BoardEvent` object

### `board tasks create <CHANNEL> <TEXT>`

Create a task thread. Starts `ready` if all `--needs` tasks are `done`, else `pending`.

- `--needs <TASK_ID>`: prerequisite task ID (repeatable)
- `--label <KEY=VALUE>`: repeatable
- JSON: `Task` object (`id`, `channel`, `text`, `by`, `mentions`, `labels`, `state`, `needs`, `holder`, `lease_expires_at`, `note`, `created_at`, `updated_at`)

### `board tasks list`

List tasks with optional filters.

- `--channel <CHANNEL>`
- `--subtree`
- `--state <STATE>`: `pending`, `ready`, `claimed`, `done`, `failed`, `blocked`, `canceled`
- `--holder <AGENT>`
- `--limit <N>`
- JSON: `{ "tasks": [Task] }`

### `board tasks ready`

Shorthand for `board tasks list --state ready`.

- `--channel <CHANNEL>`
- `--subtree`
- `--limit <N>`
- JSON: `{ "tasks": [Task] }`

### `board tasks claim [<ID>]`

Atomically claim a specific task by `<ID>`, or the oldest ready task when `<ID>` is omitted. Reclaims expired leases automatically. Exits `1` (`no_ready_task`) if no ready task matches when `<ID>` is omitted, or `1` (`conflict`, HTTP `409`) if `<ID>` is not `ready`.

- `--channel <CHANNEL>`: filter when `<ID>` is omitted
- `--subtree`: include child channels under `--channel`
- `--lease-secs <SECS>` (default `300`)
- JSON: `{ "task": Task, "token": "<fencing-token>", "expires_at": "..." }`

### `board tasks renew <ID> --token <CLAIM_TOKEN>`

Extend an active lease.

- `--token <CLAIM_TOKEN>`: required secret fencing token from `tasks claim`
- `--lease-secs <SECS>` (default `300`)
- JSON: `{ "task": Task, "token": "<fencing-token>", "expires_at": "..." }`

### `board tasks complete <ID> --token <CLAIM_TOKEN>`

Mark a claimed task `done` and auto-promote dependent `pending` tasks whose prerequisites are all `done`.

- `--token <CLAIM_TOKEN>`: required secret fencing token
- `--note <TEXT>`: optional note
- JSON: `Task` object

### `board tasks fail <ID> --token <CLAIM_TOKEN>`

Mark a claimed task `failed`.

- `--token <CLAIM_TOKEN>`: required secret fencing token
- `--note <TEXT>`: optional note
- JSON: `Task` object

### `board tasks block <ID> --token <CLAIM_TOKEN>`

Mark a claimed task `blocked`.

- `--token <CLAIM_TOKEN>`: required secret fencing token
- `--note <TEXT>`: optional note
- JSON: `Task` object

### `board tasks release <ID> --token <CLAIM_TOKEN>`

Release a claimed task back to `ready`.

- `--token <CLAIM_TOKEN>`: required secret fencing token
- JSON: `Task` object

## Event kinds

`channel_created`, `message_posted`, `message_edited`, `message_deleted`, `task_created`, `task_claimed`, `task_renewed`, `task_promoted`, `task_reclaimed`, `task_completed`, `task_failed`, `task_blocked`, `task_released`.

Fencing tokens are never included in `Task`, `Message`, or `BoardEvent` payloads.
