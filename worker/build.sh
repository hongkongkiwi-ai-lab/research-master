#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

export PATH="$HOME/.cargo/bin:$PATH"

# Use stable by default and respect an explicitly selected rustup toolchain.
if command -v rustup >/dev/null 2>&1; then
  export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-stable}"
  if ! rustup target list --installed | grep -qx wasm32-unknown-unknown; then
    echo "Install the WASM target: rustup target add --toolchain $RUSTUP_TOOLCHAIN wasm32-unknown-unknown" >&2
    exit 1
  fi
fi

if ! command -v worker-build >/dev/null 2>&1; then
  echo "worker-build is required: cargo install worker-build@0.9.0" >&2
  exit 1
fi

exec worker-build --release
