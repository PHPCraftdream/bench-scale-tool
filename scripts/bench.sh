#!/usr/bin/env bash
# Thin POSIX-shell convenience wrapper around bench-cli. On cmd.exe/
# PowerShell (or any OS without a POSIX shell), invoke bench-cli directly
# instead:
#
#   cargo run --manifest-path <this-repo>/Cargo.toml \
#       --release --bin bench-cli -- <args>
#
# Run this script from INSIDE the target workspace (the repo whose benches
# you want to manage) — bench-cli walks up from the current directory to
# find that workspace's root. This script only builds/locates its own
# bench-cli binary; it does not change directory itself.
#
# Usage: <this-repo>/scripts/bench.sh <list|calibrate|calibrate-all|run|sweep|history|history-diff> [args...]

set -euo pipefail
TOOL_DIR="$(cd "$(dirname "$0")/.." && pwd)"
BUILD_DIR="$TOOL_DIR/target"

cargo build --manifest-path "$TOOL_DIR/Cargo.toml" --release --bin bench-cli \
    --target-dir "$BUILD_DIR" >&2

exec "$BUILD_DIR/release/bench-cli" "$@"
