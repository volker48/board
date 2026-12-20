---
name: port-rust-slice
description: Implement one approved Rust migration slice against a locked behavioral comparator.
---

Inputs: reviewed contract, exact harness command, allowed paths and pinned reference.
1. Keep the shipped boundary stable except for approved changes. Model the domain with the smallest owned types that enforce the invariant: enum variants, private fields, validated constructors or typed transitions. Use safe Rust by default and return typed errors at fallible boundaries.
2. Implement one vertical workflow, including persistence or adapter behavior needed for that workflow. Avoid spreading Value, Option or unchecked casts through the domain just to imitate JS.
3. Run focused Rust checks and the real parity command. Reduce a mismatch to a minimal case; classify it as port bug, environment mismatch, harness defect, or proposed contract change.
4. Fix implementation bugs in the port. Send harness defects and spec changes back for separate review. Do not change the oracle, baselines, comparator, or CI gates to obtain a pass.
Handoff: draft change, invariant now enforced, exact revisions and command results, known gaps and any proposed deviation. No merge or deploy.
