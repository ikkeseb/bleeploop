# Third-Party Notices

BleepLoop is MIT-licensed (see `LICENSE`). It depends on the third-party packages and crates
listed below. Every license string here was read directly from the locally installed package
(`node_modules/<pkg>/package.json` for JS dependencies, and the crate's own `Cargo.toml` under
`~/.cargo/registry/src/index.crates.io-*/<crate>-<version>/` for Rust dependencies), not from
memory or upstream docs. Versions are the ones actually resolved in this repo
(`package.json`/`pnpm-lock.yaml`, `src-tauri/Cargo.lock`); `verify/guards/third-party.mjs` holds both
tables to the direct runtime dependencies and their locked versions.

## JavaScript / frontend dependencies

| Package | Version | License | Notes |
|---|---|---|---|
| [solid-js](https://github.com/solidjs/solid) | 1.9.15 | MIT | UI reactivity runtime |
| [@tauri-apps/api](https://github.com/tauri-apps/tauri) | 2.11.1 | Apache-2.0 OR MIT | Tauri JS bindings |

### Instrument Sans: SIL Open Font License 1.1

The UI typeface, Instrument Sans (Copyright 2022 The Instrument Sans Project Authors), is vendored
unmodified as a variable TrueType file (version 1.000) in `src/assets/fonts/` and bundled into the
app. It is licensed under the SIL Open Font License 1.1, not the repository's MIT licence. The licence
text is `licenses/OFL-1.1-InstrumentSans.txt`; the installer puts it beside the exe. Upstream:
<https://github.com/Instrument/instrument-sans>.

### Lucide icon: ISC

The Audio Settings gear in the command bar (`src/app.tsx`, `.tool--gear`) is the `settings` icon of
Lucide (Copyright (c) for portions of Lucide are held by Cole Bemis 2013-2022 as part of Feather
(MIT); all other copyright (c) for Lucide are held by Lucide Contributors 2022), inlined as SVG path
data and licensed under the ISC licence, whose permission notice must travel with every copy: the
licence text is `licenses/ISC-Lucide.txt`; the installer puts it beside the exe. Upstream:
<https://github.com/lucide-icons/lucide>.

## Rust / native dependencies (`src-tauri/`)

All versions below are as pinned/resolved in `src-tauri/Cargo.lock`.

| Crate | Version | License (as declared in the crate's own `Cargo.toml`) |
|---|---|---|
| tauri | 2.11.5 | Apache-2.0 OR MIT |
| tauri-plugin-log | 2.9.1 | Apache-2.0 OR MIT |
| tauri-plugin-updater | 2.12.0 | Apache-2.0 OR MIT |
| serde | 1.0.229 | MIT OR Apache-2.0 |
| serde_json | 1.0.151 | MIT OR Apache-2.0 |
| log | 0.4.34 | MIT OR Apache-2.0 |
| clack-host | 0.1.0 | MIT OR Apache-2.0 |
| clack-extensions | 0.1.0 | MIT OR Apache-2.0 |
| cpal | 0.18.1 | Apache-2.0 (single license, not dual) |
| asio-sys | 0.3.0 | Apache-2.0; ASIO builds only (`--features asio`); cpal's own ASIO binding, used directly for the driver list |
| rtrb | 0.3.5 | MIT OR Apache-2.0 |
| rubato | 3.0.0 | MIT |
| rustfft | 6.4.1 | MIT OR Apache-2.0 |
| midir | 0.11.0 | MIT; native MIDI input. Its copyright and permission notice is `licenses/MIT-midir.txt` |
| walkdir | 2.5.0 | `Unlicense/MIT` (crate's own non-SPDX-normalized string; effectively dual Unlicense-or-MIT) |
| vst3 | 0.3.0 | MIT OR Apache-2.0; see the separate VST3-hosting note below |
| libloading | 0.8.9 | ISC; Linux builds only: loads a VST3 module (`dlopen`). Its copyright and permission notice is `licenses/ISC-libloading.txt` |
| x11rb | 0.14.0 | MIT OR Apache-2.0; Linux builds only: the plugin editor windows (X11) |
| webkit2gtk | 2.0.2 | MIT; Linux builds only: the WebView's own settings (already in the build through Tauri) |
| libc | 0.2.189 | MIT OR Apache-2.0; Linux builds only: the plugin editor's `poll()` |
| webview2-com | 0.38.2 | MIT |
| windows | 0.61.3 | MIT OR Apache-2.0 |
| windows-core | 0.61.2 | MIT OR Apache-2.0 |

### Steinberg ASIO SDK: not included, ASIO-enabled binaries are GPLv3

The `asio` Cargo feature (`--features asio`, gating `cpal/asio` and `asio-sys`) compiles against
Steinberg's ASIO SDK. **The SDK is not included in this repository and is not redistributed by this
project.** A local build supplies it through `CPAL_ASIO_DIR`; the `build-exe` workflow downloads a pinned
version from Steinberg at build time. A plain `cargo build` needs no SDK and produces the WASAPI
tier under this repo's MIT licence.

The SDK's own `LICENSE.txt` (2.3.4, 2025-10-15) reads: "This Software Development Kit is licensed
under the terms of the Steinberg ASIO License, or alternatively under the terms of the General
Public License (GPL) Version 3." This project takes the GPLv3 option: **any binary built with
`--features asio`, including the exe from `build-exe`, is a GPLv3 work as a whole**; the source in
this repository stays MIT, which is GPL-compatible. The SDK does not itself address an MIT source
tree feeding a GPLv3 binary.

ASIO is a registered trademark of Steinberg Media Technologies GmbH. Steinberg makes the name and
logo optional under GPLv3, but any use must follow the Usage Guidelines shipped in the SDK. The app
says "ASIO", so it shows the unaltered ASIO Compatible Logo in Help ("About this build"), and the
README and the release notes carry it too. The artwork is Steinberg's and is not covered by this repo's MIT licence
(`src/assets/third-party/NOTICE.md`). The GPLv3 text is `licenses/GPL-3.0.txt`.

### VST3 hosting

Steinberg's VST 3 SDK is MIT-licensed since version 3.8
(<https://steinbergmedia.github.io/vst3_dev_portal/pages/VST+3+Licensing/Index.html>); using the
"VST" name or logo is optional and, if used, subject to Steinberg's trademark rules. BleepLoop
hosts VST3 through the `vst3` crate (coupler-rs, MIT OR Apache-2.0), which since 0.3.0 ships
pre-generated bindings and needs no SDK at build time. Which SDK version those bindings were
generated from is not stated by the crate: unknown here. BleepLoop uses no VST logo.

### VST2 hosting

BleepLoop hosts 64-bit VST2 plugins through its own declarations of the plugin interface
(`src-tauri/src/host/vst2_abi.rs`). No Steinberg SDK source or header is used or distributed. VST is
a trademark of Steinberg Media Technologies GmbH.

### Ported code in `lf-engine`: Chromium (BSD-3-Clause) and fdlibm

The native engine crate (`src-tauri/crates/lf-engine`, the app's default audio engine) holds
Rust ports of Chromium's Blink Web Audio code (`src-tauri/crates/lf-engine/src/dsp`), so its sound matches what the app renders
today. Each ported file names its Blink sources and carries "Copyright The Chromium Authors,
BSD-3-Clause"; the licence text is `licenses/BSD-3-Chromium.txt`. `src-tauri/crates/lf-engine/src/dsp/fdlibm.rs` ports fdlibm as
Chromium ships it: Copyright (C) 1993-2004 by Sun Microsystems, Inc.; "Permission to use, copy, modify,
and distribute this software is freely granted, provided that this notice is preserved." The release
installer carries this file and `licenses/` beside the exe (`src-tauri/tauri.release.conf.json`).

### OTT model: MIT

The input OTT (`src-tauri/crates/lf-engine/src/dsp/ott.rs`) implements the gain law, the envelope
follower and the fitted constants of `xfer_ott` in the Faust libraries' `compressors.lib` (by David
Braun), a model of Xfer Records' OTT 1.3.1, licensed under the MIT licence. Its copyright
and permission notice is `licenses/MIT-faust-xfer_ott.txt`; the installer puts it beside the exe. Upstream:
<https://github.com/grame-cncm/faustlibraries>. BleepLoop is not affiliated with or endorsed by Xfer
Records or Ableton.

### Cabinet impulse response: CC0

BleepLoop Amp's Clean, Crunch and Lead voices (`src-tauri/crates/lf-engine/src/dsp/amp.rs`) play through a
recorded cabinet: impulse 12, "World Collider" (`12_World_Collider.wav`, 48 kHz; a Celestion Vintage 30 through
an SM57), of Jester's Brutal Pack 1.0 by Jester Dyne Productions (Bastian Karschewski). It is
compiled into the engine as `src-tauri/crates/lf-engine/src/dsp/amp_v30.f32`: cut at 150 ms, its last
30 ms faded out, scaled to unit energy. The pack's handbook licenses it, verbatim:

> LICENSED 2022 UNDER:
>
> CC0 (aka CC Zero) is a public dedication tool, which allows creators to give
> up their copyright and put their works into the worldwide public domain.
> CC0 allows reusers to distribute, remix, adapt, and build upon the material
> in any medium or format, with no conditions.

> All IR’s are completely free to use in your private and commercial Projects.

No attribution is required; this entry credits the pack anyway.

### System libraries in the Linux AppImage

The Linux AppImage bundles Ubuntu 22.04 system libraries (WebKitGTK, GTK, GStreamer, GLib, ICU,
GnuTLS, libsoup and others), each under its own licence, LGPL among them. Inside the AppImage, the
`linux-bundled` folder beside the app's own licence texts lists them: `INDEX.txt` names each library's
package, version and source package, and each package's copyright file sits beside it. Their sources are in Ubuntu's archive at
the listed versions.

## Explicitly not covered here

`@soundtouchjs/audio-worklet` is not listed: it has no references in `src/` (dead dependency,
removed) and is not shipped.
