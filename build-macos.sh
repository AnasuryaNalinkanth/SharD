#!/bin/bash
# Build SharD.app for macOS (one app for Apple silicon and Intel).
# Usage, from the SharD folder on a Mac:   ./build-macos.sh
# Output: dist/SharD-macOS.dmg (what people download) and
#         dist/SharD-macOS.zip (what the updater downloads)
#   --native   only for this Mac's own chip (faster, for trying things out)
# Needs Rust (rustup), Node.js and Apple's command line tools (xcode-select --install).
set -euo pipefail
cd "$(dirname "$0")"
root=$PWD

# macOS 13.3 is the first with a WebKit that can show the interface (Safari 16.4)
export MACOSX_DEPLOYMENT_TARGET=13.3
targets=(aarch64-apple-darwin x86_64-apple-darwin)
if [ "${1:-}" = --native ]; then targets=("$(rustc -vV | sed -n 's/^host: //p')"); fi

(cd frontend && npm ci && npm run build)

bins=()
for t in "${targets[@]}"; do
  rustup target add "$t"
  (cd rust && cargo build --release --locked --bin SharD --target "$t")
  bins+=("rust/target/$t/release/SharD")
done

version=$(sed -n 's/^version = "\([0-9.]*\)"/\1/p' rust/Cargo.toml | head -1)
work=$root/build/macos
app=$work/image/SharD.app
rm -rf "$work"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$work/SharD.iconset" dist

lipo -create "${bins[@]}" -output "$app/Contents/MacOS/SharD"
sed -e "s/@VERSION@/$version/" -e "s/@MACOS@/$MACOSX_DEPLOYMENT_TARGET/" installer/macos/Info.plist > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
for s in 16 32 128 256 512; do
  sips -z $s $s installer/macos/icon.png --out "$work/SharD.iconset/icon_${s}x${s}.png" > /dev/null
  sips -z $((s * 2)) $((s * 2)) installer/macos/icon.png --out "$work/SharD.iconset/icon_${s}x${s}@2x.png" > /dev/null
done
iconutil -c icns "$work/SharD.iconset" -o "$app/Contents/Resources/SharD.icns"

# An "ad hoc" signature: free, and Apple silicon won't run an app without one.
# It isn't an Apple Developer ID ($99 a year), so macOS asks before the first
# start of a downloaded copy.
codesign --force --sign - "$app"
codesign --verify --deep --strict --verbose=2 "$app"

rm -f dist/SharD-macOS.zip dist/SharD-macOS.dmg
ditto -c -k --keepParent "$app" dist/SharD-macOS.zip
ln -s /Applications "$work/image/Applications"
# hdiutil sometimes finds the disk busy on shared build machines: try again
for i in 1 2 3 4 5; do
  hdiutil create -volname SharD -srcfolder "$work/image" -fs HFS+ -format UDZO -ov dist/SharD-macOS.dmg && break
  [ $i = 5 ] && exit 1
  sleep 5
done

lipo -info "$app/Contents/MacOS/SharD"
ls -l dist
shasum -a 256 dist/SharD-macOS.*
