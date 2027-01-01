#!/usr/bin/env bash
# Builds acpira-mobile (rust/crates/acpira-mobile, the phone's side of paired remote access) into the XCFramework and
# Swift bindings AcpiraKit's `AcpiraNet` target wraps:
#   Packages/AcpiraKit/Artifacts/AcpiraNetFFI.xcframework   static libraries for the requested targets, plus the C header
#   Packages/AcpiraKit/Artifacts/AcpiraNet/acpira_mobile.swift   the UniFFI bindings
#   Packages/AcpiraKit/Artifacts/stamp                        when it was built (--if-stale compares sources against it)
# All of it is build output, git-ignored; Package.swift declares AcpiraNet and AcpiraRemote only while it exists.
#   PROFILE  Cargo profile (default mobile: size first with fat LTO; `dev` builds much faster for local checks)
#   TARGETS  space-separated Rust triples (default all three Apple targets; check.sh builds sim + darwin only)
# Usage: apps/ios/scripts/build-net.sh [--if-stale]   (--if-stale: do nothing when the artifacts are newer than the sources)
set -euo pipefail

ios="$(cd "$(dirname "$0")/.." && pwd)"
repo="$(cd "$ios/../.." && pwd)"
rust="$repo/rust"
out="$ios/Packages/AcpiraKit/Artifacts"
work="$ios/build/net"
profile="${PROFILE:-mobile}"
profile_dir="$profile"
[ "$profile" = "dev" ] && profile_dir="debug"
read -r -a targets <<<"${TARGETS:-aarch64-apple-ios aarch64-apple-ios-sim aarch64-apple-darwin}"

slice_id() {
  case "$1" in
    aarch64-apple-ios) echo ios-arm64 ;;
    aarch64-apple-ios-sim) echo ios-arm64-simulator ;;
    aarch64-apple-darwin) echo macos-arm64 ;;
    *) echo "unknown target $1" >&2; exit 1 ;;
  esac
}

# Newer than the stamp, missing a requested slice, or needing a release `mobile` build over a local `dev` build.
# Watch only the acpira-shared files acpira-mobile/acpira-net import (devices.rs, sidecar.rs) so unrelated shared edits
# (appearance, i18n, protocol) do not trigger a Rust FFI rebuild.
stale() {
  [ -f "$out/stamp" ] && [ -f "$out/AcpiraNetFFI.xcframework/Info.plist" ] && [ -f "$out/AcpiraNet/acpira_mobile.swift" ] || return 0
  # A fresh `mobile` build satisfies a `dev` request, while a `mobile` request never settles for a `dev` build
  if [ "$profile" = "mobile" ]; then
    local built_profile
    built_profile="$(sed -n 's/^profile=//p' "$out/meta" 2>/dev/null || echo mobile)"
    [ "$built_profile" = "mobile" ] || return 0
  fi
  for t in "${targets[@]}"; do
    grep -q "<string>$(slice_id "$t")</string>" "$out/AcpiraNetFFI.xcframework/Info.plist" || return 0
  done
  [ -n "$(find "$rust/crates/acpira-mobile" "$rust/crates/acpira-net" "$rust/crates/acpira-voice" \
    "$rust/crates/acpira-shared/Cargo.toml" "$rust/crates/acpira-shared/src/devices.rs" "$rust/crates/acpira-shared/src/sidecar.rs" \
    "$rust/patches" "$rust/Cargo.toml" "$rust/Cargo.lock" "$0" -newer "$out/stamp" -type f \
    -not -path '*/target/*' -print -quit)" ]
}

if [ "${1:-}" = "--if-stale" ]; then
  stale || exit 0
  echo "== acpira-mobile changed since the last build: rebuilding the XCFramework ($profile: ${targets[*]})"
fi

# xcode-select may still point at the Command Line Tools, which ship no iOS SDK
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
# The package's platforms (Package.swift): the C parts (ring) and rustc's own objects target the same minimum.
# Trap: blake3's C objects are not rebuilt when this changes; after a change run `cargo clean -p blake3 --target <t>
# --profile mobile` in build/net/ws with CARGO_TARGET_DIR=../target, or the linker warns of objects newer than the app
export IPHONEOS_DEPLOYMENT_TARGET=18.0 MACOSX_DEPLOYMENT_TARGET=26.0

installed="$(rustup target list --installed)"
for t in "${targets[@]}"; do
  grep -qx "$t" <<<"$installed" || rustup target add "$t"
done

# Copy only when content differs so Cargo's incremental fingerprints stay warm across runs
sync_file() {
  if [ ! -f "$2" ] || ! cmp -s "$1" "$2"; then
    cp "$1" "$2"
  fi
}

# The library builds in a copy of its four crates. Prune the engine lock to that workspace without updating its
# dependencies: netdev 0.48.1 confines `in6_ifreq` to macOS, so iOS can use the engine's libc too.
ws="$work/ws"
mkdir -p "$ws/crates" "$work/tmp"
sync_file "$rust/build_source_units.rs" "$ws/build_source_units.rs"
sync_file "$rust/check_source_units.rs" "$ws/check_source_units.rs"
for c in acpira-shared acpira-net acpira-voice acpira-mobile; do
  rsync -a --delete --exclude target "$rust/crates/$c/" "$ws/crates/$c/"
done
# The [patch.crates-io] sources rust/Cargo.toml names, at the same relative path
rsync -a --delete --exclude target "$rust/patches/" "$ws/patches/"
sed -E 's|^members = \[.*\]$|members = ["crates/acpira-shared", "crates/acpira-net", "crates/acpira-voice", "crates/acpira-mobile"]|' "$rust/Cargo.toml" > "$work/tmp/Cargo.toml"
sync_file "$work/tmp/Cargo.toml" "$ws/Cargo.toml"
# acpira-mobile's tests reach the gateway and the engine, which the copy leaves out
awk '/^\[/ { skip = ($0 == "[dev-dependencies]") } !skip' "$rust/crates/acpira-mobile/Cargo.toml" > "$work/tmp/mobile.Cargo.toml"
sync_file "$work/tmp/mobile.Cargo.toml" "$ws/crates/acpira-mobile/Cargo.toml"
# acpira-voice's desktop worker likewise reaches a crate the copy leaves out; the feature stays, empty, for its `cfg`s
sed -E -e 's|^worker = \[.*\]$|worker = []|' -e '/^acpira-desktop = /d' "$rust/crates/acpira-voice/Cargo.toml" > "$work/tmp/voice.Cargo.toml"
sync_file "$work/tmp/voice.Cargo.toml" "$ws/crates/acpira-voice/Cargo.toml"
if [ ! -f "$ws/Cargo.lock" ] || [ ! -f "$work/source-Cargo.lock" ] || ! cmp -s "$rust/Cargo.lock" "$work/source-Cargo.lock"; then
  cp "$rust/Cargo.lock" "$ws/Cargo.lock"
  (cd "$ws" && { cargo update --quiet --offline --workspace 2>/dev/null || cargo update --quiet --workspace; })
  cp "$rust/Cargo.lock" "$work/source-Cargo.lock"
fi
export CARGO_TARGET_DIR="$work/target"

# Trap: Cargo skips LTO for a library that is also built as an rlib (the crate's `lib` type, for its tests), leaving
# every crate's whole object in the archive; asking for the staticlib alone lets the profile's LTO run
for t in "${targets[@]}"; do
  echo "== cargo build acpira-mobile ($profile) for $t"
  (cd "$ws" && cargo rustc --locked -p acpira-mobile --lib --crate-type staticlib --profile "$profile" --target "$t")
done

# The bindings generator must be the exact UniFFI release the library links (it checks a contract version at load)
uniffi="$(awk '/^name = "uniffi"$/ { getline; gsub(/version = |"/, ""); print; exit }' "$rust/Cargo.lock")"
bindgen="$work/tools/$uniffi/bin/uniffi-bindgen-swift"
if [ ! -x "$bindgen" ]; then
  echo "== installing uniffi-bindgen-swift $uniffi"
  cargo install --quiet --locked uniffi --version "=$uniffi" --features cli --bin uniffi-bindgen-swift --root "$work/tools/$uniffi"
fi

lib() { echo "$CARGO_TARGET_DIR/$1/$profile_dir/libacpira_mobile.a"; }
stage="$work/stage"
rm -rf "$stage" && mkdir -p "$stage/headers" "$stage/AcpiraNet"
# Library mode reads the exported interface from the library itself; any slice describes the same interface. Not
# `--xcframework`: that writes a `framework module`, and this XCFramework holds plain static libraries
(cd "$ws" && "$bindgen" --swift-sources --headers --modulemap --metadata-no-deps \
  --module-name acpira_mobileFFI --modulemap-filename module.modulemap \
  "$(lib "${targets[0]}")" "$stage/gen")
mv "$stage/gen/acpira_mobile.swift" "$stage/AcpiraNet/"
mv "$stage/gen/acpira_mobileFFI.h" "$stage/gen/module.modulemap" "$stage/headers/"

# Preserve the previous Swift binding's mtime when the generated FFI interface is byte-identical so SwiftPM/Xcode skip
# recompiling AcpiraNet and AcpiraRemote
if [ -f "$out/AcpiraNet/acpira_mobile.swift" ] && cmp -s "$out/AcpiraNet/acpira_mobile.swift" "$stage/AcpiraNet/acpira_mobile.swift"; then
  cp -p "$out/AcpiraNet/acpira_mobile.swift" "$stage/AcpiraNet/acpira_mobile.swift"
fi

args=()
for t in "${targets[@]}"; do
  args+=(-library "$(lib "$t")" -headers "$stage/headers")
done
xcodebuild -create-xcframework "${args[@]}" -output "$stage/AcpiraNetFFI.xcframework" >/dev/null
date -u +%Y-%m-%dT%H:%M:%SZ > "$stage/stamp"
printf 'profile=%s\ntargets=%s\n' "$profile" "${targets[*]}" > "$stage/meta"

# Swapped in whole: a `swift test` running meanwhile sees the old artifacts or the new ones, never none
mkdir -p "$stage/out"
mv "$stage/AcpiraNetFFI.xcframework" "$stage/AcpiraNet" "$stage/stamp" "$stage/meta" "$stage/out/"
rm -rf "$out.old"
[ -d "$out" ] && mv "$out" "$out.old"
mv "$stage/out" "$out"
rm -rf "$out.old" "$stage"

echo "== AcpiraNet ready in $out ($profile)"
for t in "${targets[@]}"; do
  printf '   %-22s %s\n' "$t" "$(du -h "$(lib "$t")" | cut -f1)"
done
