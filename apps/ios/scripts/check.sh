#!/usr/bin/env bash
# The "done" check for Swift changes under apps/ios/:
#   0. acpira-mobile's XCFramework (build-net.sh), when missing or older than its Rust sources; ACPIRA_NET=0 skips it
#      and checks the package as a checkout without it sees it. Local checks use PROFILE=dev and sim + darwin slices
#      (release / TestFlight runs build-net.sh directly for the fat-LTO `mobile` profile and real-device slice).
#   1. AcpiraKit's tests on the Mac (`swift test`): the fast loop, and proof every module still builds for macOS
#   2. Unified simulator build and tests via Acpira.xcworkspace (AcpiraKitTests, AcpiraRemoteTests when net is built,
#      and hosted AcpiraTests): builds AcpiraKit once into DerivedData, then runs test-without-building.
# Usage: apps/ios/scripts/check.sh [--fast] [simulator name]   (--fast: macOS swift test only)
set -euo pipefail

fast="${ACPIRA_IOS_FAST:-0}"
if [ "${1:-}" = "--fast" ]; then
  fast=1
  shift
fi

ios="$(cd "$(dirname "$0")/.." && pwd)"
. "$ios/scripts/simulator.sh"
sim="$(sim_resolve "${1:-$sim_default}")"
destination="platform=iOS Simulator,name=$sim"

# xcode-select may still point at the Command Line Tools, which ship no iOS SDK
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"

# acpira-mobile's XCFramework, rebuilt when its Rust sources changed (AcpiraNet and AcpiraRemote build against it).
# Package.swift only branches on whether the artifacts exist, so ACPIRA_NET_STAMP is a stable presence flag (`present`
# or `none`) rather than a changing timestamp that would invalidate SwiftPM and Xcode manifest caches on every rebuild.
# ACPIRA_NET=0 checks the package without them, as a checkout that never built them sees it (Package.swift).
if [ "${ACPIRA_NET:-}" = 0 ]; then
  export ACPIRA_NET_STAMP=none
else
  PROFILE="${ACPIRA_NET_PROFILE:-dev}" \
    TARGETS="${ACPIRA_NET_TARGETS:-aarch64-apple-ios-sim aarch64-apple-darwin}" \
    "$ios/scripts/build-net.sh" --if-stale
  if [ -f "$ios/Packages/AcpiraKit/Artifacts/AcpiraNetFFI.xcframework/Info.plist" ] \
    && [ -f "$ios/Packages/AcpiraKit/Artifacts/AcpiraNet/acpira_mobile.swift" ]; then
    export ACPIRA_NET_STAMP=present
  else
    export ACPIRA_NET_STAMP=none
  fi
fi

# Builds without them keep their own derived data: a stale AcpiraRemote module left there by a build with them makes
# the app's `canImport(AcpiraRemote)` true while its FFI module is gone
dd=""
scheme="AcpiraCheckNet"
if [ "$ACPIRA_NET_STAMP" = none ]; then
  dd="-nonet"
  scheme="AcpiraCheck"
fi
# ACPIRA_RESULTS=<dir> keeps each simulator run's result bundle there: -quiet prints only failing test names, the bundle
# holds the failed expectations (CI uploads it)
results() { [ -n "${ACPIRA_RESULTS:-}" ] && rm -rf "$ACPIRA_RESULTS/$1.xcresult" && echo -resultBundlePath "$ACPIRA_RESULTS/$1.xcresult" || true; }
[ -z "${ACPIRA_RESULTS:-}" ] || mkdir -p "$ACPIRA_RESULTS"

sim_boot_pid=""
if [ "$fast" != 1 ]; then
  # Shut down a script-booted simulator as soon as check.sh exits (cold boot overlaps with macOS swift test)
  export ACPIRA_SIM_SHUTDOWN_NOW="${ACPIRA_SIM_SHUTDOWN_NOW:-1}"
  sim_acquire "$sim"
  # Overlap simulator boot with the macOS swift test run so a cold simulator adds less wall time
  xcrun simctl bootstatus "$sim" -b >/dev/null &
  sim_boot_pid=$!
fi

echo "== AcpiraKit on macOS"
# Isolate PairingModelTests from synchronous MainActor parsing suites so its real-clock debounce/timeout assertions stay deterministic
(cd "$ios/Packages/AcpiraKit" && swift test --skip PairingModelTests && swift test --skip-build --filter PairingModelTests)

if [ "$fast" = 1 ]; then
  echo "== all green (fast)"
  exit 0
fi

wait "$sim_boot_pid"
sim_boot_pid=""

echo "== Acpira + AcpiraKit on $sim ($scheme)"
# SwiftTerm's build-tool plugin (its version stamp) is never trusted in Xcode on a fresh checkout or machine, and
# xcodebuild refuses an untrusted plugin; every iOS script passes this flag.
# Disable previews, index-while-building, and code coverage for CLI test runs. Use `-parallel-testing-worker-count 1`
# instead of `-parallel-testing-enabled NO`: it prevents cold-booting simulator clones while keeping Swift Testing's
# in-process parallelism active (roughly halving simulator test wall time).
xc_common=(
  -workspace "$ios/Acpira.xcworkspace"
  -scheme "$scheme"
  -destination "$destination"
  -derivedDataPath "$ios/build/DerivedData$dd"
  -skipPackagePluginValidation
  -parallel-testing-worker-count 1
  -enableCodeCoverage NO
)
xcodebuild "${xc_common[@]}" ENABLE_PREVIEWS=NO COMPILER_INDEX_STORE_ENABLE=NO -quiet build-for-testing
xcodebuild "${xc_common[@]}" -skip-testing:AcpiraKitTests/PairingModelTests $(results sim) -quiet test-without-building
xcodebuild "${xc_common[@]}" -only-testing:AcpiraKitTests/PairingModelTests $(results sim-pairing) -quiet test-without-building

echo "== all green"
