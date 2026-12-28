#!/usr/bin/env bash
# Live check (ADR 0190): what the HUD reads from swarm must match what Orca says right now.
# It reads the real Orca and the real logins, and asks Orca to read usage again (ADR 0191); it
# changes no account. Usage: scripts/verify-orca.sh [path/to/swarm]   (default: target/debug/swarm)
# Prints one line per check (ok, warn, FAIL) and exits 1 when a check fails.
set -u
root=$(cd "$(dirname "$0")/.." && pwd)
swarm=${1:-$root/target/debug/swarm}
# VERIFY_ORCA_CMD gives only this script another Orca, to prove a mismatch is caught.
orca=${VERIFY_ORCA_CMD:-${SWARM_ORCA_CMD:-orca}}
tmp=$(mktemp -d "${TMPDIR:-/tmp}/verify-orca.XXXXXX")
trap 'rm -r "$tmp"' EXIT
# A FAIL leaves a mark in a file, so one said inside $(...) still fails the run.
say() { printf '%-5s %-28s %s\n' "$1" "$2" "$3"; [ "$1" = FAIL ] && : >"$tmp/failed"; return 0; }
# Runs a command into a file; a failure is said on stderr, so it is never hidden in that file.
run() { local out=$1; shift; "$@" >"$out" 2>"$tmp/err" || { say FAIL "$*" "$(head -c 300 "$tmp/err")" >&2; return 1; }; }
# A jq program whose own failure is a FAIL, never an empty "no difference".
q() { local name=$1; shift; jq "$@" 2>"$tmp/jqerr" || { say FAIL "$name" "jq: $(head -c 200 "$tmp/jqerr")" >&2; return 1; }; }

[ -x "$swarm" ] || { echo "no swarm binary at $swarm (run scripts/dev.sh build)"; exit 2; }
run "$tmp/orca.json" "$orca" account list --json || exit 1
jq -e '.ok == true' "$tmp/orca.json" >/dev/null || { say FAIL "orca account list" "$(jq -c .error "$tmp/orca.json")"; exit 1; }
for provider in claude codex; do
  run "$tmp/$provider-accounts.json" "$swarm" accounts --provider "$provider" --json
  run "$tmp/$provider-refresh.json" "$swarm" usage --refresh --provider "$provider" --json
done
# The HUD's plain read, after the refreshes, so it holds their readings.
run "$tmp/usage.json" "$swarm" usage --json || exit 1

for provider in claude codex; do
  [ -s "$tmp/$provider-accounts.json" ] || continue
  # Orca's accounts, plus the CLI's own login (`system`) when Orca says it is signed in.
  q "$provider want" --arg p "$provider" '.result[$p] as $s
    | ($s.accounts | map({email: (.email // "" | ascii_downcase), active: (.id == $s.activeAccountId)}))
    + (if $p == "claude" then (if $s.systemDefaultEmail then [{email: ($s.systemDefaultEmail | ascii_downcase), active: ($s.activeAccountId == null)}] else [] end)
       else (if $s.systemDefault.hasAuth then [{email: ($s.systemDefault.email // "" | ascii_downcase), active: ($s.activeAccountId == null)}] else [] end) end)' \
    "$tmp/orca.json" >"$tmp/$provider-want.json" || continue
  missing=$(q "$provider accounts" -r --slurpfile have "$tmp/$provider-accounts.json" \
    '($have[0].accounts | map(.email // "" | ascii_downcase)) as $e | map(select(.email as $m | $e | index($m) | not) | .email) | join(", ")' \
    "$tmp/$provider-want.json") &&
    { [ -z "$missing" ] && say ok "$provider accounts" "every Orca account is listed ($(jq '.accounts | length' "$tmp/$provider-accounts.json") rows)" \
      || say FAIL "$provider accounts" "not listed: $missing"; }
  want_active=$(jq -r 'map(select(.active)) | .[0].email // "none"' "$tmp/$provider-want.json")
  have_active=$(jq -r '[.accounts[] | select(.active) | (.email // .name | ascii_downcase)] | join(",") | if . == "" then "none" else . end' "$tmp/$provider-accounts.json")
  [ "$want_active" = "$have_active" ] && say ok "$provider active" "matches Orca" \
    || say FAIL "$provider active" "Orca: $want_active, swarm: ${have_active:-none}"
  # The HUD's dot: the active meters belong to the active account only. The CLI's own login
  # (`system`) has no meter, so no dot shows while it is the active one.
  active_name=$(jq -r '[.accounts[] | select(.active and .name != "system") | .name] | join(",")' "$tmp/$provider-accounts.json")
  dot=$(q "$provider dot" -r --arg p "$provider" '[.meters[] | select(.provider == $p and .active == true) | .account] | unique | join(",")' "$tmp/usage.json") &&
    { [ "$dot" = "$active_name" ] && say ok "$provider dot" "on the active account" \
      || say FAIL "$provider dot" "dot on '${dot:-none}', active is '${active_name:-none}'"; }
  # Each signed-in Orca account has a reading, fresh unless Orca's own is old. One with no meter shares its login with
  # another account, and its home is signed in though Orca could not read it yet.
  rows=$(q "$provider usage" -r --arg p "$provider" --slurpfile acc "$tmp/$provider-accounts.json" '
    . as $u | $acc[0].accounts[] | select(.name != "system") | .name as $n | .auth_state as $auth
    | ($u.meters | map(select(.provider == $p and .account == $n))) as $m
    | "\($n)\t\($auth)\t\($m | length)\t\($m | map(select(.state == "fresh")) | length)\t\([$m[] | select(.state != "fresh") | .reason_code // .state] | unique | join(","))"' \
    "$tmp/usage.json") || continue
  while IFS=$'\t' read -r name auth total fresh why; do
    [ -n "$name" ] || continue
    if [ "$total" = 0 ]; then say warn "$provider usage $name" "no meter (its login shows under another account)"
    elif [ "$auth" != signed_in ]; then say warn "$provider usage $name" "$auth"
    elif [ "$why" = orca_rate_limit_error ]; then say warn "$provider usage $name" "Orca could not read it"
    elif [ "$why" = stale ]; then say warn "$provider usage $name" "Orca's own reading is over 5 minutes old"
    elif [ "$fresh" = 0 ]; then say FAIL "$provider usage $name" "signed in, no fresh reading: $why"
    else say ok "$provider usage $name" "$fresh of $total fresh"; fi
  done <<<"$rows"
done

# AGY: each Orca bucket is one swarm meter with the same window, percent and active mark.
if [ "$(jq '[.result.rateLimits.antigravityAccounts[]?] | length' "$tmp/orca.json")" = 0 ]; then
  say warn "agy usage" "Orca lists no AGY account"
else
  diff=$(q "agy usage" -r --slurpfile u "$tmp/usage.json" '
    def key: "\(.w)=\(.p):\(.a)";
    [.result.rateLimits.antigravityAccounts[] | .active as $a | .rateLimits.buckets[]? | {w: .id, p: (.usedPercent | round), a: $a} | key] | sort as $want
    | [$u[0].meters[] | select(.provider == "agy" and .window != null) | {w: .window, p: .used_pct, a: (.active == true)} | key] | sort as $have
    | if $want == $have then "" else "Orca \($want | join(" ")) | swarm \($have | join(" "))" end' "$tmp/orca.json") &&
    { [ -z "$diff" ] && say ok "agy usage" "$(jq '[.meters[] | select(.provider == "agy")] | length' "$tmp/usage.json") meters match Orca" \
      || say FAIL "agy usage" "$diff"; }
fi

# Working: blocked and waiting both need a person (`orca agent-context --json`).
run "$tmp/ps.json" "$orca" worktree ps --json && run "$tmp/working.json" "$swarm" working --json && {
  want=$(q working -c '[.result.worktrees[].agents[]? | select(.state | IN("working", "blocked", "waiting"))
    | {s: (if .state == "working" then "working" else "blocked" end), p: (if .agentType == "antigravity" then "agy" else .agentType end)}]
    | {working: (map(select(.s == "working")) | group_by(.p) | map({(.[0].p): length}) | add // {}),
       blocked: (map(select(.s == "blocked")) | group_by(.p) | map({(.[0].p): length}) | add // {})}' "$tmp/ps.json") &&
  have=$(q working -c '{working, blocked}' "$tmp/working.json") &&
  { [ "$want" = "$have" ] && say ok "working" "$have" || say FAIL "working" "Orca $want, swarm $have"; }
}

[ ! -e "$tmp/failed" ]
