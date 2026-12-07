#!/bin/sh
# agent-user.sh: the hidden user that runs each boxed agent step of Flow (Phase 1c).
#
# What it does and changes:
#   install (as root: `sudo paperclip-flow/scripts/agent-user.sh install`; the owner is $SUDO_USER)
#     - makes the hidden service account _flowagent and its own group: the first free ID in
#       400-499, no password, shell /usr/bin/false, home /var/empty, not in admin or staff; an
#       existing _flowagent is checked and kept
#     - writes /etc/sudoers.d/swarm-flow (mode 0440, root:wheel) after `visudo -cf`: the owner may
#       run only `flow-wrap --as-agent exec|sweep|remove` of ~/.swarm/flow-bin as _flowagent,
#       with no password, and descriptor 3 stays open (closefrom=4)
#     - makes ~/.swarm/flow/homes as the owner
#     - adds the ACL entry "user:_flowagent allow search" to ~, ~/.swarm, ~/.swarm/flow,
#       ~/.swarm/flow/homes, and ~/.pi and ~/.pi/agent when they exist
#     - takes the rights of "others" from ~/.paperclip and the read right of "others" from
#       ~/.swarm/swarm.db; the old modes go to ~/.swarm/flow/agent-user-modes for remove
#     - then runs `check` as the owner
#   check (as the owner, no root): prints one row per item, "ok" or "missing", and exits 1 when a
#     row is missing; the last row starts the agent side once through the rule
#   remove (as root): stops every process of _flowagent, removes the ACL entries, restores the
#     modes, and deletes /etc/sudoers.d/swarm-flow, the user and its group
#   --dry-run (after install or remove): prints each change and makes none; needs no root
#
# Undo: `sudo paperclip-flow/scripts/agent-user.sh remove`.
set -eu
umask 022

AGENT=_flowagent
SUDOERS=/etc/sudoers.d/swarm-flow
ADMIN_GROUP='admin'

usage() {
    printf '%s\n' 'usage: agent-user.sh install|check|remove [--dry-run]'
}

bad_usage() {
    usage >&2
    exit 2
}

fail() {
    printf 'agent-user.sh: %s\n' "$*" >&2
    exit 1
}

action=${1-}
case $action in
    -h|--help) usage; exit 0 ;;
    install|remove|check) shift ;;
    *) bad_usage ;;
esac
dry=false
case $# in
    0) ;;
    1) [ "$1" = --dry-run ] && [ "$action" != check ] || bad_usage; dry=true ;;
    *) bad_usage ;;
esac

# Run a change, or print it in a dry run.
act() {
    if [ "$dry" = true ]; then
        printf '+ %s\n' "$*"
    else
        "$@"
    fi
}

# The owner: the caller of sudo, or in check and a dry run the user who runs this.
if [ "$action" = check ] || [ "$dry" = true ]; then
    owner=${SUDO_USER:-$(/usr/bin/id -un)}
else
    [ "$(/usr/bin/id -u)" = 0 ] || fail "run $action with sudo"
    owner=${SUDO_USER-}
fi
[ -n "$owner" ] && [ "$owner" != root ] || fail 'the owner is unknown or root; run it with sudo from your own account'

# The owner home as the user database names it, which flow-wrap reads too. The sudoers rule names
# a path in it, so it may hold no character that sudoers reads as syntax.
home=$(/usr/bin/dscl . -read "/Users/$owner" NFSHomeDirectory | /usr/bin/sed -n 's/^NFSHomeDirectory: //p')
case $home in
    /*) ;;
    *) fail "the home folder of $owner is unknown" ;;
esac
case $home in
    *[!A-Za-z0-9._/-]*) fail "the home folder $home holds a character that sudoers cannot name" ;;
esac

wrap=$home/.swarm/flow-bin/bin/flow-wrap
state=$home/.swarm/flow
modes=$state/agent-user-modes

# The folders that the agent user may pass through: the CLIs live in the owner home, and pi's
# install is below its 0700 folders.
search_paths() {
    printf '%s\n' "$home" "$home/.swarm" "$state" "$state/homes"
    for path in "$home/.pi" "$home/.pi/agent"; do
        [ ! -d "$path" ] || printf '%s\n' "$path"
    done
}

rules() {
    cat <<EOF
# Made by paperclip-flow/scripts/agent-user.sh; \`sudo agent-user.sh remove\` deletes it.
# $owner may run only these three commands of the installed flow-wrap as $AGENT.
Cmnd_Alias SWARM_FLOW_AGENT = $wrap --as-agent exec, \\
    $wrap --as-agent sweep *, \\
    $wrap --as-agent remove *
Defaults!SWARM_FLOW_AGENT closefrom=4
$owner ALL=($AGENT) NOPASSWD: SWARM_FLOW_AGENT
EOF
}

has_acl() {
    case $(/bin/ls -led "$1" 2>/dev/null) in
        *"user:$AGENT allow search"*) return 0 ;;
        *) return 1 ;;
    esac
}

member() {
    /usr/sbin/dseditgroup -o checkmember -m "$AGENT" "$1" >/dev/null 2>&1
}

attribute() {
    /usr/bin/dscl . -read "/Users/$AGENT" "$1" 2>/dev/null | /usr/bin/sed -n "s/^$1: //p"
}

others() {
    /usr/bin/stat -f %Lp "$1" | /usr/bin/sed 's/.*\(.\)$/\1/'
}

make_user() {
    if /usr/bin/id "$AGENT" >/dev/null 2>&1; then
        [ "$(attribute UserShell)" = /usr/bin/false ] || fail "$AGENT exists with another shell; remove it first"
        [ "$(attribute IsHidden)" = 1 ] || fail "$AGENT exists and is not hidden; remove it first"
        ! member "$ADMIN_GROUP" || fail "$AGENT exists in the admin group; remove it first"
        printf '%s\n' "$AGENT exists; it is kept"
        return
    fi

    used=$( { /usr/bin/dscl . -list /Users UniqueID; /usr/bin/dscl . -list /Groups PrimaryGroupID; } | /usr/bin/awk '{print $2}')
    id=
    for n in $(/usr/bin/seq 400 499); do
        if ! printf '%s\n' "$used" | /usr/bin/awk -v n="$n" '$1 == n {found = 1} END {exit !found}'; then
            id=$n
            break
        fi
    done
    [ -n "$id" ] || fail 'no free ID in 400-499'

    act /usr/bin/dscl . -create "/Groups/$AGENT"
    act /usr/bin/dscl . -create "/Groups/$AGENT" PrimaryGroupID "$id"
    act /usr/bin/dscl . -create "/Groups/$AGENT" Password '*'
    act /usr/bin/dscl . -create "/Users/$AGENT"
    act /usr/bin/dscl . -create "/Users/$AGENT" UniqueID "$id"
    act /usr/bin/dscl . -create "/Users/$AGENT" PrimaryGroupID "$id"
    act /usr/bin/dscl . -create "/Users/$AGENT" UserShell /usr/bin/false
    act /usr/bin/dscl . -create "/Users/$AGENT" NFSHomeDirectory /var/empty
    act /usr/bin/dscl . -create "/Users/$AGENT" RealName 'Flow agent'
    act /usr/bin/dscl . -create "/Users/$AGENT" Password '*'
    act /usr/bin/dscl . -create "/Users/$AGENT" IsHidden 1
    act /usr/bin/dscacheutil -flushcache
}

write_rules() {
    if [ "$dry" = true ]; then
        printf '+ write %s:\n' "$SUDOERS"
        rules
        return
    fi
    tmp=$(/usr/bin/mktemp /private/tmp/swarm-flow-sudoers.XXXXXX)
    rules >"$tmp"
    if ! /usr/sbin/visudo -cf "$tmp" >/dev/null; then
        /bin/rm -f "$tmp"
        fail 'the sudoers rule did not pass visudo -cf; nothing was written'
    fi
    /usr/bin/install -m 0440 -o root -g wheel "$tmp" "$SUDOERS"
    /bin/rm -f "$tmp"
}

# D3 B: "others" lose their rights on the two places that the agent user could open by name.
restrict() {
    act /usr/bin/sudo -u "$owner" /bin/mkdir -p "$state/homes"
    if [ "$dry" != true ] && [ ! -e "$modes" ]; then
        list=
        for path in "$home/.paperclip" "$home/.swarm/swarm.db"; do
            [ ! -e "$path" ] || list="$list$(/usr/bin/stat -f %Lp "$path") $path
"
        done
        printf '%s' "$list" | /usr/bin/sudo -u "$owner" /bin/sh -c 'umask 077; cat >"$1"' sh "$modes"
    fi
    [ ! -e "$home/.paperclip" ] || act /bin/chmod o-rwx "$home/.paperclip"
    [ ! -e "$home/.swarm/swarm.db" ] || act /bin/chmod o-r "$home/.swarm/swarm.db"
}

check() {
    missing=0
    row() {
        printf '%-8s %s\n' "$1" "$2"
        [ "$1" = ok ] || missing=1
    }
    # One row for a test: ok when it passes.
    row_if() {
        label=$1
        shift
        if "$@"; then row ok "$label"; else row missing "$label"; fi
    }
    in_range() { [ "$1" -ge 400 ] && [ "$1" -le 499 ]; }
    not() { ! "$@"; }

    if /usr/bin/id "$AGENT" >/dev/null 2>&1; then
        uid=$(/usr/bin/id -u "$AGENT")
        row ok "user $AGENT ($uid)"
        row_if 'user ID in 400-499' in_range "$uid"
        row_if "own group $AGENT" [ "$(/usr/bin/id -gn "$AGENT")" = "$AGENT" ]
        row_if 'hidden' [ "$(attribute IsHidden)" = 1 ]
        row_if 'no login shell' [ "$(attribute UserShell)" = /usr/bin/false ]
        row_if 'not in admin' not member "$ADMIN_GROUP"
        row_if 'not in staff' not member staff
    else
        row missing "user $AGENT"
    fi

    if [ -f "$SUDOERS" ]; then
        row_if "$SUDOERS (0440 root:wheel)" [ "$(/usr/bin/stat -f '%Lp %Su %Sg' "$SUDOERS")" = '440 root wheel' ]
    else
        row missing "$SUDOERS"
    fi

    # The home holds no space (checked above), so the list splits on its lines.
    for path in $(search_paths); do
        row_if "search on $path" has_acl "$path"
    done

    # D3 B: others have no rights on ~/.paperclip and cannot read swarm.db.
    if [ -e "$home/.paperclip" ]; then
        row_if "no rights for others on $home/.paperclip" [ "$(others "$home/.paperclip")" = 0 ]
    fi
    if [ -e "$home/.swarm/swarm.db" ]; then
        row_if "no read for others on $home/.swarm/swarm.db" [ "$(( $(others "$home/.swarm/swarm.db") & 4 ))" = 0 ]
    fi

    if [ -x "$wrap" ]; then
        if answer=$("$wrap" --state-dir "$state" --check-agent-user 2>&1); then
            row ok "$answer"
        else
            row missing "$answer"
        fi
    else
        row missing "$wrap (run launchd.sh install)"
    fi
    return "$missing"
}

case $action in
    check)
        check
        ;;

    install)
        make_user
        write_rules
        restrict
        for path in $(search_paths); do
            has_acl "$path" || act /bin/chmod +a "user:$AGENT allow search" "$path"
        done
        if [ "$dry" = true ]; then
            printf '+ %s\n' "sudo -u $owner $0 check"
        else
            /usr/bin/sudo -u "$owner" /bin/sh "$0" check
        fi
        ;;

    remove)
        if /usr/bin/pgrep -u "$AGENT" >/dev/null 2>&1; then
            printf '%s\n' "agent-user.sh: $AGENT has processes; they are stopped, and a run that uses them fails" >&2
            act /usr/bin/pkill -KILL -u "$AGENT" || true
        fi
        if /usr/bin/id "$AGENT" >/dev/null 2>&1; then
            for path in $(search_paths); do
                ! has_acl "$path" || act /bin/chmod -a "user:$AGENT allow search" "$path"
            done
        fi
        if [ -f "$modes" ]; then
            # Root restores only the two places and only a plain mode.
            while read -r mode path; do
                case $path in "$home/.paperclip"|"$home/.swarm/swarm.db") ;; *) continue ;; esac
                case $mode in [0-7][0-7][0-7]) ;; *) continue ;; esac
                [ ! -e "$path" ] || act /bin/chmod "$mode" "$path"
            done <"$modes"
            act /bin/rm -f "$modes"
        fi
        [ ! -e "$SUDOERS" ] || act /bin/rm -f "$SUDOERS"
        if /usr/bin/dscl . -read "/Users/$AGENT" >/dev/null 2>&1; then
            act /usr/bin/dscl . -delete "/Users/$AGENT"
        fi
        if /usr/bin/dscl . -read "/Groups/$AGENT" >/dev/null 2>&1; then
            act /usr/bin/dscl . -delete "/Groups/$AGENT"
        fi
        act /usr/bin/dscacheutil -flushcache
        ;;
esac
