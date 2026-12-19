# AGENTS.md

Guidelines for agents (and humans) working in this repo.

uima-framework is the framework my services are built on, so a service writes only its business code
and its vendor integrations. It holds the Rust crates, rules, CI and nix setup for sowah, nova-el,
techo and genkan.

- How to write the code, and what a project's repo has around it: `docs/rules/`. How to set up or
  maintain a service's repo: the `new-service` skill, `skills/new-service/SKILL.md`.
- Every rule on one page, with its level and how it is checked, to go through when reviewing a
  change: `docs/rules/index.md`.
- How this repo's crates are laid out, named and split into light and heavy: `docs/architecture.md`.
- The standards the framework follows, for an app working on the same thing: `docs/references.md`.
- The plan and its decisions: `docs/plan.md`, a local file that isn't committed; read it, when
  present, before adding a crate.

## Rules

- **Rewrite, don't copy.** The services and any other existing code are reference implementations
  only. Never copy files from them; reuse their test cases as the spec for the rewrite.
- **Common things only.** No app-specific error variants, table names, routes or metric prefixes;
  take them as parameters or leave them in the app.
- **Own everything but the business.** The framework holds what a service needs that isn't its
  business: plumbing, wiring and infrastructure, even when only one service has it today. Domain
  rules, use cases and routes stay in the service, and usually vendor integrations too. One that
  several services use can move here; that's my call.

## Checks

Before a commit, run `just check test` (U-RUN-CHECKS).
