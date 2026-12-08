#!/bin/sh
# agent-user.sh: the hidden user that runs each boxed agent step of Flow (Phase 1c).
#
# What it does and changes:
#   install (as root: `sudo paperclip-flow/scripts/agent-user.sh install`; the owner is $SUDO_USER)
#     - makes the hidden service account _flowagent and its own group: the first free ID from
#       ID_FIRST to ID_LAST below, no password, shell /usr/bin/false, home AGENT_HOME, not in
#       admin or staff; an existing _flowagent is checked and kept, and gets that home
#     - makes AGENT_HOME, an empty folder of root (mode 0755)
#     - writes /etc/sudoers.d/swarm-flow (mode 0440, root:wheel) after `visudo -cf`: the owner may
#       run only `flow-wrap --as-agent exec|sweep|remove` of ~/.swarm/flow-bin as _flowagent,
#       with no password, and the gate descriptor stays open
#     - makes ~/.swarm/flow/homes (mode 0700) as the owner
#     - adds the ACL entry "user:_flowagent allow search" to ~, ~/.swarm, ~/.swarm/flow,
#       ~/.swarm/flow/homes, and ~/.pi and ~/.pi/agent when they exist
#     - adds the entry "user:_flowagent allow list,search,readattr,readextattr,readsecurity,
#       directory_inherit" to each folder of ~/.pi/agent/install when it exists (read_trees),
#       because pi's installer makes each release folder 0700; a new folder there inherits it
#     - takes every right of "others" from the places that closed_paths lists, such as
#       ~/.paperclip and ~/.swarm/swarm.db; each old mode goes to ~/.swarm/flow/agent-user-modes
#       for remove
#     - then runs `check` as the owner, names each place that it would close but that another
#       user owns and others may use, and exits 1 when check fails or such a place exists
#   check (as the owner, no root): prints one row per item, "ok" or "missing", and exits 1 when a
#     row is missing; it compares this script's facts with flow-wrap's, and the last row starts
#     the agent side once through the rule
#   remove (as root): refuses while a flow-wrap runs (press Stop everything first), stops every
#     process of _flowagent, lets the agent side stop the box of each run folder that the owner
#     cannot remove alone and empty it, then marks it a box of the owner, so that flow-watchdog
#     removes it; a folder that the agent side cannot empty is named, and remove stops before it
#     changes anything else, so that a later remove can finish. Then it removes the ACL entries,
#     also the inherited ones in read_trees (a folder whose entry it cannot remove is named, and
#     remove exits 1 at the end), restores the recorded modes, and deletes
#     /etc/sudoers.d/swarm-flow, the user, its group and AGENT_HOME; a mode that it cannot
#     restore, or a recorded place that is a link now, is named, the modes file is kept for it,
#     and remove exits 1 at the end
#   --dry-run (after install or remove): prints each change and makes none; needs no root
#
# Root changes no file in the owner home itself: each chmod there runs as the owner, never
# through a link in any part of the path below the home (install refuses a link at ~/.swarm,
# ~/.pi, ~/.pi/agent, each fixed place and the modes file before it changes anything), so a link
# or a changed modes file can change no file of another user.
#
# Undo: `sudo paperclip-flow/scripts/agent-user.sh remove`.
set -eu
umask 022

AGENT=_flowagent
SUDOERS=/etc/sudoers.d/swarm-flow
ADMIN_GROUP='admin'
# dseditgroup's exit for "the user is not a member"; a failed lookup exits 64.
NOT_A_MEMBER=67
# The service-account IDs that the agent user may take.
ID_FIRST=400
ID_LAST=499
# The agent user's home in the user database, an empty folder of root. Not /var/empty: macOS
# makes every user preference volatile in a process whose user's home starts with /var/empty, and
# codex then fails at its start with "Failed to synchronize managed preferences". Each box sets
# HOME to its run home; CFPreferences reads this one.
AGENT_HOME=/var/db/flowagent
# The entry that gives the agent user read and search on each folder of read_trees; a new folder
# there inherits it.
TREE_ENTRY="user:$AGENT allow list,search,readattr,readextattr,readsecurity,directory_inherit"
# The facts that flow-wrap states too (`flow-wrap --print-agent-user-facts`); check compares them.
AS_AGENT=--as-agent
EXEC_OP='exec'
RUN_OPS='sweep remove'
GATE_FD=3
WRAP_PATH=.swarm/flow-bin/bin/flow-wrap
# A run folder's box marker and what it records (agent_user.rs, runfile/home.rs).
BOX_MARKER=box-marker
MARKER_OWNER='box-user owner'
NEWLINE='
'

usage() {
    printf '%s\n' 'usage: agent-user.sh install|remove [--dry-run]' '       agent-user.sh check'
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

# The owner: in check the user who runs it (install's own sudo sets SUDO_USER to root), else the
# caller of sudo, or in a dry run the user who runs this.
if [ "$action" = check ]; then
    owner=$(/usr/bin/id -un)
elif [ "$dry" = true ]; then
    owner=${SUDO_USER:-$(/usr/bin/id -un)}
else
    [ "$(/usr/bin/id -u)" = 0 ] || fail "run $action with sudo"
    owner=${SUDO_USER-}
fi
[ -n "$owner" ] && [ "$owner" != root ] || fail 'the owner is unknown or root; run it with sudo from your own account'

# A change in the owner home, made as the owner.
as_owner() {
    act /usr/bin/sudo -u "$owner" "$@"
}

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

wrap=$home/$WRAP_PATH
state=$home/.swarm/flow
modes=$state/agent-user-modes

# The places that install opens to the agent user or closes to others.
# shellcheck source-path=SCRIPTDIR source=agent-user-places.sh
. "$(/usr/bin/dirname "$0")/agent-user-places.sh"
# The changes to their rights, and the undo.
# shellcheck source-path=SCRIPTDIR source=agent-user-rights.sh
. "$(/usr/bin/dirname "$0")/agent-user-rights.sh"

# The service account's own facts, as flow-wrap prints them.
admin_gid() {
    /usr/bin/dscl . -read "/Groups/$ADMIN_GROUP" PrimaryGroupID | /usr/bin/sed -n 's/^PrimaryGroupID: //p'
}

facts() {
    printf '%s\n' "user $AGENT" "flag $AS_AGENT" "ops $EXEC_OP $RUN_OPS" "gate-fd $GATE_FD" \
        "admin-gid $(admin_gid)" "wrap $WRAP_PATH"
}

rules() {
    commands="$wrap $AS_AGENT $EXEC_OP"
    for op in $RUN_OPS; do
        commands="$commands, \\
    $wrap $AS_AGENT $op *"
    done
    cat <<EOF
# Made by paperclip-flow/scripts/agent-user.sh; \`sudo agent-user.sh remove\` deletes it.
# $owner may run only these commands of the installed flow-wrap as $AGENT.
Cmnd_Alias SWARM_FLOW_AGENT = $commands
Defaults!SWARM_FLOW_AGENT closefrom=$((GATE_FD + 1))
$owner ALL=($AGENT) NOPASSWD: SWARM_FLOW_AGENT
EOF
}

has_acl() {
    case $(/bin/ls -led "$1" 2>/dev/null) in
        *"user:$AGENT allow search"*) return 0 ;;
        *) return 1 ;;
    esac
}

agent_home_ok() {
    [ "$(attribute NFSHomeDirectory)" = "$AGENT_HOME" ] && [ -d "$AGENT_HOME" ] && [ ! -L "$AGENT_HOME" ] &&
        [ "$(/usr/bin/stat -f %Su "$AGENT_HOME")" = root ]
}

# 0 when the agent user is in the group $1, 1 when it is not; a failed lookup stops the script.
member() {
    status=0
    /usr/sbin/dseditgroup -o checkmember -m "$AGENT" "$1" >/dev/null 2>&1 || status=$?
    case $status in
        0) return 0 ;;
        "$NOT_A_MEMBER") return 1 ;;
        *) fail "could not read whether $AGENT is in $1 (dseditgroup exit $status)" ;;
    esac
}

# One attribute of the agent user; dscl names one that is not a standard type, such as IsHidden,
# with the prefix dsAttrTypeNative:.
attribute() {
    /usr/bin/dscl . -read "/Users/$AGENT" "$1" 2>/dev/null |
        /usr/bin/sed -n -e "s/^$1: //p" -e "s/^dsAttrTypeNative:$1: //p"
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
        if [ "$(attribute NFSHomeDirectory)" != "$AGENT_HOME" ]; then
            act /usr/bin/dscl . -create "/Users/$AGENT" NFSHomeDirectory "$AGENT_HOME"
            act /usr/bin/dscacheutil -flushcache
        fi
        return
    fi

    users=$(/usr/bin/dscl . -list /Users UniqueID) || fail 'could not list the user IDs in use'
    groups=$(/usr/bin/dscl . -list /Groups PrimaryGroupID) || fail 'could not list the group IDs in use'
    [ -n "$users" ] && [ -n "$groups" ] || fail 'the list of IDs in use is empty'
    used=$(printf '%s\n%s\n' "$users" "$groups" | /usr/bin/awk '{print $2}')
    id=
    for n in $(/usr/bin/seq "$ID_FIRST" "$ID_LAST"); do
        if ! printf '%s\n' "$used" | /usr/bin/awk -v n="$n" '$1 == n {found = 1} END {exit !found}'; then
            id=$n
            break
        fi
    done
    [ -n "$id" ] || fail "no free ID in $ID_FIRST-$ID_LAST"

    act /usr/bin/dscl . -create "/Groups/$AGENT"
    act /usr/bin/dscl . -create "/Groups/$AGENT" PrimaryGroupID "$id"
    act /usr/bin/dscl . -create "/Groups/$AGENT" Password '*'
    act /usr/bin/dscl . -create "/Users/$AGENT"
    act /usr/bin/dscl . -create "/Users/$AGENT" UniqueID "$id"
    act /usr/bin/dscl . -create "/Users/$AGENT" PrimaryGroupID "$id"
    act /usr/bin/dscl . -create "/Users/$AGENT" UserShell /usr/bin/false
    act /usr/bin/dscl . -create "/Users/$AGENT" NFSHomeDirectory "$AGENT_HOME"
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

# Whether the owner may remove the run folder $1 alone, as agent_user::owner_may_stand_in
# decides: it has no box marker, its marker records a box of the owner, or its marker is from
# before Phase 1c (empty) and the folder grants the agent user nothing.
owner_folder() {
    marker=$1/$BOX_MARKER
    if [ ! -e "$marker" ] && [ ! -L "$marker" ]; then return 0; fi
    [ ! -L "$marker" ] || return 1
    case $(/bin/cat "$marker") in
        "$MARKER_OWNER") return 0 ;;
        '') ! has_acl "$1" ;;
        *) return 1 ;;
    esac
}

# While the rule and the user exist, the agent side stops the box of each run folder that the
# owner cannot remove alone and empties what the agent user made in it; after them, nobody
# could. No box of the agent user is then left in it, so its marker records a box of the owner,
# and flow-watchdog, or a later run of flow-wrap, removes the rest as the owner. A folder that
# the agent side cannot empty is named, and remove stops before it changes anything else.
empty_run_folders() {
    [ -d "$state/homes" ] || return 0
    kept=0
    for run in "$state/homes"/*; do
        if [ ! -d "$run" ] || [ -L "$run" ] || owner_folder "$run"; then continue; fi
        [ -x "$wrap" ] || fail "$wrap is missing, so the agent side cannot empty $run; run launchd.sh install, then remove again"
        if act /usr/bin/sudo -u "$AGENT" "$wrap" "$AS_AGENT" sweep "$run" &&
            act /usr/bin/sudo -u "$AGENT" "$wrap" "$AS_AGENT" remove "$run"; then
            # shellcheck disable=SC2016 # the inner shell expands $1 and $2
            as_owner /bin/sh -c '[ ! -L "$1" ] && printf "%s\n" "$2" >"$1"' sh "$run/$BOX_MARKER" "$MARKER_OWNER"
        else
            printf 'agent-user.sh: the agent side could not empty %s\n' "$run" >&2
            kept=1
        fi
    done

    [ "$kept" = 0 ] || fail 'nothing else is changed, so the agent side can empty the folders named above when you run remove again'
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
    in_range() { [ "$1" -ge "$ID_FIRST" ] && [ "$1" -le "$ID_LAST" ]; }
    not() { ! "$@"; }

    if /usr/bin/id "$AGENT" >/dev/null 2>&1; then
        uid=$(/usr/bin/id -u "$AGENT")
        row ok "user $AGENT ($uid)"
        row_if "user ID in $ID_FIRST-$ID_LAST" in_range "$uid"
        row_if "own group $AGENT" [ "$(/usr/bin/id -gn "$AGENT")" = "$AGENT" ]
        row_if 'hidden' [ "$(attribute IsHidden)" = 1 ]
        row_if 'no login shell' [ "$(attribute UserShell)" = /usr/bin/false ]
        row_if 'not in admin' not member "$ADMIN_GROUP"
        row_if 'not in staff' not member staff
        row_if "home $AGENT_HOME, a folder of root" agent_home_ok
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
    for tree in $(read_trees); do
        row_if "read and search on the closed folders of $tree" tree_open "$tree"
    done

    paths=$(closed_paths)
    while IFS= read -r path; do
        [ -z "$path" ] || row_if "no rights for others on $path" [ "$(others "$path")" = 0 ]
    done <<EOF
$paths
EOF
    foreign=$(foreign_places)
    while read -r user path; do
        [ -z "$path" ] || row missing "no rights for others on $path (owned by $user, not $owner)"
    done <<EOF
$foreign
EOF

    if [ -x "$wrap" ]; then
        row_if 'flow-wrap names the same user, ops, gate, admin group and path' \
            [ "$("$wrap" --print-agent-user-facts 2>/dev/null)" = "$(facts)" ]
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
        # Before any change: closed_paths globs in ~/.swarm and ~/.pi/agent, each search entry
        # must be on the real folder, and close_others changes no fixed place and writes no modes
        # file through a link. The folders above them are in the list.
        for path in $(search_paths) "$home/.pi" "$home/.pi/agent" "$home/.pi/agent/install" "$modes"; do
            [ ! -L "$path" ] || fail "$path is a link; install changes nothing through a link"
        done
        for place in $FIXED; do
            [ ! -L "$home/$place" ] || fail "$home/$place is a link; install changes nothing through a link"
        done

        [ ! -L "$AGENT_HOME" ] || fail "$AGENT_HOME is a link; install changes nothing through a link"
        act /usr/bin/install -d -m 0755 -o root -g wheel "$AGENT_HOME"
        make_user
        write_rules
        close_others
        for path in $(search_paths); do
            has_acl "$path" || as_owner /bin/chmod -h +a "user:$AGENT allow search" "$path"
        done
        open_trees

        status=0
        if [ "$dry" = true ]; then
            printf '+ %s\n' "sudo -u $owner $0 check"
        else
            /usr/bin/sudo -u "$owner" /bin/sh "$0" check || status=$?
        fi
        foreign=$(foreign_places)
        while read -r user path; do
            [ -n "$path" ] || continue
            printf "agent-user.sh: %s is owned by %s and open to others, so install could not close it; run: sudo chown %s '%s', then install again\n" \
                "$path" "$user" "$owner" "$path" >&2
            status=1
        done <<EOF
$foreign
EOF
        exit "$status"
        ;;

    remove)
        # Before any change: a run that flow-wrap holds could start a new box in its folder, and
        # restore_modes reads no modes file through a link.
        if /usr/bin/pgrep -u "$owner" -x flow-wrap >/dev/null 2>&1; then
            fail 'a Flow run is live; press Stop everything on the Flow page, then run remove again'
        fi
        ! linked "$modes" || fail "$modes or a folder on its path is a link"

        if /usr/bin/pgrep -u "$AGENT" >/dev/null 2>&1; then
            printf '%s\n' "agent-user.sh: $AGENT has processes; they are stopped, and a run that uses them fails" >&2
            act /usr/bin/pkill -KILL -u "$AGENT" || true
        fi

        if /usr/bin/id "$AGENT" >/dev/null 2>&1; then
            empty_run_folders
            for path in $(search_paths); do
                if linked "$path"; then
                    printf 'agent-user.sh: %s or a folder on its path is a link now; its search entry is not removed through it\n' "$path" >&2
                elif has_acl "$path"; then
                    as_owner /bin/chmod -h -a "user:$AGENT allow search" "$path"
                fi
            done
            close_trees
        fi
        restore_modes

        [ ! -e "$SUDOERS" ] || act /bin/rm -f "$SUDOERS"
        if /usr/bin/dscl . -read "/Users/$AGENT" >/dev/null 2>&1; then
            act /usr/bin/dscl . -delete "/Users/$AGENT"
        fi
        if /usr/bin/dscl . -read "/Groups/$AGENT" >/dev/null 2>&1; then
            act /usr/bin/dscl . -delete "/Groups/$AGENT"
        fi
        act /usr/bin/dscacheutil -flushcache
        # Only root may write in /var/db; rm removes a link itself and follows none.
        [ ! -e "$AGENT_HOME" ] && [ ! -L "$AGENT_HOME" ] || act /bin/rm -rf "$AGENT_HOME"
        [ "$unrestored" = 0 ] && [ "$kept_entries" = 0 ] || exit 1
        ;;
esac
