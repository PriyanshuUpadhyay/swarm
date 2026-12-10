---
name: verify-swarm
description: "Verify the Swarm web UI, HTTP API, and CLI on an isolated local instance. Use when proving UI, serve, or CLI changes in this repo."
---

# Verify Swarm

Run real-surface checks (ladder step 5) against an isolated `swarm serve` instance without touching live `~/.swarm`, port `4747`, or active panes. Follow `skills/kit/blocks/prove-it-works/SKILL.md` for proof standards and `skills/kit/references/run-folder.md` for scratch files.

## 1. Isolation

Never point a dev build at `~/.swarm` or run `swarm ui` (it binds `:4747` and opens `Swarm.app`). Always strip live session env vars and bind a scratch home under `<repo-root>/tmp/verify-swarm/`:

```sh
ROOT=$(git rev-parse --show-toplevel)
RUN="$ROOT/tmp/verify-swarm/$(date +%Y-%m-%d)-check"
VERIFY_HOME="$RUN/home"
mkdir -p "$VERIFY_HOME"
```

Run every dev binary command with `TMUX`, `TMUX_PANE`, and all `SWARM_*` variables unset (as in `scripts/dev.sh`), plus `SWARM_HOME="$VERIFY_HOME"`, `HOME="$VERIFY_HOME"`, `CLAUDE_CONFIG_DIR="$VERIFY_HOME/.claude"`, `CODEX_HOME="$VERIFY_HOME/.codex"`, `SWARM_CLAUDE_CMD=/usr/bin/false`, and `SWARM_CODEX_CMD=/usr/bin/false`.

## 2. Doctor

Run the read-only repo preflight and check that `web/dist` and `target/debug/swarm` exist:

```sh
"$ROOT/scripts/dev.sh" doctor && test -d "$ROOT/web/dist" && test -x "$ROOT/target/debug/swarm"
```

Run matching CI checks via `scripts/dev.sh check <step>...` (`web-typecheck web-lint web-test` includes `design-tokens.test.ts` against `DESIGN.md`; `test test-serve test-flow-bridge`; `kit`).

## 3. Launch

Build `web/dist` and `target/debug/swarm` first if missing or stale (`"$ROOT/scripts/dev.sh" build`), then seed a fast synthetic fixture (projects, worktree, sessions, 4-pane chat, zero live logs):

```sh
mise exec node@22 pnpm@12.16.1 -- node "$ROOT/web/perf/gen.mjs" setup \
  --home "$VERIFY_HOME" --swarm "$ROOT/target/debug/swarm" \
  --sessions 4 --history 40 --big 200 --giant 200
```

Start the isolated server on an ephemeral loopback port (mode A, matching embedded bundle and CSP):

```sh
env -u TMUX -u TMUX_PANE $(env | sed -n 's/^\(SWARM_[A-Za-z0-9_]*\)=.*/-u \1/p') \
  SWARM_HOME="$VERIFY_HOME" HOME="$VERIFY_HOME" \
  CLAUDE_CONFIG_DIR="$VERIFY_HOME/.claude" CODEX_HOME="$VERIFY_HOME/.codex" \
  SWARM_CLAUDE_CMD=/usr/bin/false SWARM_CODEX_CMD=/usr/bin/false \
  "$ROOT/target/debug/swarm" serve --port 0 --assets "$ROOT/web/dist" > "$RUN/serve.url" 2> "$RUN/serve.log" &
echo $! > "$RUN/serve.pid"
```

Line 1 of `$RUN/serve.url` prints `http://127.0.0.1:<port>/#token=<token>`. Omit `--assets` to verify the binary-embedded `WEB_ASSETS`. For fast Vite HMR iteration, pass `--dev-origin http://127.0.0.1:<vite_port>` and start `SWARM_SERVE_URL=<url> pnpm --dir "$ROOT/web" dev --port <vite_port>`.

## 4. Drive

- **Browser engine:** Prefer Playwright WebKit (`@playwright/test` in `web/node_modules`, run under `mise exec node@22 pnpm@12.16.1 -- node ...`), which matches macOS `Swarm.app` WKWebView. Use `playwriter` only when inspecting visually in Chrome.
- **Readiness:** Navigate to the printed URL and wait for `window.__swarmReady === true`.
- **Routes:** `/`, `/chat/<session-id>`, `/flow`, `/setup`.
- **Viewports and themes (`DESIGN.md`):** Check both `1440x900` (`[data-testid="sidebar"]`) and narrow `900x800` (`[data-testid="sidebar-rail"]`, `< 1024px`), in both dark (`emulateMedia({ colorScheme: "dark" })` or Settings -> Dark, since headless WebKit defaults to light) and light (`[data-testid="settings-button"]` at wide viewport or `Meta+,` -> `[data-testid="pref-theme"]`, or `emulateMedia({ colorScheme: "light" })`).
- **Verified selectors (`web/src/react/`):**
  - Shell/nav: `[data-testid="home-button"]`, `[data-testid="settings-button"]`, `[data-testid="tree-row"]`, `[data-testid="tab-strip"]`, `[data-testid="tab"]`, `[data-testid="tab-new-chat"]`.
  - Chat/panes: `[data-testid="transcript"]`, `[data-testid="row"]`, `[data-testid="composer"]`, `[data-testid="send"]`, `[data-testid="pane-strip"]`, `[data-testid="pane"]`, `[data-testid="chat-status-line"]`.
  - Panels/overlays: `[data-testid="show-changes"]`, `[data-testid="show-pr"]`, `[data-testid="show-todo"]`, `[data-testid="workspace-panel"]`, `[data-testid="background-panel"]`, `[data-testid="palette"]`, `[data-testid="settings"]`.
  - Flow: `a[aria-label="Flow"]`, `[aria-label="Setup steps"]`, `[data-testid="flow-setup-dialog"]`.
- **API checks:** Pass `-H "Authorization: Bearer <token>"` to `GET /api/snapshot`, `/api/tree`, `/api/tabs`, `/api/doctor`, `/api/flow`, `/api/badge`; `POST /api/*` also requires `Content-Type: application/json`.
- **Perf checks (transcript/scroll/sidebar/pane edits):** `web/perf/run.mjs` budgets target a release binary (`cargo build --release --features serve --bin swarm`), so build release and scrub `SWARM_*`/`TMUX` before running:
  `env -u TMUX -u TMUX_PANE $(env | sed -n 's/^\(SWARM_[A-Za-z0-9_]*\)=.*/-u \1/p') mise exec node@22 pnpm@12.16.1 -- node "$ROOT/web/perf/run.mjs" --only cold,warm,key --live-seconds 5`.

## 5. Evidence

Save screenshots and logs under `$RUN/`:
- Fail on any `pageerror`, failed `/api/*` response (`>= 400`), or app console error (note: headless WebKit logs a benign CSP parse notice on `frame-src 'http://[::1]:*'`).
- Verify `$VERIFY_HOME/.swarm/errors.jsonl` is absent or empty (`swarm serve` records server 4xx/5xx and UI toast errors there).
- Assert zero horizontal overflow (`document.documentElement.scrollWidth <= window.innerWidth`) at `1440x900` and `900x800`.
- Open and visually inspect every saved dark/light screenshot before reporting done; mark visual taste as awaiting owner review.

## 6. Cleanup

```sh
SERVE_PID=$(cat "$RUN/serve.pid" 2>/dev/null || true)
[ -n "$SERVE_PID" ] && kill -TERM "$SERVE_PID" 2>/dev/null || true
rm -rf "$VERIFY_HOME" "$RUN/serve.pid"
```

Confirm no listener remains on the ephemeral port and `git status --short` shows no stray files.
