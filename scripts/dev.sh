#!/bin/sh
# Build and check this worktree the way CI does, apart from the owner's live swarm.
# Usage: scripts/dev.sh doctor | build | check [step...]
#   doctor  report what a build needs; change nothing
#   build   web install, web build, cargo build --features serve --bins
#   check   build, then the CI checks and optional semguard
#   check <step>...  run only the named steps; the step names are in `step` below
# Each step prints one line. A step that runs writes tmp/dev/<step>.log.
# The first failure prints the log's end and exits with the step's code.
# Steps run one at a time, so no step waits on a cargo lock.
set -eu

die() { printf '%s\n' "dev: $*" >&2; exit 1; }
root=$(git -C "$(dirname "$0")/.." rev-parse --show-toplevel)

# A pane exports the owner's live SWARM_HOME, session, agent, adapter and PTY host. Remove them
# so a test or a dev binary cannot reach that session; a dev build then uses ~/.swarm-<branch>
# (ADR 0027). The list comes from env, so a new SWARM_ variable is removed too.
host_vars=$(env | sed -n 's/^\(SWARM_[A-Za-z0-9_]*\)=.*/\1/p; s/^\(TMUX\)=.*/\1/p; s/^\(TMUX_PANE\)=.*/\1/p')
for name in $host_vars; do unset "$name"; done

# CI and install-local.sh pin these; Node 24 or another pnpm can build a different web bundle.
pnpm_pin=12.16.1
node_major=22
pinned() {
    [ "$(pnpm --version 2>/dev/null)" = "$pnpm_pin" ] &&
        case "$(node --version 2>/dev/null)" in "v$node_major".*) true ;; *) false ;; esac
}
use_pins() {
    pinned && return 0
    if [ -z "${DEV_SH_PINNED:-}" ] && command -v mise >/dev/null; then
        DEV_SH_PINNED=1 exec mise exec "pnpm@$pnpm_pin" "node@$node_major" -- "$0" "$@"
    fi
    die "need node $node_major and pnpm $pnpm_pin; run: mise install node@$node_major pnpm@$pnpm_pin"
}

logs=$root/tmp/dev
run() {
    name=$1; shift
    mkdir -p "$logs"
    log=$logs/$name.log
    start=$(date +%s)
    if (cd "$root" && "$@") >"$log" 2>&1; then
        printf 'ok    %-13s %5ss  %s\n' "$name" "$(($(date +%s) - start))" "$log"
        return 0
    else
        code=$?
    fi
    printf 'FAIL  %-13s %5ss  %s (exit %s)\n' "$name" "$(($(date +%s) - start))" "$log" "$code"
    tail -n 40 "$log"
    case $(tail -n 40 "$log") in
        *ERR_PNPM_NO_OFFLINE*) printf '%s\n' 'dev: pnpm needs a package that is not in the store; the install needs the network.' ;;
    esac
    exit "$code"
}

# cargo-gc removes what no recent build of target/ uses, so target/ stops growing with each commit
# (ADR 0181). Without it the steps run plain cargo. Formatting always runs plain cargo.
if command -v cargo-gc >/dev/null; then cargo_cmd='cargo gc'; else cargo_cmd=cargo; fi
cargo_gc_install='cargo install cargo-gc --locked'
semguard_install='the release binary from https://github.com/leostera/semguard/releases (cargo install semguard needs rustc 1.98)'

step() {
    case $1 in
        web-install) run "$1" pnpm --dir web install --frozen-lockfile --prefer-offline ;;
        web-build) run "$1" pnpm --dir web build ;;

        cargo-build) run "$1" $cargo_cmd build --features serve --bins ;;
        fmt) run "$1" cargo fmt --check ;;
        clippy) run "$1" $cargo_cmd clippy --all-targets -- -D warnings ;;
        clippy-serve) run "$1" $cargo_cmd clippy --all-targets --features serve -- -D warnings ;;
        test) run "$1" $cargo_cmd test ;;
        test-serve) run "$1" $cargo_cmd test --features serve -- --include-ignored ;;
        # same-user-agent runs flow-wrap's agent side as the owner, with no sudo and no agent
        # user (paperclip-flow/src/agent_user.rs); clippy also checks the build without it.
        test-flow) run "$1" sh -c '
            cargo fmt --manifest-path paperclip-flow/Cargo.toml --check &&
            "$@" clippy --manifest-path paperclip-flow/Cargo.toml --all-targets -- -D warnings &&
            "$@" clippy --manifest-path paperclip-flow/Cargo.toml --all-targets --features same-user-agent -- -D warnings &&
            "$@" test --manifest-path paperclip-flow/Cargo.toml --features same-user-agent
        ' sh $cargo_cmd ;;

        kit) run "$1" sh scripts/kit-checks.sh ;;

        semguard)
            if command -v semguard >/dev/null; then
                run "$1" sh -c '
                    status=0
                    for project in . paperclip-flow; do
                        printf "semguard root: %s\n" "$project"
                        semguard check --no-server --root "$project" || status=$?
                    done
                    exit "$status"
                '
            else
                printf 'skip  %-13s semguard is missing; install %s\n' "$1" "$semguard_install"
            fi
            ;;

        web-typecheck) run "$1" pnpm --dir web typecheck ;;
        web-lint) run "$1" pnpm --dir web lint ;;
        web-test) run "$1" pnpm --dir web test ;;
        *) die "unknown step $1; steps: $build_steps $check_steps" ;;
    esac
}
build_steps='web-install web-build cargo-build'
check_steps='fmt clippy clippy-serve test test-serve test-flow kit semguard web-typecheck web-lint web-test'

doctor() {
    ok() { printf 'ok    %s\n' "$*"; }
    fix() { printf 'fix   %s\n' "$*"; }
    branch=$(git -C "$root" symbolic-ref --short -q HEAD || echo HEAD)
    head=$(git -C "$root" rev-parse --short HEAD)
    ok "worktree $root, branch $branch at $head"
    [ "$branch" != main ] || fix 'this is main; the guard blocks edits here, so work in a task worktree'
    if [ -n "$host_vars" ]; then
        ok "removes host variables for every step: $(printf '%s' "$host_vars" | tr '\n' ' ')"
    else
        ok 'no host variables to remove'
    fi

    channel=$(sed -n 's/^channel = "\(.*\)"/\1/p' "$root/rust-toolchain.toml")
    if ! command -v cargo >/dev/null; then
        fix 'cargo is missing; install rustup'
    else
        case $(rustup toolchain list 2>/dev/null) in
            *"$channel"-*) ok "rust $channel" ;;
            *) fix "rust $channel is not installed; the first build installs it, which needs the network" ;;
        esac
    fi

    if pinned; then
        ok "node $(node --version), pnpm $pnpm_pin"
    elif command -v mise >/dev/null && mise exec "pnpm@$pnpm_pin" "node@$node_major" -- node --version >/dev/null 2>&1; then
        ok "node $node_major and pnpm $pnpm_pin through mise (local: node $(node --version 2>/dev/null || echo none), pnpm $(pnpm --version 2>/dev/null || echo none))"
    else
        fix "need node $node_major and pnpm $pnpm_pin; run: mise install node@$node_major pnpm@$pnpm_pin"
    fi

    if command -v cargo-gc >/dev/null; then
        ok "$(cargo-gc --version 2>/dev/null || echo cargo-gc)"
    else
        fix "cargo-gc is missing, so target/ grows with each build; run: $cargo_gc_install"
    fi
    if command -v semguard >/dev/null; then
        ok "$(semguard --version 2>/dev/null || echo semguard)"
    else
        fix "semguard is missing, so the semguard step skips; install $semguard_install"
    fi

    if command -v tmux >/dev/null; then ok tmux; else fix "tmux is missing; the tests or kit checks need it"; fi
    # macOS /usr/bin/ctags is BSD ctags; the kit loop-snapshot test needs Universal Ctags.
    if ! command -v ctags >/dev/null; then
        fix "ctags is missing; the tests or kit checks need it"
    else
        case $(ctags --version 2>/dev/null) in
            "Universal Ctags"*) ok ctags ;;
            *) fix "ctags at $(command -v ctags) is not Universal Ctags, so the kit tests fail; run: brew install universal-ctags, then put it first on PATH" ;;
        esac
    fi

    # macOS /usr/bin/python3 is 3.9; a PATH that puts /usr/bin first fails the kit tests (tomllib).
    if python3 -c 'import sys; sys.exit(sys.version_info < (3, 11))' 2>/dev/null; then
        ok "python3 $(python3 -c 'import sys; print(sys.version.split()[0])')"
    else
        fix "python3 at $(command -v python3 || echo none) is older than 3.11, so the kit tests fail; put a newer python3 first on PATH"
    fi

    if [ -f "$root/web/node_modules/.modules.yaml" ]; then
        ok 'web/node_modules'
    else
        fix 'web/node_modules is missing; run: scripts/dev.sh build'
    fi
    if [ -f "$root/web/dist/index.html" ]; then
        ok 'web/dist'
    else
        fix 'web/dist is missing, so a serve build embeds no UI; run: scripts/dev.sh build'
    fi

    bin=$root/target/debug/swarm
    if [ ! -x "$bin" ]; then
        fix 'target/debug/swarm is missing; run: scripts/dev.sh build'
    else
        version=$("$bin" --version 2>/dev/null || true)
        case " $version " in
            *" $head "*) ok "target/debug/swarm is built from HEAD ($version)" ;;
            *) fix "target/debug/swarm is from another commit ($version); run: scripts/dev.sh build" ;;
        esac
    fi

    if [ -e "$root/target/debug/.cargo-lock" ] && holders=$(lsof -t "$root/target/debug/.cargo-lock" 2>/dev/null) && [ -n "$holders" ]; then
        fix "another cargo uses this target dir (pid $(printf '%s' "$holders" | tr '\n' ' ')); a build waits on its lock"
    else
        ok 'no other cargo uses this target dir'
    fi
    free=$(df -Pk "$root" | awk 'NR == 2 { print int($4 / 1048576) }')
    if [ "$free" -lt 10 ]; then
        fix "only $free GiB free; a cold serve build and test need several GiB"
    else
        ok "$free GiB free"
    fi
}

command=${1:-}
[ "$#" -eq 0 ] || shift
case $command in
    doctor)
        [ "$#" -eq 0 ] || die 'usage: scripts/dev.sh doctor'
        doctor
        ;;
    build)
        [ "$#" -eq 0 ] || die 'usage: scripts/dev.sh build'
        use_pins build
        for name in $build_steps; do step "$name"; done
        ;;
    check)
        steps=
        for arg in "$@"; do
            case $arg in
                -*) die "unknown option $arg" ;;
                *) steps="$steps $arg" ;;
            esac
        done
        [ -n "$steps" ] || steps="$build_steps $check_steps"
        use_pins check "$@"
        for name in $steps; do step "$name"; done
        ;;
    *) die 'usage: scripts/dev.sh doctor | build | check [step...]' ;;
esac
