#!/usr/bin/env bash
# Install HaCARs for you alone, with an entry in the menu. Run it again to update.
#
#   ./install.sh            # into ~/.local; no root needed
#   ./install.sh --remove   # take it away again; your saves stay
#
# You don't have to: ./hacars runs from this folder just as well.
set -euo pipefail

programs=(hacars hacars_server hacars-cli)
lib=$HOME/.local/lib/hacars
bin=$HOME/.local/bin
share=${XDG_DATA_HOME:-$HOME/.local/share}
desktop=$share/applications/hacars.desktop
icon=$share/icons/hicolor/256x256/apps/hacars.png

remove() {
    for p in "${programs[@]}"; do
        # Only our own links.
        if [[ $(readlink "$bin/$p" || true) == "$lib/$p" ]]; then rm "$bin/$p"; fi
    done
    rm -rf "$lib"
    rm -f "$desktop" "$icon"
}

case ${1:-} in
    --remove)
        remove
        echo "Removed. Your saves are still in $share/hacars."
        exit
        ;;
    "") ;;
    *)
        sed -n '2,7s/^# \{0,1\}//p' "$0" >&2
        exit 2
        ;;
esac

cd "$(dirname "$(readlink -f "$0")")"
if [[ $PWD == "$lib" ]]; then
    echo "This copy is the installed one. Run install.sh from the folder you unpacked." >&2
    exit 1
fi
for p in "${programs[@]}"; do
    if [[ -e $bin/$p && $(readlink "$bin/$p" || true) != "$lib/$p" ]]; then
        echo "$bin/$p is something else. Move it away first." >&2
        exit 1
    fi
done
remove
mkdir -p "$lib" "$bin" "$(dirname "$desktop")" "$(dirname "$icon")"
cp -r ./* "$lib/"
for p in "${programs[@]}"; do ln -s "$lib/$p" "$bin/$p"; done
cp hacars.png "$icon"
# With the full path, because ~/.local/bin isn't in every desktop's PATH.
sed "s|^Exec=.*|Exec=\"$lib/hacars\"|" hacars.desktop > "$desktop"
echo "Installed. HaCARs is in your menu now."
case :$PATH: in
    *":$bin:"*) echo "Or type: hacars" ;;
    *) echo "Or type: $bin/hacars" ;;
esac
