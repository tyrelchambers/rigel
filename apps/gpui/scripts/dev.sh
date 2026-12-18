#!/usr/bin/env bash
# Run the native app with hot reload: edits to view render code (yours, or
# pulled with `git pull`) patch into the running window without a restart.
# Changes that can't be patched (struct fields, new deps) rebuild and relaunch.
# Usage: scripts/dev.sh [app args...]   e.g. scripts/dev.sh --demo
# Run from apps/gpui. Debug build, so it's slower than a release build.
set -euo pipefail
cd "$(dirname "$0")/.."
DX_VERSION=0.7.10 # must match the subsecond version GPUI pins
if ! command -v dx >/dev/null || [[ "$(dx --version 2>/dev/null)" != *"$DX_VERSION"* ]]; then
  echo "Installing dioxus-cli $DX_VERSION (one time)..."
  cargo install dioxus-cli --version "$DX_VERSION" --locked
fi
exec dx serve --hot-patch --desktop --features hot-reload --args "$*"
