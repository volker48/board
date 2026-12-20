---
name: build-port-comparator
description: Build or extend the shared differential harness and the adapter for one approved migration slice.
---

Inputs: reviewed contract, pinned source and expected observations, approved fixtures.

Use one shared runner plus one adapter per slice. Read [Comparator design and examples](references/comparator-layout.md) before designing the first runner or adding a transport.
1. Reuse the runner if present. Add the smallest adapter that drives the real entry point; otherwise implement one end-to-end runner with one slice, not a generic framework.
2. Use identical inputs and isolated state for both sides. Set clock/seed/config and reset DB, filesystem or queues as applicable. Do not duplicate real writes or external calls.
3. Capture output/error, exit or status, persisted state and relevant events. Keep absence distinct from null; use exact field comparison by default. Implement only reviewed normalizations and assert explicit new outcomes for approved differences.
4. Prove the checker: TS against itself must match; a candidate stub returning the wrong value must fail at the intended field. Also demonstrate that a crash/timeout and a missing required observation aren’t reported as a pass. For a stateful slice, inject a wrong effect as well as a wrong response.
5. Add representative positive and negative fixtures, a reviewer-controlled holdout, and reproducible reporting. When useful, add seeded generation and emit the minimized failing input. Wire the suite into CI independently of the port; required skips and zero executed cases fail.
Handoff: one real command, case manifest, reviewed comparison rules, proof of a match and deliberate failure, and a redacted example report. No candidate implementation or acceptance rebaseline in this change.
