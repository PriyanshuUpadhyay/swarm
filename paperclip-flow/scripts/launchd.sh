#!/bin/sh
# Dry-run writes or removes plists under a scratch home; it never loads or unloads a job.
set -eu
umask 077

usage() {
    printf '%s\n' 'usage: launchd.sh install|remove [--dry-run --home DIR]'
}

bad_usage() {
    usage >&2
    exit 2
}

action=${1-}
case $action in
    -h|--help) usage; exit 0 ;;
    install|remove) shift ;;
    *) bad_usage ;;
esac
home=$HOME
dry=false
alternate_home=false
while [ "$#" -gt 0 ]; do
    case $1 in
        -h|--help) usage; exit 0 ;;
        --dry-run) dry=true; shift ;;
        --home) [ "$#" -ge 2 ] || bad_usage; home=$2; alternate_home=true; shift 2 ;;
        *) bad_usage ;;
    esac
done
case $home in /*) ;; *) bad_usage ;; esac
[ "$alternate_home" = "$dry" ] || bad_usage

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
        # sudo runs flow-wrap as the agent user (agent-user.sh), and umask 077 made these 0700.
        # The binary holds no secret.
        chmod 0755 "$bin_root" "$bin_root/bin" "$bin_root/bin/flow-wrap"
    fi

    # flow-proxy exits 1 on a config.json it cannot use, and KeepAlive would restart it every
    # 30 s. So the installed flow-proxy reads the config first, and install stops before any job.
    if [ ! -x "$bin_root/bin/flow-proxy" ]; then
        printf '%s\n' "launchd.sh: $bin_root/bin/flow-proxy is missing; no job changed" >&2
        exit 1
    fi
    if ! "$bin_root/bin/flow-proxy" --state-dir "$state" --check-config; then
        printf '%s\n' "launchd.sh: flow-proxy cannot start with $state/config.json; fix it (for example add agent_api_url, the http://IP:PORT where flow-proxy listens) and install again; no job changed" >&2
        exit 1
    fi
    mkdir -p -- "$agents" "$logs"
fi

for job in flow-receiver flow-watchdog flow-proxy; do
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

if [ "$action" = install ]; then
    printf '%s\n' 'launchd.sh: once, run: sudo paperclip-flow/scripts/agent-user.sh install (it makes the agent user that runs each boxed step)'
fi
