# agent-user-rights.sh: the changes that agent-user.sh makes to the rights of the places of
# agent-user-places.sh, and their undo: the read entry on read_trees and the "others" rights of
# closed_paths with their modes file. agent-user.sh sources it after agent-user-places.sh and
# after it has set AGENT, TREE_ENTRY, dry, modes and state and defined act, as_owner and fail,
# so it has no #! line and no mode of its own; it reads kept_entries and unrestored at its end.
# shellcheck shell=sh disable=SC2154,SC2034 # agent-user.sh sets the names above and reads the two results

# Whether each folder of the tree $1 that others may not search, and the tree itself, carries
# TREE_ENTRY, given or inherited, as ls shows it.
tree_open() {
    # shellcheck disable=SC2016 # the inner shell expands its own arguments
    entry=${TREE_ENTRY#"user:$AGENT allow "} /usr/bin/find "$1" \( -path "$1" -o -type d ! -perm -0001 \) \
        -exec /bin/sh -c 'for folder; do
            case $(/bin/ls -led "$folder") in
                *"user:$0 allow $entry"*|*"user:$0 inherited allow $entry"*) ;;
                *) exit 1 ;;
            esac
        done' "$AGENT" {} + 2>/dev/null
}

# Give the agent user read and search on each folder of each tree of read_trees, as the owner;
# find follows no link.
open_trees() {
    for tree in $(read_trees); do
        as_owner /usr/bin/find "$tree" -type d -exec /bin/chmod -h +a "$TREE_ENTRY" {} +
    done
}

# Remove the entry of open_trees, given or inherited, from each folder of each tree; a folder
# whose entry cannot be removed is named by chmod and sets kept_entries.
kept_entries=0
close_trees() {
    for tree in $(read_trees); do
        if linked "$tree"; then
            printf 'agent-user.sh: %s or a folder on its path is a link now; its entries are not removed through it\n' "$tree" >&2
            kept_entries=1
        elif ! as_owner /usr/bin/find "$tree" -type d -acl -exec /bin/chmod -h -a "$TREE_ENTRY" {} +; then
            printf 'agent-user.sh: chmod named each folder of %s whose entry for %s stays\n' "$tree" "$AGENT" >&2
            kept_entries=1
        fi
    done
}

# Whether the modes file has a line for the place $1.
recorded() {
    [ -f "$modes" ] || return 1
    RECORDED=$1 /usr/bin/awk '{ sub(/^[^ ]* /, "") } $0 == ENVIRON["RECORDED"] { found = 1 } END { exit !found }' "$modes"
}

# Add one "mode path" line to the modes file, which the owner keeps.
record() {
    if [ "$dry" = true ]; then
        printf '+ append "%s" to %s\n' "$1" "$modes"
        return
    fi
    # shellcheck disable=SC2016 # the inner shell expands $1
    printf '%s\n' "$1" | as_owner /bin/sh -c 'umask 077; cat >>"$1"' sh "$modes"
}

# Take the rights of "others" from each place of closed_paths. A place gets its line in the modes
# file before its first change, also when it appeared after an earlier install.
close_others() {
    # shellcheck disable=SC2016 # the inner shell expands $1
    as_owner /bin/sh -c 'umask 077; /bin/mkdir -p "$1"' sh "$state/homes"
    ! linked "$modes" || fail "$modes or a folder on its path is a link"
    paths=$(closed_paths)
    while IFS= read -r path; do
        [ -n "$path" ] || continue
        [ "$(others "$path")" != 0 ] || continue
        recorded "$path" || record "$(/usr/bin/stat -f %Lp "$path") $path"
        as_owner /bin/chmod -h o-rwx "$path"
    done <<EOF
$paths
EOF
}

# Put back each mode that install recorded, as the owner; a line of another form is skipped. The
# line is split by hand, because read would trim a space at the start or end of a name. A mode
# that cannot be put back, such as on a place that another user owns now or that is a link now,
# is named and sets unrestored, the rest go on, and the modes file is kept for a later remove.
unrestored=0
restore_modes() {
    [ -f "$modes" ] || return 0

    while IFS= read -r line; do
        mode=${line%% *}
        path=${line#* }
        # stat -f %Lp, which install records, prints 1 to 3 digits.
        case $mode in [0-7]|[0-7][0-7]|[0-7][0-7][0-7]) ;; *) continue ;; esac
        closed_form "$path" || continue
        if linked "$path"; then
            printf 'agent-user.sh: %s or a folder on its path is a link now; no mode is restored through it, and %s is kept for it\n' "$path" "$modes" >&2
            unrestored=1
        elif [ -e "$path" ] && ! as_owner /bin/chmod -h "$mode" "$path"; then
            printf 'agent-user.sh: could not restore mode %s on %s; %s is kept for it\n' "$mode" "$path" "$modes" >&2
            unrestored=1
        fi
    done <"$modes"

    [ "$unrestored" = 1 ] || as_owner /bin/rm -f "$modes"
}
