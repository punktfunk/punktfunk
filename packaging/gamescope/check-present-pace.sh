#!/bin/sh
# Runs the WSI layer's limiter clock, cut from a patched gamescope tree, on a clock of its own.
# Fails when a game above the limit is not held to it, or when one sleep passes five cycles.
# usage: check-present-pace.sh <patched gamescope source>
set -eu
layer="$1/layer/VkLayer_FROG_gamescope_wsi.cpp"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

sed -n '/^  struct PresentPace {/,/^  };/p' "$layer" > "$work/pace.inc"
# From the end of sleepUntilMonotonic to the swapchain listener: the two pacing functions.
awk '/static void sleepUntilMonotonic/ { skip = 1 }
     skip == 1 && /^  }$/ { skip = 2; next }
     /s_swapchainListener/ { exit }
     skip == 2' "$layer" > "$work/clock.inc"
grep -q takePresentRelease "$work/clock.inc" || { echo "no limiter clock in $layer" >&2; exit 1; }

cat > "$work/check.cpp" <<'CPP'
#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <memory>
#include <mutex>
#include <utility>

using VkResult = int;
using VkSwapchainKHR = int;
enum { VK_SUCCESS = 0, VK_TIMEOUT = 2 };

static uint64_t g_now, g_longestSleep;
static uint64_t getTimeMonotonic() { return g_now; }
static void sleepUntilMonotonic(uint64_t nanos) {
  if (nanos > g_now) {
    g_longestSleep = std::max(g_longestSleep, nanos - g_now);
    g_now = nanos;
  }
}

#include "pace.inc"
static const uint64_t s_cycle = 8'334'722; // 119.98 Hz
struct GamescopeSwapchainData {
  uint64_t refreshCycle = s_cycle;
  std::unique_ptr<PresentPace> pace = std::make_unique<PresentPace>();
};
static struct {
  GamescopeSwapchainData data;
  GamescopeSwapchainData *find(VkSwapchainKHR) { return &data; }
} gamescopeSwapchains;
#include "clock.inc"

static void present(uint64_t id) {
  if (uint64_t release = takePresentRelease(gamescopeSwapchains.data, id))
    sleepUntilMonotonic(release);
}

// latency 0 polls each present with a zero timeout; latency N blocks on the present N - 1 back.
// The last `plain` seconds call no wait at all. Returns the frame rate.
static double run(double fps, uint64_t latency, uint64_t seconds, uint64_t plain) {
  gamescopeSwapchains.data = {};
  g_now = 1'000'000'000;
  g_longestSleep = 0;
  const uint64_t start = g_now;
  const uint64_t waitsEnd = start + (seconds - plain) * 1'000'000'000;
  uint64_t id = 0;
  while (g_now - start < seconds * 1'000'000'000) {
    g_now += uint64_t(1e9 / fps);
    present(++id);
    if (g_now >= waitsEnd)
      continue;
    if (!latency)
      holdPresentWait(0, id, g_now, 0, VK_SUCCESS);
    else if (id >= latency)
      holdPresentWait(0, id - latency + 1, g_now, UINT64_MAX, VK_SUCCESS);
  }
  return double(id) / double(seconds);
}

int main() {
  struct { const char *name; double fps; uint64_t latency, plain; double want; } cases[] = {
    { "polls, 200 fps", 200, 0, 0, 120 },
    { "polls 100 s, then no wait call", 200, 0, 20, 120 },
    { "frame latency 12, 200 fps", 200, 12, 0, 120 },
    { "frame latency 1, 200 fps", 200, 1, 0, 120 },
    { "frame latency 3, 200 fps", 200, 3, 0, 120 },
    { "frame latency 1, 100 fps", 100, 1, 0, 100 },
  };
  bool failed = false;
  for (const auto &c : cases) {
    const double fps = run(c.fps, c.latency, 120, c.plain);
    const bool ok = fps > c.want - 1 && fps < c.want + 1 && g_longestSleep <= 5 * s_cycle;
    printf("%-32s %6.1f fps, longest sleep %9.1f ms  %s\n", c.name, fps, g_longestSleep / 1e6, ok ? "ok" : "FAIL");
    failed |= !ok;
  }
  return failed;
}
CPP
${CXX:-c++} -std=c++20 -O1 -o "$work/check" "$work/check.cpp"
"$work/check"
