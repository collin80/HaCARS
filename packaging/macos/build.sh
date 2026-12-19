#!/usr/bin/env bash
# Build the macOS release of HaCARs: a disk image in dist/.
#
#   packaging/macos/build.sh
#
# Needs a Mac with Apple Silicon, Rust, and Xcode or its command line tools
# (xcode-select --install).
#
# Without a certificate, macOS warns before the first start. With an Apple developer
# account it needn't:
#
#   HACARS_SIGN="Developer ID Application: ..."   sign with this certificate
#   HACARS_NOTARIZE=<profile>                     and have Apple notarize the image. Store the
#                                                 profile first: xcrun notarytool store-credentials
set -euo pipefail

if [[ $# -ne 0 ]]; then
    sed -n '2,15s/^# \{0,1\}//p' "$0" >&2
    exit 2
fi
if [[ $(uname -sm) != "Darwin arm64" ]]; then
    echo "This has to run on a Mac with Apple Silicon." >&2
    exit 1
fi
identity=${HACARS_SIGN:--}   # "-" signs without a certificate, which Apple Silicon insists on
notarize=${HACARS_NOTARIZE:-}
if [[ -n $notarize && $identity == - ]]; then
    echo "Apple only notarizes what's signed: set HACARS_SIGN too." >&2
    exit 1
fi
cd "$(dirname "$0")/../.."

target=aarch64-apple-darwin
# The oldest macOS it runs on. The sound library (cpal) links to a function that came with 14.2,
# and without it the game wouldn't start. Changing this needs an empty target/macos-dist.
export MACOSX_DEPLOYMENT_TARGET=14.2
# Its own target folder, so that this setting doesn't rebuild the normal one.
export CARGO_TARGET_DIR=$PWD/target/macos-dist
programs=(hacars hacars_server hacars-cli)
cargo build --locked --profile dist --target $target -p hacars -p hacars_server -p hacars_cli
built=$CARGO_TARGET_DIR/$target/dist
version=$(cargo pkgid -p hacars | sed 's/.*[#@]//')
name=hacars-$version-macos-arm64

for program in "${programs[@]}"; do
    oldest=$(vtool -show-build "$built/$program" | awk '$1 == "minos" { print $2 }')
    if [[ $oldest != "$MACOSX_DEPLOYMENT_TARGET" ]]; then
        echo "$program is for macOS $oldest, not $MACOSX_DEPLOYMENT_TARGET. Delete target/macos-dist and try again." >&2
        exit 1
    fi
    # Nothing to install first: only what comes with macOS.
    if otool -L "$built/$program" | tail -n +2 | grep -vE '^[[:space:]]+(/usr/lib|/System/Library)/'; then
        echo "$program needs the libraries above, which other Macs may not have." >&2
        exit 1
    fi
done

stage=$CARGO_TARGET_DIR/stage
rm -rf "$stage"
dir=$stage/HaCARs
app=$dir/HaCARs.app
tools="$dir/Command line tools"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$tools"
install -m 755 "$built/hacars" "$app/Contents/MacOS/"
install -m 755 "$built/hacars_server" "$built/hacars-cli" "$tools/"
python3 packaging/pack.py "$app/Contents/Resources/hacars.pak"
sed "s/@VERSION@/$version/; s/@MACOS@/$MACOSX_DEPLOYMENT_TARGET/" packaging/macos/Info.plist > "$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist"
python3 packaging/third-party.py $target hacars hacars_server hacars_cli > "$dir/THIRD-PARTY.txt"
install -m 644 crates/hacars/assets/CREDITS.md LICENSE.md NOTICE.md packaging/macos/README.txt "$dir/"
# The licences stay with the game when only the app is copied.
install -m 644 "$dir/THIRD-PARTY.txt" "$dir/CREDITS.md" "$dir/LICENSE.md" "$dir/NOTICE.md" "$app/Contents/Resources/"
ln -s /Applications "$dir/Applications"

# The icon, out of the Linux one. @2x is for Retina screens.
icons=$stage/hacars.iconset
mkdir "$icons"
for size in 16 32 128 256; do
    sips -z $size $size packaging/linux/hacars.png --out "$icons/icon_${size}x$size.png" >/dev/null
done
for size in 16 128; do
    sips -z $((size * 2)) $((size * 2)) packaging/linux/hacars.png --out "$icons/icon_${size}x$size@2x.png" >/dev/null
done
iconutil --convert icns --output "$app/Contents/Resources/hacars.icns" "$icons"

# Copied files can carry attributes that signing refuses.
xattr -cr "$dir"
sign=(codesign --force --sign "$identity")
if [[ $identity != - ]]; then sign+=(--options runtime --timestamp); fi
"${sign[@]}" --identifier io.hacars.server "$tools/hacars_server"
"${sign[@]}" --identifier io.hacars.cli "$tools/hacars-cli"
"${sign[@]}" "$app"
codesign --verify --strict --deep "$app"

mkdir -p dist
dmg=$PWD/dist/$name.dmg
# Now and then it fails with "Resource busy", mostly on GitHub's Macs, and works the next time.
for try in 1 2 3 4 5; do
    if hdiutil create -quiet -ov -volname "HaCARs $version" -srcfolder "$dir" -fs HFS+ -format UDZO "$dmg"; then break; fi
    if [[ $try == 5 ]]; then exit 1; fi
    sleep 10
done
if [[ $identity != - ]]; then codesign --sign "$identity" --timestamp "$dmg"; fi
if [[ -n $notarize ]]; then
    xcrun notarytool submit "$dmg" --keychain-profile "$notarize" --wait
    xcrun stapler staple "$dmg"   # fails if Apple refused it
fi

cd dist
shasum -a 256 "$name.dmg" > SHA256SUMS-macos
ls -lh "$name.dmg"
