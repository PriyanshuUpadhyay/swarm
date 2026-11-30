#!/bin/bash
set -euo pipefail
umask 077
CHECKS="$(dirname "$0")"
CHECKS="$(realpath "$CHECKS")"
REPO="$(realpath "$CHECKS/../..")"
ROOT="$REPO/tmp/stage0"
NODE_HOME="${STAGE0_NODE_HOME:-$HOME/.local/share/mise/installs/node/24/bin}"
NODE="$NODE_HOME/node"
SYS="$NODE_HOME:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin"
PC="$ROOT/install/node_modules/paperclipai/dist/index.js"
CONFIG="$ROOT/data/instances/default/config.json"
PIDFILE="$ROOT/run/paperclip.pid"
LIVE_HOME="$HOME"
STAGE0="$REPO/paperclip-flow/target/debug/stage0"

# Keep the telemetry sink in sync with loopback.sb and the scheduler tick with
# src/bin/stage0/main.rs. paperclip-config.json owns the server and database ports.
TELEMETRY_PORT=33564
SCHEDULER_INTERVAL_MS=15000

usage() {
    echo 'Usage: checks/run.sh install|start|stop|all|<check>'
    if [[ -x "$STAGE0" ]]; then
        "$STAGE0" --list-checks 2>/dev/null || true
    fi
}

case "${1:-}" in
    --help|-h) usage; exit 0 ;;
    ''|-*) usage >&2; exit 2 ;;
esac

mkdir -p "$ROOT"/{home,config,cache,share,state,run,tmp,npm-cache,out,work,data/instances/default}
ROOT="$(realpath "$ROOT")"

isol=(/usr/bin/env -i PATH="$SYS" HOME="$ROOT/home" XDG_CONFIG_HOME="$ROOT/config"
    XDG_CACHE_HOME="$ROOT/cache" XDG_DATA_HOME="$ROOT/share"
    XDG_STATE_HOME="$ROOT/state" XDG_RUNTIME_DIR="$ROOT/run" TMPDIR="$ROOT/tmp"
    npm_config_cache="$ROOT/npm-cache" npm_config_userconfig="$ROOT/npmrc"
    npm_config_globalconfig="$ROOT/npmrc-global" npm_config_update_notifier=false
    LANG=en_US.UTF-8 DO_NOT_TRACK=1 PAPERCLIP_TELEMETRY_DISABLED=1
    PAPERCLIP_TELEMETRY_ENDPOINT="http://127.0.0.1:$TELEMETRY_PORT" PAPERCLIP_UPDATE_CHECK=0
    PAPERCLIP_HOME="$ROOT/data" HEARTBEAT_SCHEDULER_ENABLED=true
    HEARTBEAT_SCHEDULER_INTERVAL_MS="$SCHEDULER_INTERVAL_MS")
loop=("${isol[@]}" /usr/bin/sandbox-exec -D "STAGE0_ROOT=$ROOT"
    -D "LIVE_PAPERCLIP=$LIVE_HOME/.paperclip" -D "LIVE_CONFIG=$LIVE_HOME/.config"
    -f "$CHECKS/loopback.sb")

install() {
    if [[ ! -f "$PC" ]]; then
        local version
        version="$(<"$CHECKS/paperclip-version")"
        "${isol[@]}" "$NODE_HOME/npm" install --prefix "$ROOT/install" --no-audit --no-fund \
            "paperclipai@$version" >"$ROOT/out/install.log" 2>&1
    fi
}

server_pid() {
    local pid cmd
    [[ -f "$PIDFILE" ]] || return 1
    read -r pid < "$PIDFILE"
    [[ "$pid" =~ ^[1-9][0-9]+$ ]] || return 1
    cmd="$(/bin/ps -p "$pid" -o command=)" || return 1
    [[ "$cmd" == "$NODE $PC run -d $ROOT/data -c $CONFIG" ]] || return 1
    printf '%s\n' "$pid"
}

case "${1:-}" in
    install) install ;;
    start)
        [[ -f "$PC" ]] || { echo 'Run checks/run.sh install first.' >&2; exit 1; }
        if server_pid >/dev/null; then echo 'Scratch Paperclip is already running.' >&2; exit 1; fi
        # Keep the ports in paperclip-config.json in sync with loopback.sb and
        # src/bin/stage0/main.rs.
        "${loop[@]}" "$NODE" -e '
          const fs = require("node:fs");
          const [template, root, config] = process.argv.slice(1);
          fs.writeFileSync(config, fs.readFileSync(template, "utf8")
            .replaceAll("@ROOT@", () => JSON.stringify(root).slice(1, -1)));
        ' "$CHECKS/paperclip-config.json" "$ROOT" "$CONFIG"
        # Disable the package's default /tmp Unix socket before its first start.
        "${loop[@]}" "$NODE" --input-type=module -e '
          import fs from "node:fs";
          import {pathToFileURL} from "node:url";
          const root = process.argv[1];
          const db = root + "/data/instances/default/db";
          if (!fs.existsSync(db + "/PG_VERSION")) {
            const {default: EmbeddedPostgres} = await import(pathToFileURL(
              root + "/install/node_modules/embedded-postgres/dist/index.js"));
            await new EmbeddedPostgres({databaseDir: db, user: "paperclip", password: "paperclip",
              initdbFlags: ["--encoding=UTF8", "--locale=C", "--lc-messages=C"]}).initialise();
          }
          fs.writeFileSync(db + "/postgresql.auto.conf", "unix_socket_directories = \x27\x27\n");
        ' "$ROOT"
        printf '%s\n' "$$" > "$PIDFILE"
        exec "${loop[@]}" "$NODE" "$PC" run -d "$ROOT/data" -c "$CONFIG"
        ;;
    stop)
        if pid="$(server_pid)"; then
            /bin/kill -TERM "$pid"
            for ((i=0; i<150; i++)); do
                if ! server_pid >/dev/null; then rm -f "$PIDFILE"; exit 0; fi
                /bin/sleep 0.1
            done
            echo 'Scratch Paperclip did not stop within 15 seconds.' >&2
            exit 1
        fi
        rm -f "$PIDFILE"
        ;;
    *)
        export STAGE0_NODE_HOME="$NODE_HOME"
        exec "$STAGE0" "$1" "$ROOT"
        ;;
esac
