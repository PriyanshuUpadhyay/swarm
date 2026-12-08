---
status: accepted
date: 2026-12-08
deciders: [user]
related: ["0075", "0178"]
informed-by:
  - 'research ~/.swarm/reports/2026-12-08-leostera-agent-tools.md, with trials of cargo-gc, semguard, and git-twig on this repo'
  - 'owner, 2026-12-08: "both", then "yes, but auto mode (7)" to the defaults: both tools optional, no CI or agent plugin change'
---

# 0181. Dev builds use cargo-gc, and semguard checks project rules

## Context and Problem Statement

Each chat has its own worktree, and a long-lived worktree's `target/` grows with every commit it
builds; one branch target reached 6.8 GB. Several swarm rules live only in Markdown, so nothing
checks them in code.

In a trial on 6 swarm commits, `cargo gc build` kept `target/debug` at 1.50 GiB against 2.71 GiB
for plain cargo, with the same total build time. semguard checked two swarm rules as Datalog
queries over the whole repo in about 0.25 s; its built-in packs reported about 1,400 findings, most
of them style that no swarm rule asks for.

## Decision Outcome

- `scripts/dev.sh` runs `cargo-build`, `clippy`, `clippy-serve`, `test`, `test-serve`, and the
  `clippy` and `test` commands in `test-flow` through `cargo gc` when `cargo-gc` is on PATH, and
  through plain cargo when it is not. The `fmt` commands keep plain cargo.
- `scripts/dev.sh check` has a `semguard` step after `kit`. It runs `semguard check --no-server`
  for the `swarm` crate and `paperclip-flow`. Both use the same `.semguard/rules/` and
  `.semguard/lib/`, with built-in packs off. The step prints `skip` when semguard is missing.
- The first rules are `no-find-grep` (from the Shell tools rule in the owner's `AGENTS.md`) and
  `serve-loopback` (ADR 0075). Each rule names its source in its header comment.
- `scripts/dev.sh doctor` prints an `ok` or `fix` line for each tool.
- CI does not change, because it does not call `dev.sh`. No agent plugin is installed.

### Consequences

- Good: a long-lived worktree's `target/` stays near the size of one build.
- Good: a rule that code can check fails `scripts/dev.sh check` with the file, the line, and the
  rule's reason.
- Bad: cargo-gc removes what only another `Cargo.lock` or toolchain uses in the same `target/`, so
  switching back rebuilds it; rust-analyzer's own artifacts in `target/` age out the same way.
- Bad: the rules catch the plain case, not every case. The command check misses `sh -c "find ..."`,
  and the loopback check catches only certain literal forms and `UNSPECIFIED` constants. It misses
  literals in macros such as `format!`, a nonzero port literal on the `Ipv4Addr::new` line, and
  array forms such as `SocketAddr::from(([0, 0, 0, 0], port))`.
- Bad: both tools are young single-author projects (v0.2 and v0.8). Because both are optional, a
  removal is a revert of this change.
- Neutral: `cargo install semguard` needs rustc 1.98, newer than this repo's 1.96.0, so `doctor`
  points to the release binary.
