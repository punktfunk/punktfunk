// The solver that places the two PS VR2 Sense controllers: pf_hands.h around the pieces of Monado in vendor/monado,
// which find a controller's lights in the camera pictures and fuse the poses with its motion sensor. This file
// prepares the motion reports, holds each pose until motion covers it, and keeps bad input and exceptions out.

#if defined(__FAST_MATH__) || (defined(__FINITE_MATH_ONLY__) && __FINITE_MATH_ONLY__)
#error "pf_hands tests for NaN: build it without -ffast-math and -ffinite-math-only"
#endif
#ifndef NDEBUG
#error "build pf_hands and vendor/monado with NDEBUG: a failed assert would end the app"
#endif

#include "pf_hands.h"

#include "t_constellation_tracker_internal.hpp"
#include "t_imu_optical_filter.h"

#include <Eigen/Core>
#include <Eigen/Geometry>

#include <algorithm>
#include <cmath>
#include <new>
#include <utility>

using xrt::tracking::constellation::Refused;
using xrt::tracking::constellation::WorkBudget;

namespace {

using Vec3 = Eigen::Vector3d;
using Quat = Eigen::Quaterniond;

constexpr int kSides = 2;
constexpr int kCameras = 4;
constexpr int kLeds = 17;
constexpr uint32_t kMaxLights = XRT_CONSTELLATION_MAX_BLOBS_PER_FRAME;
//! Motion reports are joined by straight lines with a point about every 4 ms.
constexpr double kStepS = 0.004;
//! Times are taken within +-2^61 ns (73 years), so that every difference of two fits in 64 bits.
constexpr int64_t kTimeLimit = (int64_t)1 << 61;
//! A report this far from the one before, either way, restarts its hand (500 ms).
constexpr int64_t kRestartNs = 500'000'000;
//! A report closer than this to the one before is dropped: its change of turn rate would be noise (1 ms).
constexpr int64_t kMinReportNs = 1'000'000;
//! A pose may be asked this far after the newest motion report; the flags count from it too (250 ms).
constexpr int64_t kAskFarNs = 250'000'000;
constexpr double kAskFarS = 0.25;
//! The place counts as known this long after the newest pose from the lights (the filter's position_valid_ns).
constexpr int64_t kPlaceValidNs = 300'000'000;
//! The controller's own turn is carried at most this far from a report, ns.
constexpr int64_t kOwnTurnNs = 40'000'000;
//! The same where only its down is asked, ns: a controller at rest stays checked while a few reports are lost.
constexpr int64_t kDownNs = 100'000'000;
//! Poses waiting for a motion report. Only a hand whose reports stop while its lights are solved fills this.
constexpr int kWaiting = 64;
//! Controller turns kept by exposure, for the tracker's look back (at most 200 ms) at 60 exposures a second.
constexpr int kTurns = 16;
//! Raw reports kept for the controller's own turn at an exposure.
constexpr int kReports = 16;
//! Work of one exposure's first-pose searches, in steps: 17 % above the heaviest exposure recorded in play (10.3
//! million). A cloud of 250 lights a camera stops at it after about 11 ms on an M-series Mac.
constexpr uint64_t kBudgetSteps = 12'000'000;
//! A quaternion further than this from unit length is refused (or, a turn on a report, not used).
constexpr double kUnitTolerance = 0.01;
//! Closer than this to unit length a quaternion is used as given, so a float-rounded one keeps its bits.
constexpr double kUnitExact = 1e-5;

xrt_space_relation_flags
flags_of(uint32_t f)
{
	return (xrt_space_relation_flags)f;
}

bool
in_range(int64_t t)
{
	return t >= -kTimeLimit && t <= kTimeLimit;
}

bool
finite(const float *v, int n)
{
	for (int i = 0; i < n; i++) {
		if (!std::isfinite(v[i])) {
			return false;
		}
	}
	return true;
}

//! A finite quaternion near unit length into @p out, normalised unless within kUnitExact of it; false if not.
bool
unit(const float q[4], xrt_quat &out)
{
	if (!finite(q, 4)) {
		return false;
	}
	const double n = std::sqrt((double)q[0] * q[0] + (double)q[1] * q[1] + (double)q[2] * q[2] + (double)q[3] * q[3]);
	if (std::fabs(n - 1.0) > kUnitTolerance) {
		return false;
	}
	const double k = std::fabs(n - 1.0) > kUnitExact ? 1.0 / n : 1.0;
	out = {(float)(q[0] * k), (float)(q[1] * k), (float)(q[2] * k), (float)(q[3] * k)};
	return true;
}

bool
finite_pose(const xrt_pose &p)
{
	const float v[7] = {p.position.x,    p.position.y,    p.position.z,   p.orientation.x,
	                    p.orientation.y, p.orientation.z, p.orientation.w};
	return finite(v, 7);
}

//! The controller's own turn at one exposure, from its reports (the tracker's tracking source before the filter).
struct OwnTurn
{
	int64_t t;
	xrt_quat q;
};

struct Report
{
	int64_t t;
	Quat q;
	Vec3 gyro;
	bool have_q;
};

struct Hand
{
	t_constellation_tracker_led leds[kLeds];
	t_constellation_tracker_led_model model;
	xrt_quat imu_turn;
	Vec3 imu_place_in_imu; // the sensor's place, in its own axes
	double accel_end[3];
	double gyro_end;
	Vec3 lever{Vec3::Zero()};

	// The filter takes a pose once a motion reading at or after its exposure is there; shown is the filter plus
	// the poses still waiting, each fused with the last reading held. The tracker predicts from shown.
	t_imu_optical_filter *filter{nullptr};
	t_imu_optical_filter *shown{nullptr};
	t_constellation_tracker_sample waiting[kWaiting];
	int waiting_first{0}, waiting_count{0};

	bool have_last{false};
	t_constellation_tracker_sample last{};

	// The previous report, prepared: for the straight lines and for the change of the turn rate.
	bool have_prev{false};
	int64_t prev_t{0};
	double prev_v[6]{}; // push, turn rate
	double prev_full{0.0};

	Report reports[kReports];
	int report_count{0}, report_next{0};
	OwnTurn turns[kTurns];
	int turn_count{0}, turn_next{0};

	//! A restart could not allocate: the hand answers nothing until a later call restarts it.
	bool broken{false};

	//! Since pf_hands_take_counts. A restart keeps them.
	pf_counts counts{};
};

} // namespace

struct pf_hands
{
	t_camera_model_params lens[kCameras];
	int width[kCameras], height[kCameras];
	xrt_pose in_head[kCameras];
	Hand hand[kSides];
	JointDevice devices[kSides];
	//! A filter that never took anything: a restart copies it.
	t_imu_optical_filter *blank{nullptr};

	bool have_exposure{false};
	int64_t exposure_t{0};
	// The exposure solved last, kept for its second solve.
	bool redo{false};
	int64_t redo_t{0};
	xrt_pose redo_head{};
	t_blob blobs[kCameras][kMaxLights];
	uint32_t blob_count[kCameras]{};
};

namespace {

t_imu_optical_filter_update_result
fuse(t_imu_optical_filter *f, const t_constellation_tracker_sample &s)
{
	float scale = std::max(1.0f, (float)s.metrics.reprojection_error / 0.5f);
	return t_imu_optical_filter_push_pose(f, s.timestamp_ns, &s.pose, 0.002f * scale, 0.008f * scale);
}


//! Takes the waiting poses a motion reading now covers into the filter, and makes shown afresh. A pose is counted as
//! refused by the filter alone: shown is given the waiting ones again each time.
void
settle(Hand &h)
{
	while (h.waiting_count > 0 &&
	       t_imu_optical_filter_covered(h.filter) >= h.waiting[h.waiting_first].timestamp_ns) {
		if (fuse(h.filter, h.waiting[h.waiting_first]) == T_IMU_OPTICAL_FILTER_REJECTED) {
			h.counts.filter_refused++;
		}
		h.waiting_first = (h.waiting_first + 1) % kWaiting;
		h.waiting_count--;
	}
	t_imu_optical_filter_copy(h.shown, h.filter);
	for (int i = 0; i < h.waiting_count; i++) {
		const t_constellation_tracker_sample &s = h.waiting[(h.waiting_first + i) % kWaiting];
		t_imu_optical_filter_hold(h.shown, s.timestamp_ns);
		fuse(h.shown, s);
	}
}

/*!
 * The hand as in a new object: motion history, both filter copies, waiting poses, its last pose and its tracker
 * state start afresh; it is found again from the lights. Never throws: a failed copy leaves the hand broken.
 */
void
restart(pf_hands *p, int side) noexcept
{
	Hand &h = p->hand[side];
	try {
		t_imu_optical_filter_copy(h.filter, p->blank);
		t_imu_optical_filter_copy(h.shown, p->blank);
		h.broken = false;
	} catch (...) {
		h.broken = true;
	}
	h.waiting_first = h.waiting_count = 0;
	h.have_last = false;
	h.last = t_constellation_tracker_sample{};
	h.have_prev = false;
	h.prev_t = 0;
	h.prev_full = 0.0;
	h.report_count = h.report_next = 0;
	h.turn_count = h.turn_next = 0;
	p->devices[side].state = JointDeviceState{};
}

//! Every number of the hand's state is finite.
bool
sound(const pf_hands *p, int side)
{
	const Hand &h = p->hand[side];
	const JointDeviceState &s = p->devices[side].state;
	const float align[4] = {s.align.x, s.align.y, s.align.z, s.align.w};
	return t_imu_optical_filter_finite(h.filter) && t_imu_optical_filter_finite(h.shown) &&
	       finite_pose(s.Tcv_world_device) && finite(align, 4) && (!h.have_last || finite_pose(h.last.pose));
}

//! Restarts each hand whose state is not finite, or whose last restart failed.
void
mend(pf_hands *p) noexcept
{
	for (int side = 0; side < kSides; side++) {
		if (p->hand[side].broken || !sound(p, side)) {
			restart(p, side);
		}
	}
}

bool
covered_all(const pf_hands *p, int64_t t)
{
	for (const Hand &h : p->hand) {
		if (t_imu_optical_filter_covered(h.filter) < t) {
			return false;
		}
	}
	return true;
}

//! Solves the kept exposure at t; false if its first-pose searches ran out of their budget.
bool
solve(pf_hands *p, int64_t t)
{
	JointCameraView views[kCameras];
	for (int c = 0; c < kCameras; c++) {
		math_pose_transform(&p->redo_head, &p->in_head[c], &views[c].Txr_world_cam);
		views[c].model = &p->lens[c];
		views[c].width = p->width[c];
		views[c].height = p->height[c];
		views[c].blobs = p->blobs[c];
		views[c].blob_count = p->blob_count[c];
	}
	WorkBudget budget;
	budget.left = kBudgetSteps;
	joint_process(t, views, kCameras, p->devices, kSides, &budget, p);
	return !budget.out;
}

//! Once every side's motion covers the exposure solved last, solve it again if a hand was missed in it.
void
maybe_redo(pf_hands *p)
{
	if (!p->redo || !covered_all(p, p->redo_t)) {
		return;
	}
	p->redo = false;
	bool missed = false;
	for (const Hand &h : p->hand) {
		missed |= !h.have_last || h.last.timestamp_ns < p->redo_t;
	}
	if (missed) {
		solve(p, p->redo_t + 1000);
	}
}

void
push_reading(Hand &h, int64_t t, const float accel[3], const float gyro[3], bool limited)
{
	xrt_vec3 a{accel[0], accel[1], accel[2]}, g{gyro[0], gyro[1], gyro[2]}, a_led, g_led;
	math_quat_rotate_vec3(&h.imu_turn, &a, &a_led);
	math_quat_rotate_vec3(&h.imu_turn, &g, &g_led);
	t_imu_optical_filter_push_imu(h.filter, t, &a_led, &g_led, limited);
}

Vec3
cross(const Vec3 &a, const Vec3 &b)
{
	return a.cross(b);
}

void
add_turn(Hand &h, int64_t t, const xrt_quat &q)
{
	h.turns[h.turn_next] = OwnTurn{t, q};
	h.turn_next = (h.turn_next + 1) % kTurns;
	h.turn_count = std::min(h.turn_count + 1, kTurns);
}

//! The controller's own turn at t from the reports less than near_ns away, as the light frame's (see
//! pf_hands_motion); false without one.
bool
own_turn(const Hand &h, int64_t t, int64_t near_ns, xrt_quat &out)
{
	// The reports kept are the newest, in time order; the first at or after t, if it has arrived.
	const int n = h.report_count;
	auto at = [&](int i) -> const Report & { return h.reports[(h.report_next - n + i + kReports) % kReports]; };
	if (n == 0 || at(0).t >= t) {
		return false;
	}
	int after = n;
	for (int i = 0; i < n; i++) {
		if (at(i).t >= t) {
			after = i;
			break;
		}
	}
	Quat q;
	if (after < n) {
		const Report &a = at(after - 1), &b = at(after);
		if (!a.have_q || !b.have_q || std::min(t - a.t, b.t - t) >= near_ns) {
			return false;
		}
		const double part = (double)(t - a.t) / (double)(b.t - a.t);
		const Eigen::AngleAxisd step(a.q.inverse() * b.q);
		q = a.q * Quat(Eigen::AngleAxisd(step.angle() * part, step.axis()));
	} else {
		const Report &a = at(n - 1);
		if (!a.have_q || t - a.t >= near_ns) {
			return false;
		}
		const Vec3 turn = a.gyro * ((double)(t - a.t) * 1e-9);
		const double angle = turn.norm();
		q = angle > 0.0 ? a.q * Quat(Eigen::AngleAxisd(angle, turn / angle)) : a.q;
	}
	const Quat to_led((double)h.imu_turn.w, (double)h.imu_turn.x, (double)h.imu_turn.y, (double)h.imu_turn.z);
	const Quat led = q * to_led.conjugate();
	out = {(float)led.x(), (float)led.y(), (float)led.z(), (float)led.w()};
	return true;
}

bool
valid_side(int side)
{
	return side == PF_HANDS_LEFT || side == PF_HANDS_RIGHT;
}

//! One report of one side, prepared and given to its filter (the body of pf_hands_motion).
void
motion(pf_hands *p, int side, int64_t t_ns, const float gyro[3], const float accel[3], const float *turn)
{
	Hand &h = p->hand[side];
	if (h.have_prev) {
		const int64_t gap = t_ns - h.prev_t;
		if (gap > kRestartNs || gap < -kRestartNs) {
			restart(p, side);
		} else if (gap < kMinReportNs) {
			return; // older than the one before (as late reports always were), or too close after it
		}
	}
	Report &report = h.reports[h.report_next];
	report.t = t_ns;
	report.have_q = turn != nullptr;
	report.q = turn != nullptr ? Quat(turn[3], turn[0], turn[1], turn[2]).normalized() : Quat::Identity();
	report.gyro = Vec3(gyro[0], gyro[1], gyro[2]);
	h.report_next = (h.report_next + 1) % kReports;
	h.report_count = std::min(h.report_count + 1, kReports);

	// The push sensor's end: a clipped axis is marked, and gets what the turn rate, its change and the lever
	// say, at least the end and at most three times it.
	double v[6];
	double full = 0.0;
	for (int k = 0; k < 3; k++) {
		v[k] = accel[k];
		if (std::fabs(v[k]) >= h.accel_end[k]) {
			full = 1.0;
		}
		v[k] = std::min(std::max(v[k], -h.accel_end[k]), h.accel_end[k]);
		v[3 + k] = std::min(std::max((double)gyro[k], -h.gyro_end), h.gyro_end);
	}
	const Vec3 w(v[3], v[4], v[5]);
	Vec3 dw = Vec3::Zero(); // the turn rate's change since the report before
	if (h.have_prev) {
		dw = (w - Vec3(h.prev_v[3], h.prev_v[4], h.prev_v[5])) / ((double)(t_ns - h.prev_t) * 1e-9);
	}
	if (full > 0.0) {
		const Vec3 says = cross(dw, h.lever) + cross(w, cross(w, h.lever));
		for (int k = 0; k < 3; k++) {
			if (std::fabs(v[k]) >= h.accel_end[k]) {
				const double sign = v[k] > 0.0 ? 1.0 : -1.0;
				v[k] = sign * std::min(std::max(sign * says[k], h.accel_end[k]), 3.0 * h.accel_end[k]);
			}
		}
	}
	// What the sensor would feel at the light frame's origin.
	const Vec3 &r = h.imu_place_in_imu;
	const Vec3 felt = cross(w, cross(w, r)) + cross(dw, r);
	for (int k = 0; k < 3; k++) {
		v[k] -= felt[k];
	}

	// Straight lines every 4 ms from the report before (at most 500 ms back); they all arrive now.
	if (!h.have_prev) {
		const float a[3] = {(float)v[0], (float)v[1], (float)v[2]}, g[3] = {(float)v[3], (float)v[4], (float)v[5]};
		push_reading(h, t_ns, a, g, full > 0.0);
	} else {
		const double span = (double)(t_ns - h.prev_t);
		const int n = std::max(1, (int)std::nearbyint(span * 1e-9 / kStepS));
		for (int k = 1; k <= n; k++) {
			const double part = (double)k / (double)n;
			float a[3], g[3];
			for (int i = 0; i < 3; i++) {
				a[i] = (float)(h.prev_v[i] + (v[i] - h.prev_v[i]) * part);
				g[i] = (float)(h.prev_v[3 + i] + (v[3 + i] - h.prev_v[3 + i]) * part);
			}
			const bool limited = h.prev_full + (full - h.prev_full) * part > 0.0;
			const int64_t t = k == n ? t_ns : h.prev_t + (int64_t)(span * part);
			push_reading(h, t, a, g, limited);
		}
	}
	h.have_prev = true;
	h.prev_t = t_ns;
	std::copy(v, v + 6, h.prev_v);
	h.prev_full = full;

	settle(h);
	maybe_redo(p);
}

} // namespace

// The tracking source of the joint step: the filter while it has a pose; before that the controller's own turn at
// the exposure (within 5 ms), the turn rate of its newest report and the newest confirmed position (within 100 ms).
void
joint_predict(void *owner, size_t device, int64_t when_ns, xrt_space_relation *out)
{
	Hand &h = static_cast<pf_hands *>(owner)->hand[device];
	*out = XRT_SPACE_RELATION_ZERO;
	if (t_imu_optical_filter_get_relation(h.shown, when_ns, out)) {
		return;
	}
	// The first kept turn at or after when_ns. The second solve of an exposure asks 1 us after it and gets its turn.
	const OwnTurn *found = nullptr;
	for (int i = 0; i < h.turn_count; i++) {
		const OwnTurn &x = h.turns[(h.turn_next - h.turn_count + i + kTurns) % kTurns];
		if (x.t >= when_ns - 2000 && (found == nullptr || x.t < found->t)) {
			found = &x;
		}
	}
	if (found != nullptr && found->t - when_ns < 5'000'000) {
		out->pose.orientation = found->q;
		// A kept turn comes from a report, so there is one.
		const Report &newest = h.reports[(h.report_next - 1 + kReports) % kReports];
		const Vec3 w = newest.q * newest.gyro;
		out->angular_velocity = {(float)w.x(), (float)w.y(), (float)w.z()};
		out->relation_flags = flags_of(XRT_SPACE_RELATION_ORIENTATION_VALID_BIT |
		                               XRT_SPACE_RELATION_ORIENTATION_TRACKED_BIT |
		                               XRT_SPACE_RELATION_ANGULAR_VELOCITY_VALID_BIT);
	}
	const int64_t since = when_ns - h.last.timestamp_ns;
	if (h.have_last && since < 100'000'000 && since > -100'000'000) {
		out->pose.position = h.last.pose.position;
		out->relation_flags = flags_of(out->relation_flags | XRT_SPACE_RELATION_POSITION_VALID_BIT);
	}
}

// Down by the controller's own turn: both its world and the head pose's have gravity along -y.
bool
joint_down(void *owner, size_t device, int64_t when_ns, xrt_vec3 *out)
{
	xrt_quat own, back;
	if (!own_turn(static_cast<pf_hands *>(owner)->hand[device], when_ns, kDownNs, own)) {
		return false;
	}
	const xrt_vec3 down{0.0f, -1.0f, 0.0f};
	math_quat_invert(&own, &back);
	math_quat_rotate_vec3(&back, &down, out);
	return true;
}

// By the reports themselves: the filter's tracked flag also counts the readings held for waiting poses. A report
// without a turn counts, or a caller that gives none would never find a lost hand again.
bool
joint_silent(void *owner, size_t device, int64_t when_ns)
{
	const Hand &h = static_cast<pf_hands *>(owner)->hand[device];
	return std::none_of(h.reports, h.reports + h.report_count,
	                    [&](const Report &r) { return std::abs(r.t - when_ns) < kDownNs; });
}

// A confirmed pose: it waits for the motion reading that covers its exposure. A second solve of an exposure already
// solved for this hand (1 us later) is dropped, uncounted.
void
joint_push(void *owner, size_t device, const t_constellation_tracker_sample &sample)
{
	Hand &h = static_cast<pf_hands *>(owner)->hand[device];
	if (h.have_last && sample.timestamp_ns - h.last.timestamp_ns < 2000) {
		return;
	}
	h.last = sample;
	h.have_last = true;
	h.counts.poses++;
	h.counts.matched += sample.metrics.matched_blob_count;
	if (h.waiting_count == kWaiting) {
		h.waiting_first = (h.waiting_first + 1) % kWaiting;
		h.waiting_count--;
	}
	h.waiting[(h.waiting_first + h.waiting_count) % kWaiting] = sample;
	h.waiting_count++;
	settle(h);
}

void
joint_searched(void *owner, size_t device, bool found, bool out_of_budget, const Refused &refused)
{
	pf_counts &n = static_cast<pf_hands *>(owner)->hand[device].counts;
	n.searches++;
	n.slip += refused.slip;
	if (found) {
		n.found++;
		return;
	}
	n.out_of_budget += out_of_budget;
	n.no_candidate += !out_of_budget && refused.fit + refused.coverage + refused.rival + refused.slip == 0;
	n.bad_fit += refused.fit;
	n.low_coverage += refused.coverage;
	n.rival += refused.rival;
}

void
joint_unconfirmed(void *owner, size_t device)
{
	static_cast<pf_hands *>(owner)->hand[device].counts.unconfirmed++;
}

void
joint_slipped(void *owner, size_t device)
{
	static_cast<pf_hands *>(owner)->hand[device].counts.slip++;
}

namespace {

bool
camera_usable(const pf_camera &k)
{
	const float numbers[11] = {k.fx,     k.fy,     k.cx,     k.cy,
	                           k.kb4[0], k.kb4[1], k.kb4[2], k.kb4[3],
	                           k.in_head.position[0], k.in_head.position[1], k.in_head.position[2]};
	xrt_quat q;
	return finite(numbers, 11) && k.fx > 0.0f && k.fy > 0.0f && k.width > 0 && k.height > 0 &&
	       unit(k.in_head.orientation, q);
}

bool
controller_usable(const pf_controller &c)
{
	for (const pf_led &l : c.leds) {
		if (!finite(l.position, 3) || !finite(l.normal, 3)) {
			return false;
		}
		const double n = std::sqrt((double)l.normal[0] * l.normal[0] + (double)l.normal[1] * l.normal[1] +
		                           (double)l.normal[2] * l.normal[2]);
		if (std::fabs(n - 1.0) > kUnitTolerance) {
			return false;
		}
	}
	xrt_quat q;
	const float ends[5] = {c.accel_end[0], c.accel_end[1], c.accel_end[2], c.gyro_end, c.led_visibility};
	return unit(c.imu_turn, q) && finite(c.imu_place, 3) && finite(ends, 5) && c.accel_end[0] > 0.0f &&
	       c.accel_end[1] > 0.0f && c.accel_end[2] > 0.0f && c.gyro_end > 0.0f && c.led_visibility > 0.0f &&
	       c.led_visibility <= 3.14159265f;
}

//! The object from checked arguments; throws if it cannot allocate.
pf_hands *
make(const pf_camera cameras[4], const pf_controller *model[kSides])
{
	pf_hands *p = new pf_hands();
	try {
		t_imu_optical_filter_params params;
		t_imu_optical_filter_default_params(&params);
		p->blank = t_imu_optical_filter_create(&params);
		for (int c = 0; c < kCameras; c++) {
			const pf_camera &k = cameras[c];
			t_camera_model_params &m = p->lens[c];
			m.fx = k.fx;
			m.fy = k.fy;
			m.cx = k.cx;
			m.cy = k.cy;
			m.fisheye = {k.kb4[0], k.kb4[1], k.kb4[2], k.kb4[3]};
			m.model = T_DISTORTION_FISHEYE_KB4;
			p->width[c] = k.width;
			p->height[c] = k.height;
			unit(k.in_head.orientation, p->in_head[c].orientation);
			p->in_head[c].position = {k.in_head.position[0], k.in_head.position[1], k.in_head.position[2]};
		}
		for (int s = 0; s < kSides; s++) {
			Hand &h = p->hand[s];
			for (int i = 0; i < kLeds; i++) {
				const pf_led &l = model[s]->leds[i];
				// The tracker works in OpenCV axes (y down, z forward).
				t_constellation_tracker_led &d = h.leds[i];
				const xrt_vec3 position{l.position[0], l.position[1], l.position[2]};
				const xrt_vec3 normal{l.normal[0], l.normal[1], l.normal[2]};
				math_vec3_convert_from_opencv(&position, &d.position);
				math_vec3_convert_from_opencv(&normal, &d.normal);
				d.visibility_angle = model[s]->led_visibility;
				d.id = i;
			}
			h.model = {};
			h.model.leds = h.leds;
			h.model.led_count = kLeds;
			h.model.compute_led_visibility = nullptr;
			unit(model[s]->imu_turn, h.imu_turn);
			const Quat to_led(h.imu_turn.w, h.imu_turn.x, h.imu_turn.y, h.imu_turn.z);
			const float *r = model[s]->imu_place;
			h.imu_place_in_imu = to_led.conjugate() * Vec3(r[0], r[1], r[2]);
			for (int k = 0; k < 3; k++) {
				h.accel_end[k] = model[s]->accel_end[k];
			}
			h.gyro_end = model[s]->gyro_end;
			h.filter = t_imu_optical_filter_create(&params);
			h.shown = t_imu_optical_filter_create(&params);
			p->devices[s].led_model = &h.model;
			p->devices[s].state = JointDeviceState{};
		}
	} catch (...) {
		pf_hands_free(p);
		throw;
	}
	return p;
}

} // namespace

extern "C" pf_hands *
pf_hands_new(const pf_camera cameras[4], const pf_controller *left, const pf_controller *right)
{
	if (cameras == nullptr || left == nullptr || right == nullptr) {
		return nullptr;
	}
	for (int c = 0; c < kCameras; c++) {
		if (!camera_usable(cameras[c])) {
			return nullptr;
		}
	}
	if (!controller_usable(*left) || !controller_usable(*right)) {
		return nullptr;
	}
	const pf_controller *model[kSides] = {left, right};
	try {
		return make(cameras, model);
	} catch (...) {
		return nullptr;
	}
}

extern "C" void
pf_hands_free(pf_hands *p)
{
	if (p == nullptr) {
		return;
	}
	for (Hand &h : p->hand) {
		t_imu_optical_filter_destroy(&h.filter);
		t_imu_optical_filter_destroy(&h.shown);
	}
	t_imu_optical_filter_destroy(&p->blank);
	delete p;
}

extern "C" void
pf_hands_lever(pf_hands *p, int side, const float lever[3])
{
	if (p == nullptr || !valid_side(side) || lever == nullptr || !finite(lever, 3)) {
		return;
	}
	p->hand[side].lever = Vec3(lever[0], lever[1], lever[2]);
}

extern "C" void
pf_hands_motion(pf_hands *p, int side, int64_t t_ns, const float gyro[3], const float accel[3], const float turn[4])
{
	if (p == nullptr || !valid_side(side) || gyro == nullptr || accel == nullptr || !in_range(t_ns) ||
	    !finite(gyro, 3) || !finite(accel, 3) || (turn != nullptr && !finite(turn, 4))) {
		return;
	}
	// A turn far from unit length (a zero one above all) would become the tracker's alignment: not used.
	xrt_quat q;
	const float *own = turn != nullptr && unit(turn, q) ? turn : nullptr;
	try {
		mend(p);
		motion(p, side, t_ns, gyro, accel, own);
		mend(p);
	} catch (...) {
		// The second solve inside may have been changing either hand.
		restart(p, PF_HANDS_LEFT);
		restart(p, PF_HANDS_RIGHT);
		p->redo = false;
	}
}

extern "C" void
pf_hands_lights(pf_hands *p, int64_t t_ns, pf_pose head, const pf_light *const lights[4], const uint32_t count[4])
{
	xrt_quat turn;
	if (p == nullptr || lights == nullptr || count == nullptr || !in_range(t_ns) || !finite(head.position, 3) ||
	    !unit(head.orientation, turn)) {
		return;
	}
	if (p->have_exposure && t_ns <= p->exposure_t) {
		// Late or repeated: ignored. Over 500 ms back the clock jumped, and both hands start again.
		if (t_ns - p->exposure_t >= -kRestartNs) {
			return;
		}
		restart(p, PF_HANDS_LEFT);
		restart(p, PF_HANDS_RIGHT);
		p->redo = false;
	}
	try {
		mend(p);
		for (Hand &h : p->hand) {
			xrt_quat q;
			if (own_turn(h, t_ns, kOwnTurnNs, q)) {
				add_turn(h, t_ns, q);
			}
		}
		p->have_exposure = true;
		p->exposure_t = t_ns;
		p->redo_t = t_ns;
		p->redo_head = {turn, {head.position[0], head.position[1], head.position[2]}};
		for (int c = 0; c < kCameras; c++) {
			const uint32_t n = lights[c] == nullptr ? 0 : std::min(count[c], kMaxLights);
			uint32_t kept = 0;
			for (uint32_t i = 0; i < n; i++) {
				if (!std::isfinite(lights[c][i].x) || !std::isfinite(lights[c][i].y)) {
					continue;
				}
				t_blob &b = p->blobs[c][kept];
				b = t_blob{};
				b.blob_id = kept;
				b.matched_device_id = XRT_CONSTELLATION_INVALID_DEVICE_ID;
				b.matched_device_led_id = XRT_CONSTELLATION_INVALID_LED_ID;
				b.center = {lights[c][i].x, lights[c][i].y};
				b.brightness = 1.0f;
				kept++;
			}
			p->blob_count[c] = kept;
		}
		// Solved at once, and once more when the motion covers it, if a hand was missed and the searches did
		// not run out of their budget.
		const bool covered = covered_all(p, t_ns);
		const bool within = solve(p, t_ns);
		p->redo = !covered && within;
		mend(p);
	} catch (...) {
		restart(p, PF_HANDS_LEFT);
		restart(p, PF_HANDS_RIGHT);
		p->redo = false;
	}
}

extern "C" bool
pf_hands_pose(const pf_hands *p, int side, int64_t at_ns, pf_hand *out)
{
	if (p == nullptr || !valid_side(side) || out == nullptr || !in_range(at_ns)) {
		return false;
	}
	const Hand &h = p->hand[side];
	if (h.broken) {
		return false;
	}
	xrt_space_relation r = XRT_SPACE_RELATION_ZERO;
	if (!t_imu_optical_filter_get_relation_far(h.shown, at_ns, kAskFarS, &r)) {
		return false;
	}
	// The flags count from real motion reports: the samples held for waiting poses do not make a turn fresh.
	const int64_t newest = t_imu_optical_filter_covered(h.filter);
	const int64_t seen = t_imu_optical_filter_seen(h.shown);
	const bool fresh = newest != 0 && at_ns - newest <= kAskFarNs;
	const int64_t since = at_ns - seen;
	pf_hand x;
	x.position[0] = r.pose.position.x;
	x.position[1] = r.pose.position.y;
	x.position[2] = r.pose.position.z;
	x.orientation[0] = r.pose.orientation.x;
	x.orientation[1] = r.pose.orientation.y;
	x.orientation[2] = r.pose.orientation.z;
	x.orientation[3] = r.pose.orientation.w;
	x.velocity[0] = r.linear_velocity.x;
	x.velocity[1] = r.linear_velocity.y;
	x.velocity[2] = r.linear_velocity.z;
	x.angular_velocity[0] = r.angular_velocity.x;
	x.angular_velocity[1] = r.angular_velocity.y;
	x.angular_velocity[2] = r.angular_velocity.z;
	x.turn_tracked = fresh;
	x.place_valid = fresh && since >= 0 && since <= kPlaceValidNs;
	x.place_tracked = fresh && since >= 0 && since <= kAskFarNs;
	x.seen_ns = seen;
	if (!finite(x.position, 3) || !finite(x.orientation, 4) || !finite(x.velocity, 3) ||
	    !finite(x.angular_velocity, 3)) {
		return false;
	}
	*out = x;
	return true;
}

extern "C" void
pf_hands_take_counts(pf_hands *p, int side, pf_counts *out)
{
	if (p == nullptr || !valid_side(side) || out == nullptr) {
		return;
	}
	*out = std::exchange(p->hand[side].counts, pf_counts{});
}
