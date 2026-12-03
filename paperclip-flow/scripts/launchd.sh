#!/bin/sh
# Dry-run writes or removes plists under a scratch home; it never loads or unloads a job.
set -eu
umask 077

usage() {
    printf '%s\n' 'usage: launchd.sh install|remove [--dry-run --home DIR]'
}

action=${1-}
case $action in
    -h|--help) usage; exit 0 ;;
    install|remove) shift ;;
    *) usage >&2; exit 2 ;;
esac
home=$HOME
dry=false
alternate_home=false
while [ "$#" -gt 0 ]; do
    case $1 in
        -h|--help) usage; exit 0 ;;
        --dry-run) dry=true; shift ;;
        --home) [ "$#" -ge 2 ] || { usage >&2; exit 2; }; home=$2; alternate_home=true; shift 2 ;;
        *) usage >&2; exit 2 ;;
    esac
done
case $home in /*) ;; *) usage >&2; exit 2 ;; esac
[ "$alternate_home" = "$dry" ] || { usage >&2; exit 2; }

label_prefix=io.github.priyanshuupadhyay.swarm
agents=$home/Library/LaunchAgents
logs=$home/Library/Logs/swarm-flow
bin_root=$home/.swarm/flow-bin
state=$home/.swarm/flow
tmp=
trap '[ -z "$tmp" ] || rm -f -- "$tmp"' EXIT
trap 'exit 1' HUP INT TERM

if [ "$dry" != true ]; then
    command -v launchctl >/dev/null
    domain=gui/$(id -u)
fi

unload() {
    if launchctl print "$domain/$1" >/dev/null 2>&1; then
        launchctl bootout "$domain/$1"
    fi
}

write_plist() {
    job=$1
    label=$2
    tmp=$(mktemp "$agents/.$label.XXXXXX")

    /usr/bin/plutil -create xml1 -- "$tmp"
    /usr/bin/plutil -insert Label -string "$label" -- "$tmp"
    /usr/bin/plutil -insert ProgramArguments -xml '<array/>' -- "$tmp"
    /usr/bin/plutil -insert ProgramArguments.0 -string "$bin_root/bin/$job" -- "$tmp"
    /usr/bin/plutil -insert ProgramArguments.1 -string --state-dir -- "$tmp"
    /usr/bin/plutil -insert ProgramArguments.2 -string "$state" -- "$tmp"
    if [ "$job" = flow-watchdog ]; then
        /usr/bin/plutil -insert ProgramArguments.3 -string run -- "$tmp"
    fi

    /usr/bin/plutil -insert RunAtLoad -bool YES -- "$tmp"
    /usr/bin/plutil -insert KeepAlive -bool YES -- "$tmp"
    /usr/bin/plutil -insert ThrottleInterval -integer 30 -- "$tmp"
    /usr/bin/plutil -insert StandardOutPath -string "$logs/$job.log" -- "$tmp"
    /usr/bin/plutil -insert StandardErrorPath -string "$logs/$job.log" -- "$tmp"

    /usr/bin/plutil -lint -- "$tmp" >/dev/null
    mv -f -- "$tmp" "$agents/$label.plist"
    tmp=
}

if [ "$action" = install ]; then
    if [ "$dry" != true ]; then
        cargo install --locked --path "$(dirname "$0")/.." --root "$bin_root"
    fi
    mkdir -p -- "$agents" "$logs"
fi

for job in flow-receiver flow-watchdog; do
    label=$label_prefix.$job
    plist=$agents/$label.plist
    if [ "$action" = install ]; then
        write_plist "$job" "$label"
        if [ "$dry" != true ]; then
            unload "$label"
            launchctl bootstrap "$domain" "$plist"
        fi
    else
        if [ "$dry" != true ]; then unload "$label"; fi
        rm -f -- "$plist"
    fi
done
