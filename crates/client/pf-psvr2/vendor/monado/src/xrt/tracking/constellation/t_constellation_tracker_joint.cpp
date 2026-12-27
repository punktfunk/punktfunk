// Copyright 2026, Nick Kennedy
// SPDX-License-Identifier: BSL-1.0
/*!
 * @file
 * @brief  Joint multi-camera path of the constellation tracker (CONSTELLATION_TRACKER_JOINT=1).
 * @author Nick Kennedy
 * @ingroup tracking
 */

#include "t_constellation_tracker_internal.hpp"
#include "joint_pose_solver.hpp"
#include "stereo_bootstrap.hpp"
#include "oriented_bootstrap.hpp"

#include <algorithm>
#include <cmath>
#include <vector>

using namespace xrt::tracking::constellation;

namespace {

//! A device not solved for this long is re-acquired by bootstrap rather than tracked from its last pose.
constexpr int64_t kTrackingTimeoutNs = 250'000'000;
//! Consecutive failed tracking solves before a device counts as lost.
constexpr uint32_t kMaxTrackingFailures = 3;
//! Orientation prior from the device's predicted pose (IMU-propagated), in degrees.
constexpr float kOrientationPriorSigmaDeg = 3.0f;
/*!
 * Solves a freshly bootstrapped track needs, in a row, before its poses reach the device. A mirror-image ring can
 * bootstrap just under the limits (in replay the right model fitted the left ring for two frames at 0.80 and 0.93 px)
 * but rarely persists; a real re-acquisition does. Costs two exposures (33 ms) of latency on re-acquisition.
 */
constexpr uint32_t kConfirmSolves = 3;
/*!
 * Coverage a solve anchored to the IMU orientation must reach when oriented bootstrap is enabled. Coverage catches a
 * pose slipped round the ring, which the orientation prior of 3-4 deg doesn't rule out: a slip is ~14 deg (see
 * kTippedDeg). At 0.8 a partly occluded ring was rejected with 12-21 matches over three or four cameras at 0.2-0.3 px.
 */
constexpr float kOrientedMinCoverage = 0.5f;
/*!
 * A fit is refused when its down is this much further from the motion sensor's than the expected turn's down is:
 * 7 deg at rest, and 2 deg more for each rad/s. In 37,000 recorded fits below 1 rad/s the right ones were at most
 * 5.4 deg further off, the slips and flips 7.2 deg and more.
 */
constexpr float kTippedDeg = 7.0f;
constexpr float kTippedDegPerRadS = 2.0f;
/*!
 * With the expected turn's down further than this from the sensor's, one of the two is wrong and no fit is refused.
 * Nor may a fit at rest be further off, or small slips would add up. At rest 999 of 1,000 right turns are within it.
 * The idle point and the limit are one number: with the idle point at 12 and the limit at 10, right fits between the
 * two are refused, 20 in a recorded sitting.
 */
constexpr float kLevelDeg = 10.0f;
/*!
 * A device that has turned faster than this, rad/s, for kTrackingTimeoutNs without a solve is no longer held to its
 * down. The motion sensor and the expected turn share one gyro and miss a turn alike; up to here the sensor's down
 * comes back at full pace (CALM_RATE in sense.rs) and lets go of a right fit, above it may never. Before its first
 * confirmed pose a device is let go at any rate: both turns are then the controller's own and never part, so a tilt
 * that the sensor missed would be refused until the sensor is right again.
 */
constexpr float kCalmRadS = 0.5f;

bool
relation_has(const xrt_space_relation &relation, uint32_t flags)
{
	return (relation.relation_flags & flags) == flags;
}

//! Degrees between the world's down and @p down, which is in the axes of a device turned by @p Rcv_world_device.
float
off_down_deg(const xrt_quat &Rcv_world_device, const xrt_vec3 &down)
{
	xrt_pose cv{Rcv_world_device, {0.0f, 0.0f, 0.0f}}, world;
	math_pose_convert_from_opencv(&cv, &world);
	xrt_vec3 is;
	math_quat_rotate_vec3(&world.orientation, &down, &is);
	return std::acos(std::min(1.0f, std::max(-1.0f, -is.y))) * 57.29578f;
}

} // namespace

void
joint_process(int64_t timestamp_ns,
              const JointCameraView *views,
              size_t view_count,
              JointDevice *devices,
              size_t device_count,
              WorkBudget *budget,
              void *owner)
{
	// Cameras of this exposure, with blob ownership shared between devices.
	std::vector<JointSolveCamera> cameras;
	std::vector<std::vector<t_constellation_device_id_t>> owners;
	for (size_t i = 0; i < view_count; i++) {
		const JointCameraView &view = views[i];
		xrt_pose Tcv_world_cam;
		math_pose_convert_from_opencv(&view.Txr_world_cam, &Tcv_world_cam);
		owners.emplace_back(view.blob_count, XRT_CONSTELLATION_INVALID_DEVICE_ID);
		cameras.push_back(
		    JointSolveCamera{Tcv_world_cam, view.model, view.width, view.height, view.blobs, view.blob_count, nullptr});
	}
	for (size_t i = 0; i < cameras.size(); i++) {
		cameras[i].blob_owner = owners[i].data();
	}

	// The device's prediction for this exposure, by device (filled in phase 1).
	std::vector<xrt_space_relation> predictions(device_count, XRT_SPACE_RELATION_ZERO);

	// Accept a solve: claim its blobs, update the device state and push the pose.
	auto commit = [&](size_t device, const JointSolveResult &result, bool bootstrapped) {
		JointDeviceState &state = devices[device].state;
		const xrt_space_relation &predicted = predictions[device];
		/*
		 * B (K_OWN): a device found again within 0.1 s goes on as the same track, not a new tentative one, if
		 * its turn is the IMU's within 10 deg and it moved no faster than 12 m/s since its last solve.
		 */
		const double since = (double)(timestamp_ns - state.last_solved_ns) * 1e-9;
		if (bootstrapped && state.last_solved_ns != 0 && since < 0.1 && state.have_align &&
		    relation_has(predicted,
		                 XRT_SPACE_RELATION_ORIENTATION_VALID_BIT | XRT_SPACE_RELATION_ORIENTATION_TRACKED_BIT)) {
			const float own_deg = 10.0f, own_speed = 12.0f;
			xrt_pose e;
			math_pose_convert_from_opencv(&predicted.pose, &e);
			xrt_quat expected, inverse, d;
			math_quat_rotate(&state.align, &e.orientation, &expected);
			math_quat_normalize(&expected);
			math_quat_invert(&expected, &inverse);
			math_quat_rotate(&result.Tcv_world_device.orientation, &inverse, &d);
			const float off = 2.0f * std::acos(std::min(1.0f, std::fabs(d.w))) * 57.29578f;
			const xrt_vec3 &a = state.Tcv_world_device.position, &b = result.Tcv_world_device.position;
			const float x = a.x - b.x, y = a.y - b.y, z = a.z - b.z;
			bootstrapped = !(off < own_deg && std::sqrt(x * x + y * y + z * z) < 0.03f + own_speed * (float)since);
		}
		if (relation_has(predicted, XRT_SPACE_RELATION_ORIENTATION_VALID_BIT)) {
			xrt_pose Tcv_predicted;
			math_pose_convert_from_opencv(&predicted.pose, &Tcv_predicted);
			xrt_quat inverse;
			math_quat_invert(&Tcv_predicted.orientation, &inverse);
			math_quat_rotate(&result.Tcv_world_device.orientation, &inverse, &state.align);
			math_quat_normalize(&state.align);
			state.have_align = true;
		}
		if (bootstrapped && state.tracking && state.confirmations < kConfirmSolves) {
			joint_unconfirmed(owner, device);
		}
		state.tracking = true;
		state.consecutive_failures = 0;
		state.confirmations = bootstrapped ? 1 : state.confirmations + 1;
		state.Tcv_world_device = result.Tcv_world_device;
		state.last_solved_ns = timestamp_ns;
		state.last_cameras_used = result.cameras_used;

		float brightness = 0.0f;
		size_t first_camera = SIZE_MAX;
		for (const JointSolveMatch &m : result.correspondences) {
			owners[m.camera][m.blob] = (t_constellation_device_id_t)device;
			brightness += cameras[m.camera].blobs[m.blob].brightness;
			first_camera = std::min(first_camera, (size_t)m.camera);
		}
		brightness = result.correspondences.empty() ? 1.0f : brightness / (float)result.correspondences.size();

		// Tentative tracks claim their blobs and keep tracking, but stay private until confirmed.
		if (state.confirmations < kConfirmSolves) {
			return;
		}
		state.was_confirmed = true;

		xrt_pose Txr_world_device;
		math_pose_convert_from_opencv(&result.Tcv_world_device, &Txr_world_device);

		t_constellation_tracker_sample sample = {};
		sample.timestamp_ns = timestamp_ns;
		sample.pose = Txr_world_device;
		sample.camera_index = first_camera == SIZE_MAX ? 0 : first_camera;
		sample.average_brightness = brightness;
		sample.metrics.matched_blob_count = result.matches;
		sample.metrics.visible_led_count = result.visible_leds;
		sample.metrics.reprojection_error = result.rms_px;
		sample.joint_camera_count = std::max<uint32_t>(result.cameras_used, 1);
		joint_push(owner, device, sample);
	};

	auto failed = [&](size_t device) {
		JointDeviceState &state = devices[device].state;
		if (state.tracking && ++state.consecutive_failures > kMaxTrackingFailures) {
			state.tracking = false;
		}
		// A tentative track that fails is dropped at once, so its blobs are free for the other models.
		if (state.confirmations < kConfirmSolves) {
			if (state.tracking) {
				joint_unconfirmed(owner, device);
			}
			state.tracking = false;
		}
	};

	// The device's predicted (IMU) orientation in this world, if it has one and an alignment from earlier solves.
	auto aligned_orientation = [&](size_t device, xrt_quat &out) {
		const JointDeviceState &state = devices[device].state;
		const xrt_space_relation &predicted = predictions[device];
		if (!state.have_align || !relation_has(predicted, XRT_SPACE_RELATION_ORIENTATION_VALID_BIT |
		                                                      XRT_SPACE_RELATION_ORIENTATION_TRACKED_BIT)) {
			return false;
		}
		xrt_pose Tcv_predicted;
		math_pose_convert_from_opencv(&predicted.pose, &Tcv_predicted);
		math_quat_rotate(&state.align, &Tcv_predicted.orientation, &out);
		math_quat_normalize(&out);
		return true;
	};

	/*
	 * Whether a fit has the device tipped over: a turn slipped round the ring, or flipped, puts down in a wrong
	 * place, and the motion sensor knows down whatever was fitted before. A hand first found wrong isn't held
	 * there: its expected turn is the one tipped over. Nor is a hand not yet confirmed, for longer than
	 * kTrackingTimeoutNs after its last solve. A wrong turn about the vertical isn't seen here.
	 */
	auto tipped_over = [&](size_t device, const JointSolveResult &result) {
		xrt_quat expected;
		xrt_vec3 down;
		if (!aligned_orientation(device, expected) || !joint_down(owner, device, timestamp_ns, &down)) {
			return false;
		}
		const xrt_vec3 &w = predictions[device].angular_velocity;
		const float rate = std::hypot(w.x, w.y, w.z);
		const JointDeviceState &state = devices[device].state;
		if (timestamp_ns - std::max(state.last_solved_ns, state.last_calm_ns) >= kTrackingTimeoutNs) {
			return false;
		}
		const float off = off_down_deg(expected, down);
		return off < kLevelDeg && off_down_deg(result.Tcv_world_device.orientation, down) >
		                              std::min(off + kTippedDeg, kLevelDeg) + kTippedDegPerRadS * rate;
	};

	// Phase 1: devices being tracked refine from their predicted pose and claim their blobs first.
	std::vector<size_t> need_bootstrap;
	for (size_t device = 0; device < device_count; device++) {
		JointDeviceState &state = devices[device].state;

		xrt_space_relation predicted = XRT_SPACE_RELATION_ZERO;
		joint_predict(owner, device, timestamp_ns, &predicted);
		predictions[device] = predicted;
		const xrt_vec3 &w = predicted.angular_velocity;
		if (state.was_confirmed && std::hypot(w.x, w.y, w.z) <= kCalmRadS) {
			state.last_calm_ns = timestamp_ns;
		}
		/*
		 * D (K_REALIGN): the alignment is taken afresh at every exposure, from the last solve against what the
		 * filter now says of that moment. After a filter restart the old one sends every search 30-110 deg off.
		 */
		if (state.have_align && state.last_solved_ns != 0 && timestamp_ns - state.last_solved_ns < 200'000'000) {
			xrt_space_relation then = XRT_SPACE_RELATION_ZERO;
			joint_predict(owner, device, state.last_solved_ns, &then);
			if (relation_has(then, XRT_SPACE_RELATION_ORIENTATION_VALID_BIT)) {
				xrt_pose t;
				math_pose_convert_from_opencv(&then.pose, &t);
				xrt_quat inverse;
				math_quat_invert(&t.orientation, &inverse);
				math_quat_rotate(&state.Tcv_world_device.orientation, &inverse, &state.align);
				math_quat_normalize(&state.align);
			}
		}
		if (cameras.empty()) {
			continue;
		}
		if (!state.tracking || timestamp_ns - state.last_solved_ns >= kTrackingTimeoutNs) {
			need_bootstrap.push_back(device);
			continue;
		}

		/*
		 * Position comes from the prediction when it has one (it is built on the optical poses pushed so far),
		 * otherwise from the last solve. Orientation is the predicted (IMU) orientation carried into this world
		 * by the alignment from earlier solves: the Sense driver's predicted orientation is its IMU's own
		 * world, 50-110 deg from the optical one, and anchoring to it directly (3-deg prior) stopped live
		 * tracking after every bootstrap.
		 */
		xrt_pose Tcv_predicted;
		math_pose_convert_from_opencv(&predicted.pose, &Tcv_predicted);
		const bool have_position = relation_has(predicted, XRT_SPACE_RELATION_POSITION_VALID_BIT);
		const bool have_orientation =
		    state.have_align && relation_has(predicted, XRT_SPACE_RELATION_ORIENTATION_VALID_BIT |
		                                                    XRT_SPACE_RELATION_ORIENTATION_TRACKED_BIT);

		xrt_pose prior = state.Tcv_world_device;
		if (have_position) {
			prior.position = Tcv_predicted.position;
		}
		if (have_orientation) {
			math_quat_rotate(&state.align, &Tcv_predicted.orientation, &prior.orientation);
			math_quat_normalize(&prior.orientation);
		}
		JointSolveResult result;
		JointSolveParams params;
		bool ok;
		if (have_orientation) {
			params.orientation_prior_sigma_deg = kOrientationPriorSigmaDeg;
			params.min_coverage = kOrientedMinCoverage;
			ok = joint_solve_refine(cameras, *devices[device].led_model, prior, prior.orientation, params, result);
		} else {
			ok = joint_solve_refine(cameras, *devices[device].led_model, prior, params, result);
		}
		const bool slip = ok && tipped_over(device, result);
		if (slip) {
			joint_slipped(owner, device);
		}
		if (ok && !slip) {
			commit(device, result, false);
		} else {
			need_bootstrap.push_back(device);
		}
	}

	/*
	 * With the motion sensor silent tipped_over can't tell a slip. A device found now would have it as the expected
	 * turn once the sensor is back, so the search waits. A device without a turn was never placed: it is searched for.
	 */
	auto waits = [&](size_t device) {
		return relation_has(predictions[device], XRT_SPACE_RELATION_ORIENTATION_VALID_BIT) &&
		       joint_silent(owner, device, timestamp_ns);
	};

	/*
	 * Phase 2: a contest between everything left. Every candidate bootstraps against the same free blobs and the
	 * best fit wins, claims its blobs, and the rest try again on what remains. Mirror-image rings (left and right
	 * Sense) can each fit the other's blobs just under the acceptance limits; in replay the right model took the
	 * left ring at 0.80 px while the left's tracking had lapsed. The true model always fits its own ring better.
	 */
	while (!need_bootstrap.empty() && !cameras.empty()) {
		int best = -1;
		StereoBootstrapResult best_result;
		for (size_t i = 0; i < need_bootstrap.size(); i++) {
			if (waits(need_bootstrap[i])) {
				continue;
			}
			StereoBootstrapResult result;
			StereoBootstrapParams stereo_params;
			stereo_params.budget = budget;
			bool ok = stereo_bootstrap(cameras, *devices[need_bootstrap[i]].led_model, stereo_params, result);
			Refused &refused = devices[need_bootstrap[i]].refused;
			refused = result.refused;
			if (ok && tipped_over(need_bootstrap[i], result.refined)) {
				refused.slip++;
				ok = false;
			}
			// A ring in one camera, or partly occluded: re-acquire from the IMU orientation, carried into
			// this world by the alignment from earlier solves.
			xrt_quat orientation;
			if (!ok && aligned_orientation(need_bootstrap[i], orientation)) {
				// Every other device with a known orientation, such as the other hand's mirror-image
				// ring, may explain the same blobs; an ambiguous sighting is left for a later exposure.
				std::vector<OrientedBootstrapRival> rivals;
				for (size_t other = 0; other < device_count; other++) {
					xrt_quat other_orientation;
					if (other != need_bootstrap[i] && aligned_orientation(other, other_orientation)) {
						rivals.push_back(
						    OrientedBootstrapRival{devices[other].led_model, other_orientation});
					}
				}
				OrientedBootstrapResult oriented_result;
				OrientedBootstrapParams oriented_params;
				oriented_params.budget = budget;
				ok = oriented_bootstrap(cameras, *devices[need_bootstrap[i]].led_model, orientation, oriented_params,
				                        oriented_result, &rivals);
				if (ok && tipped_over(need_bootstrap[i], oriented_result.refined)) {
					refused.slip++;
					ok = false;
				}
				if (ok) {
					result.refined = oriented_result.refined;
				}
				refused.fit += oriented_result.refused.fit;
				refused.coverage += oriented_result.refused.coverage;
				refused.rival += oriented_result.refused.rival;
			}
			devices[need_bootstrap[i]].out_of_budget = budget != nullptr && budget->out;
			if (!ok) {
				continue;
			}
			const JointSolveResult &r = result.refined;
			const JointSolveResult &b = best_result.refined;
			// Prefer clearly more matches, then the lower RMS.
			bool better = best < 0 || r.matches > b.matches + 2 ||
			              (r.matches + 2 >= b.matches && r.rms_px < b.rms_px);
			if (better) {
				best = (int)i;
				best_result = result;
			}
		}
		if (best < 0) {
			for (size_t device : need_bootstrap) {
				if (!waits(device)) {
					joint_searched(owner, device, false, devices[device].out_of_budget, devices[device].refused);
				}
			}
			break;
		}
		joint_searched(owner, need_bootstrap[best], true, false, devices[need_bootstrap[best]].refused);
		commit(need_bootstrap[best], best_result.refined, true);
		need_bootstrap.erase(need_bootstrap.begin() + best);
	}
	for (size_t device : need_bootstrap) {
		failed(device);
	}
}
