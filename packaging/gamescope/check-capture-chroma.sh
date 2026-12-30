#!/bin/sh
# Runs the capture's colour arithmetic, cut from a patched gamescope tree, on the CPU in float32.
# Fails when a grey misses the neutral chroma code (128, or 512 at 10 bits), when P010 chroma is
# not the average of light, or when a flat footprint changes its code.
# usage: check-capture-chroma.sh <patched gamescope source>
set -eu
src="$1/src"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

sed -n '/^enum EStreamColorspace/,/^};/p' "$src/rendervulkan.hpp" > "$work/matrix.inc"
# From the first matrix to the last function that picks one.
sed -n '/^static constexpr mat3x4 g_rgb2yuv/,/^PFN_vkGetInstanceProcAddr/p' "$src/rendervulkan.cpp" |
  sed '$d' >> "$work/matrix.inc"
for name in srgbToLinear linearToSrgb nitsToPq pqToNits pqToScRGBEncoding scRGBEncodingToPQ \
  colorspace_blend_tf colorspace_output_tf encodeOutputColor averageChroma; do
  cat "$src/shaders/colorimetry.h" "$src/shaders/composite.h" | sed -n "/^vec3 $name(vec3/,/^}/p"
done > "$work/shader.inc"
grep -q capture_conversion_matrix "$work/matrix.inc" || { echo "no capture matrices in $src" >&2; exit 1; }
grep -q averageChroma "$work/shader.inc" || { echo "no averageChroma in $src/shaders" >&2; exit 1; }

cat > "$work/check.cpp" <<'CPP'
#include <algorithm>
#include <array>
#include <cmath>
#include <cstdio>
#include <sys/types.h>

// The GLSL the shader functions use.
struct bvec3 { bool x, y, z; };
struct vec3 {
  float x, y, z;
  vec3(float v) : x(v), y(v), z(v) {}
  vec3(float x, float y, float z) : x(x), y(y), z(z) {}
  friend vec3 operator+(vec3 a, vec3 b) { return { a.x + b.x, a.y + b.y, a.z + b.z }; }
  friend vec3 operator-(vec3 a, vec3 b) { return { a.x - b.x, a.y - b.y, a.z - b.z }; }
  friend vec3 operator*(vec3 a, vec3 b) { return { a.x * b.x, a.y * b.y, a.z * b.z }; }
  friend vec3 operator/(vec3 a, vec3 b) { return { a.x / b.x, a.y / b.y, a.z / b.z }; }
  friend bool operator==(vec3 a, vec3 b) { return a.x == b.x && a.y == b.y && a.z == b.z; }
  vec3 &operator+=(vec3 b) { return *this = *this + b; }
};
static vec3 pow(vec3 a, vec3 b) { return { std::pow(a.x, b.x), std::pow(a.y, b.y), std::pow(a.z, b.z) }; }
static vec3 max(vec3 a, vec3 b) { return { std::max(a.x, b.x), std::max(a.y, b.y), std::max(a.z, b.z) }; }
static vec3 clamp(vec3 v, vec3 lo, vec3 hi) {
  return { std::clamp(v.x, lo.x, hi.x), std::clamp(v.y, lo.y, hi.y), std::clamp(v.z, lo.z, hi.z) };
}
static bvec3 lessThanEqual(vec3 a, vec3 b) { return { a.x <= b.x, a.y <= b.y, a.z <= b.z }; }
static vec3 mix(vec3 a, vec3 b, bvec3 t) { return { t.x ? b.x : a.x, t.y ? b.y : a.y, t.z ? b.z : a.z }; }
enum { EOTF_Gamma22 = 0, EOTF_PQ = 1 };
static uint c_output_eotf;
#include "shader.inc"

using mat3x4 = std::array<std::array<float, 4>, 3>;
namespace gamescope { template <typename T> using Rc = const T *; }
enum EStreamColorspace : int;
struct CVulkanTexture {
  bool tenBit;
  int colorspace;
  bool isYcbcr10() const { return tenBit; }
  EStreamColorspace streamColorspace() const { return EStreamColorspace(colorspace); }
};
#include "matrix.inc"

static float row(vec3 c, const std::array<float, 4> &m) { return c.x * m[0] + c.y * m[1] + c.z * m[2] + m[3]; }

// The reference curves, in double and written apart from the shader's.
static double light(double code, bool pq) {
  if (!pq)
    return code <= 0.04045 ? code / 12.92 : std::pow((code + 0.055) / 1.055, 2.4);
  const double p = std::pow(code, 32 / 2523.0);
  return std::pow(std::max(p - 3424 / 4096.0, 0.0) / (2413 / 128.0 - 2392 / 128.0 * p), 8192 / 1305.0);
}
static double codeOf(double value, bool pq) {
  double lo = 0, hi = 1;
  for (int i = 0; i < 60; i++)
    (light((lo + hi) / 2, pq) < value ? lo : hi) = (lo + hi) / 2;
  return lo;
}

static bool failed;
static void report(const char *name, double worst, double limit) {
  printf("%-44s %.3f codes off  %s\n", name, worst, worst < limit ? "ok" : "FAIL");
  failed |= !(worst < limit);
}

int main() {
  struct { const char *name; bool tenBit; EStreamColorspace colorspace; } streams[] = {
    { "grey, NV12 BT.709 limited", false, k_EStreamColorspace_BT709 },
    { "grey, NV12 BT.709 full", false, k_EStreamColorspace_BT709_Full },
    { "grey, P010 BT.709 limited", true, k_EStreamColorspace_BT709 },
    { "grey, P010 BT.709 full", true, k_EStreamColorspace_BT709_Full },
    { "grey, P010 BT.2020 limited", true, k_EStreamColorspace_Unknown },
    { "grey, P010 BT.2020 full", true, k_EStreamColorspace_BT2020_Full },
  };
  for (const auto &s : streams) {
    const CVulkanTexture texture = { s.tenBit, s.colorspace };
    const mat3x4 &matrix = capture_conversion_matrix(&texture);
    const float top = s.tenBit ? 1023.0f : 255.0f;
    double worst = 0;
    // The composite's greys: every 8-bit one, and every 10-bit one its texture can hold.
    for (int depth : { 255, 1023 })
      for (int code = 0; code <= depth; code++) {
        vec3 grey(code / float(depth));
        if (!s.tenBit)
          grey = linearToSrgb(srgbToLinear(grey));
        for (int plane : { 1, 2 })
          worst = std::max(worst, std::fabs(double(row(grey, matrix[plane]) * top) - (s.tenBit ? 512 : 128)));
      }
    // Half a code is where the rounding of the store decides.
    report(s.name, worst, 0.25);
  }

  for (bool pq : { true, false }) {
    c_output_eotf = pq ? EOTF_PQ : EOTF_Gamma22;
    double flat = 0, average = 0;
    for (int code = 0; code <= 1023; code++) {
      const vec3 c(code / 1023.0f, (1023 - code) / 1023.0f, 0.0f);
      vec3 same[2] = { c, c };
      const vec3 out = averageChroma(same, same, same);
      flat = std::max({ flat, std::fabs(double(out.x) - c.x), std::fabs(double(out.y) - c.y), std::fabs(double(out.z)) });

      // One lit tap of the six over black: its weight is an eighth, a quarter in the centre column.
      for (int tap = 0; tap < 6; tap++) {
        vec3 taps[3][2] = { { 0.0f, 0.0f }, { 0.0f, 0.0f }, { 0.0f, 0.0f } };
        taps[tap / 2][tap % 2] = vec3(code / 1023.0f);
        const double want = codeOf(light(code / 1023.0, pq) * (tap / 2 == 1 ? 0.25 : 0.125), pq);
        average = std::max(average, std::fabs(averageChroma(taps[0], taps[1], taps[2]).x - want));
      }
    }
    report(pq ? "flat footprint, PQ" : "flat footprint, sRGB", flat * 1023, 1e-9);
    report(pq ? "average of light, PQ" : "average of light, sRGB", average * 1023, 0.1);
  }
  return failed;
}
CPP
${CXX:-c++} -std=c++20 -O1 -o "$work/check" "$work/check.cpp"
"$work/check"
