#!/bin/sh
# Start a BleepLoop AppImage headless, as from one click, and close it: a private PipeWire graph with two
# null sinks (nothing reaches the speakers), a private X display, a temporary HOME. The first launch
# must start and scan plugins. A second launch sharing its profile must exit before startup and
# leave the first running. Keeps a screenshot of the first window.
# Usage: sh verify/linux-app/appimage-smoke.sh BleepLoop-x86_64.AppImage SCREENSHOT.png [PLUGINS_DIR]
set -eu
app=$(realpath "$1"); shot=$2; plugins=${3:-}
dir=$(mktemp -d /tmp/bleeploop-appimage-smoke-XXXXXX)
run="$dir/runtime"; home="$dir/home"; mkdir -m 700 "$run"; mkdir -p "$home"
pids=""
cleanup() { for p in $pids; do kill "$p" 2>/dev/null || true; done; }
trap cleanup EXIT INT TERM
export PIPEWIRE_RUNTIME_DIR="$run" PIPEWIRE_REMOTE=pipewire-0 XDG_RUNTIME_DIR="$run" DISABLE_RTKIT=1 PIPEWIRE_CONFIG_DIR=/usr/share/pipewire
unset PIPEWIRE_QUANTUM PIPEWIRE_LATENCY PIPEWIRE_RATE PIPEWIRE_PROPS PIPEWIRE_CONFIG_NAME WAYLAND_DISPLAY
XDG_CONFIG_HOME="$run" pipewire >/dev/null 2>&1 & pids="$pids $!"
i=0; until [ -S "$run/pipewire-0" ]; do i=$((i+1)); [ $i -lt 200 ] || { echo "no private PipeWire"; exit 1; }; sleep 0.025; done
for n in fixture_in fixture_out; do
  pw-cli create-node adapter "{ factory.name=support.null-audio-sink node.name=$n node.description=$n media.class=Audio/Sink object.linger=true audio.position=[ FL FR ] adapter.auto-port-config={ mode=dsp monitor=true position=preserve } }" >/dev/null
done
"${XVFB:-Xvfb}" -displayfd 3 -screen 0 1600x1000x24 -nolisten tcp 3>"$dir/display" >"$dir/xvfb.log" 2>&1 &
xpid=$!; pids="$pids $xpid"
i=0; until [ -s "$dir/display" ]; do
  i=$((i+1))
  kill -0 "$xpid" 2>/dev/null && [ "$i" -lt 200 ] || { echo "no private X display (log: $dir/xvfb.log)" >&2; exit 1; }
  sleep 0.025
done

DISPLAY=":$(cat "$dir/display")"
export DISPLAY HOME="$home" GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 WEBKIT_DISABLE_DMABUF_RENDERER=1
export XDG_CONFIG_HOME="$home/.config" XDG_DATA_HOME="$home/.local/share" XDG_CACHE_HOME="$home/.cache" XDG_STATE_HOME="$home/.local/state"
# The player's launch: no chain switch inherited from the caller's shell, so the chain runs as for every player.
unset CLAP_PATH VST3_PATH BLEEPLOOP_TEST_CHAIN
if [ -n "$plugins" ]; then
  export CLAP_PATH="$plugins/clap" VST3_PATH="$plugins/vst3"
fi
log="$dir/app.log"
"$app" >"$log" 2>&1 & appid=$!; pids="$appid $pids"
ok=""
i=0; while [ $i -lt 600 ]; do
  if grep -q "BleepLoop v" "$log" 2>/dev/null && grep -q "\[scan\]" "$log"; then ok=1; break; fi
  kill -0 "$appid" 2>/dev/null || break
  i=$((i+1)); sleep 0.1
done
echo "first launch log: $log"
if [ -z "$ok" ] || ! kill -0 "$appid" 2>/dev/null; then
  echo "FAIL: the first AppImage did not start and scan" >&2
  exit 1
fi

sleep 3
second_log="$dir/second.log"
if ! timeout -k 2s 15s "$app" >"$second_log" 2>&1 ||
  ! grep -Fxq 'BleepLoop is already running for this profile.' "$second_log" ||
  grep -q 'BleepLoop v' "$second_log" ||
  ! kill -0 "$appid" 2>/dev/null; then
  echo "FAIL: the duplicate AppImage was not refused or the first stopped (log: $second_log)" >&2
  exit 1
fi

import -display "$DISPLAY" -window root "$shot"
test -s "$shot"
kill -0 "$appid"
grep -E "BleepLoop v|\[scan\]|plugin|JACK|jack|ERROR|panic" "$log" | head -20
echo "second launch log: $second_log"
echo "PASS: the first AppImage ran and the duplicate was refused"
