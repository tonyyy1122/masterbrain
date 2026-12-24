#!/bin/bash
# Builds the programs for drill.mjs: a few versions that believe a throwaway key
# and a download page on this machine. None of them is ever handed out.
# build.sh <folder>
set -euo pipefail
cd "$(dirname "$0")/../.."
out=$1
mkdir -p "$out"
node .github/drill/drill.mjs keys "$out"
MB_DRILL_KEYS=$(cat "$out/public.txt")
MB_DRILL_SOURCE=http://127.0.0.1:47999
export MB_DRILL_KEYS MB_DRILL_SOURCE
# Quick to build, and still not slow to run.
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=1 CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-target}/drill
for v in 0.4.0:no 0.4.1:no 0.4.2:crash 0.4.3:mute 0.4.4:no; do
  MB_DRILL_VERSION=${v%:*} MB_DRILL_BREAK=${v#*:} cargo build --locked --features drill
  for f in "$CARGO_TARGET_DIR"/debug/masterbrain "$CARGO_TARGET_DIR"/debug/masterbrain.exe; do
    if [ -f "$f" ]; then cp "$f" "$out/${v%:*}"; fi
  done
done
