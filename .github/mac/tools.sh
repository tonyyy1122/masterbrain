#!/bin/bash
# Gets a Mac ready for check.sh: Rust from its makers, for this account only.
# Safe to run again.
set -euo pipefail
if ! xcode-select -p; then
  echo "Apple's command line tools are missing. On that Mac, run: xcode-select --install" >&2
  exit 1
fi
if [ -x "$HOME/.cargo/bin/cargo" ]; then
  "$HOME/.cargo/bin/rustup" update stable --no-self-update
else
  own=$(mktemp -d)
  trap 'rm -rf "$own"' EXIT
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs -o "$own/rustup-init.sh"
  # masterbrain looks in ~/.cargo/bin by itself, so the shell's settings are left alone.
  sh "$own/rustup-init.sh" -y --profile minimal --default-toolchain stable --no-modify-path
fi
"$HOME/.cargo/bin/cargo" --version
"$HOME/.cargo/bin/rustc" -vV
