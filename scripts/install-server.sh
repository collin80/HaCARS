#!/usr/bin/env bash
# Build the HaCARs server for a Raspberry Pi (64-bit ARM Linux), and install it there as
# a service that starts with the computer. Run it again to update.
#
#   scripts/install-server.sh pi@pi.local
#   scripts/install-server.sh --measure pi@pi.local   # only find out how many teams it can serve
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
    sed -n '2,9s/^# \{0,1\}//p' "$0" >&2
    exit 2
fi
host=$1
cd "$(dirname "$0")/.."

machine=$(ssh "$host" uname -m)
if [[ $machine != aarch64 ]]; then
    echo "$host is $machine, and this builds for aarch64. (A Pi needs the 64-bit system.)" >&2
    exit 1
fi

rustup target list --installed | grep -qx "$target" || rustup target add "$target"
cargo build --release --locked -p hacars_server --target "$target"

dir=$(ssh "$host" mktemp -d)
trap 'ssh "$host" rm -rf "$dir"' EXIT
scp -q "target/$target/release/hacars_server" "scripts/$service.service" "$host:$dir/"

if $measure; then
    ssh "$host" "$dir/hacars_server" --measure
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
