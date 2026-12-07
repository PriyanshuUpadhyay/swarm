#!/bin/bash
set -euo pipefail
umask 077
CHECKS="$(dirname "$0")"
CHECKS="$(realpath "$CHECKS")"
REPO="$(realpath "$CHECKS/../..")"
STAGE0="$REPO/paperclip-flow/target/debug/stage0"
PORTS=(API:33561 POSTGRES:33562 MCP:33563 TELEMETRY:33564)

usage() {
    echo 'Usage: checks/run.sh install|start|stop|all|<check>'
    echo 'A second scratch Paperclip (start, stop): STAGE0_DATA=DIR under the root, STAGE0_DEPLOYMENT_MODE=local_trusted|authenticated, STAGE0_AUTH_SECRET'
    printf 'Port overrides:'
    local entry
    for entry in "${PORTS[@]}"; do printf ' STAGE0_%s_PORT' "${entry%:*}"; done
    printf '\n'
    if [[ -x "$STAGE0" ]]; then
        "$STAGE0" --list-checks 2>/dev/null || true
    fi
}

case "${1:-}" in
    --help|-h) usage; exit 0 ;;
    ''|-*) usage >&2; exit 2 ;;
esac

ROOT="$REPO/tmp/stage0"
NODE_HOME="${STAGE0_NODE_HOME:-$HOME/.local/share/mise/installs/node/24/bin}"
NODE="$NODE_HOME/node"
SYS="/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin"
SCHEDULER_INTERVAL_MS=15000

port_options=() driver_ports=()
for entry in "${PORTS[@]}"; do
    name="${entry%:*}"
    key="STAGE0_${name}_PORT"
    port="${!key:-${entry#*:}}"
    if [[ ! "$port" =~ ^[1-9][0-9]{0,4}$ ]] || (( port > 65535 )); then
        echo "Invalid $key: $port" >&2
        exit 2
    fi
    printf -v "${name}_PORT" '%s' "$port"
    port_options+=(-D "${name}_ADDRESS=localhost:$port")
    driver_ports+=("$key=$port")
done

LIVE_HOME="$(realpath "$HOME")"

# The scratch Paperclip runs outside loopback.sb (see the start step), so this guard is its only
# fence from the owner's real home: the scratch root must lie in the repo and not be a link, and
# every home, data and config folder that the server gets must resolve inside it, also past a
# symlink. Nothing is made before the guard has passed. A path with a `..` part is refused: its
# missing folders stay text here, but `mkdir -p` would follow the `..` out of the root.
resolve() {
    local path="$1" rest=""
    [[ "/$path/" != *"/../"* ]] || return 1
    while [[ ! -e "$path" && ! -L "$path" ]]; do
        rest="/${path##*/}$rest"
        path="$(dirname "$path")"
    done
    printf '%s%s\n' "$(realpath "$path")" "$rest"
}
refuse() {
    echo "Refusing to run: $1" >&2
    exit 1
}
if [[ -L "$ROOT" ]]; then refuse "$ROOT is a symlink."; fi
resolved="$(resolve "$ROOT" 2>/dev/null)" || resolved=
if [[ "$resolved" != "$REPO"/* ]]; then refuse "$ROOT is not inside the repo $REPO."; fi
ROOT="$resolved"
DATA="$ROOT/data"
PIDFILE="$ROOT/run/paperclip.pid"
if [[ -n "${STAGE0_DATA:-}" ]]; then
    DATA="$(resolve "$STAGE0_DATA" 2>/dev/null)" || DATA=
    [[ "$DATA" == "$ROOT/"* ]] || { echo "STAGE0_DATA must be under $ROOT, with no .. part." >&2; exit 2; }
    PIDFILE="$DATA/paperclip.pid"
fi
DEPLOYMENT_MODE="${STAGE0_DEPLOYMENT_MODE:-local_trusted}"
case "$DEPLOYMENT_MODE" in
    local_trusted|authenticated) ;;
    *) echo 'STAGE0_DEPLOYMENT_MODE must be local_trusted or authenticated.' >&2; exit 2 ;;
esac
INSTANCE="$DATA/instances/default"
CONFIG="$INSTANCE/config.json"
RUN_LOG_BASE_PATH="$INSTANCE/data/run-logs"
NPMRC="$ROOT/npmrc"
NPMRC_GLOBAL="$ROOT/npmrc-global"
# The places that checks/paperclip-config.json names, each by its marker: the template step
# writes each one for its @NAME@ and refuses a marker that is not here, and the guard checks
# each one, so the template, this list and the guard cannot differ.
DB="$INSTANCE/db"
LOG_DIR="$INSTANCE/logs"
BACKUP_DIR="$INSTANCE/backup"
STORAGE_DIR="$INSTANCE/storage"
KEY_FILE="$INSTANCE/secrets/master.key"
CONFIG_PLACES=(DB LOG_DIR BACKUP_DIR STORAGE_DIR KEY_FILE)
config_markers=()
for name in "${CONFIG_PLACES[@]}"; do config_markers+=("@$name@=${!name}"); done
# The scratch environment's folders, each with the name that passes it to the server: one list,
# so the guard checks, the mkdir below makes, and isol passes the same folders.
SCRATCH_ENV=(HOME=home XDG_CONFIG_HOME=config XDG_CACHE_HOME=cache XDG_DATA_HOME=share
    XDG_STATE_HOME=state XDG_RUNTIME_DIR=run TMPDIR=tmp npm_config_cache=npm-cache)
FOLDERS=("$ROOT/out")
scratch_env=()
for pair in "${SCRATCH_ENV[@]}"; do
    FOLDERS+=("$ROOT/${pair#*=}")
    scratch_env+=("${pair%%=*}=$ROOT/${pair#*=}")
done
for guarded in "${FOLDERS[@]}" "$ROOT/install" "$NPMRC" "$NPMRC_GLOBAL" "$DATA" "$INSTANCE" \
    "$CONFIG" "$RUN_LOG_BASE_PATH" "${config_markers[@]#*=}"; do
    resolved="$(resolve "$guarded" 2>/dev/null)" || resolved=
    if [[ "$resolved" != "$ROOT"/* ]]; then
        refuse "$guarded is not inside the scratch folder $ROOT."
    fi
done
mkdir -p "${FOLDERS[@]}" "$INSTANCE"
PC="$ROOT/install/node_modules/paperclipai/dist/index.js"
server=("$NODE" "$PC" run -d "$DATA" -c "$CONFIG")

isol=(/usr/bin/env -i "${scratch_env[@]}" npm_config_userconfig="$NPMRC"
    npm_config_globalconfig="$NPMRC_GLOBAL" npm_config_update_notifier=false
    LANG=en_US.UTF-8 DO_NOT_TRACK=1 PAPERCLIP_TELEMETRY_DISABLED=1
    PAPERCLIP_TELEMETRY_ENDPOINT="http://127.0.0.1:$TELEMETRY_PORT" PAPERCLIP_UPDATE_CHECK=0
    PAPERCLIP_HOME="$DATA" RUN_LOG_BASE_PATH="$RUN_LOG_BASE_PATH"
    HEARTBEAT_SCHEDULER_ENABLED=true HEARTBEAT_SCHEDULER_INTERVAL_MS="$SCHEDULER_INTERVAL_MS")
# Authenticated mode signs its sessions with this secret.
if [[ -n "${STAGE0_AUTH_SECRET:-}" ]]; then isol+=(BETTER_AUTH_SECRET="$STAGE0_AUTH_SECRET"); fi

sandbox=(/usr/bin/sandbox-exec -D "STAGE0_ROOT=$ROOT"
    -D "LIVE_PAPERCLIP=$LIVE_HOME/.paperclip" -D "LIVE_CONFIG=$LIVE_HOME/.config")
PROFILE="$CHECKS/loopback.sb"
loop=("${isol[@]}" PATH="$NODE_HOME:$SYS" "${sandbox[@]}" -D "MODE=run"
    "${port_options[@]}" -f "$PROFILE")

install() (
    if [[ -f "$PC" ]]; then return 0; fi
    local node_bin node_tree
    node_bin="$(realpath "$NODE_HOME")"
    node_tree="$(dirname "$node_bin")"
    if [[ "$LIVE_HOME/" == "${node_tree%/}/"* ]]; then
        echo 'The Node install tree must not contain the live home.' >&2
        exit 1
    fi
    local npm_sandbox=("${isol[@]}" PATH="$node_bin:$SYS" "${sandbox[@]}"
        -D "MODE=install" -D "LIVE_HOME=$LIVE_HOME" -D "NODE_TREE=$node_tree" -f "$PROFILE")

    cd "$ROOT"
    local version
    version="$(<"$CHECKS/paperclip-version")"
    "${npm_sandbox[@]}" "$node_bin/npm" install --prefix "$ROOT/install" --no-audit --no-fund \
        "paperclipai@$version" >"$ROOT/out/install.log" 2>&1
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
          const [template, config, apiPort, postgresPort, mode, ...places] = process.argv.slice(1);
          const markers = Object.fromEntries(places.map(place => place.split(/=(.*)/s, 2)));
          markers["@DEPLOYMENT_MODE@"] = mode;
          const text = fs.readFileSync(template, "utf8")
            .replaceAll(JSON.stringify("@API_PORT@"), apiPort)
            .replaceAll(JSON.stringify("@POSTGRES_PORT@"), postgresPort)
            .replace(/@[A-Z_]+@/g, marker => {
              if (!(marker in markers)) throw new Error(`run.sh CONFIG_PLACES lacks ${marker}`);
              return JSON.stringify(markers[marker]).slice(1, -1);
            });
          fs.writeFileSync(config, text);
        ' "$CHECKS/paperclip-config.json" "$CONFIG" "$API_PORT" "$POSTGRES_PORT" "$DEPLOYMENT_MODE" \
            "${config_markers[@]}"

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
        # Paperclip runs flow-wrap, and flow-wrap starts each agent inside its own Seatbelt
        # profile. Seatbelt cannot nest, so the server runs with the scratch environment only,
        # not inside loopback.sb; the setup steps above still run inside it. It starts in ROOT,
        # so a default that Paperclip resolves from its working folder, such as its database
        # folder or a config search, stays in the scratch root.
        cd "$ROOT"
        exec "${isol[@]}" PATH="$NODE_HOME:$SYS" "${server[@]}"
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
        export "${driver_ports[@]}"
        export STAGE0_SCHEDULER_INTERVAL_MS="$SCHEDULER_INTERVAL_MS" STAGE0_SERVER_LOG_DIR="$LOG_DIR"
        export STAGE0_POSTGRES_PIDFILE="$DB/postmaster.pid" STAGE0_PIDFILE="$PIDFILE"
        export RUN_LOG_BASE_PATH STAGE0_LIVE_PAPERCLIP="$LIVE_HOME/.paperclip"

        exec "$STAGE0" "$1" "$ROOT"
        ;;
esac
