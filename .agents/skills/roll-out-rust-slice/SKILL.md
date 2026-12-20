---
name: roll-out-rust-slice
description: Prepare and verify a reversible Rust cutover, then propose retirement of the legacy slice.
---

Inputs: signed-off evidence, approved rollout policy, ownership, data compatibility and rollback plan.
1. Validate deployment and rollback in staging. Prove old/new compatibility for any shared state, or state exactly how data is restored. Do not put irreversible schema changes in the first traffic switch.
2. Recommend replay or approved shadow mode, then a flag/canary for this path. Shadow writes must be suppressed or isolated. Define stop thresholds and signals, such as unexplained diffs, errors, inconsistent persisted state, duplicate effects and latency regression.
3. Obtain approval before production changes. Verify the running revision and observed behavior, not just CI status. If thresholds trip, follow the approved rollback plan; if no authority exists, report and stop.
4. Propose legacy removal only after the agreed observation window, settled exceptions and ownership sign-off. Keep contract fixtures and Rust invariant checks; drop TS runtime and bridges only after verifying no remaining consumers or rollback dependency.
Handoff: rollout/rollback evidence with exact versions and the approval needed for final retirement.
