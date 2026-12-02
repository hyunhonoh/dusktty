#!/bin/sh
# Builds the WSL relay (wsl-relay/) for Linux on x86_64 and aarch64 into
# wsl-relay/dist, where a Windows build of dusktty picks it up (build.rs).
set -eu
cd "$(dirname "$0")/../wsl-relay"
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl >/dev/null
mkdir -p dist
for arch in x86_64 aarch64; do
    # Its own target folder, whatever CARGO_TARGET_DIR says (the Windows workflow sets one).
    cargo build --release --locked --target "$arch-unknown-linux-musl" --target-dir target
    cp "target/$arch-unknown-linux-musl/release/dusktty-wsl" "dist/dusktty-wsl-$arch"
done
ls -l dist
