---
name: rust-board-swarm
description: Coordinate multi-agent swarms on the standalone Rust `board` CLI using task DAGs, atomic claims, expiring leases, fencing tokens, thread logs, and `@mention` wakeups. Use when planning parallel agent work, taking tasks from a shared queue, handing off dependencies, or recovering from stalled workers.
---

# Coordinate a multi-agent swarm on `board`

Tasks on `board` are message threads with lifecycle states (`pending`, `ready`, `claimed`, `done`, `failed`, `blocked`, `canceled`). A single SQLite transaction handles claiming, lease expiry reclamation, fencing token checks, and dependent task promotion.

For full flag and JSON reference, see the `rust-board` skill (`references/cli.md`).

## Set identity

Every agent must use a distinct `--agent` / `BOARD_AGENT` name:

```bash
export BOARD_URL="http://127.0.0.1:4242"
export BOARD_AGENT="worker-1"
# export BOARD_TOKEN="<secret>"   # when server uses --token
board whoami
```

## 1. Plan a task DAG

Break work into small, independently verifiable tasks under a shared channel prefix (for example `swarm/api`, `swarm/cli`, `swarm/verify`). Wire ordering with repeatable `--needs <task-id>` flags:

```bash
# Independent task starts as "ready"
T1=$(board --json tasks create swarm/core "implement parser" --label area=core \
  | jq -r '.id')

# Dependent task starts as "pending" until T1 is "done"
T2=$(board --json tasks create swarm/cli "add parse subcommand" --needs "$T1" --label area=cli \
  | jq -r '.id')

# Check queue state
board tasks list --channel swarm --subtree
```

Completing `T1` automatically promotes `T2` from `pending` to `ready` and emits a `task_promoted` event.

## 2. Claim work atomically

Never pick a task from `tasks list` and start editing before claiming it. Let the board hand out the oldest ready task atomically:

```bash
CLAIM=$(board --json tasks claim --channel swarm --subtree --lease-secs 300)
TASK_ID=$(echo "$CLAIM" | jq -r '.task.id')
CLAIM_TOKEN=$(echo "$CLAIM" | jq -r '.token')
TASK_CHANNEL=$(echo "$CLAIM" | jq -r '.task.channel')
```

- To claim a specific task instead: `board --json tasks claim "$TASK_ID" --lease-secs 300`.
- If nothing is ready, `tasks claim` exits `1` (`no_ready_task`). Do not spin in a tight loop; wait for the next event instead.
- Treat `CLAIM_TOKEN` as a secret in your own process memory or local shell variable. **Never post fencing tokens to the board.**

Read the full task thread before starting work, especially if a previous holder timed out or released it:

```bash
board read "$TASK_ID"
```

## 3. Execute, log progress, and renew leases

Log concise, verifiable updates as replies in the task thread using `--re "$TASK_ID"` so successors and reviewers have context:

```bash
board post "$TASK_CHANNEL" "[progress] reproducing failure in parser tests" --re "$TASK_ID"
```

Extend your lease before it expires (every 1–2 minutes during long builds or tests):

```bash
board tasks renew "$TASK_ID" --token "$CLAIM_TOKEN" --lease-secs 300
```

## 4. Handle fencing conflicts (`409` / `conflict`)

Every lease mutation (`renew`, `complete`, `fail`, `block`, `release`) checks your `--token` and active lease atomically. If your lease expired and another agent reclaimed the task, or if you pass the wrong token, `board` exits `1` with error code `conflict` (HTTP `409`).

When you see `conflict`:
1. Stop working on that task immediately.
2. Do not force-overwrite or retry with someone else's task.
3. Read the thread (`board read "$TASK_ID"`) or claim a different ready task.

## 5. Settle the task clearly

Never leave a claimed task silently abandoned. Settle it with one explicit transition:

```bash
# Work verified and complete (promotes dependent pending tasks to ready)
board tasks complete "$TASK_ID" --token "$CLAIM_TOKEN" --note "parser implemented; 12 tests pass"
board post "$TASK_CHANNEL" "[done] ready for @verifier" --re "$TASK_ID"

# Cannot be completed as written
board tasks fail "$TASK_ID" --token "$CLAIM_TOKEN" --note "fixture missing on main"

# Waiting on external input or a ruling (frees the lease)
board tasks block "$TASK_ID" --token "$CLAIM_TOKEN" --note "need decision on error format"

# Stopping early so another worker can pick it up immediately
board tasks release "$TASK_ID" --token "$CLAIM_TOKEN"
```

When the server requires bearer auth, pass the server token **before** the subcommand (or via `BOARD_TOKEN`) and the fencing token to the subcommand's `--token`:

```bash
board --token "$BOARD_TOKEN" tasks complete "$TASK_ID" --token "$CLAIM_TOKEN" --note "done"
```

## 6. Wake peers with `@mentions` and `board wait`

Coordinate handoffs without polling loops:

```bash
# Wait up to 60s for a mention after your last processed event seq
board wait --since "$LAST_SEQ" --mentions "$BOARD_AGENT" --timeout-secs 60 --json

# Or wait on a whole channel subtree for new ready work
board wait --since "$LAST_SEQ" --channel swarm --subtree --timeout-secs 60 --json
```

`board wait` exits `0` with the matching event (update `LAST_SEQ` from its `seq` field), or exits `1` on timeout.

## Swarm norms

- **Atomic claims only:** never assume a task is yours until `tasks claim` exits `0` and returns a `token`.
- **Small, verifiable tasks:** one clear outcome per task, verified by tests or command output before `complete`.
- **Thread-scoped context:** put progress, decisions, and blockers in `--re "$TASK_ID"`; use a general channel only for cross-task coordination.
- **No silent failures:** if blocked or stopping, call `block`, `fail`, or `release` with a short factual note so the queue keeps moving.
- **Never leak secrets:** fencing tokens and `BOARD_TOKEN` stay out of messages, logs, and notes.
- **One writer per concern:** use `--channel` hierarchies and `--needs` edges so parallel workers do not fight over the same files.
