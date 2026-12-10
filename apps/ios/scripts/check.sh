#!/usr/bin/env bash
# The "done" check for Swift changes under apps/ios/:
#   0. acpira-mobile's XCFramework (build-net.sh), when missing or older than its Rust sources; ACPIRA_NET=0 skips it
#      and checks the package as a checkout without it sees it
#   1. AcpiraKit's tests on the Mac (`swift test`): the fast loop, and proof every module still builds for macOS
#   2. AcpiraKit's tests on an iOS simulator: the same suites against the iOS SDK
#   3. The app scheme on the simulator: builds the app and runs its hosted tests
# Usage: apps/ios/scripts/check.sh [simulator name]   (default the scripts' own "Acpira Scripts", simulator.sh)
set -euo pipefail

ios="$(cd "$(dirname "$0")/.." && pwd)"
. "$ios/scripts/simulator.sh"
sim="$(sim_resolve "${1:-$sim_default}")"
destination="platform=iOS Simulator,name=$sim"

# xcode-select may still point at the Command Line Tools, which ship no iOS SDK
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"

# acpira-mobile's XCFramework, rebuilt when its Rust sources changed (AcpiraNet and AcpiraRemote build against it).
# SwiftPM and Xcode cache Package.swift's evaluation by environment, so the stamp of the build in the environment makes
# them see a fresh one
# ACPIRA_NET=0 checks the package without them, as a checkout that never built them sees it (Package.swift)
if [ "${ACPIRA_NET:-}" = 0 ]; then
  export ACPIRA_NET_STAMP=none
else
  "$ios/scripts/build-net.sh" --if-stale
  export ACPIRA_NET_STAMP="$(cat "$ios/Packages/AcpiraKit/Artifacts/stamp" 2>/dev/null || echo none)"
fi
# With more than one library product (AcpiraLive for the widget extension, AcpiraRemote) Xcode names the scheme
# holding every test target AcpiraKit-Package
scheme=AcpiraKit-Package
# Builds without them keep their own derived data: a stale AcpiraRemote module left there by a build with them makes
# the app's `canImport(AcpiraRemote)` true while its FFI module is gone
dd=""
[ "$ACPIRA_NET_STAMP" = none ] && dd="-nonet"
# ACPIRA_RESULTS=<dir> keeps each simulator run's result bundle there: -quiet prints only failing test names, the bundle
# holds the failed expectations (CI uploads it)
results() { [ -n "${ACPIRA_RESULTS:-}" ] && rm -rf "$ACPIRA_RESULTS/$1.xcresult" && echo -resultBundlePath "$ACPIRA_RESULTS/$1.xcresult" || true; }
[ -z "${ACPIRA_RESULTS:-}" ] || mkdir -p "$ACPIRA_RESULTS"

echo "== AcpiraKit on macOS"
# Isolate PairingModelTests from synchronous MainActor parsing suites so its real-clock debounce/timeout assertions stay deterministic
(cd "$ios/Packages/AcpiraKit" && swift test --skip PairingModelTests && swift test --filter PairingModelTests)

sim_acquire "$sim"
# Boots the device when it is shut down and waits until it is ready before xcodebuild connects
xcrun simctl bootstatus "$sim" -b >/dev/null

echo "== AcpiraKit on $sim"
# SwiftTerm's build-tool plugin (its version stamp) is never trusted in Xcode on a fresh checkout or machine, and
# xcodebuild refuses an untrusted plugin; every iOS script passes this flag
(cd "$ios/Packages/AcpiraKit" && xcodebuild -scheme "$scheme" -destination "$destination" \
  -derivedDataPath "$ios/build/PackageDerivedData$dd" -skipPackagePluginValidation -quiet build-for-testing)
(cd "$ios/Packages/AcpiraKit" && xcodebuild -scheme "$scheme" -destination "$destination" \
  -derivedDataPath "$ios/build/PackageDerivedData$dd" -skipPackagePluginValidation \
  -skip-testing:AcpiraKitTests/PairingModelTests $(results package) -quiet test-without-building)
(cd "$ios/Packages/AcpiraKit" && xcodebuild -scheme "$scheme" -destination "$destination" \
  -derivedDataPath "$ios/build/PackageDerivedData$dd" -skipPackagePluginValidation \
  -only-testing:AcpiraKitTests/PairingModelTests $(results package-pairing) -quiet test-without-building)

echo "== Acpira app on $sim"
# Disable simulator cloning so the hosted app tests run on the already-booted simulator instead of cold-booting a clone
xcodebuild -project "$ios/Acpira.xcodeproj" -scheme Acpira -destination "$destination" \
  -derivedDataPath "$ios/build/DerivedData$dd" -skipPackagePluginValidation -parallel-testing-enabled NO $(results app) -quiet test

echo "== all green"
