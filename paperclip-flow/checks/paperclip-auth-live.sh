#!/bin/bash
# Live check of `flow-watchdog paperclip-auth` on a scratch Paperclip that runs in local_trusted
# mode first, like the owner's, and then moves to authenticated mode (build plan Decision 3).
# It starts Paperclip with `checks/run.sh start` (run `checks/run.sh install` first) on its own
# data dir and ports, and needs a debug build of flow-watchdog. Scratch data, ports and keychain;
# never ~/.paperclip or the login keychain. It prints HTTP statuses and yes/no only, never a key,
# and deletes its scratch data at the end. Exit 0 only when every expected value was seen.
# Usage: checks/paperclip-auth-live.sh [-h|--help]
set -uo pipefail
umask 077
case "${1:-}" in
    -h|--help) sed -n '2,8p' "$0" | cut -c3-; exit 0 ;;
    '') ;;
    *) echo 'usage: checks/paperclip-auth-live.sh [-h|--help]' >&2; exit 2 ;;
esac

CHECKS="$(realpath "$(dirname "$0")")"
REPO="$(realpath "$CHECKS/../..")"
WATCHDOG="$REPO/paperclip-flow/target/debug/flow-watchdog"
# run.sh's root is tmp/stage0, and its sandbox profile allows writes there only.
ROOT="$REPO/tmp/stage0/paperclip-auth-live"
KEYCHAIN="$ROOT/scratch.keychain-db"
STATE="$ROOT/state"
export STAGE0_DATA="$ROOT/data" STAGE0_API_PORT=33881 STAGE0_POSTGRES_PORT=33882
export STAGE0_MCP_PORT=33883 STAGE0_TELEMETRY_PORT=33884 STAGE0_SPARE_PORT=33885
STAGE0_AUTH_SECRET="$(/usr/bin/openssl rand -hex 32)" || exit 1
export STAGE0_AUTH_SECRET
BASE="http://127.0.0.1:$STAGE0_API_PORT"
UUID='^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'

for need in "$REPO/tmp/stage0/install/node_modules/paperclipai/dist/index.js" "$WATCHDOG"; do
    [[ -e $need ]] || { echo "missing: $need" >&2; exit 1; }
done
rm -rf "$ROOT"
mkdir -p "$STATE" || exit 1

failed=0
# expect NAME SEEN WANTED: print one line and remember a mismatch.
expect() {
    if [[ $2 == "$3" ]]; then echo "   ok  $1: $2"; else echo "   BAD $1: $2, expected $3"; failed=1; fi
}
curl() { /usr/bin/curl --max-time 10 "$@"; }

server=
start() {
    STAGE0_DEPLOYMENT_MODE=$1 "$CHECKS/run.sh" start > "$ROOT/server-$1.private" 2>&1 &
    server=$!
    for _ in $(seq 1 120); do curl -sf "$BASE/api/health" >/dev/null 2>&1 && break; sleep 1; done
    local mode
    mode=$(curl -s "$BASE/api/health" | /usr/bin/jq -r .deploymentMode)
    if [[ $mode != "$1" ]]; then
        echo "Paperclip did not start in $1 mode (health: ${mode:-no answer}); its log ends:" >&2
        tail -n 20 "$ROOT/server-$1.private" >&2
        exit 1
    fi
    echo "health: $mode"
}
stop() {
    "$CHECKS/run.sh" stop
    wait "$server" 2>/dev/null
    for _ in $(seq 1 30); do lsof -nP -iTCP:$STAGE0_POSTGRES_PORT -sTCP:LISTEN >/dev/null 2>&1 || break; sleep 1; done
    server=
}
cleanup() {
    [[ -n $server ]] && stop
    /usr/bin/security delete-keychain "$KEYCHAIN" 2>/dev/null
    rm -rf "$ROOT"
}
trap cleanup EXIT

item() { /usr/bin/security find-generic-password -s "$1" -w "$KEYCHAIN" 2>/dev/null; }
has() { item "$1" >/dev/null && echo yes || echo no; }
code() { local key=$1; shift; printf 'Authorization: Bearer %s\n' "$key" | curl -s -o /dev/null -w '%{http_code}' -H @- "$@"; }
call() { local key=$1; shift; printf 'Authorization: Bearer %s\n' "$key" | curl -s -H @- "$@"; }
# The exit code on stdout; the command's error text (it holds no secret) on stderr.
auth() {
    local said code
    said=$("$WATCHDOG" --state-dir "$STATE" paperclip-auth --keychain "$KEYCHAIN" "$@" 2>&1 >/dev/null)
    code=$?
    [[ -n $said ]] && echo "   paperclip-auth: $said" >&2
    echo "$code"
}
company_url() { echo "$BASE/api/companies/$company"; }
key_list() { call "$1" "$BASE/api/board-api-keys" | /usr/bin/jq -c '[.[] | {name, expiresAt}]'; }

/usr/bin/security create-keychain -p scratch-only "$KEYCHAIN" || exit 1

echo "== local_trusted, as the owner's Paperclip runs now"
start local_trusted
company=$(curl -s -H 'Content-Type: application/json' -X POST -d '{"name":"Flow live check"}' "$BASE/api/companies" | /usr/bin/jq -r .id)
[[ $company =~ $UUID ]] || { echo "no company made" >&2; exit 1; }
/usr/bin/jq -n --arg api "$BASE" --arg company "$company" \
    '{project_id:"live-check",repo:"example-org/example-repo",base_branch:"main",paperclip_web_url:$api,tree_task_limit:12,paperclip_api_url:$api,company_id:$company}' > "$STATE/config.json"
echo "1. paperclip-auth"
expect exit "$(auth)" 0
expect "items bridge, board-key" "$(has swarm-flow-bridge-key), $(has swarm-flow-board-key)" "yes, no"
expect "--rotate exit" "$(auth --rotate)" 1
stop

echo "== the owner's switch to authenticated"
start authenticated
echo "2. no key"
expect "GET company, PATCH company" "$(curl -s -o /dev/null -w '%{http_code}' "$(company_url)"), $(curl -s -o /dev/null -w '%{http_code}' -X PATCH -H 'Content-Type: application/json' -d '{"status":"paused"}' "$(company_url)")" "401, 401"
bridge=$(item swarm-flow-bridge-key)

echo "3. paperclip-auth"
expect exit "$(auth)" 0
k1=$(item swarm-flow-board-key) r1=$(item swarm-flow-read-key)
expect "items board-key, admin-login, read-key, read-login" "$(has swarm-flow-board-key), $(has swarm-flow-admin-login), $(has swarm-flow-read-key), $(has swarm-flow-read-login)" "yes, yes, yes, yes"
expect "items bridge, keychain-check" "$(has swarm-flow-bridge-key), $(has swarm-flow-keychain-check)" "no, no"
expect "board key me" "$(call "$k1" "$BASE/api/cli-auth/me" | /usr/bin/jq -c --arg c "$company" '{isInstanceAdmin,member:(.companyIds|index($c)!=null),source}')" '{"isInstanceAdmin":true,"member":true,"source":"board_key"}'
expect "board key GET company, bridge key" "$(code "$k1" "$(company_url)"), $(code "$bridge" "$BASE/api/cli-auth/me")" "200, 401"
expect "board key list" "$(key_list "$k1")" '[{"name":"swarm-flow","expiresAt":null}]'
expect "read key me" "$(call "$r1" "$BASE/api/cli-auth/me" | /usr/bin/jq -c --arg c "$company" '{isInstanceAdmin,role:(.memberships[]|select(.companyId==$c)|.membershipRole),source}')" '{"isInstanceAdmin":false,"role":"viewer","source":"board_key"}'
expect "read key list" "$(key_list "$r1")" '[{"name":"swarm-flow-read","expiresAt":null}]'
# The Flow page's reads (src/page/paperclip.rs read_tree): the parent issue and its children.
issue=$(printf 'Authorization: Bearer %s\n' "$k1" | curl -s -H @- -H 'Content-Type: application/json' -X POST -d '{"title":"live check parent"}' "$(company_url)/issues" | /usr/bin/jq -r .id)
[[ $issue =~ $UUID ]] || { echo "no issue made" >&2; exit 1; }
children="$(company_url)/issues?parentId=$issue&sortField=created&sortDir=asc&limit=100&includeBlockedBy=true&offset=0"
expect "read key GET issue, GET children" "$(code "$r1" "$BASE/api/issues/$issue"), $(code "$r1" "$children")" "200, 200"
expect "read key PATCH issue, PATCH company" "$(code "$r1" -X PATCH -H 'Content-Type: application/json' -d '{"title":"changed"}' "$BASE/api/issues/$issue"), $(code "$r1" -X PATCH -H 'Content-Type: application/json' -d '{"status":"paused"}' "$(company_url)")" "403, 403"

echo "4. paperclip-auth again"
expect exit "$(auth)" 0
k2=$(item swarm-flow-board-key) r2=$(item swarm-flow-read-key)
expect "new board key, new read key" "$([[ $k1 != "$k2" ]] && echo yes || echo no), $([[ $r1 != "$r2" ]] && echo yes || echo no)" "yes, yes"
expect "key 1, key 2, read 1, read 2" "$(code "$k1" "$BASE/api/cli-auth/me"), $(code "$k2" "$BASE/api/cli-auth/me"), $(code "$r1" "$BASE/api/cli-auth/me"), $(code "$r2" "$BASE/api/cli-auth/me")" "401, 200, 401, 200"

echo "5. --rotate"
expect exit "$(auth --rotate)" 0
k3=$(item swarm-flow-board-key) r3=$(item swarm-flow-read-key)
expect "new board key, new read key" "$([[ $k2 != "$k3" ]] && echo yes || echo no), $([[ $r2 != "$r3" ]] && echo yes || echo no)" "yes, yes"
expect "key 2, key 3, read 2, read 3" "$(code "$k2" "$BASE/api/cli-auth/me"), $(code "$k3" "$BASE/api/cli-auth/me"), $(code "$r2" "$BASE/api/cli-auth/me"), $(code "$r3" "$BASE/api/cli-auth/me")" "401, 200, 401, 200"
expect "key lists" "$(key_list "$k3") $(key_list "$r3")" '[{"name":"swarm-flow","expiresAt":null}] [{"name":"swarm-flow-read","expiresAt":null}]'
expect "read key GET children" "$(code "$r3" "$children")" 200

# The kill switch reads the default keychain; this wrapper points its read at the scratch one.
printf '#!/bin/sh\n[ "$1" = find-generic-password ] && exec /usr/bin/security "$@" "%s"\nexec /usr/bin/security "$@"\n' "$KEYCHAIN" > "$ROOT/security"
chmod 700 "$ROOT/security"
echo "6. kill switch"
expect stop "$(SWARM_SECURITY_CMD="$ROOT/security" "$WATCHDOG" --state-dir "$STATE" stop 2>&1 | /usr/bin/jq -c '{pause}' 2>/dev/null)" '{"pause":"paused"}'
expect "company status" "$(call "$k3" "$(company_url)" | /usr/bin/jq -r .status)" paused
SWARM_SECURITY_CMD="$ROOT/security" "$WATCHDOG" --state-dir "$STATE" turn-on >/dev/null 2>&1
expect "turn-on: company status" "$(call "$k3" "$(company_url)" | /usr/bin/jq -r .status)" active

[[ $failed == 0 ]] && echo "all expected values seen" || echo "some values differ (BAD lines)"
exit "$failed"
