// Copyright 2026, Nick Kennedy
// SPDX-License-Identifier: BSL-1.0
/*!
 * @file
 * @brief  Re-acquisition of a constellation-tracked device from one camera, given its orientation.
 *
 * @ref stereo_bootstrap needs the ring in two cameras. A lost device often reappears in only one: on 5 Oct, in
 * OpenBrush, Sense rings were lit in a single camera for about 25 s (left) and 15 s (right) of a 6.5-minute session
 * without being re-acquired. Its IMU still knows its orientation, carried into the optical world by the alignment
 * from the last solve, so only the position is unknown.
 *
 * With the orientation fixed, one blob-LED correspondence constrains the position to a ray, and two fix it: the
 * position is the least-squares solution of the linear collinearity constraints. Each blob is paired only with LEDs
 * that face along its ray at the known orientation. Hypotheses are scored by projecting the whole model into that
 * camera and counting blobs explained; the best few are refined against every camera with @ref joint_solve_refine,
 * with the orientation as a prior, whose acceptance tests decide the result.
 *
 * @author Nick Kennedy
 * @ingroup tracking
 */

#pragma once

#include "joint_pose_solver.hpp"

#include <cstdint>
#include <vector>

namespace xrt::tracking::constellation {

struct OrientedBootstrapParams
{
	//! Free blobs a camera needs before it is searched.
	uint32_t min_blobs{4};
	//! Blobs a hypothesis must explain in its camera before refinement is attempted.
	uint32_t min_inliers{5};
	//! A projected LED explains a blob within this distance.
	float inlier_px{3.0f};
	//! LEDs paired with a blob must face its ray this far inside their visibility cone (allows orientation error).
	float facing_margin_deg{10.0f};
	//! Hypothesised LEDs must lie in this depth range from the camera.
	float min_depth_m{0.08f};
	float max_depth_m{1.5f};
	//! Stop after this many hypotheses (bounds the cost per exposure).
	uint32_t max_hypotheses{20000};
	//! Best hypotheses refined, in order, until one is accepted.
	uint32_t refine_candidates{3};
	/*!
	 * Refinement and acceptance, with the orientation as a prior. Strict on RMS as for stereo bootstrap: there is
	 * no position prior to fall back on.
	 */
	JointSolveParams refine = [] {
		JointSolveParams p;
		p.max_rms_px = 0.8f;
		p.orientation_prior_sigma_deg = 4.0f;
		// A partly occluded ring reaches 0.5-0.8. So low a coverage lets a pose slipped round the ring pass, and
		// the orientation prior doesn't rule one out: the caller checks for it (kTippedDeg).
		p.min_coverage = 0.5f;
		return p;
	}();
	//! Steps this search may use, shared with the other searches of the exposure; nullptr: no limit.
	WorkBudget *budget{nullptr};
};

/*!
 * Another device that could have produced the same blobs, such as the other hand's mirror-image Sense ring, with
 * its own (IMU) orientation in the same world.
 */
struct OrientedBootstrapRival
{
	const t_constellation_tracker_led_model *model;
	xrt_quat Tcv_world_orientation;
};

struct OrientedBootstrapResult
{
	bool ok{false};
	//! Index (into the cameras passed in) of the camera whose hypothesis was accepted, or -1.
	int camera{-1};
	//! Index (into the rivals passed in) of a rival that explained the same blobs as well, or -1.
	int ambiguous_rival{-1};
	//! Blobs explained by the best hypothesis in its camera.
	uint32_t inliers{0};
	uint32_t hypotheses{0};
	//! The accepted (or last attempted) refinement.
	JointSolveResult refined{};
	//! Without the candidates of the rivals' own searches.
	Refused refused{};
};

/*!
 * Find @p model in the cameras' free blobs given its orientation @p Tcv_world_orientation (device to the
 * OpenCV-convention world), searching each camera on its own.
 *
 * One camera and a fixed orientation leave room for a mirror-image ring to fit nearly as well as the real one: the
 * other hand's ring at about this hand's orientation can pass the acceptance tests by a hair, so which way it falls
 * depends on rounding. With @p rivals, each is bootstrapped at its own orientation once a hypothesis is accepted;
 * if one explains at least half of the same blobs at least as well (by the tracker's contest rule), the sighting is
 * ambiguous and that hypothesis is rejected.
 *
 * @return true if a hypothesis passed the joint refinement's acceptance tests and no rival explained it as well.
 */
bool
oriented_bootstrap(const std::vector<JointSolveCamera> &cameras,
                   const t_constellation_tracker_led_model &model,
                   const xrt_quat &Tcv_world_orientation,
                   const OrientedBootstrapParams &params,
                   OrientedBootstrapResult &out,
                   const std::vector<OrientedBootstrapRival> *rivals = nullptr);

/*!
 * Re-acquisition near a known position (CONSTELLATION_TRACKER_PRIOR_REACQUIRE). With the orientation fixed, one
 * blob-LED pairing puts the device on that blob's ray; the point on it nearest @p Tcv_world_position_prior is the
 * hypothesis. Hypotheses within @ref search_m of the prior are scored in their camera, and the best are refined
 * against every camera. Fewer blobs are needed than @ref oriented_bootstrap, so the caller must check consistency
 * over consecutive exposures before trusting a result. Offline (25 Oct survey) this cut the distance between the
 * last estimate and the first optical pose after a loss from 101 mm to 4 mm median.
 */
struct PriorReacquireParams
{
	uint32_t min_blobs{3};
	uint32_t min_inliers{3};
	float inlier_px{4.0f};
	float facing_margin_deg{10.0f};
	float min_depth_m{0.08f};
	float max_depth_m{1.5f};
	//! Hypotheses farther than this from the prior are discarded.
	float search_m{0.20f};
	uint32_t max_hypotheses{20000};
	uint32_t refine_candidates{3};
	JointSolveParams refine = [] {
		JointSolveParams p;
		p.min_matches = 3;
		p.max_rms_px = 1.0f;
		p.orientation_prior_sigma_deg = 4.0f;
		p.min_coverage = 0.0f;
		return p;
	}();
};

bool
prior_reacquire(const std::vector<JointSolveCamera> &cameras,
                const t_constellation_tracker_led_model &model,
                const xrt_quat &Tcv_world_orientation,
                const xrt_vec3 &Tcv_world_position_prior,
                const PriorReacquireParams &params,
                OrientedBootstrapResult &out);

} // namespace xrt::tracking::constellation
