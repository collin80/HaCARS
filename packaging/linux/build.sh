#!/usr/bin/env bash
# Build the Linux release of HaCARs: an archive and an AppImage, both in dist/.
#
#   packaging/linux/build.sh
#
# Needs podman or docker, and nothing else. The first run takes a while, because it sets up
# the container that everything is built in (see Containerfile).
set -euo pipefail

if [[ $# -ne 0 ]]; then
    sed -n '2,7s/^# \{0,1\}//p' "$0" >&2
    exit 2
fi
cd "$(dirname "$0")/../.."

if command -v podman >/dev/null; then
    engine=podman
    # The files it writes belong to whoever runs this.
    user=(--userns=keep-id)
elif command -v docker >/dev/null; then
    engine=docker
    user=(--user "$(id -u):$(id -g)")
else
    echo "Install podman or docker first." >&2
    exit 1
fi

image=hacars-linux-build
$engine build --tag "$image" packaging/linux

# Files carry the time of the commit, so the same commit gives the same archive.
epoch=$(git log -1 --format=%ct)
mkdir -p dist target/linux-dist
$engine run --rm "${user[@]}" --security-opt label=disable \
    --volume "$PWD:/src:ro" \
    --volume "$PWD/target/linux-dist:/build" \
    --volume "$PWD/dist:/dist" \
    --env SOURCE_DATE_EPOCH="$epoch" \
    --workdir /src "$image" packaging/linux/inside.sh
