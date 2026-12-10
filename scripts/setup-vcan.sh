#!/usr/bin/env bash
# Create virtual CAN interfaces for the HaCARs real-tool bridge.
#
#   scripts/setup-vcan.sh                 # create vcan0
#   scripts/setup-vcan.sh vcan0 vcan1     # create several
#   scripts/setup-vcan.sh --remove vcan0  # delete them again
#
# Each interface is set to MTU 72 so it can carry CAN FD frames as well as
# classic CAN. Needs root, so it re-runs itself with sudo if necessary.
set -euo pipefail

if [[ $EUID -ne 0 ]]; then
    exec sudo -- "$0" "$@"
fi

remove=false
if [[ ${1:-} == "--remove" ]]; then
    remove=true
    shift
fi
names=("$@")
[[ ${#names[@]} -eq 0 ]] && names=(vcan0)

if $remove; then
    for n in "${names[@]}"; do
        if ip link show "$n" &>/dev/null; then
            ip link delete "$n"
            echo "removed $n"
        fi
    done
    exit 0
fi

modprobe vcan

for n in "${names[@]}"; do
    if ! ip link show "$n" &>/dev/null; then
        ip link add dev "$n" type vcan
    fi
    # vcan only accepts an MTU change while the interface is down.
    ip link set "$n" down
    ip link set "$n" mtu 72
    ip link set "$n" up
    echo "ready: $n (CAN + CAN FD)"
done

cat <<'MSG'

Try it:
    cargo run --release -p hacars_cli -- --vcan vcan0
    candump -ta vcan0                       # in another terminal
    cansend vcan0 25F#0000010000000000      # left turn stalk!
MSG
