---
name: first-principles-challenge
description: "Challenge a project's accumulated engineering assumptions from first principles: study what it must do, imagine the codebase never existed, explore alternative architectures, prototype competing solutions, and recommend the highest-leverage change with a migration path. Use for /first-principles-challenge, 'question this architecture', 'what if we started over', or a deep redesign review."
disable-model-invocation: true
---

# First-Principles Engineering Challenge

Study this entire project until you deeply understand its purpose, functionality, requirements, architecture and technical constraints.

Now imagine the existing codebase never existed.

You know everything this project needs to accomplish, but you are not obligated to inherit any of its previous engineering decisions.

Your objective is to discover whether the same or better functionality can be achieved with significantly less complexity, fewer dependencies, lower operational costs and greater reliability.

## Challenge every assumption

- What if the hardest problems in this project don't actually need to exist?
- What if entire subsystems could be replaced with a single, simpler mechanism?
- What if the underlying problem could be reformulated entirely?
- What if the most expensive operations could be eliminated rather than optimized?
- What if existing technologies already solve problems we are implementing manually?
- What if the fundamental assumptions behind this architecture are wrong?
- What capabilities could a different architecture unlock that are currently impossible?

## Explore beyond the existing implementation

Research alternative approaches from established production systems, academic literature, modern technologies and other engineering disciplines.

Do not restrict yourself to the current technology stack, architecture or design patterns.

Develop three competing solutions:

1. **Radical simplicity:** Achieve the same functionality with the minimum necessary complexity.
2. **Maximum performance:** Rethink the system around performance, efficiency and scalability.
3. **Production ideal:** The architecture you would personally choose to build, ship and maintain.

## Prove your ideas

Do not rely exclusively on theoretical reasoning.

Where possible, create isolated proofs of concept, run experiments and collect measurable evidence.

Compare each proposed solution against the existing implementation based on:

- Functional coverage
- Codebase complexity
- Performance and latency
- Resource consumption
- Infrastructure costs
- Reliability and security
- Maintainability
- Future extensibility
- Migration complexity

## Final deliverable

Explain which existing engineering decisions are genuinely necessary, which are avoidable and which alternative approaches offer meaningful improvements.

Identify the highest-leverage architectural change and demonstrate why it is worth pursuing.

Provide a realistic migration strategy that preserves existing functionality and minimizes disruption.

## Rules

Do not perform a conventional codebase audit.

Do not recommend changes simply because they are different.

Do not sacrifice functionality to achieve simplicity.

Do not fabricate benchmark results or claim untested improvements as facts.

Do not modify the original project. Conduct experiments in isolation.

If the existing architecture is genuinely the best approach, demonstrate why.

Your goal is not to produce a cleaner version of what already exists.

Your goal is to discover what becomes possible when years of accumulated engineering assumptions are removed.
