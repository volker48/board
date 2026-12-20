---
name: verify-rust-port
description: Independently verify a Rust port candidate through the real entry point and review its correctness evidence.
---

Inputs: contract, exact candidate and oracle revisions, fixture/holdout set, and release target.
1. Review the diff for comparator, fixture, dependency or CI changes and hidden fallbacks to TypeScript. Check that the artifact being tested is the artifact described.
2. Run Rust-native tests, existing caller tests against the Rust path, parity with holdouts, and required integration tests. Verify persisted data across restart/reopen, side effects, malformed input and error handling where relevant.
3. Check each claimed invariant with the right evidence: public API or compile-fail checks for compile-time claims, runtime negative/property tests and state observations for runtime claims. Confirm each approved behavioral change hits its new target result.
4. Report exact versions, executed counts, skipped cases, unexpected differences, and limits. A local pass is not staging or production evidence. Performance and operational checks must use representative workloads.
Handoff: pass or block with a reproducible case and a short evidence receipt. Do not weaken gates or approve your own implementation.
