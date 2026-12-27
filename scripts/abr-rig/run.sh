#!/usr/bin/env bash
# One command for the real-stream ABR rig: a privileged Linux container, two
# network namespaces joined by a `tc netem` path, the real host in one and the
# real client pump in the other.
#
#   scripts/abr-rig/run.sh <profile> [seconds]
#   scripts/abr-rig/run.sh wan_wg_12 120
#
# Profiles are named after the simulator's scenarios (profiles.sh). Trajectories
# and logs land in scripts/abr-rig/out/. `tc` and network namespaces need
# NET_ADMIN, so this is a local/on-demand rig and never a CI gate.
#
# PUNKTFUNK_ABR_PROBE=0 and the other ABR environment knobs pass through, which
# is how the startup-burst control run is taken. PF_RIG_RECOVERY_MS sets how long
# the host takes to answer a keyframe request. PUNKTFUNK_PERF=1 puts the host's
# send-loop percentiles in its log, for reading a standing delay at a low rate.
# PF_RIG_SEED seeds the capacity wander, so two runs see the same link.
# PUNKTFUNK_PACKET_LOG=/out/<dir> has the host and the client write their per-packet
# logs beside the trajectories, for scripts/abr-packet-log.py.
# PF_RIG_KEEP_AWAKE=1 runs one idle-priority busy loop per CPU, so timers do not clump packets.
# PF_RIG_RATE_KBIT and PF_RIG_MODE replace a profile's rate and mode; PF_RIG_NETEM_EXTRA
# adds netem words to its link.
# PF_RIG_CPUS=0-7 keeps the container on those CPUs, so the busy loops load only them.
# PF_RIG_SEND_MB=1024 has the client send a file of that size beside the stream.
# PF_RIG_COPY_MB=1024 has the host paste a file the client copied, and PF_RIG_PULL_MB=1024
# the client pull one the host copied. Both run in an image of their own (Dockerfile.desk).
# PF_RIG_CONTROL=1 moves nothing and prints the stream's same two stretches, as a control.
# PF_RIG_VOLUME names the build volume, so two checkouts do not rebuild each other's.
set -euo pipefail

PROFILE=${1:?usage: run.sh <profile> [seconds]}
SECONDS_RUN=${2:-60}
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
OUT=$HERE/out
IMAGE=pf-abr-rig
DOCKERFILE=Dockerfile
VOLUME=${PF_RIG_VOLUME:-pf-abr-rig-target}
# A paste run needs a desktop for the host's clipboard, and a build made for that image.
if [ -n "${PF_RIG_COPY_MB:-}${PF_RIG_PULL_MB:-}" ]; then
  IMAGE=pf-abr-rig-desk
  DOCKERFILE=Dockerfile.desk
  VOLUME=${PF_RIG_VOLUME:-pf-abr-rig-desk-target}
fi

mkdir -p "$OUT"
if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
  echo "[run] building the $IMAGE image"
  docker build -t "$IMAGE" -f "$HERE/$DOCKERFILE" "$HERE"
fi

# Passed through so a control run is one environment variable, not a second script.
env_args=(-e PF_RIG_OUT=/out)
for k in PUNKTFUNK_ABR_PROBE PUNKTFUNK_ABR_PROBE_KBPS PUNKTFUNK_ABR_MAX_MBPS \
         PUNKTFUNK_FEC_PCT \
         PUNKTFUNK_PACE_FACTOR PUNKTFUNK_DELIVERY PF_RIG_RECOVERY_MS \
         PF_RIG_KEYFRAME_ANSWER PF_RIG_IDR_PCT PF_RIG_DECODER_HOLD \
         PF_RIG_BRINGUP_MS PF_RIG_NO_RAMP PF_RIG_POLICE_BURST_KB PF_RIG_SEED PF_RIG_FIXED_KBPS \
         PUNKTFUNK_PERF PUNKTFUNK_GSO PUNKTFUNK_VIDEO_DROP PUNKTFUNK_PACKET_LOG PF_RIG_KEEP_AWAKE RUST_LOG \
         PF_RIG_RATE_KBIT PF_RIG_MODE PF_RIG_NETEM_EXTRA PF_RIG_SEND_MB \
         PF_RIG_COPY_MB PF_RIG_PULL_MB PF_RIG_CONTROL; do
  if [ -n "${!k:-}" ]; then env_args+=(-e "$k=${!k}"); fi
done
if [ -n "${PF_RIG_CPUS:-}" ]; then env_args+=(--cpuset-cpus "$PF_RIG_CPUS"); fi

exec docker run --rm --privileged \
  -v "$REPO":/w \
  -v "$VOLUME":/target \
  -v pf-bookworm-cargo:/cargohome \
  -v "$OUT":/out \
  -e CARGO_HOME=/cargohome \
  "${env_args[@]}" \
  "$IMAGE" bash /w/scripts/abr-rig/rig.sh "$PROFILE" "$SECONDS_RUN"
