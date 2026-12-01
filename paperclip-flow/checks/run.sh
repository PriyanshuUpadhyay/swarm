#!/bin/bash
set -euo pipefail
umask 077
CHECKS="$(dirname "$0")"
CHECKS="$(realpath "$CHECKS")"
REPO="$(realpath "$CHECKS/../..")"
ROOT="$REPO/tmp/stage0"
NODE_HOME="${STAGE0_NODE_HOME:-$HOME/.local/share/mise/installs/node/24/bin}"
NODE="$NODE_HOME/node"
SYS="/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin"
STAGE0="$REPO/paperclip-flow/target/debug/stage0"

API_PORT=33561
POSTGRES_PORT=33562
MCP_PORT=33563
TELEMETRY_PORT=33564
SPARE_PORT=33565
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

LIVE_HOME="$(realpath "$HOME")"
mkdir -p "$ROOT"/{home,config,cache,share,state,run,tmp,npm-cache,out,work}
ROOT="$(realpath "$ROOT")"
DATA="$ROOT/data"
INSTANCE="$DATA/instances/default"
DB="$INSTANCE/db"
mkdir -p "$INSTANCE"
PC="$ROOT/install/node_modules/paperclipai/dist/index.js"
CONFIG="$INSTANCE/config.json"
LOG_DIR="$INSTANCE/logs"
RUN_LOG_BASE_PATH="$INSTANCE/data/run-logs"
PIDFILE="$ROOT/run/paperclip.pid"
server=("$NODE" "$PC" run -d "$DATA" -c "$CONFIG")

isol=(/usr/bin/env -i HOME="$ROOT/home" XDG_CONFIG_HOME="$ROOT/config"
    XDG_CACHE_HOME="$ROOT/cache" XDG_DATA_HOME="$ROOT/share"
    XDG_STATE_HOME="$ROOT/state" XDG_RUNTIME_DIR="$ROOT/run" TMPDIR="$ROOT/tmp"
    npm_config_cache="$ROOT/npm-cache" npm_config_userconfig="$ROOT/npmrc"
    npm_config_globalconfig="$ROOT/npmrc-global" npm_config_update_notifier=false
    LANG=en_US.UTF-8 DO_NOT_TRACK=1 PAPERCLIP_TELEMETRY_DISABLED=1
    PAPERCLIP_TELEMETRY_ENDPOINT="http://127.0.0.1:$TELEMETRY_PORT" PAPERCLIP_UPDATE_CHECK=0
    PAPERCLIP_HOME="$DATA" RUN_LOG_BASE_PATH="$RUN_LOG_BASE_PATH"
    HEARTBEAT_SCHEDULER_ENABLED=true HEARTBEAT_SCHEDULER_INTERVAL_MS="$SCHEDULER_INTERVAL_MS")

sandbox=(/usr/bin/sandbox-exec -D "STAGE0_ROOT=$ROOT"
    -D "LIVE_PAPERCLIP=$LIVE_HOME/.paperclip" -D "LIVE_CONFIG=$LIVE_HOME/.config")
PROFILE="$CHECKS/loopback.sb"
loop=("${isol[@]}" PATH="$NODE_HOME:$SYS" "${sandbox[@]}" -D "MODE=run"
    -D "API_ADDRESS=localhost:$API_PORT" -D "POSTGRES_ADDRESS=localhost:$POSTGRES_PORT"
    -D "MCP_ADDRESS=localhost:$MCP_PORT" -D "TELEMETRY_ADDRESS=localhost:$TELEMETRY_PORT"
    -D "SPARE_ADDRESS=localhost:$SPARE_PORT" -f "$PROFILE")

install() (
    if [[ ! -f "$PC" ]]; then
        local version node_bin node_tree
        version="$(<"$CHECKS/paperclip-version")"
        node_bin="$(realpath "$NODE_HOME")"
        node_tree="$(dirname "$node_bin")"

        if [[ "$LIVE_HOME/" == "${node_tree%/}/"* ]]; then
            echo 'The Node install tree must not contain the live home.' >&2
            exit 1
        fi

        local npm_sandbox=("${isol[@]}" PATH="$node_bin:$SYS" "${sandbox[@]}"
            -D "MODE=install" -D "LIVE_HOME=$LIVE_HOME" -D "NODE_TREE=$node_tree" -f "$PROFILE")
        cd "$ROOT"
        "${npm_sandbox[@]}" "$node_bin/npm" install --prefix "$ROOT/install" --no-audit --no-fund \
            "paperclipai@$version" >"$ROOT/out/install.log" 2>&1
    fi
)

server_pid() {
    local pid cmd
    [[ -f "$PIDFILE" ]] || return 1
    read -r pid < "$PIDFILE"
    [[ "$pid" =~ ^[1-9][0-9]+$ ]] || return 1
    cmd="$(/bin/ps -p "$pid" -o command=)" || return 1
    [[ "$cmd" == "${server[*]}" ]] || return 1
    printf '%s\n' "$pid"
}

case "${1:-}" in
    install) install ;;
    start)
        [[ -f "$PC" ]] || { echo 'Run checks/run.sh install first.' >&2; exit 1; }
        if server_pid >/dev/null; then echo 'Scratch Paperclip is already running.' >&2; exit 1; fi
        mkdir -p "$LOG_DIR"

        "${loop[@]}" "$NODE" -e '
          const fs = require("node:fs");
          const [template, config, instance, db, logDir, apiPort, postgresPort] = process.argv.slice(1);
          const markers = {"@INSTANCE@": instance, "@DB@": db, "@LOG_DIR@": logDir};
          const text = fs.readFileSync(template, "utf8")
            .replaceAll(JSON.stringify("@API_PORT@"), apiPort)
            .replaceAll(JSON.stringify("@POSTGRES_PORT@"), postgresPort);
          fs.writeFileSync(config, text.replace(new RegExp(Object.keys(markers).join("|"), "g"),
            marker => JSON.stringify(markers[marker]).slice(1, -1)));
        ' "$CHECKS/paperclip-config.json" "$CONFIG" "$INSTANCE" "$DB" "$LOG_DIR" "$API_PORT" "$POSTGRES_PORT"

        # Disable the package's default /tmp Unix socket before its first start.
        "${loop[@]}" "$NODE" --input-type=module -e '
          import fs from "node:fs";
          import {pathToFileURL} from "node:url";
          const [root, db] = process.argv.slice(1);
          if (!fs.existsSync(db + "/PG_VERSION")) {
            const {default: EmbeddedPostgres} = await import(pathToFileURL(
              root + "/install/node_modules/embedded-postgres/dist/index.js"));
            await new EmbeddedPostgres({databaseDir: db, user: "paperclip", password: "paperclip",
              initdbFlags: ["--encoding=UTF8", "--locale=C", "--lc-messages=C"]}).initialise();
          }
          fs.writeFileSync(db + "/postgresql.auto.conf", "unix_socket_directories = \x27\x27\n");
        ' "$ROOT" "$DB"

        printf '%s\n' "$$" > "$PIDFILE"
        exec "${loop[@]}" "${server[@]}"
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
        export STAGE0_NODE_HOME="$NODE_HOME" STAGE0_API_PORT="$API_PORT"
        export STAGE0_POSTGRES_PORT="$POSTGRES_PORT" STAGE0_MCP_PORT="$MCP_PORT"
        export STAGE0_SCHEDULER_INTERVAL_MS="$SCHEDULER_INTERVAL_MS" STAGE0_SERVER_LOG_DIR="$LOG_DIR"
        export STAGE0_POSTGRES_PIDFILE="$DB/postmaster.pid" STAGE0_PIDFILE="$PIDFILE"
        export RUN_LOG_BASE_PATH

        exec "$STAGE0" "$1" "$ROOT"
        ;;
esac
