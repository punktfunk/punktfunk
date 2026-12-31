#!/bin/sh
# Runs the WSI layer's limiter clock and the compositor's latch for a paced game together, both
# cut from a patched gamescope tree, on made-up render times and a clock of its own. Fails when a
# varied render time still shows as uneven frames, when a steady game is held, when a frame waits
# a cycle, or when the latch slows the game.
# usage: check-paced-latch.sh <patched gamescope source>
set -eu
layer="$1/layer/VkLayer_FROG_gamescope_wsi.cpp"
header="$1/src/Utils/PresentTiming.h"
grep -q 'struct PacedLatch' "$header" || { echo "no paced latch in $header" >&2; exit 1; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
# A copy: the header's directory holds a string.h that would shadow the system's.
cp "$header" "$work/"

sed -n '/^  struct PresentPace {/,/^  };/p' "$layer" > "$work/pace.inc"
# From the end of sleepUntilMonotonic to the swapchain listener: the two pacing functions.
awk '/static void sleepUntilMonotonic/ { skip = 1 }
     skip == 1 && /^  }$/ { skip = 2; next }
     /s_swapchainListener/ { exit }
     skip == 2' "$layer" > "$work/clock.inc"

cat > "$work/check.cpp" <<'CPP'
#include <cmath>
#include <cstdio>
#include <deque>
#include <memory>
#include <mutex>
#include "PresentTiming.h"

using VkResult = int;
using VkSwapchainKHR = int;
enum { VK_SUCCESS = 0, VK_TIMEOUT = 2 };

static uint64_t g_now;
static uint64_t getTimeMonotonic() { return g_now; }
static void sleepUntilMonotonic(uint64_t nanos) { g_now = std::max(g_now, nanos); }

#include "pace.inc"
struct GamescopeSwapchainData {
  uint64_t refreshCycle = 0;
  std::unique_ptr<PresentPace> pace = std::make_unique<PresentPace>();
};
static struct {
  GamescopeSwapchainData data;
  GamescopeSwapchainData *find(VkSwapchainKHR) { return &data; }
} gamescopeSwapchains;
#include "clock.inc"

static const int64_t MS = 1'000'000;
// How long after a latch a wait for that frame returns.
static const int64_t SHOWN = 1'000'000;

static uint64_t g_seed;
static double uniform(double lo, double hi) {
  g_seed = g_seed * 6364136223846793005ull + 1442695040888963407ull;
  return lo + (hi - lo) * double(g_seed >> 11) / double(1ull << 53);
}

struct Result { double fps, uneven, hold, longest; };

// 50 s of a game under the limiter. `render` gives each frame's time in ms. latency 0 calls no
// wait; latency N waits for the present N - 1 back before each frame, as a game with that frame
// latency does. A wait returns once the compositor has shown that frame.
template <typename Render>
static Result run(uint64_t cycle, uint64_t latency, Render render) {
  gamescopeSwapchains.data = {};
  gamescopeSwapchains.data.refreshCycle = cycle;
  gamescope::PacedLatch latch;
  g_seed = 42;
  g_now = 1'000 * MS;
  std::deque<uint64_t> shown;
  uint64_t last = 0, first = 0;
  int frames = 0, uneven = 0;
  double hold = 0, longest = 0;
  for (uint64_t id = 1; g_now < 51'000 * MS; id++) {
    g_now += uint64_t(render(int(id)) * MS);
    const uint64_t ready = g_now;
    uint64_t due = 0, at = ready;
    const uint64_t release = takePresentRelease(gamescopeSwapchains.data, id, &due);
    if (due) {
      if (const uint64_t target = latch.Target(due, ready, cycle))
        at = std::max(ready, target);
    }
    if (id > 128) {
      if (!frames++)
        first = ready;
      uneven += std::llabs(int64_t(at - last) - int64_t(cycle)) > 5 * MS / 2;
      hold += double(at - ready) / MS;
      longest = std::max(longest, double(at - ready) / MS);
    }
    last = at;
    shown.push_back(at + SHOWN);
    if (release)
      sleepUntilMonotonic(release);
    if (latency && id >= latency) {
      sleepUntilMonotonic(shown[shown.size() - latency]);
      holdPresentWait(0, id - latency + 1, g_now, UINT64_MAX, VK_SUCCESS);
    }
    if (shown.size() > 16)
      shown.pop_front();
  }
  return { frames / (double(g_now - first) / 1e9), 100.0 * uneven / frames, hold / frames, longest };
}

int main() {
  const uint64_t c60 = 16'666'667, c120 = 8'333'333;
  auto steady = [](int) { return uniform(6.0, 6.6); };
  auto varied = [](int) { return uniform(7.0, 15.5); };
  auto over = [](int) { return uniform(9.0, 17.5); };
  auto slow30 = [](int) { return uniform(0, 1) < 0.03 ? uniform(13.0, 15.5) : uniform(7.0, 8.5); };
  auto slow5 = [](int) { return uniform(0, 1) < 0.2 ? uniform(13.0, 15.5) : uniform(7.0, 8.5); };
  auto turns = [](int i) { return (i / 600) % 2 ? uniform(7.0, 15.5) : uniform(6.0, 6.6); };
  auto hiccup = [](int i) { return i % 100 ? uniform(7.0, 15.5) : 45.0; };
  auto stumble = [](int i) { return i % 12 ? uniform(7.0, 15.5) : 45.0; };
  auto below = [](int) { return uniform(17.0, 24.0); };
  auto light = [](int) { return uniform(3.0, 5.0); };
  auto near = [](int) { return uniform(14.0, 16.6); };
  // fps: what the game must still reach. The other limits are the rule's own numbers plus a margin.
  struct { const char *name; Result r; double fps, unevenMax, holdMax; } cases[] = {
    { "60, steady", run(c60, 0, steady), 59.9, 0.5, 0.6 },
    { "60, varied", run(c60, 0, varied), 59.9, 1.0, 4.0 },
    { "60, varied, some over the cycle", run(c60, 0, over), 57.0, 12.0, 4.0 },
    { "60, a slow frame in 30", run(c60, 0, slow30), 59.9, 7.0, 1.0 },
    { "60, a slow frame in 5", run(c60, 0, slow5), 59.9, 4.0, 6.0 },
    { "60, steady and varied in turn", run(c60, 0, turns), 59.9, 2.0, 2.5 },
    { "60, a 45 ms frame in 100", run(c60, 0, hiccup), 58.0, 5.0, 4.5 },
    { "60, slower than the limit", run(c60, 0, below), 45.0, 100.0, 0.0 },
    { "120, light", run(c120, 0, light), 119.8, 0.5, 1.0 },
    { "60, frame latency 1, steady", run(c60, 1, steady), 59.9, 0.5, 0.6 },
    { "60, frame latency 1, varied", run(c60, 1, varied), 59.9, 1.0, 4.0 },
    { "60, frame latency 1, some over the cycle", run(c60, 1, over), 57.0, 12.0, 4.0 },
    { "60, frame latency 1, near the cycle", run(c60, 1, near), 59.8, 2.0, 0.6 },
    { "60, frame latency 3, steady", run(c60, 3, steady), 59.9, 0.5, 0.6 },
    { "60, frame latency 3, varied", run(c60, 3, varied), 59.9, 1.0, 4.0 },
    { "60, frame latency 3, a slow frame in 30", run(c60, 3, slow30), 59.9, 7.0, 1.0 },
    { "60, frame latency 3, a 45 ms frame in 100", run(c60, 3, hiccup), 58.0, 12.0, 4.5 },
    { "60, frame latency 3, a 45 ms frame in 12", run(c60, 3, stumble), 59.9, 100.0, 4.5 },
    { "60, frame latency 3, some over the cycle", run(c60, 3, over), 57.0, 30.0, 4.0 },
  };
  bool failed = false;
  for (const auto &c : cases) {
    // A frame never waits a cycle, whatever the game did before it.
    const bool ok = c.r.fps >= c.fps && c.r.uneven <= c.unevenMax && c.r.hold <= c.holdMax
      && c.r.longest < double(c60) / MS;
    printf("%-42s %6.1f fps, %5.1f %% uneven, held %4.2f ms on average, %5.2f at most  %s\n",
      c.name, c.r.fps, c.r.uneven, c.r.hold, c.r.longest, ok ? "ok" : "FAIL");
    failed |= !ok;
  }

  // A new limit forgets the old spread: no target until it is measured again.
  gamescope::PacedLatch latch;
  for (int i = 0; i < 64; i++)
    latch.Target(1'000 * MS + i * c60, 990 * MS + i * c60, c60);
  const bool forgets = latch.Target(5'000 * MS, 4'990 * MS, 2 * c60) == 0;
  printf("%-42s %s\n", "a new limit starts over", forgets ? "ok" : "FAIL");
  return failed || !forgets;
}
CPP
${CXX:-c++} -std=c++20 -O1 -o "$work/check" "$work/check.cpp"
"$work/check"
