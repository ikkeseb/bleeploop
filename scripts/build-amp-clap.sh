#!/bin/sh
# Build the Linux CLAP effect and give the shared library its installable name.
set -eu
out=${1:?usage: build-amp-clap.sh <output folder>}
root=$(cd "$(dirname "$0")/../src-tauri" && pwd)
target=${CARGO_TARGET_DIR:-$root/target}
cargo build --offline --locked --release --manifest-path "$root/Cargo.toml" --target-dir "$target" -p lf-amp-clap
mkdir -p "$out"
cp "$target/release/liblf_amp_clap.so" "$out/BleepLoop Amp.clap"
printf '%s\n' "$out/BleepLoop Amp.clap"
