---
status: accepted
date: 2026-12-07
deciders: [user]
related: ["0134", "0172"]
informed-by:
  - 'CI history 2026-09-16 to 2026-12-07: 1,258 runs, 245 failed test jobs read; about 30 flaky tests, almost all in the Playwright e2e suite; 4 of the last 20 background runs on main passed'
  - 'four audit seats, 2026-12-07 (tmp/test-audit/*.md, not committed): each test judged against the TDD rule'
  - 'owner, 2026-12-07: "nuke these tests. don''t need them" and "remove every test that does not lie under this", with the TDD skill text; then the full audit, approved with the 9 security guards and the stand-in CLI tests kept'
---

# 0178. Tests follow the TDD rule, and slow, timed and e2e tests are removed

## Context and Problem Statement

The `background` workflow failed on most runs. The failures came from tests that drive WebKit,
tmux or a pty, start a real server, sleep, or wait on a deadline. A failure from such a test
said nothing about the change under test, so the owner stopped trusting the suite.

## Decision Outcome

- `skills/kit/skills/tdd/SKILL.md` holds the owner's TDD text word for word. Only its description
  is shorter, to meet ADR 0172. It owns when a test is worth adding and what makes a test bad.
  `AGENTS.md` and `blocks/prove-it-works/SKILL.md` point to it. The test rule of ADR 0134 still
  owns the shape of a test that is written.
- Every test that the TDD text calls bad is deleted: the whole Playwright e2e suite, and the Rust,
  Vitest, Python and Swift tests that use a real server, a pty, tmux, sleeps, deadlines, races,
  git remotes, real machine state, or mostly mocks. The CI `e2e` job and the `--e2e` step of
  `scripts/dev.sh` go with them.
- Kept although they use a real boundary: 9 tests that are the only check on auth, a trust
  boundary or data loss, such as `an_agent_pane_cannot_answer_a_waiting_hook` and
  `tests/serve/guards.rs`. Also kept: the serve route tests that use a stand-in CLI, because
  they check status codes and file state too.

### Consequences

- Good, because a red CI run points at a real break, and the suite runs faster.
- Bad, because the web UI has no browser test. A UI change is checked by the TDD skill's
  closest useful check, such as a screenshot loop or a manual run.
- Bad, because timing contracts (ring, listing and guard deadlines) have no test. A bug a user
  hits in them gets a focused regression test only when a cheap, deterministic one exists.
- `web/perf/run.mjs` stays as a manual speed tool. It is not a test and CI does not run it.
