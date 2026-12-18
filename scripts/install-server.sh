#!/usr/bin/env bash
# Build the HaCARs server for a Raspberry Pi (64-bit ARM Linux), and install it there as
# a service that starts with the computer. Run it again to update.
#
#   scripts/install-server.sh pi@pi.local
#   scripts/install-server.sh --measure pi@pi.local   # only find out how many teams it can serve
#
# --measure runs the server on the Pi and the players' clients on this computer, as at an event,
# and installs nothing. (To have the Pi run the clients as well: hacars_server --measure there.)
#
# Needs ssh access, and sudo on the Pi. An update ends the games being played there.
set -euo pipefail

target=aarch64-unknown-linux-musl
service=hacars-server

measure=false
if [[ ${1:-} == "--measure" ]]; then
    measure=true
    shift
fi
if [[ $# -ne 1 || $1 == -* ]]; then
    sed -n '2,12s/^# \{0,1\}//p' "$0" >&2
    exit 2
fi
host=$1
cd "$(dirname "$0")/.."

# One login for all that follows, so a password is asked for once, and never by a command
# that runs in the background.
local_dir=$(mktemp -d)
ssh_opts=(-o ControlMaster=auto -o "ControlPath=$local_dir/ssh" -o ControlPersist=10m)
ssh() { command ssh "${ssh_opts[@]}" "$@"; }
scp() { command scp "${ssh_opts[@]}" "$@"; }
cleanup() {
    # [r]: or pkill would find the shell that runs it, whose command has the name in it too.
    [[ -n ${dir:-} ]] && ssh "$host" "pkill -f '$dir/hacars_serve[r]'; rm -rf $dir" || true
    ssh -O exit "$host" 2>/dev/null || true
    rm -rf "$local_dir"
}
trap cleanup EXIT

machine=$(ssh "$host" uname -m)
if [[ $machine != aarch64 ]]; then
    echo "$host is $machine, and this builds for aarch64. (A Pi needs the 64-bit system.)" >&2
    exit 1
fi

rustup target list --installed | grep -qx "$target" || rustup target add "$target"
cargo build --release --locked -p hacars_server --target "$target"

dir=$(ssh "$host" mktemp -d)
scp -q "target/$target/release/hacars_server" "scripts/$service.service" "$host:$dir/"

if $measure; then
    # Beside a server that's installed already, which keeps 7228.
    port=7238
    cargo build --release --locked -p hacars_server
    log=$local_dir/measured.log
    # It ends by itself after an hour, should this script be cut off.
    ssh -n "$host" "timeout 1h $dir/hacars_server --measured --port $port" >"$log" 2>&1 &
    remote=$!
    for _ in $(seq 60); do
        grep -q '^Ready' "$log" && break
        if ! kill -0 $remote 2>/dev/null; then
            echo "The server didn't start on $host:" >&2
            cat "$log" >&2
            exit 1
        fi
        sleep 0.5
    done
    if ! grep -q '^Ready' "$log"; then
        echo "The server on $host wasn't ready within 30 s:" >&2
        cat "$log" >&2
        exit 1
    fi
    if ! target/release/hacars_server --measure "${host#*@}" --port $port; then
        echo "What the server on $host said:" >&2
        cat "$log" >&2
        exit 1
    fi
    exit
fi

# With a terminal, because sudo may ask for a password.
ssh -t "$host" "sudo sh -ec '
    install -m 755 $dir/hacars_server /usr/local/bin/hacars_server
    install -m 644 $dir/$service.service /etc/systemd/system/$service.service
    systemctl daemon-reload
    systemctl enable $service
    systemctl restart $service
    sleep 1
    systemctl --no-pager --lines=3 status $service
'"
echo "Join it with: cargo run --release -p hacars -- --connect ${host#*@} --name <you> --team <team>"
