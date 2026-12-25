#!/bin/bash
# Build SharD for Android (one .apk for phones, tablets and Chromebooks).
# Usage, from the SharD folder on Linux or a Mac:   ./build-android.sh
# Output: dist/SharD-Android.apk, and dist/SharD-Android-debug.apk, which
#         installer/try/android.mjs can look inside while it tries the app.
#   --emulator   only for an emulator on this computer's own kind of chip (faster)
# Needs Rust (rustup), Node.js, Java 17 or newer, and the Android SDK
# (ANDROID_HOME) with an NDK in it.
# A release is signed with SharD's own key: SHARD_KEYSTORE (a file) and
# SHARD_KEYSTORE_PASSWORD. Without them it gets this computer's debug key,
# and Android won't install it over a copy signed with another one.
set -euo pipefail
cd "$(dirname "$0")"
root=$PWD

ndk=${ANDROID_NDK_LATEST_HOME:-${ANDROID_NDK_HOME:-$(ls -d "$ANDROID_HOME"/ndk/* | sort -V | tail -1)}}
bin=$(echo "$ndk"/toolchains/llvm/prebuilt/*/bin)
api=26 # minSdk in android/app/build.gradle

# Rust target : Android's name for it : the NDK compiler's name for it
all=(aarch64-linux-android:arm64-v8a:aarch64-linux-android
  armv7-linux-androideabi:armeabi-v7a:armv7a-linux-androideabi
  x86_64-linux-android:x86_64:x86_64-linux-android)
if [ "${1:-}" = --emulator ]; then
  case $(uname -m) in arm64 | aarch64) all=("${all[0]}") ;; *) all=("${all[2]}") ;; esac
fi

(cd frontend && npm ci && npm run build)

libs=$root/android/app/src/main/jniLibs
rm -rf "$libs"
for t in "${all[@]}"; do
  IFS=: read -r target abi clang <<< "$t"
  rustup target add "$target"
  name=${target//-/_}
  export "CC_$name=$bin/$clang$api-clang" "CXX_$name=$bin/$clang$api-clang++" "AR_$name=$bin/llvm-ar"
  upper=$(echo "$name" | tr a-z A-Z)
  # 16 KB pages: newer phones refuse libraries laid out for 4 KB ones
  export "CARGO_TARGET_${upper}_LINKER=$bin/$clang$api-clang" "CARGO_TARGET_${upper}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384"
  (cd rust && cargo build --release --locked -p shard-android --target "$target")
  mkdir -p "$libs/$abi"
  cp "rust/target/$target/release/libshard_android.so" "$libs/$abi/"
done

(cd android && ./gradlew --no-daemon assembleRelease assembleDebug)
mkdir -p dist
cp android/app/build/outputs/apk/release/app-release.apk dist/SharD-Android.apk
cp android/app/build/outputs/apk/debug/app-debug.apk dist/SharD-Android-debug.apk
ls -l dist/SharD-Android*.apk
