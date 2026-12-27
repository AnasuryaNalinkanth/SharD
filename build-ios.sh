#!/bin/bash
# Build SharD for iPhone and iPad.
# Usage, from the SharD folder on a Mac:   ./build-ios.sh
# Output: dist/SharD-iOS.ipa. It isn't signed: a tool such as SideStore or
#         Sideloadly signs it with the person's own free Apple ID (docs/IOS.md).
#   --simulator   dist/ios-simulator/SharD.app instead, for Apple's simulator on
#                 this Mac; installer/try/ios.mjs uses it
# Needs Rust (rustup), Node.js and Xcode.
set -euo pipefail
cd "$(dirname "$0")"
root=$PWD

# iOS 16.4 is the first with a WebKit that can show the interface
export IPHONEOS_DEPLOYMENT_TARGET=16.4
target=aarch64-apple-ios sdk=iphoneos platform=iPhoneOS triple=arm64-apple-ios$IPHONEOS_DEPLOYMENT_TARGET flags=()
if [ "${1:-}" = --simulator ]; then
  target=aarch64-apple-ios-sim sdk=iphonesimulator platform=iPhoneSimulator triple=$triple-simulator flags=(-D TRY)
fi

(cd frontend && npm ci && npm run build)
rustup target add "$target"
(cd rust && cargo build --release --locked -p shard-ios --target "$target")

version=$(sed -n 's/^version = "\([0-9.]*\)"/\1/p' rust/Cargo.toml | head -1)
work=$root/build/$sdk
app=$work/Payload/SharD.app
icons=$work/Assets.xcassets/AppIcon.appiconset
rm -rf "$work"
mkdir -p "$app" "$icons" dist

sed -e "s/@VERSION@/$version/" -e "s/@IOS@/$IPHONEOS_DEPLOYMENT_TARGET/" -e "s/@PLATFORM@/$platform/" -e "s/@SDK@/$sdk/" ios/Info.plist > "$app/Info.plist"
cp ios/icon.png "$icons/icon.png"
echo '{"images": [{"filename": "icon.png", "idiom": "universal", "platform": "ios", "size": "1024x1024"}], "info": {"author": "xcode", "version": 1}}' > "$icons/Contents.json"
xcrun actool "$work/Assets.xcassets" --compile "$app" --app-icon AppIcon --platform "$sdk" --target-device iphone --target-device ipad \
  --minimum-deployment-target "$IPHONEOS_DEPLOYMENT_TARGET" --output-partial-info-plist "$work/icons.plist"
/usr/libexec/PlistBuddy -c "Merge $work/icons.plist" "$app/Info.plist"
plutil -lint "$app/Info.plist"

xcrun --sdk "$sdk" swiftc -O -swift-version 5 -parse-as-library -module-name SharD -target "$triple" ${flags[@]+"${flags[@]}"} \
  -import-objc-header ios/shard.h -whole-module-optimization ios/SharD.swift ios/Shrinker.swift \
  -L "rust/target/$target/release" -lshard_ios -framework Security -framework SystemConfiguration \
  -Xlinker -dead_strip -o "$app/SharD"
strip -x "$app/SharD"

if [ "$sdk" = iphonesimulator ]; then
  codesign --force --sign - "$app"
  rm -rf dist/ios-simulator
  mkdir -p dist/ios-simulator
  cp -R "$app" dist/ios-simulator/
else
  rm -f dist/SharD-iOS.ipa
  (cd "$work" && zip -qry "$root/dist/SharD-iOS.ipa" Payload)
  ls -l dist/SharD-iOS.ipa
fi
