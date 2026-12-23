/*
 * The learner of pf_hands_learn.h. A hand pose has six unknowns and brings some twenty lights, so enough poses in
 * different places also tell how the cameras stand to each other. Everything is in camera 0's frame, OpenCV axes;
 * neither the head's pose nor a motion sensor is used.
 *
 *   start    Each camera pair alone searches the hands with loose limits: a pair takes its own error into the pose,
 *            where all four together find nothing. The pair that explains most lights carries the hands, and the other
 *            cameras join it one at a time, by a vote on how far their lights are off.
 *   refine   Hands found with the learned rig are added, and every ten the rig is fitted again and checked.
 */

#if defined(__FAST_MATH__) || (defined(__FINITE_MATH_ONLY__) && __FINITE_MATH_ONLY__)
#error "pf_hands_learn tests for NaN: build it without -ffast-math and -ffinite-math-only"
#endif
#ifndef NDEBUG
#error "build pf_hands_learn and vendor/monado with NDEBUG: a failed assert would end the app"
#endif

#include "pf_hands_learn.h"

#include "joint_pose_solver.hpp"
#include "stereo_bootstrap.hpp"

#include <Eigen/Cholesky>
#include <Eigen/Core>
#include <Eigen/Geometry>

#include <algorithm>
#include <array>
#include <cmath>
#include <map>
#include <new>
#include <vector>

using namespace xrt::tracking::constellation;

namespace {

using Vec2 = Eigen::Vector2d;
using Vec3 = Eigen::Vector3d;
using Mat3 = Eigen::Matrix3d;
using Quat = Eigen::Quaterniond;
using Vec6 = Eigen::Matrix<double, 6, 1>;

constexpr int kCameras = 4;
constexpr int kLeds = 17;
//! Two controllers show a camera 34 lights at most. An exposure with more than this in one camera is lamps, and a
//! search among them the costliest there is.
constexpr uint32_t kMaxLights = 60;
constexpr int64_t kTimeLimit = (int64_t)1 << 61;
//! An exposure this far before the last one is a clock that jumped.
constexpr int64_t kJumpNs = 500'000'000;
//! Exposures are taken this far apart until a rig passed, and then, so that the store fills from minutes of play.
constexpr int64_t kEveryNs = 100'000'000;
constexpr int64_t kLaterEveryNs = 400'000'000;
constexpr int64_t kDoneEveryNs = 1'000'000'000;
//! Exposures kept for a start, and how many new ones it takes before the next.
constexpr size_t kWaiting = 80;
constexpr int kFirstNeed = 20;
constexpr int kMostNeed = 40;
//! An exposure with the same number of lights in each camera, give or take one, and their middle within this many
//! pixels of one that waits, says nothing new to a start.
constexpr double kSamePx = 8;
//! Exposures kept for a rig at work while other pieces are done.
constexpr size_t kQueued = 8;
//! A camera has moved when leaving it out alone found hands in this many exposures. The counts are halved every
//! kHiddenHalved exposures, so it takes more than one exposure in 40 to get there. Bad ones are rarer, and a
//! camera turned by a degree hides a hand in more than one in 20.
constexpr int kMoved = 12;
constexpr int kHiddenHalved = 240;
//! A start that ends this close to the rig at work found nothing new.
constexpr double kNewPx = 1.5;
constexpr double kCellM = 0.06;
constexpr int kPerCell = 12;
//! Enough: later poses change the rig by less than it is unsure, and every fit reads all of them.
constexpr size_t kMostPoses = 400;
constexpr size_t kMostCells = 150;
constexpr int kFitEvery = 10;
//! A rig further than this from the one handed out is worth a swap.
constexpr double kWorthPx = 0.25;
//! What the factory's numbers are trusted to, 1 sigma, and how unsure a light's centre is.
constexpr double kPlaceSigmaM = 0.0005;
constexpr double kTurnSigma = 1.0 * M_PI / 180.0;
constexpr double kJoinTurnSigma = 1.5 * M_PI / 180.0;
constexpr double kSizeSigma = 0.005;
constexpr double kLightSigmaPx = 0.35;
constexpr double kHuberPx = 1.0;
constexpr int kRounds = 8;
//! A light faces a camera squarely when the camera is within 53 degrees of its normal.
constexpr double kFacing = 0.6;
//! Steps the searches in one exposure may take: under 6 and 20 ms on an M-series Mac.
constexpr uint64_t kLooseSteps = 1'500'000;
constexpr uint64_t kTightSteps = 12'000'000;
//! A camera left out may have faced this part of the lights the others faced on average.
constexpr double kLeftOut = 0.25;

struct Camera
{
	double k[8]; // fx fy cx cy k1..k4
	Mat3 r;      // in camera 0
	Vec3 t;
	int width, height;
};

using Cameras = std::array<Camera, kCameras>;

struct Sample
{
	int64_t t;
	std::vector<Eigen::Vector2f> lights[kCameras];
};

//! Whether two exposures show the same scene.
bool
same(const Sample &a, const Sample &b)
{
	for (int c = 0; c < kCameras; c++) {
		const size_t n = a.lights[c].size(), m = b.lights[c].size();
		if (std::max(n, m) - std::min(n, m) > 1) {
			return false;
		}
		Eigen::Vector2f p(0, 0), q(0, 0);
		for (const Eigen::Vector2f &x : a.lights[c]) {
			p += x / (float)n;
		}
		for (const Eigen::Vector2f &x : b.lights[c]) {
			q += x / (float)m;
		}
		if (n > 0 && m > 0 && (p - q).norm() > kSamePx) {
			return false;
		}
	}
	return true;
}

struct Match
{
	int camera, led;
	Vec2 px;
};

//! One hand in one exposure.
struct View
{
	int64_t t;
	int hand;
	Mat3 r;
	Vec3 p;
	std::vector<Match> seen;
	std::vector<std::pair<int, Vec2>> rest; // the lights of the cameras not learned yet
};

using Cell = std::array<int, 4>;

struct Limits
{
	float gap_m, distance_m, inlier_m, rms_px, outlier_px, coverage;
	bool wide_gates;
	uint64_t steps;
};

constexpr Limits kLoose{0.008f, 0.006f, 0.010f, 3.0f, 9.0f, 0.6f, true, kLooseSteps};
constexpr Limits kTight{0.004f, 0.004f, 0.005f, 1.0f, 2.0f, 0.7f, false, kTightSteps};

Mat3
turn_by(const Vec3 &w)
{
	const double a = w.norm();
	return a < 1e-12 ? Mat3(Mat3::Identity()) : Eigen::AngleAxisd(a, w / a).toRotationMatrix();
}

Vec3
turn_of(const Mat3 &r)
{
	const Eigen::AngleAxisd a(r);
	return a.angle() * a.axis();
}

Mat3
cross(const Vec3 &v)
{
	Mat3 m;
	m << 0, -v.z(), v.y(), v.z(), 0, -v.x(), -v.y(), v.x(), 0;
	return m;
}

//! Where camera @p c sees a point given in camera 0.
Vec2
project(const Camera &c, const Vec3 &at)
{
	const Vec3 x = c.r.transpose() * (at - c.t);
	const double r = std::max(std::hypot(x.x(), x.y()), 1e-12), a = std::atan2(r, x.z()), b = a * a;
	const double d = a * (1 + b * (c.k[4] + b * (c.k[5] + b * (c.k[6] + b * c.k[7])))) / r;
	return {c.k[0] * d * x.x() + c.k[2], c.k[1] * d * x.y() + c.k[3]};
}

double
median(std::vector<double> &v)
{
	if (v.empty()) {
		return 99.0;
	}
	std::nth_element(v.begin(), v.begin() + v.size() / 2, v.end());
	return v[v.size() / 2];
}

//! The two controllers' lights, OpenCV axes.
struct Model
{
	t_constellation_tracker_led leds[2][kLeds];
	Vec3 place[2][kLeds], normal[2][kLeds];
	t_constellation_tracker_led_model led_model[2];
};

//! Whether light @p i of @p v faces camera @p c squarely, and where it is seen if so.
bool
faces(const Model &m, const Camera &c, const View &v, int i, Vec2 &px)
{
	const Vec3 at = v.r * m.place[v.hand][i] + v.p, to = c.t - at;
	if (to.normalized().dot(v.r * m.normal[v.hand][i]) < kFacing || (c.r.transpose() * -to).z() < 0.05) {
		return false;
	}
	px = project(c, at);
	return true;
}

//! Least squares over the views' poses and, unless @p fixed, over the cameras' turns, places and lens sizes, which
//! the factory's numbers hold. The poses are eliminated first. Returns the median left over, px.
double
fit(const Model &m,
    const Cameras &factory,
    Cameras &g,
    std::vector<View> &views,
    bool fixed,
    double turn_sigma = kTurnSigma)
{
	constexpr int N = 22; // cameras 1 to 3: turn, place; four sizes
	using VecN = Eigen::Matrix<double, N, 1>;
	using MatN = Eigen::Matrix<double, N, N>;
	struct Kept
	{
		Eigen::LLT<Eigen::Matrix<double, 6, 6>> a;
		Eigen::Matrix<double, 6, N> b;
		Vec6 g;
	};
	std::vector<Kept> kept(views.size());
	std::vector<double> left;
	double moved = 1.0;
	for (int round = 0;; round++) {
		const bool last = round == kRounds || moved < 1e-6;
		MatN h = MatN::Zero();
		VecN q = VecN::Zero();
		left.clear();
		for (size_t n = 0; n < views.size(); n++) {
			const View &v = views[n];
			Eigen::Matrix<double, 6, 6> a = Eigen::Matrix<double, 6, 6>::Identity() * 1e-6;
			Kept &k = kept[n];
			k.b.setZero();
			k.g.setZero();
			for (const Match &s : v.seen) {
				const Camera &c = g[s.camera];
				const Vec3 &l = m.place[v.hand][s.led];
				const Vec3 at = v.r * l + v.p;
				const Vec2 off = project(c, at) - s.px;
				left.push_back(off.norm());
				if (last) {
					continue;
				}
				constexpr double e = 1e-6;
				Eigen::Matrix<double, 2, 3> by_point;
				for (int i = 0; i < 3; i++) {
					by_point.col(i) = (project(c, at + e * Vec3::Unit(i)) - s.px - off) / e;
				}
				const double w = std::min(1.0, kHuberPx / std::max(off.norm(), 1e-9)) / (kLightSigmaPx * kLightSigmaPx);
				Eigen::Matrix<double, 2, 6> jp;
				jp << -by_point * v.r * cross(l), by_point;
				a += w * jp.transpose() * jp;
				k.g += w * jp.transpose() * off;
				if (fixed) {
					continue;
				}
				Eigen::Matrix<double, 2, N> jc = Eigen::Matrix<double, 2, N>::Zero();
				if (s.camera > 0) {
					const int o = 6 * (s.camera - 1);
					jc.block<2, 3>(0, o) = by_point * c.r * cross(c.r.transpose() * (at - c.t));
					jc.block<2, 3>(0, o + 3) = -by_point;
				}
				jc.col(18 + s.camera) = s.px + off - Vec2(c.k[2], c.k[3]);
				k.b += w * jp.transpose() * jc;
				h += w * jc.transpose() * jc;
				q += w * jc.transpose() * off;
			}
			k.a.compute(a);
		}
		if (last) {
			return median(left);
		}
		VecN step = VecN::Zero();
		if (!fixed) {
			for (const Kept &k : kept) {
				h -= k.b.transpose() * k.a.solve(k.b);
				q -= k.b.transpose() * k.a.solve(k.g);
			}
			for (int c = 1; c < kCameras; c++) {
				const int o = 6 * (c - 1);
				const double wt = 1 / (turn_sigma * turn_sigma), wp = 1 / (kPlaceSigmaM * kPlaceSigmaM);
				h.diagonal().segment<3>(o).array() += wt;
				q.segment<3>(o) += wt * turn_of(factory[c].r.transpose() * g[c].r);
				h.diagonal().segment<3>(o + 3).array() += wp;
				q.segment<3>(o + 3) += wp * (g[c].t - factory[c].t);
			}
			for (int c = 0; c < kCameras; c++) {
				h(18 + c, 18 + c) += 1 / (kSizeSigma * kSizeSigma);
				q[18 + c] += (g[c].k[0] / factory[c].k[0] - 1) / (kSizeSigma * kSizeSigma);
			}
			step = -Eigen::LDLT<MatN>(h).solve(q);
			if (!step.allFinite()) {
				return 99.0;
			}
			for (int c = 0; c < kCameras; c++) {
				if (c > 0) {
					g[c].r = g[c].r * turn_by(step.segment<3>(6 * (c - 1)));
					g[c].t += step.segment<3>(6 * (c - 1) + 3);
				}
				g[c].k[0] *= 1 + step[18 + c];
				g[c].k[1] *= 1 + step[18 + c];
			}
		}
		moved = step.cwiseAbs().maxCoeff();
		for (size_t n = 0; n < views.size(); n++) {
			const Vec6 d = -kept[n].a.solve(kept[n].g + kept[n].b * step);
			if (d.allFinite()) {
				views[n].r = views[n].r * turn_by(d.head<3>());
				views[n].p += d.tail<3>();
				moved = std::max(moved, d.cwiseAbs().maxCoeff());
			}
		}
	}
}

//! Both hands in one exposure by itself, seen by the cameras in the mask @p with.
std::vector<View>
find(const Model &m, const Cameras &g, const Sample &x, const Limits &l, uint32_t with)
{
	StereoBootstrapParams p;
	p.max_ray_gap_m = p.merge_radius_m = l.gap_m;
	p.distance_tolerance_m = l.distance_m;
	p.inlier_radius_m = l.inlier_m;
	p.refine.camera_dropout = false;
	p.refine.max_rms_px = l.rms_px;
	p.refine.outlier_px = l.outlier_px;
	p.refine.min_coverage = l.coverage;
	p.refine.min_matches = 9;
	if (l.wide_gates) {
		p.refine.gates_px = {16.0f, 12.0f, 8.0f};
	}
	WorkBudget budget;
	budget.left = l.steps;
	p.budget = &budget;

	t_camera_model_params lens[kCameras];
	std::vector<t_blob> blobs[kCameras];
	std::vector<t_constellation_device_id_t> owner[kCameras];
	std::vector<JointSolveCamera> cameras;
	int id[kCameras];
	for (int c = 0; c < kCameras; c++) {
		if ((with >> c & 1) == 0) {
			continue;
		}
		const Camera &k = g[c];
		lens[c].fx = (float)k.k[0];
		lens[c].fy = (float)k.k[1];
		lens[c].cx = (float)k.k[2];
		lens[c].cy = (float)k.k[3];
		lens[c].fisheye = {(float)k.k[4], (float)k.k[5], (float)k.k[6], (float)k.k[7]};
		lens[c].model = T_DISTORTION_FISHEYE_KB4;
		for (const Eigen::Vector2f &px : x.lights[c]) {
			t_blob b{};
			b.center = {px.x(), px.y()};
			b.brightness = 1.0f;
			blobs[c].push_back(b);
		}
		owner[c].assign(blobs[c].size(), XRT_CONSTELLATION_INVALID_DEVICE_ID);
		const Quat q = Quat(k.r).normalized();
		id[cameras.size()] = c;
		cameras.push_back({{{(float)q.x(), (float)q.y(), (float)q.z(), (float)q.w()},
		                    {(float)k.t.x(), (float)k.t.y(), (float)k.t.z()}},
		                   &lens[c], k.width, k.height, blobs[c].data(), (uint32_t)blobs[c].size(), owner[c].data()});
	}

	std::vector<View> out;
	bool done[2] = {false, false};
	for (int turn = 0; turn < 2; turn++) {
		// The better match first: it takes its lights away from the other hand. What is better is Monado's rule, in
		// t_constellation_tracker_joint.cpp.
		int hand = -1;
		JointSolveResult best;
		for (int h = 0; h < 2; h++) {
			StereoBootstrapResult r;
			if (done[h] || !stereo_bootstrap(cameras, m.led_model[h], p, r)) {
				continue;
			}
			const JointSolveResult &n = r.refined;
			if (hand < 0 || n.matches > best.matches + 2 || (n.matches + 2 >= best.matches && n.rms_px < best.rms_px)) {
				hand = h;
				best = n;
			}
		}
		if (hand < 0) {
			break;
		}
		done[hand] = true;
		const xrt_pose &w = best.Tcv_world_device;
		View v{x.t, hand,
		       Quat(w.orientation.w, w.orientation.x, w.orientation.y, w.orientation.z).normalized().toRotationMatrix(),
		       {w.position.x, w.position.y, w.position.z}, {}, {}};
		if (!v.r.allFinite() || !v.p.allFinite()) {
			continue;
		}
		for (const JointSolveMatch &n : best.correspondences) {
			const int c = id[n.camera];
			owner[c][n.blob] = (t_constellation_device_id_t)hand;
			v.seen.push_back({c, (int)n.led, x.lights[c][n.blob].cast<double>()});
		}
		for (int c = 0; c < kCameras; c++) {
			for (size_t i = 0; (with >> c & 1) == 0 && i < x.lights[c].size(); i++) {
				v.rest.emplace_back(c, x.lights[c][i].cast<double>());
			}
		}
		out.push_back(std::move(v));
	}
	return out;
}

//! Names the lights of camera @p k by the hands the other cameras placed. Each light expected there and each light
//! seen vote for the shift between them; at the winning shift each expected light takes the one near it. Returns the
//! part of the expected lights that was named, 0 if there are fewer than 24 of them.
double
name_lights(const Model &m, const Cameras &g, int k, std::vector<View> &views)
{
	constexpr double kReach = 44, kBin = 4, kNear = 7;
	constexpr int kBins = 23;
	struct Expected
	{
		View *v;
		int led;
		Vec2 at;
	};
	std::vector<Expected> expected;
	std::vector<int> votes(kBins * kBins, 0);
	for (View &v : views) {
		const bool any = std::any_of(v.rest.begin(), v.rest.end(), [k](const auto &r) { return r.first == k; });
		for (int i = 0; any && i < kLeds; i++) {
			Vec2 at;
			if (!faces(m, g[k], v, i, at) || (at.array() < -20).any() || at.x() > g[k].width + 20 ||
			    at.y() > g[k].height + 20) {
				continue;
			}
			expected.push_back({&v, i, at});
			for (const auto &[c, px] : v.rest) {
				const Vec2 b = (px - at + Vec2(kReach, kReach)) / kBin;
				if (c == k && (b.array() >= 0).all() && (b.array() < kBins).all()) {
					votes[(int)b.y() * kBins + (int)b.x()]++;
				}
			}
		}
	}
	if (expected.size() < 20) {
		return 0;
	}
	int best = -1;
	Vec2 shift(0, 0);
	for (int y = 1; y + 1 < kBins; y++) {
		for (int x = 1; x + 1 < kBins; x++) {
			int s = 0;
			for (int o = 0; o < 9; o++) {
				s += votes[(y + o / 3 - 1) * kBins + x + o % 3 - 1];
			}
			if (s > best) {
				best = s;
				shift = Vec2(x + 0.5, y + 0.5) * kBin - Vec2(kReach, kReach);
			}
		}
	}
	for (int pass = 0; pass < 5; pass++) { // from the winning bins to the middle of the heap
		Vec2 sum(0, 0);
		int n = 0;
		for (const Expected &e : expected) {
			for (const auto &[c, px] : e.v->rest) {
				const Vec2 d = px - e.at;
				if (c == k && (d - shift).norm() < 6) {
					sum += d;
					n++;
				}
			}
		}
		if (n > 0) {
			shift = sum / n;
		}
	}
	int named = 0;
	for (const Expected &e : expected) {
		double near = kNear, next = 1e9;
		Vec2 at(0, 0);
		for (const auto &[c, px] : e.v->rest) {
			const double d = (px - e.at - shift).norm();
			if (c == k && d < near) {
				next = near;
				near = d;
				at = px;
			} else if (c == k) {
				next = std::min(next, d);
			}
		}
		if (near < kNear && next > 1.5 * near) {
			e.v->seen.push_back({k, e.led, at});
			named++;
		}
	}
	return named < 24 ? 0 : (double)named / (double)expected.size();
}

//! How far two rigs differ, px: points 0.25 to 0.6 m in front of camera 0, the worst camera's rms.
double
apart(const Cameras &a, const Cameras &b, uint32_t with)
{
	double worst = 0;
	for (int c = 0; c < kCameras; c++) {
		double sum = 0;
		int n = 0;
		for (int i = 0; (with >> c & 1) != 0 && i < 75; i++) {
			const double z = std::array{0.25, 0.4, 0.6}[i / 25];
			const Vec3 at(0.4 * (i % 5 - 2) * z, 0.4 * (i / 5 % 5 - 2) * z, z), in = a[c].r.transpose() * (at - a[c].t);
			if (in.z() >= 0.1 && in.head<2>().norm() <= 1.7 * in.z()) {
				sum += (project(a[c], at) - project(b[c], at)).squaredNorm();
				n++;
			}
		}
		worst = std::max(worst, std::sqrt(sum / std::max(1, n)));
	}
	return worst;
}

struct Share
{
	uint32_t matched[kCameras]{}, faced[kCameras]{}, both[kCameras]{};

	double
	of(int c) const
	{
		return faced[c] > 0 ? (double)both[c] / faced[c] : 0.0;
	}
};

Share
explain(const Model &m, const Cameras &g, const std::vector<View> &views)
{
	Share s;
	for (const View &v : views) {
		bool has[kCameras][kLeds] = {};
		for (const Match &x : v.seen) {
			has[x.camera][x.led] = true;
			s.matched[x.camera]++;
		}
		for (int c = 0; c < kCameras; c++) {
			// The corners of the picture are dark: count inside a circle a little smaller than it.
			const Vec2 middle(g[c].width / 2.0, g[c].height / 2.0);
			for (int i = 0; i < kLeds; i++) {
				Vec2 px;
				if (faces(m, g[c], v, i, px) && (px - middle).norm() < 0.885 * middle.minCoeff()) {
					s.faced[c]++;
					s.both[c] += has[c][i];
				}
			}
		}
	}
	return s;
}

//! What tells a camera from the factory's: degrees, millimetres, and the part its lens size is of the factory's.
struct Change
{
	float turned_deg, moved_mm, size;

	Change(const Camera &factory, const Camera &c)
	    : turned_deg((float)(turn_of(factory.r.transpose() * c.r).norm() * 180.0 / M_PI)),
	      moved_mm((float)(1000 * (c.t - factory.t).norm())), size((float)(c.k[0] / factory.k[0]))
	{}

	bool
	in_range() const
	{
		return turned_deg < 5 && moved_mm < 6 && std::fabs(size - 1) < 0.03f;
	}
};

int
bits(uint32_t m)
{
	return (int)((m & 1) + (m >> 1 & 1) + (m >> 2 & 1) + (m >> 3 & 1));
}

constexpr uint32_t kPairs[6] = {0b0011, 0b1100, 0b0101, 0b1010, 0b0110, 0b1001};

enum class Stage
{
	Rest,      // nothing is due but what waits
	PairFind,  // start: a pair searches the hands in each exposure
	PairFit,   //        its own error is fitted away
	PairCount, //        and it counts the lights it explains
	JoinFind,  //        the cameras joined so far find the hands again
	Joined,    //        after Join: the camera that fits best joins
	AllFind,   //        all exposures again with the limits of a good rig
	AllFit,
	Without, // refine: hands were not found: would they be without one camera?
	Join,  // both: a pass that may join one of the cameras left out
	Refit, // refine: all poses
	HalfA, //         one half alone
	HalfB, //         the other alone, and how far they differ
	Judge, //         the half not learned from, and the checks
};

} // namespace

struct pf_hands_learn
{
	Model model;
	Cameras factory;
	pf_camera given[kCameras]; // the factory's, as given
	uint32_t ignored{0};

	int64_t last{0}, next{0};
	bool have_last{false}, jumped{false};
	int offered{0}, fresh{0}, need{kFirstNeed};
	std::vector<Sample> waiting; // for a start: exposures the rig at work, if any, could not place
	std::vector<Sample> queue;   // for the rig at work

	Stage stage{Stage::Rest};
	bool refining{false};
	std::vector<Sample> samples; // what the start works on
	size_t at{0};
	int pair{0}, pass{0};
	size_t explained{0}, most{0}; // lights, by the pair at work and by the best one
	uint32_t best_with{0}, with{0};
	Cameras rig, best;
	std::vector<View> views, half[2];
	Cameras half_rig[2];
	std::map<Cell, int> cells;
	int bad{0}, grown{0}, missed{0}, found{0}, looked{0};
	int hidden[kCameras]{}; // hands found only without that camera, of late

	//! The camera Join tries, and the best of those tried in a start.
	struct
	{
		int camera{0}, pass{0}, best{-1};
		double part{0};
		Cameras turned, joined;
	} joining;

	//! The rig at work while a start looks for another.
	struct
	{
		Cameras rig;
		uint32_t with{0};
		std::vector<View> views;
		std::map<Cell, int> cells;
	} kept;

	Cameras passed;
	pf_hands_learned out{};

	bool
	holds(uint32_t check) const
	{
		return (ignored & check) == 0;
	}

	bool
	due() const
	{
		return stage != Stage::Rest || !queue.empty() || start_due();
	}

	//! Without a rig, or when the one at work places hardly a hand.
	bool
	start_due() const
	{
		return fresh >= need && (!refining || missed > 2 * found);
	}

	//! Keeps an exposure for a start, if it shows a new scene. A full store loses one of its older half: the start
	//! wants different places, old and new.
	void
	wait(Sample &&x)
	{
		if (std::any_of(waiting.begin(), waiting.end(), [&](const Sample &o) { return same(o, x); })) {
			return;
		}
		offered++;
		if (waiting.size() >= kWaiting) {
			waiting.erase(waiting.begin() + offered % (kWaiting / 2));
		}
		waiting.push_back(std::move(x));
		fresh++;
	}

	static Cell
	cell(const View &v)
	{
		const auto of = [](double x) { return (int)std::floor(std::clamp(x / kCellM, -1e6, 1e6)); };
		return {v.hand, of(v.p.x()), of(v.p.y()), of(v.p.z())};
	}

	//! Keeps the poses that tell something new. A full store gives up one from its fullest cell.
	bool
	keep(std::vector<View> &&found_views)
	{
		bool any = false;
		for (View &v : found_views) {
			const Cell c = cell(v);
			const auto here = cells.find(c);
			if (here != cells.end() && here->second >= kPerCell) {
				continue;
			}
			if (views.size() >= kMostPoses) {
				const auto fullest = std::max_element(cells.begin(), cells.end(),
				                                      [](const auto &a, const auto &b) { return a.second < b.second; });
				if (fullest == cells.end() || (here != cells.end() && here->second >= fullest->second - 1)) {
					continue;
				}
				const Cell full = fullest->first;
				const auto old = std::find_if(views.begin(), views.end(), [&](const View &o) { return cell(o) == full; });
				if (old == views.end()) {
					continue;
				}
				views.erase(old);
				if (--fullest->second == 0) {
					cells.erase(fullest);
				}
			}
			cells[c]++;
			views.push_back(std::move(v));
			any = true;
		}
		return any;
	}

	//! Drops the rig at work and all its poses.
	void
	begin_again()
	{
		refining = false;
		bad = grown = missed = found = looked = fresh = 0;
		std::fill(hidden, hidden + kCameras, 0);
		need = kFirstNeed;
		waiting.clear();
		queue.clear();
		views.clear();
		cells.clear();
		kept.with = 0;
		stage = Stage::Rest;
		out.done = false;
		out.stale = out.learned != 0;
	}

	//! Drops the work in hand and all poses. What was handed out stays as it was, `stale` too. The rig in it goes on
	//! collecting poses; without one, or with a stale one, a start is next.
	void
	no_memory()
	{
		const bool stale = out.stale;
		samples.clear();
		begin_again();
		out.stale = stale;
		if (out.learned != 0 && !stale) {
			rig = passed;
			with = out.learned;
			refining = true;
		}
	}

	//! Ends a start that led nowhere: the rig at work, if there was one, goes on.
	void
	start_failed()
	{
		need = std::min(kMostNeed, need * 2);
		samples.clear();
		views.clear();
		cells.clear();
		stage = Stage::Rest;
		if (kept.with != 0) {
			rig = kept.rig;
			with = kept.with;
			views = std::move(kept.views);
			cells = std::move(kept.cells);
			kept.with = 0;
			refining = true;
			missed = found = 0;
		}
	}

	void
	piece()
	{
		switch (stage) {
		case Stage::Rest: rest(); break;
		case Stage::PairFind:
			for (View &v : find(model, factory, samples[at], kLoose, kPairs[pair])) {
				views.push_back(std::move(v));
			}
			if (++at == samples.size()) {
				at = 0;
				stage = views.size() < 8 ? next_pair() : Stage::PairFit;
			}
			break;
		case Stage::PairFit:
			rig = factory;
			fit(model, factory, rig, views, false);
			explained = 0;
			stage = Stage::PairCount;
			break;
		case Stage::PairCount:
			for (const View &v : find(model, rig, samples[at], kTight, kPairs[pair])) {
				explained += v.seen.size();
			}
			if (++at == samples.size()) {
				if (explained > most) {
					most = explained;
					best = rig;
					best_with = kPairs[pair];
				}
				stage = next_pair();
			}
			break;
		case Stage::JoinFind:
			for (View &v : find(model, rig, samples[at], kTight, with)) {
				views.push_back(std::move(v));
			}
			if (++at == samples.size()) {
				stage = Stage::Joined;
				if (views.size() >= 8) {
					try_from(0);
				}
			}
			break;
		case Stage::Joined: join_one(); break;
		case Stage::Join: join_pass(); break;
		case Stage::AllFind:
			keep(find(model, rig, samples[at], kTight, with));
			if (++at == samples.size()) {
				stage = Stage::AllFit;
			}
			break;
		case Stage::AllFit: all_fit(); break;
		case Stage::Without: leave_out(); break;
		case Stage::Refit: refit(); break;
		case Stage::HalfA:
			half_rig[0] = rig;
			fit(model, factory, half_rig[0], half[0], false);
			stage = Stage::HalfB;
			break;
		case Stage::HalfB:
			half_rig[1] = rig;
			fit(model, factory, half_rig[1], half[1], false);
			out.halves_px = (float)apart(half_rig[0], half_rig[1], with);
			stage = Stage::Judge;
			break;
		case Stage::Judge:
			out.unseen_px = (float)fit(model, factory, half_rig[0], half[1], true);
			judge();
			break;
		}
		if ((ignored & PF_LEARN_NO_MEMORY) != 0) {
			ignored &= ~PF_LEARN_NO_MEMORY;
			throw std::bad_alloc();
		}
	}

	void
	rest()
	{
		if (!queue.empty()) {
			const Sample x = std::move(queue.front());
			queue.erase(queue.begin());
			use(x);
		} else if (start_due()) {
			if (refining) {
				kept.rig = rig;
				kept.with = with;
				kept.views = std::move(views);
				kept.cells = std::move(cells);
				refining = false;
			}
			fresh = 0;
			out.starts++;
			samples = waiting;
			views.clear();
			cells.clear();
			at = most = 0;
			pair = 0;
			best_with = 0;
			stage = Stage::PairFind;
		}
	}

	//! Looks for hands with the rig at work.
	void
	use(const Sample &x)
	{
		std::vector<View> v = find(model, rig, x, kTight, with);
		(v.empty() ? missed : found)++;
		if (missed + found >= 60) {
			missed /= 2;
			found /= 2;
		}
		if (++looked >= kHiddenHalved) {
			looked = 0;
			for (int &h : hidden) {
				h /= 2;
			}
		}
		if (v.empty()) {
			wait(Sample(x));
			if (out.learned != 0 && !out.stale) {
				samples = {x};
				at = 0;
				stage = Stage::Without;
			}
			return;
		}
		if (keep(std::move(v)) && ++grown >= kFitEvery) {
			grown = 0;
			try_from(0); // a camera left out joins as soon as it has seen enough
		}
	}

	//! A camera that has moved hides the hands it sees: they are found as soon as it is left out.
	void
	leave_out()
	{
		if ((with >> at & 1) != 0 && !find(model, rig, samples[0], kTight, with & ~(1u << at)).empty()) {
			hidden[at]++;
		}
		if (++at < kCameras) {
			return;
		}
		samples.clear();
		stage = Stage::Rest;
		const int most_hidden = *std::max_element(hidden, hidden + kCameras);
		const int all = hidden[0] + hidden[1] + hidden[2] + hidden[3];
		if (most_hidden >= kMoved && 4 * most_hidden > 3 * all) {
			begin_again();
		}
	}

	Stage
	next_pair()
	{
		views.clear();
		at = 0;
		if (++pair < 6) {
			return Stage::PairFind;
		}
		if (best_with == 0) {
			start_failed();
			return stage;
		}
		rig = best;
		with = best_with;
		return Stage::JoinFind;
	}

	//! Goes on to the first camera left out from @p c on, or past Join if there is none.
	void
	try_from(int c)
	{
		if (c == 0) {
			joining.part = 0;
			joining.best = -1;
		}
		while (c < kCameras && (with >> c & 1) != 0) {
			c++;
		}
		joining.camera = c;
		joining.pass = 0;
		joining.turned = rig;
		stage = c < kCameras ? Stage::Join : refining ? Stage::Refit : Stage::Joined;
	}

	//! One pass to join a camera, up to its turn: the shift is not the same all over the picture, so a part of the
	//! lights turns the camera, and then more are found.
	void
	join_pass()
	{
		const int c = joining.camera;
		std::vector<View> named = views;
		const double part = name_lights(model, joining.turned, c, named);
		if (part >= 0.3) {
			fit(model, factory, joining.turned, named, false, kJoinTurnSigma);
			if (part < 0.6 && ++joining.pass < 3) {
				return;
			}
		}
		if (part >= 0.6 && refining) {
			rig = joining.turned;
			views = std::move(named);
			with |= 1u << c;
		} else if (part >= 0.6 && part > joining.part) {
			joining.part = part;
			joining.best = c;
			joining.joined = joining.turned;
		}
		try_from(c + 1);
	}

	void
	join_one()
	{
		const int camera = views.size() < 8 ? -1 : joining.best;
		if (views.size() < 8 || (camera < 0 && bits(with) < 3)) {
			start_failed();
			return;
		}
		if (camera >= 0) {
			with |= 1u << camera;
			rig = joining.joined;
		}
		views.clear();
		cells.clear();
		at = 0;
		pass = 0;
		stage = camera >= 0 && bits(with) < kCameras ? Stage::JoinFind : Stage::AllFind;
	}

	void
	all_fit()
	{
		if (views.size() < 15) {
			start_failed();
			return;
		}
		if (pass < 3) {
			fit(model, factory, rig, views, false);
			views.clear();
			cells.clear();
			at = 0;
			pass++;
			stage = Stage::AllFind;
			return;
		}
		const Share s = explain(model, rig, views);
		for (int c = 0; c < kCameras; c++) {
			if ((with >> c & 1) != 0 && (s.matched[c] < 20 || s.of(c) < 0.8) && holds(PF_LEARN_EXPLAINED)) {
				out.refused = PF_LEARN_EXPLAINED;
				start_failed();
				return;
			}
		}
		if (kept.with != 0 && apart(rig, kept.rig, with & kept.with) < kNewPx) {
			start_failed();
			return;
		}
		// Only a new version ends `stale`: a start may land on the rig handed out.
		out.stale = out.stale || (out.learned != 0 && apart(rig, passed, with & out.learned) > kNewPx);
		out.done = false;
		kept.with = 0;
		refining = true;
		need = kFirstNeed;
		bad = grown = missed = found = looked = fresh = 0;
		std::fill(hidden, hidden + kCameras, 0);
		samples.clear();
		waiting.clear();
		try_from(0);
	}

	void
	refit()
	{
		out.left_px = (float)fit(model, factory, rig, views, false);
		cells.clear();
		for (const View &v : views) {
			cells[cell(v)]++;
		}
		for (std::vector<View> &h : half) {
			h.clear();
		}
		for (const View &v : views) {
			half[v.t / 1'000'000'000 & 1].push_back(v);
		}
		out.fits++;
		out.halves_px = out.unseen_px = 99.0f;
		if (half[0].size() < 10 || half[1].size() < 10) {
			judge();
			return;
		}
		stage = Stage::HalfA;
	}

	void
	judge()
	{
		stage = Stage::Rest;
		const Share s = explain(model, rig, views), h[2] = {explain(model, rig, half[0]), explain(model, rig, half[1])};
		uint32_t refused = 0;
		const auto check = [&](bool ok, uint32_t bit) { refused |= ok ? 0 : bit; };
		check(views.size() >= 40 && cells.size() >= 8, PF_LEARN_POSES);
		check(out.halves_px < 0.35f, PF_LEARN_HALVES);
		check(out.unseen_px < 0.4f, PF_LEARN_UNSEEN);
		check(bits(with) >= 3, PF_LEARN_CAMERAS);
		uint32_t faced = 0;
		for (int c = 0; c < kCameras; c++) {
			faced += (with >> c & 1) != 0 ? s.faced[c] : 0;
		}
		bool lost = false;
		for (int c = 0; c < kCameras; c++) {
			const Change change(factory[c], rig[c]);
			out.lights[c] = s.matched[c];
			out.faced[c] = s.faced[c];
			out.explained[c] = (float)s.of(c);
			out.turned_deg[c] = change.turned_deg;
			out.moved_mm[c] = change.moved_mm;
			out.size[c] = change.size;
			if ((with >> c & 1) == 0) {
				check(s.faced[c] < kLeftOut * faced / bits(with), PF_LEARN_CAMERAS);
				continue;
			}
			check(h[0].matched[c] >= 40 && h[1].matched[c] >= 40, PF_LEARN_LIGHTS);
			check(s.of(c) >= 0.8, PF_LEARN_EXPLAINED);
			check(change.in_range(), PF_LEARN_RANGE);
			lost |= s.of(c) < 0.6;
		}
		out.refused = refused;
		out.poses = (uint32_t)views.size();
		out.cells = (uint32_t)cells.size();
		if ((refused & ~ignored) != 0) {
			if (out.learned != 0 && !out.stale) {
				go_back();
			} else if (++bad >= 12 || (lost && bad >= 3)) {
				begin_again(); // a rig that settled in a wrong place does not leave it by itself
			}
			return;
		}
		bad = 0;
		const bool full = views.size() >= kMostPoses && cells.size() >= kMostCells;
		// The known rig may come from hours of play. A minute's poses fit better where they are, and worse elsewhere.
		const bool better = (out.version > 0 || full) && apart(rig, passed, with) > kWorthPx;
		if (out.learned == 0 || out.stale || with != out.learned || better) {
			hand_out();
		}
		out.done = full && with == 0b1111;
	}

	//! Starts from a rig learned before. A lens differs from the factory's in its size alone. A rig the checks would
	//! refuse for its range is none.
	void
	take_known(const Cameras &known)
	{
		bool usable = bits(with) >= 3;
		for (int c = 0; c < kCameras; c++) {
			if ((with >> c & 1) != 0) {
				rig[c].r = known[c].r;
				rig[c].t = known[c].t;
				rig[c].k[1] *= known[c].k[0] / rig[c].k[0];
				rig[c].k[0] = known[c].k[0];
				usable = usable && Change(factory[c], rig[c]).in_range();
			}
		}
		if (usable) {
			refining = true;
			set_out();
		} else {
			rig = factory;
			with = 0;
		}
	}

	//! The rig that passed, or the known one, stays at work: a fit over few poses can be far worse.
	void
	go_back()
	{
		rig = passed;
		with = out.learned;
		for (View &v : views) {
			v.seen.erase(std::remove_if(v.seen.begin(), v.seen.end(),
			                            [this](const Match &m) { return (with >> m.camera & 1) == 0; }),
			             v.seen.end());
		}
	}

	void
	hand_out()
	{
		out.version++;
		out.stale = false;
		set_out();
	}

	//! Makes the rig at work the one in the result.
	void
	set_out()
	{
		passed = rig;
		out.learned = with;
		const auto &o = given[0].in_head;
		const Quat q0 = Quat(o.orientation[3], o.orientation[0], o.orientation[1], o.orientation[2]).normalized();
		const Mat3 flip = Vec3(1, -1, -1).asDiagonal();
		for (int c = 0; c < kCameras; c++) {
			pf_camera &k = out.cameras[c];
			k = given[c];
			if ((with >> c & 1) == 0) {
				k.width = k.height = 1;
				continue;
			}
			k.fx = (float)rig[c].k[0];
			k.fy = (float)rig[c].k[1];
			const Quat q = q0 * Quat(Mat3(flip * rig[c].r * flip));
			const Vec3 p = q0 * (flip * rig[c].t) + Vec3(o.position[0], o.position[1], o.position[2]);
			for (int i = 0; i < 3; i++) {
				k.in_head.position[i] = (float)p[i];
			}
			for (int i = 0; i < 4; i++) {
				k.in_head.orientation[i] = (float)q.normalized().coeffs()[i];
			}
		}
	}
};

namespace {

//! The cameras in camera 0's frame, OpenCV axes; false for numbers a camera cannot have. @p with: a picture of one
//! pixel marks a camera that is not learned.
bool
read_cameras(const pf_camera in[kCameras], Cameras &out, uint32_t &with)
{
	const Mat3 flip = Vec3(1, -1, -1).asDiagonal();
	Mat3 r[kCameras];
	Vec3 t[kCameras];
	with = 0;
	for (int c = 0; c < kCameras; c++) {
		const pf_camera &k = in[c];
		const float v[15] = {k.fx, k.fy, k.cx, k.cy, k.kb4[0], k.kb4[1], k.kb4[2], k.kb4[3],
		                     k.in_head.position[0], k.in_head.position[1], k.in_head.position[2],
		                     k.in_head.orientation[0], k.in_head.orientation[1], k.in_head.orientation[2],
		                     k.in_head.orientation[3]};
		if (!std::all_of(v, v + 15, [](float x) { return std::isfinite(x) && std::fabs(x) < 1e5f; }) || k.fx < 1.0f ||
		    k.fy < 1.0f || k.width < 1 || k.height < 1 || k.width > 16384 || k.height > 16384) {
			return false;
		}
		const Quat q(v[14], v[11], v[12], v[13]);
		if (std::fabs(q.norm() - 1.0) > 0.01) {
			return false;
		}
		std::copy(v, v + 8, out[c].k);
		out[c].width = k.width;
		out[c].height = k.height;
		r[c] = q.normalized().toRotationMatrix();
		t[c] = Vec3(v[8], v[9], v[10]);
		with |= k.width > 1 ? 1u << c : 0u;
	}
	for (int c = 0; c < kCameras; c++) {
		out[c].r = flip * r[0].transpose() * r[c] * flip;
		out[c].t = flip * (r[0].transpose() * (t[c] - t[0]));
	}
	return true;
}

bool
read_controller(const pf_controller &in, int hand, Model &m)
{
	if (!std::isfinite(in.led_visibility) || in.led_visibility <= 0.0f || in.led_visibility > 3.14159265f) {
		return false;
	}
	for (int i = 0; i < kLeds; i++) {
		const pf_led &l = in.leds[i];
		const Vec3 p(l.position[0], -l.position[1], -l.position[2]), n(l.normal[0], -l.normal[1], -l.normal[2]);
		if (!p.allFinite() || !n.allFinite() || p.norm() > 1.0 || std::fabs(n.norm() - 1.0) > 0.01) {
			return false;
		}
		m.place[hand][i] = p;
		m.normal[hand][i] = n;
		t_constellation_tracker_led &o = m.leds[hand][i];
		o.position = {(float)p.x(), (float)p.y(), (float)p.z()};
		o.normal = {(float)n.x(), (float)n.y(), (float)n.z()};
		o.visibility_angle = in.led_visibility;
		o.id = i;
	}
	m.led_model[hand].leds = m.leds[hand];
	m.led_model[hand].led_count = kLeds;
	m.led_model[hand].compute_led_visibility = nullptr;
	return true;
}

} // namespace

extern "C" pf_hands_learn *
pf_hands_learn_new(const pf_camera factory[4],
                   const pf_camera known[4],
                   const pf_controller *left,
                   const pf_controller *right)
{
	if (factory == nullptr || left == nullptr || right == nullptr) {
		return nullptr;
	}
	pf_hands_learn *l = nullptr;
	try {
		l = new pf_hands_learn();
		uint32_t all = 0;
		if (read_cameras(factory, l->factory, all) && all == 0b1111 && read_controller(*left, 0, l->model) &&
		    read_controller(*right, 1, l->model)) {
			std::copy(factory, factory + kCameras, l->given);
			std::copy(factory, factory + kCameras, l->out.cameras);
			l->rig = l->factory;
			if (known == nullptr) {
				return l;
			}
			Cameras old;
			if (read_cameras(known, old, l->with)) {
				l->take_known(old);
				return l;
			}
		}
	} catch (...) {
	}
	delete l;
	return nullptr;
}

extern "C" void
pf_hands_learn_free(pf_hands_learn *l)
{
	delete l;
}

extern "C" bool
pf_hands_learn_add(pf_hands_learn *l, int64_t t_ns, const pf_light *const lights[4], const uint32_t count[4])
{
	if (l == nullptr || lights == nullptr || count == nullptr) {
		return false;
	}
	if (t_ns < -kTimeLimit || t_ns > kTimeLimit) {
		return l->due();
	}
	if (l->have_last && t_ns <= l->last) {
		if (l->last - t_ns <= kJumpNs || !l->jumped) {
			l->jumped = l->last - t_ns > kJumpNs;
			return l->due();
		}
		l->next = t_ns;
	}
	l->jumped = false;
	l->have_last = true;
	l->last = t_ns;
	if (t_ns < l->next) {
		return l->due();
	}
	try {
		Sample x;
		x.t = t_ns;
		size_t all = 0;
		int cameras = 0;
		for (int c = 0; c < kCameras; c++) {
			const uint32_t n = lights[c] == nullptr ? 0 : count[c];
			if (n > kMaxLights) {
				return l->due();
			}
			for (uint32_t i = 0; i < n; i++) {
				const pf_light p = lights[c][i];
				if (p.x >= 0.0f && p.y >= 0.0f && p.x <= (float)l->factory[c].width && p.y <= (float)l->factory[c].height) {
					x.lights[c].emplace_back(p.x, p.y);
				}
			}
			all += x.lights[c].size();
			cameras += x.lights[c].size() >= 4;
		}
		if (all < 9 || cameras < 2) {
			return l->due();
		}
		l->next = t_ns + (l->out.done ? kDoneEveryNs : l->out.learned != 0 && !l->out.stale ? kLaterEveryNs : kEveryNs);
		if (l->refining) {
			if (l->queue.size() < kQueued) {
				l->queue.push_back(std::move(x));
			}
		} else {
			l->wait(std::move(x));
		}
	} catch (...) {
	}
	return l->due();
}

extern "C" bool
pf_hands_learn_work(pf_hands_learn *l)
{
	if (l == nullptr) {
		return false;
	}
	try {
		l->piece();
	} catch (...) {
		l->no_memory();
	}
	return l->due();
}

extern "C" bool
pf_hands_learn_result(const pf_hands_learn *l, pf_hands_learned *out)
{
	if (l == nullptr || out == nullptr) {
		return false;
	}
	*out = l->out;
	return out->version > 0;
}

extern "C" void
pf_hands_learn_ignore(pf_hands_learn *l, uint32_t checks)
{
	if (l != nullptr) {
		l->ignored = checks;
	}
}
