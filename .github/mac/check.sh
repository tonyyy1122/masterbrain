#!/bin/bash
# What has to pass on a real Mac before a version is published. masterbrain sends the
# code to the publisher's own Mac and runs this there: see masterbrain.toml.
# check.sh network | tests | app | drill
set -euo pipefail
cd "$(dirname "$0")/../.."

# That Mac is in use, also by a masterbrain. Everything here gets a home of its own,
# and only programs from inside it are ended afterwards.
own=$(mktemp -d /tmp/mb-check.XXXXXX)
finish() {
  launchctl bootout "gui/$(id -u)/masterbrain.drill" 2>/dev/null || true
  pkill -f "$own/" || true
  sleep 1
  rm -rf "$own"
}
trap finish EXIT
export CARGO_HOME=${CARGO_HOME:-$HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
export PATH="$CARGO_HOME/bin:$PATH"
mkdir "$own/home" "$own/tmp"
export HOME=$own/home TMPDIR=$own/tmp
unset MASTERBRAIN_HOME
export MASTERBRAIN_LANG=en CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only

case $1 in
  network)
    sw_vers -productVersion
    node .github/mac/network.mjs
    ;;
  tests)
    uname -m
    cargo --version
    cargo test --locked
    ;;
  app)
    # For the chip of this Mac only. The one that people get is made by release.yml.
    cargo build --release --locked
    bash packaging/mac-app.sh target/release/masterbrain
    ditto -x -k dist/masterbrain-mac.zip "$own/try"
    program=$own/try/masterbrain.app/Contents/MacOS/masterbrain
    "$program" --version
    "$program" start
    # A machine that is not set up yet says so.
    "$program" machines 2>&1 | tee "$own/said.txt" || true
    grep -q "not set up yet" "$own/said.txt"
    "$program" stop
    # Opened with a click where it was downloaded, it has to say in a window that it cannot
    # stay there. The Mac runs such an app from a folder with this name.
    mkdir "$own/AppTranslocation"
    ditto "$own/try/masterbrain.app" "$own/AppTranslocation/masterbrain.app"
    open -n --env "MASTERBRAIN_HOME=$own/moved" --env MASTERBRAIN_LANG=en "$own/AppTranslocation/masterbrain.app"
    window="osascript.*did not open.*Applications folder first"
    for _ in $(seq 20); do pgrep -f "$window" >/dev/null && break; sleep 1; done
    # Without a window it would be over at once.
    sleep 2
    pgrep -f "$window" >/dev/null
    pkill -f "$window"
    ;;
  drill)
    mkdir -p target
    bash .github/drill/build.sh target/drill-programs
    # As an app that starts at sign-in it is tried on GitHub's Macs, where nobody has to press Allow.
    DRILL_PLAIN=1 node .github/drill/drill.mjs run target/drill-programs
    ;;
  *)
    echo "network, tests, app or drill" >&2
    exit 2
    ;;
esac
