//! Sets `lf_amp_captures` when the amp's six capture files are on disk (`assets/amp/`, not part of the
//! repository: `src/dsp/amp_voice.rs`). Without them, or with `LF_AMP_CAPTURES=0`, nothing is embedded
//! and the captured voices play the hand-built amp.

use std::path::Path;

const FILES: [&str; 6] = [
    "clean.nam",
    "clean-cab.nam",
    "crunch.nam",
    "crunch-cab.nam",
    "lead.nam",
    "lead-cab.nam",
];

fn main() {
    println!("cargo::rustc-check-cfg=cfg(lf_amp_captures)");
    println!("cargo::rerun-if-env-changed=LF_AMP_CAPTURES");
    // A missing path would rerun this script on every build: without the folder, watch the crate.
    let dir = Path::new("assets/amp");
    println!(
        "cargo::rerun-if-changed={}",
        if dir.exists() { "assets/amp" } else { "." }
    );
    let off = std::env::var_os("LF_AMP_CAPTURES").is_some_and(|v| v == "0");
    if !off && FILES.iter().all(|f| dir.join(f).is_file()) {
        println!("cargo::rustc-cfg=lf_amp_captures");
    }
}
