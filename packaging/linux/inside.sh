#!/usr/bin/env bash
# The part of build.sh that runs in the container: /src is the source, /build is kept
# between runs, and the results go to /dist.
set -euo pipefail

export HOME=/build CARGO_HOME=/build/cargo CARGO_TARGET_DIR=/build/target
cd /src

cargo build --locked --profile dist -p hacars -p hacars_server -p hacars_cli
version=$(cargo pkgid -p hacars | sed 's/.*[#@]//')
built=$CARGO_TARGET_DIR/dist
name=hacars-$version-linux-x86_64

# The newest C library that a program asks for decides where it runs.
for program in hacars hacars_server hacars-cli; do
    newest=$(objdump -T "$built/$program" | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1)
    echo "$program needs $newest"
done

stage=/build/stage
rm -rf "$stage"
dir=$stage/$name
mkdir -p "$dir/scripts"
install -m 755 "$built/hacars" "$built/hacars_server" "$built/hacars-cli" "$dir/"
python3 packaging/pack.py "$dir/hacars.pak"
python3 packaging/third-party.py x86_64-unknown-linux-gnu hacars hacars_server hacars_cli > "$dir/THIRD-PARTY.txt"
install -m 644 crates/hacars/assets/CREDITS.md LICENSE.md NOTICE.md packaging/linux/README.txt "$dir/"
install -m 644 packaging/linux/hacars.desktop packaging/linux/hacars.png "$dir/"
install -m 755 packaging/linux/install.sh "$dir/"
install -m 755 scripts/setup-vcan.sh "$dir/scripts/"

tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$SOURCE_DATE_EPOCH" \
    -C "$stage" -cf - "$name" | xz -T0 > "/dist/$name.tar.xz"

app=$stage/AppDir
mkdir -p "$app/usr/bin" "$app/usr/share/doc/hacars"
install -m 755 "$dir/hacars" "$app/usr/bin/"
install -m 644 "$dir/hacars.pak" "$app/usr/bin/"
install -m 644 "$dir/THIRD-PARTY.txt" "$dir/CREDITS.md" "$dir/LICENSE.md" "$dir/NOTICE.md" "$app/usr/share/doc/hacars/"
install -m 644 packaging/linux/hacars.desktop packaging/linux/hacars.png "$app/"
ln -s hacars.png "$app/.DirIcon"
ln -s usr/bin/hacars "$app/AppRun"
rm -f "$stage/app.squashfs"
mksquashfs "$app" "$stage/app.squashfs" -root-owned -noappend -comp zstd -quiet -no-progress
cat /opt/appimage-runtime "$stage/app.squashfs" > "/dist/HaCARs-$version-x86_64.AppImage"
chmod 755 "/dist/HaCARs-$version-x86_64.AppImage"

cd /dist
sha256sum "$name.tar.xz" "HaCARs-$version-x86_64.AppImage" > "SHA256SUMS"
ls -lh "$name.tar.xz" "HaCARs-$version-x86_64.AppImage"
