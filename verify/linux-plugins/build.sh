#!/bin/sh
# Build the Linux test plugins (docs/VERIFY.md § Linux plugin hosting) and lay them out as installed
# plugins under $1/clap and $1/vst3. Pass --chain for the signed-square VST3 instead of linear gain.
set -eu
out=${1:?usage: build.sh <output folder>}
here=$(cd "$(dirname "$0")" && pwd)
target=${CARGO_TARGET_DIR:-/tmp/bleeploop-linux-plugins-target}
build() {
  crate=$1
  shift
  mise exec rust@1.96.0 -- cargo build --release --locked --manifest-path "$here/$crate/Cargo.toml" --target-dir "$target" "$@"
}
build test-gain-clap
case ${2:-} in
  '') vst=LfTestGain; build test-gain-vst3 ;;
  --chain) vst=LfTestSquare; build test-gain-vst3 --features signed-square ;;
  *) echo "usage: build.sh <output folder> [--chain]" >&2; exit 2 ;;
esac
mkdir -p "$out/clap" "$out/vst3/$vst.vst3/Contents/x86_64-linux"
cp "$target/release/liblf_test_gain_clap.so" "$out/clap/LfTestGain.clap"
cp "$target/release/liblf_test_gain_vst3.so" "$out/vst3/$vst.vst3/Contents/x86_64-linux/$vst.so"
echo "LF_TEST_CLAP=$out/clap/LfTestGain.clap"
echo "LF_TEST_VST3=$out/vst3/$vst.vst3"
