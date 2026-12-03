#!/bin/sh
# Build the Linux test plugins (docs/VERIFY.md § Linux plugin hosting) and lay them out as installed
# plugins under $1/clap and $1/vst3. Pass --chain for the signed-square VST3 instead of linear gain, and
# for LF Test Tone (the CLAP fixture's `note-source` build, in its own target subdir: the library name
# is the same) beside LF Test Gain.
set -eu
out=${1:?usage: build.sh <output folder>}
here=$(cd "$(dirname "$0")" && pwd)
target=${CARGO_TARGET_DIR:-/tmp/bleeploop-linux-plugins-target}
build() {
  dir=$1 crate=$2
  shift 2
  mise exec rust@1.96.0 -- cargo build --release --locked --manifest-path "$here/$crate/Cargo.toml" --target-dir "$dir" "$@"
}
build "$target" test-gain-clap
tone=
case ${2:-} in
  '') vst=LfTestGain; build "$target" test-gain-vst3 ;;
  --chain)
    vst=LfTestSquare
    build "$target" test-gain-vst3 --features signed-square
    build "$target/tone" test-gain-clap --features note-source
    tone=$target/tone/release/liblf_test_gain_clap.so
    ;;
  *) echo "usage: build.sh <output folder> [--chain]" >&2; exit 2 ;;
esac
mkdir -p "$out/clap" "$out/vst3/$vst.vst3/Contents/x86_64-linux"
cp "$target/release/liblf_test_gain_clap.so" "$out/clap/LfTestGain.clap"
cp "$target/release/liblf_test_gain_vst3.so" "$out/vst3/$vst.vst3/Contents/x86_64-linux/$vst.so"
echo "LF_TEST_CLAP=$out/clap/LfTestGain.clap"
echo "LF_TEST_VST3=$out/vst3/$vst.vst3"
if [ -n "$tone" ]; then
  cp "$tone" "$out/clap/LfTestTone.clap"
  echo "LF_TEST_TONE=$out/clap/LfTestTone.clap"
fi
