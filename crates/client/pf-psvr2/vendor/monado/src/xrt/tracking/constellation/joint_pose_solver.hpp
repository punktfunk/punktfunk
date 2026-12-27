// Copyright 2026, Nick Kennedy
// SPDX-License-Identifier: BSL-1.0
/*!
 * @file
 * @brief  Joint multi-camera pose refinement for constellation-tracked devices.
 *
 * Refines one device pose against the blobs of every synchronised camera at once, instead of solving each camera
 * separately and averaging. From a prior pose the device's visible LEDs are projected into every camera, associated
 * with the nearest free blobs inside a gate, and a robust (Huber) Gauss-Newton step is taken on all correspondences
 * together. Association and optimisation alternate, with the gate shrinking.
 *
 * All poses are in the OpenCV convention the constellation tracker uses internally (x right, y down, z forward).
 *
 * @author Nick Kennedy
 * @ingroup tracking
 */

#pragma once

#include "xrt/xrt_defines.h"

#include "tracking/t_constellation.h"
#include "tracking/t_camera_models.h"

#include <cstdint>
#include <vector>

namespace xrt::tracking::constellation {

/*!
 * Work allowed to the first-pose searches of one exposure, in steps of roughly equal cost: about 1 ns on an Apple
 * M-series core (0.85 to 1.7 ns measured). Once it runs out every search ends without a pose.
 */
struct WorkBudget
{
	uint64_t left{0};
	bool out{false};
};

//! Spends @p n steps of @p budget (nullptr: no limit); false once the budget has run out.
inline bool
budget_spend(WorkBudget *budget, uint64_t n)
{
	if (budget == nullptr) {
		return true;
	}
	if (budget->out || n > budget->left) {
		budget->out = true;
		budget->left = 0;
		return false;
	}
	budget->left -= n;
	return true;
}

//! Steps charged for one joint refinement over @p blobs blobs: four gates of three Gauss-Newton steps, each
//! projecting every LED into four cameras (about 40 steps a projection) and looking at the blobs.
inline uint64_t
budget_refine_steps(uint64_t blobs, uint64_t leds)
{
	return 30 * leds * (4 * 40 + blobs);
}

struct JointSolveCamera
{
	//! Camera pose in the (OpenCV-convention) world.
	xrt_pose Tcv_world_cam;
	const t_camera_model_params *model;
	int width;
	int height;
	const t_blob *blobs;
	uint32_t blob_count;
	/*!
	 * Optional, blob_count long: device id that already owns each blob (another device solved first), or
	 * XRT_CONSTELLATION_INVALID_DEVICE_ID. Owned blobs are skipped.
	 */
	const t_constellation_device_id_t *blob_owner;
};

struct JointSolveParams
{
	//! Association gates in pixels, one per outer iteration (largest first).
	std::vector<float> gates_px{16.0f, 8.0f, 4.0f, 3.0f};
	//! Gauss-Newton steps per association.
	int steps_per_gate{3};
	//! Residuals beyond this many pixels are down-weighted (Huber).
	float huber_px{1.5f};
	//! Minimum correspondences across all cameras to accept a pose.
	uint32_t min_matches{5};
	//! Maximum RMS reprojection error to accept a pose. Correct live solves are 0.1-0.4 px; a solve one LED round
	//! an ambiguous ring can still reach ~1.5 px.
	float max_rms_px{1.0f};
	/*!
	 * Minimum fraction of the LEDs predicted visible at the solved pose that must have found a blob. A pose that
	 * has slipped round the ring predicts LEDs where there are none, which RMS alone does not catch.
	 */
	float min_coverage{0.8f};
	//! Coverage only counts LEDs at least this far inside their visibility cone.
	float coverage_margin_deg{20.0f};
	/*!
	 * A correspondence with a residual above @ref outlier_px counts as an outlier; more than @ref
	 * max_outlier_fraction of them rejects the pose. A wrong pose concentrates its error in a few correspondences,
	 * while calibration error across the rig (~0.5 px RMS, p95 0.93 px) spreads thinly.
	 */
	float outlier_px{2.0f};
	float max_outlier_fraction{0.1f};

	/*!
	 * Orientation prior (typically the IMU), as a standard deviation in degrees; 0 disables it. A ring at arm's
	 * length constrains its own tilt weakly, and without this the solve can settle several degrees off with a
	 * sub-pixel RMS. Its residual is scaled so one sigma costs as much as one pixel of reprojection error.
	 */
	float orientation_prior_sigma_deg{0.0f};

	/*!
	 * If a solve over three or more cameras fails and one camera's residual is at least @ref dropout_ratio times
	 * the median of the others, re-solve without that camera. Rig calibration error typically shows up as one
	 * camera going bad in part of its field of view (1.5-2.3 px against ~0.5 px elsewhere), which the per-camera
	 * path absorbed but a joint solve cannot.
	 */
	bool camera_dropout{true};
	float dropout_ratio{1.8f};
};

struct JointSolveMatch
{
	uint32_t camera;
	uint32_t blob;
	uint32_t led;
	float residual_px;
};

struct JointSolveResult
{
	bool ok{false};
	xrt_pose Tcv_world_device{};
	uint32_t matches{0};
	uint32_t cameras_used{0};
	float rms_px{0.0f};
	//! LEDs predicted clearly visible (see @ref JointSolveParams::coverage_margin_deg), and the fraction matched.
	uint32_t visible_leds{0};
	float coverage{0.0f};
	uint32_t outliers{0};
	//! Index (into the cameras passed in) of a camera left out by the dropout retry, or -1.
	int dropped_camera{-1};
	std::vector<JointSolveMatch> correspondences;
};

//! Candidates that a first-pose search refused, each by one rule.
struct Refused
{
	//! Too few lights matched, or the pose lies too far from them.
	uint32_t fit{0};
	//! It fits its lights, but too many of those that should show have no blob.
	uint32_t coverage{0};
	//! Another device explains the same blobs as well.
	uint32_t rival{0};
	//! It tips the device over, by its motion sensor. The searches don't know: @ref joint_process counts it.
	uint32_t slip{0};

	//! Counts @p r, which @ref joint_solve_refine refused by @p p.
	void
	count(const JointSolveResult &r, const JointSolveParams &p)
	{
		const bool fits = r.matches >= p.min_matches && r.rms_px <= p.max_rms_px &&
		                  (float)r.outliers <= p.max_outlier_fraction * (float)r.matches;
		(fits ? coverage : fit)++;
	}
};

/*!
 * Refine @p prior (device pose in the OpenCV-convention world) against every camera's blobs.
 *
 * @return true if the pose converged with at least @ref JointSolveParams::min_matches correspondences and an RMS
 * below @ref JointSolveParams::max_rms_px. @p out is filled either way, for diagnostics.
 */
bool
joint_solve_refine(const std::vector<JointSolveCamera> &cameras,
                   const t_constellation_tracker_led_model &model,
                   const xrt_pose &prior,
                   const JointSolveParams &params,
                   JointSolveResult &out);

/*!
 * As above, with a separate orientation prior (same world) used when @ref JointSolveParams::orientation_prior_sigma_deg
 * is set. @p prior still provides the starting pose.
 */
bool
joint_solve_refine(const std::vector<JointSolveCamera> &cameras,
                   const t_constellation_tracker_led_model &model,
                   const xrt_pose &prior,
                   const xrt_quat &orientation_prior,
                   const JointSolveParams &params,
                   JointSolveResult &out);

} // namespace xrt::tracking::constellation
