#!/usr/bin/env bash
# Build the binary the Decky plugin ships: fully static, so it does not care
# which glibc SteamOS happens to carry.
#
# Needs `musl-tools` (apt) and `rustup target add x86_64-unknown-linux-musl`.
set -euo pipefail

cd "$(dirname "$0")/.."

# rustup lives in ~/.cargo/bin, which a non-login shell may not have.
PATH="$PATH:$HOME/.cargo/bin"
export PATH

rustup target add x86_64-unknown-linux-musl
CC_x86_64_unknown_linux_musl=musl-gcc \
AR_x86_64_unknown_linux_musl=ar \
    cargo build --release --locked --target x86_64-unknown-linux-musl

out=target/x86_64-unknown-linux-musl/release/saveharbour
file "$out"
if file "$out" | grep -q "dynamically linked"; then
    echo "refusing: $out is dynamically linked" >&2
    exit 1
fi
"$out" --version
echo "ok: $out"
