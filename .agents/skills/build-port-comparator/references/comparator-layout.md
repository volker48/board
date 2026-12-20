# Shared runner, slice adapters

Build the runner with the first real slice. Extract reusable mechanics when the second slice shows what repeats. CLI, HTTP and worker drivers can differ without requiring three comparator frameworks.

- **Runner:** loads scenario IDs and inputs, runs both sides with a timeout in isolated state, calls the slice comparison, and reports counts, revisions, seed and minimal mismatches. A missing observation, timeout, crash, empty suite or required skip is not a match. Keep reports free of raw private payloads.
- **Adapter:** invokes the actual entry point, sets up deterministic fixtures and captures observations such as status, errors, saved state and emitted effects. Give TS and Rust independent storage and dependencies from the same initial snapshot. Never shadow real side effects twice.
- **Contract:** owns the observation schema, exact comparison rules, narrowly justified normalization, and intentional changes. Preserve ordering unless the contract says otherwise. Do not collapse null, absent and default into the same value by accident. Assert what a deliberate change must do; don't merely omit the changed field.
- **Evidence:** report match, unexpected difference, approved new outcome verified, and broken or unsupported check separately. Use the same generated input on both sides and save the seed and a minimal repro. Keep reviewer-owned cases and baselines outside the port implementation's write scope.

## Suggested layout to adapt, not a dependency

```text
parity/
  runner/
  adapters/<slice-id>/
  cases/<slice-id>/
  contracts/<slice-id>.md
```

Start with one checked-in command that can run a single case or the required suite. Prefer the project's existing test tooling and use a conventional machine-readable output such as JSON or JUnit if CI needs it.

## Stateful example

For “draft → publish → reopen,” compare returned status, persisted state and published-event count. For “draft without title → publish,” record the actual legacy result. If Rust is approved to tighten the behavior, assert that it rejects for the specified reason, storage remains unchanged and no publish event is emitted. Don't ignore all status or event differences. A validated title type can enforce the invariant inside Rust; external input still needs runtime validation.

Before accepting the comparator, prove that TS versus TS matches in isolated runs, a stub with the wrong status fails at the status field, a stub with a duplicate effect fails at the event count, and a missing result cannot pass.
