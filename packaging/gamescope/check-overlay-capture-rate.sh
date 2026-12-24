#!/usr/bin/env bash
# Captures a 40 fps game from a headless 120 Hz gamescope with mangoapp hidden, then shown, then
# with the game stopped. Fails when the shown overlay adds frames, or when the last readout never
# reaches the capture.
# usage: check-overlay-capture-rate.sh <stage>/usr/bin/punktfunk-gamescope
# Needs a GPU, a user session with PipeWire, vkcube, MangoHud, bubblewrap and GStreamer's pipewiresrc.
set -euo pipefail
bin="$(realpath "$1")"

# Every gamescope and mangoapp of a box share one System V message queue: use one of our own.
if [ -z "${PF_CHECK_PRIVATE_IPC:-}" ]; then
  exec bwrap --dev-bind / / --unshare-ipc --tmpfs /tmp/.X11-unix --chmod 1777 /tmp/.X11-unix \
    --die-with-parent --setenv PF_CHECK_PRIVATE_IPC 1 bash "$0" "$bin"
fi

work="$(mktemp -d)"
job=""
trap '[ -z "$job" ] || kill "$job" 2>/dev/null; rm -rf "$work"' EXIT
PATH="$(dirname "$bin")/../lib/punktfunk/gamescope:$PATH"
export PATH

# lap <mangoapp config line>: prints the frames of 3 s with the game running and of 1 s after it stops.
lap() {
  printf '%s\n' "$1" > "$work/hud.conf"
  MANGOHUD_CONFIGFILE="$work/hud.conf" "$bin" --backend headless -W 1280 -H 720 -r 120 \
    --adaptive-sync --framerate-limit 120 --mangoapp --pipewire-composite-external-overlay -- \
    env -u MANGOHUD_CONFIGFILE MANGOHUD_CONFIG=fps_limit=40,no_display \
    mangohud bash -c 'echo $$ > "$0"; exec vkcube --wsi xcb' "$work/game.pid" > "$work/gamescope.log" 2>&1 &
  job=$!
  sleep 4
  python3 -I - "$job" "$(cat "$work/game.pid")" <<'PY'
import json, os, signal, subprocess, sys, threading, time

gamescope, game = int(sys.argv[1]), int(sys.argv[2])
props = {o["id"]: (o.get("info") or {}).get("props") or {}
         for o in json.loads(subprocess.check_output(["pw-dump"]))}
# The node a streaming host reads. Its client names the process.
node = next(i for i, p in props.items() if p.get("node.name") == "gamescope-capture"
            and props[p["client.id"]].get("application.process.id") == gamescope)
# The node waits for its buffers, so the sink must not keep the last one.
gst = subprocess.Popen(
    ["stdbuf", "-oL", "gst-launch-1.0", "-v", "pipewiresrc", f"path={node}", "!",
     "video/x-raw,max-framerate=120/1", "!", "fakesink", "silent=false", "sync=false", "enable-last-sample=false"],
    stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
frames = []
threading.Thread(target=lambda: [frames.append(time.monotonic()) for line in gst.stdout
                                 if "last-message = chain" in line], daemon=True).start()
time.sleep(1.5)
start = time.monotonic()
time.sleep(3)
os.kill(game, signal.SIGSTOP)
stop = time.monotonic()
time.sleep(1)
os.kill(game, signal.SIGCONT)
gst.terminate()
print(sum(start <= t < stop for t in frames), sum(stop + 0.05 <= t < stop + 1 for t in frames))
PY
  kill "$job"
  wait "$job" 2>/dev/null || true
  job=""
}

lap no_display > "$work/hidden"
lap fps > "$work/shown"
read -r hidden _ < "$work/hidden"
read -r shown trailing < "$work/shown"
echo "3 s of a 40 fps game: $hidden frames with the overlay hidden, $shown with it shown"
echo "frames after the game stops, overlay shown: $trailing"
[ "$hidden" -gt 90 ] || { echo "FAIL: the capture missed the game's frames" >&2; exit 1; }
[ "$shown" -le $((hidden * 11 / 10)) ] || { echo "FAIL: the overlay adds frames to the capture" >&2; exit 1; }
[ "$trailing" -ge 1 ] || { echo "FAIL: the last readout never reached the capture" >&2; exit 1; }
echo ok
