---
name: define-port-contract
description: Define the behavioral contract and invariants for one slice of a whole-system Rust migration.
---

Inputs: slice goal, TypeScript revision and runnable entry point, callers and persisted data.
1. Trace one real workflow end to end. List observable outputs, errors, state changes and emitted effects.
2. Reproduce normal, failure, and boundary cases on TypeScript. Pin the commit, runtime, dependency lockfile, and fixtures.
3. Classify each relevant behavior: preserve, deliberately tighten, or retire. Mark unknowns; do not infer intent from legacy code. Get approval on breaks, caller impact and compatibility/versioning.
4. Name the invalid state or transition the Rust design should prevent. Specify the evidence: compile-fail or API construction test when appropriate; runtime rejection and unchanged state for external input.
5. Write the contract before implementation: entry point, observations, comparator rules, approved exceptions, data compatibility, non-goals and dependencies.
Handoff: reviewed slice contract, pinned source, representative cases and open decisions. Do not start the port if a material behavior is unresolved.
