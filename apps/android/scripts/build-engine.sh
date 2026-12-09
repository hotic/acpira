#!/usr/bin/env bash
# Builds the engine (rust/crates/acpira-host, binary `acpira`) for Android: local mode runs it on the phone itself
# (app/src/main/kotlin/cc/hotic/acpira/local/LocalEngine.kt). Android only lets an app execute what it installed as a
# native library, so the program ships under a library's name:
#   engine/jniLibs/<abi>/libacpira.so   the `acpira` executable, stripped
#   engine/stamp                        when it was built (--if-stale compares the sources against it)
# All of it is build output, git-ignored; app/build.gradle.kts packs it only while it exists, and without it the app
# offers no local mode.
# ABIS picks the ABIs (default arm64-v8a: phones and the Apple-silicon emulator; add x86_64 for Intel emulators).
# PROFILE picks the cargo profile (default dist, what ships; dev builds in a fraction of the time and is ~5x larger).
# Usage: apps/android/scripts/build-engine.sh [--if-stale]
set -euo pipefail

android="$(cd "$(dirname "$0")/.." && pwd)"
repo="$(cd "$android/../.." && pwd)"
rust="$repo/rust"
out="$android/engine"
work="$android/build/engine"
read -r -a abis <<<"${ABIS:-arm64-v8a}"
profile="${PROFILE:-dist}"
# The app's minSdk: the NDK's clang wrappers carry the API level in their name
api=29

stale() {
  [ -f "$out/stamp" ] || return 0
  for abi in "${abis[@]}"; do [ -f "$out/jniLibs/$abi/libacpira.so" ] || return 0; done
  [ -n "$(find "$rust/crates" "$rust/patches" "$rust/Cargo.toml" "$rust/Cargo.lock" "$0" -newer "$out/stamp" -type f \
    -not -path '*/target/*' -print -quit)" ]
}

if [ "${1:-}" = "--if-stale" ]; then
  stale || exit 0
  echo "== the engine changed since the last build: rebuilding it for Android"
fi

sdk="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
ndk="${ANDROID_NDK_HOME:-$(find "$sdk/ndk" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | sort -V | tail -1)}"
[ -d "$ndk" ] || { echo "no NDK under $sdk/ndk: install one with sdkmanager" >&2; exit 1; }
toolchain="$(echo "$ndk"/toolchains/llvm/prebuilt/*/bin)"

triple() {
  case "$1" in
    arm64-v8a) echo aarch64-linux-android ;;
    x86_64) echo x86_64-linux-android ;;
    *) echo "unknown ABI $1" >&2; exit 1 ;;
  esac
}

installed="$(rustup target list --installed)"
for abi in "${abis[@]}"; do
  t="$(triple "$abi")"
  grep -qx "$t" <<<"$installed" || rustup target add "$t"
done

export CARGO_TARGET_DIR="$work/target"
# Cargo names the dev profile's folder debug
folder="$profile"
[ "$profile" = dev ] && folder=debug
stage="$work/stage"
rm -rf "$stage" && mkdir -p "$stage/out/jniLibs"
for abi in "${abis[@]}"; do
  t="$(triple "$abi")"
  # cc-rs (ring, SQLite, libgit2's C parts) and rustc's link step both use the NDK's clang for the app's API level
  env_t="$(tr '[:lower:]-' '[:upper:]_' <<<"$t")"
  export "CARGO_TARGET_${env_t}_LINKER=$toolchain/$t$api-clang"
  export "CC_${t//-/_}=$toolchain/$t$api-clang" "CXX_${t//-/_}=$toolchain/$t$api-clang++" "AR_${t//-/_}=$toolchain/llvm-ar"
  echo "== cargo build acpira ($profile) for $abi"
  (cd "$rust" && cargo build --locked -p acpira-host --bin acpira --profile "$profile" --target "$t")
  mkdir -p "$stage/out/jniLibs/$abi"
  "$toolchain/llvm-strip" --strip-all -o "$stage/out/jniLibs/$abi/libacpira.so" "$CARGO_TARGET_DIR/$t/$folder/acpira"
done
date -u +%Y-%m-%dT%H:%M:%SZ > "$stage/out/stamp"

# Swapped in whole: a Gradle build running meanwhile sees the old output or the new one, never none
rm -rf "$out.old"
[ -d "$out" ] && mv "$out" "$out.old"
mv "$stage/out" "$out"
rm -rf "$out.old" "$stage"

echo "== the engine is ready in $out"
for abi in "${abis[@]}"; do
  printf '   %-12s %s\n' "$abi" "$(du -h "$out/jniLibs/$abi/libacpira.so" | cut -f1)"
done
