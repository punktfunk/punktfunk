// Copyright 2026, Beyley Cardellio
// SPDX-License-Identifier: BSL-1.0
/*!
 * @file
 * @brief  Internal ures for the constellation tracker.
 * @author Beyley Cardellio <ep1cm1n10n123@gmail.com>
 * @ingroup tracking
 */

#pragma once

#include "tracking/t_constellation.h"
#include "tracking/t_camera_models.h"

#include "math/m_api.h"

#include "joint_pose_solver.hpp"

#include <cstddef>
#include <cstdint>

/*
 *
 * Joint multi-camera path (t_constellation_tracker_joint.cpp)
 *
 */

//! Per-device state of the joint path, kept between exposures.
struct JointDeviceState
{
	bool tracking{false};
	//! Last joint solve, in the tracker's OpenCV-convention world.
	xrt_pose Tcv_world_device{};
	int64_t last_solved_ns{0};
	//! The last exposure after its first confirmed pose at which it turned no faster than kCalmRadS.
	int64_t last_calm_ns{0};
	//! It had a confirmed pose since this state was last reset.
	bool was_confirmed{false};
	uint32_t consecutive_failures{0};
	//! Consecutive solves since the last bootstrap; poses are only pushed once this confirms the track.
	uint32_t confirmations{0};
	/*!
	 * Rotation from the device's predicted-orientation world into this world, refreshed from every solve
	 * (align = solved * predicted^-1). The predicted orientation is the device's IMU orientation, which need not be
	 * in the optical world (the Sense driver's is not), but it rotates consistently between exposures.
	 */
	bool have_align{false};
	xrt_quat align{0.0f, 0.0f, 0.0f, 1.0f};
	//! Cameras used by the last solve.
	uint32_t last_cameras_used{0};
};

//! One device of the joint path: its LED model, in the tracker's OpenCV convention, its state and its newest search.
struct JointDevice
{
	const t_constellation_tracker_led_model *led_model;
	JointDeviceState state;
	//! What the newest first-pose search for it refused, and whether that search ended for want of budget.
	xrt::tracking::constellation::Refused refused{};
	bool out_of_budget{false};
};

//! One camera of an exposure: its pose in the world (OpenXR convention), its lens and its blobs.
struct JointCameraView
{
	xrt_pose Txr_world_cam;
	const t_camera_model_params *model;
	int width;
	int height;
	const t_blob *blobs;
	uint32_t blob_count;
};

/*!
 * Supplied by the caller of @ref joint_process. @ref joint_predict is the device's tracking source: its predicted
 * relation at a moment. @ref joint_down gives down as a unit vector in the device's axes, from its motion sensor and
 * not from any fit; false if it can't for that moment. @ref joint_silent is true where the motion sensor gave nothing
 * near a moment that @ref joint_down could go by. @ref joint_push receives each confirmed pose. @ref joint_searched is
 * told once of each device searched for: whether it was found, whether the budget had run out if not, and what its last
 * search refused. @ref joint_unconfirmed is told when a found device is lost before its poses are confirmed,
 * @ref joint_slipped when a followed one is refused because the fit tips it over.
 */
void
joint_predict(void *owner, size_t device, int64_t when_ns, xrt_space_relation *out);
bool
joint_down(void *owner, size_t device, int64_t when_ns, xrt_vec3 *out);
bool
joint_silent(void *owner, size_t device, int64_t when_ns);
void
joint_push(void *owner, size_t device, const t_constellation_tracker_sample &sample);
void
joint_searched(void *owner,
               size_t device,
               bool found,
               bool out_of_budget,
               const xrt::tracking::constellation::Refused &refused);
void
joint_unconfirmed(void *owner, size_t device);
void
joint_slipped(void *owner, size_t device);

/*!
 * One exposure of every camera, solved on the calling thread: tracked devices refine from their prediction and
 * claim their blobs first, the rest bootstrap in a contest for the blobs left. The first-pose searches share
 * @p budget (nullptr: no limit); a device whose search runs out of it is not found in this exposure.
 */
void
joint_process(int64_t timestamp_ns,
              const JointCameraView *views,
              size_t view_count,
              JointDevice *devices,
              size_t device_count,
              xrt::tracking::constellation::WorkBudget *budget,
              void *owner);
