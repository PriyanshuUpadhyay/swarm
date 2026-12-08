# agent-user-places.sh: the places in the owner home that agent-user.sh opens to the agent user
# or closes to "others". agent-user.sh sources it after it has set owner, home, state, modes and
# NEWLINE, so it has no #! line and no mode of its own.
# shellcheck shell=sh disable=SC2154 # agent-user.sh sets owner, home, state and NEWLINE

# The fixed places below the owner home whose "others" rights install takes (owner decision D3 B
# and its extension); closed_paths adds rollback copies of swarm.db and the entries of ~/.pi/agent.
FIXED='.paperclip .swarm/swarm.db .swarm/swarm.db-wal .swarm/swarm.db-shm .swarm/runs .swarm/reports'

# The folders that the agent user may pass through: the CLIs live in the owner home, and pi's
# install is below its 0700 folders.
search_paths() {
    printf '%s\n' "$home" "$home/.swarm" "$state" "$state/homes"
    for path in "$home/.pi" "$home/.pi/agent"; do
        [ ! -d "$path" ] || printf '%s\n' "$path"
    done
}

# The trees whose folders the agent user may read and search: pi's installer makes each release
# folder 0700, and the agent runs pi from it. The claude and node trees are open to others
# already. Each new folder there, such as a release of a pi update, inherits TREE_ENTRY.
read_trees() {
    [ ! -d "$home/.pi/agent/install" ] || printf '%s\n' "$home/.pi/agent/install"
}

# Whether $1, or a folder on its path below the owner home, is a link: chmod -h guards only the
# last part.
linked() {
    part=$1
    while [ "$part" != "$home" ] && [ "$part" != / ]; do
        [ ! -L "$part" ] || return 0
        part=$(/usr/bin/dirname "$part")
    done
    return 1
}

# Whether install takes the "others" rights of $1: it exists, is the owner's and is no link,
# because chmod would change a link's target. A link at a place that $2 marks "fixed" is refused.
closable() {
    case $1 in *"$NEWLINE"*) return 1 ;; esac
    if [ -L "$1" ]; then
        [ "$2" != fixed ] || fail "$1 is a link; install changes no mode through a link"
        return 1
    fi
    [ -e "$1" ] && [ "$(/usr/bin/stat -f %Su "$1")" = "$owner" ]
}

# The places whose "others" rights install takes (owner decision D3 B and its extension): with
# search on ~, ~/.swarm and ~/.pi/agent, the agent user could open each one by name. pi's bin
# and install stay readable, because the agent runs pi from there.
closed_paths() {
    for place in $FIXED; do
        if closable "$home/$place" fixed; then printf '%s\n' "$home/$place"; fi
    done
    listed=$(listed_paths)
    while IFS= read -r path; do
        if [ -n "$path" ] && closable "$path" listed; then printf '%s\n' "$path"; fi
    done <<EOF
$listed
EOF
}

# The places besides FIXED that closed_paths may list: the rollback copies of swarm.db and the
# entries of ~/.pi/agent of the form that closed_form takes, which holds no newline.
listed_paths() {
    for path in "$home"/.swarm/swarm.db.pre-*-rollback* "$home"/.pi/agent/* "$home"/.pi/agent/.[!.]*; do
        if closed_form "$path"; then printf '%s\n' "$path"; fi
    done
}

# Whether $1 has the form of a place that closed_paths lists; remove restores no other place.
closed_form() {
    case $1 in */./*|*/../*|*/.|*/..|*"$NEWLINE"*) return 1 ;; esac
    for place in $FIXED; do
        [ "$1" != "$home/$place" ] || return 0
    done
    case $1 in
        "$home"/.swarm/swarm.db.pre-*-rollback*) rest=${1#"$home/.swarm/"} ;;
        "$home"/.pi/agent/*) rest=${1#"$home/.pi/agent/"} ;;
        *) return 1 ;;
    esac
    case $rest in */*|bin|install|'') return 1 ;; esac
}

# One "user path" line for each place of FIXED or listed_paths that another user owns and that
# others may use, such as a world-readable swarm.db-wal that a root process made: install cannot
# close it as the owner. A place that others may not use, such as a root 0600 file, is closed.
foreign_places() {
    for place in $FIXED; do
        foreign_line "$home/$place"
    done
    listed=$(listed_paths)
    while IFS= read -r path; do
        [ -z "$path" ] || foreign_line "$path"
    done <<EOF
$listed
EOF
}

foreign_line() {
    if [ -L "$1" ] || [ ! -e "$1" ]; then return 0; fi
    user=$(/usr/bin/stat -f %Su "$1")
    if [ "$user" != "$owner" ] && open_to_others "$1"; then printf '%s %s\n' "$user" "$1"; fi
}

# Whether others may use $1: its mode gives "others" a right, or an ACL entry allows everyone.
open_to_others() {
    [ "$(others "$1")" = 0 ] || return 0
    case $(/bin/ls -led "$1" 2>/dev/null) in
        *"group:everyone allow"*) return 0 ;;
        *) return 1 ;;
    esac
}
