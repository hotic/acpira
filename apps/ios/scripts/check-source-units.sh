#!/bin/sh
set -eu

# Xcode launched from Finder does not inherit a terminal's Node on PATH.
export PATH="$PATH:/opt/homebrew/bin:/usr/local/bin:${HOME:-}/.local/bin"
repo=$(cd "$(dirname "$0")/../../.." && pwd)
if ! command -v node >/dev/null 2>&1; then
  echo 'error: Source-unit check requires Node.js. Install Node.js and run pnpm install in the repository root.' >&2
  exit 1
fi
exec node "$repo/scripts/check-source-units.mjs" "$1"
