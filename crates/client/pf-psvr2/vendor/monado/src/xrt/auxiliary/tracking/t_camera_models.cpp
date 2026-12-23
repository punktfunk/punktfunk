// Copyright 2023, Collabora, Ltd.
// Copyright 2026, Beyley Cardellio
// SPDX-License-Identifier: BSL-1.0
/*!
 * @file
 * @brief  Camera (un)projection functions for various camera models.
 * @author Moshi Turner <moshiturner@protonmail.com>
 * @author Beyley Cardellio <ep1cm1n10n123@gmail.com>
 * @ingroup aux_tracking
 *
 * Some notes:
 * These functions should return exactly the same values as basalt-headers, down to floating point bits.
 *
 * They were mainly written as an expedient way to stop depending on OpenCV-based (un)projection code in Monado's hand
 * tracking code, and to encourage compiler optimizations through inlining.
 *
 * Current users:
 *
 * * Mercury hand tracking
 * * Constellation tracker
 */

#include "t_camera_models.hpp"

#include <assert.h>


using namespace xrt::auxiliary::tracking::camera_models;

/*
 * Exported C functions.
 */

bool
t_camera_models_unproject(
    const t_camera_model_params *dist, const float x, const float y, float *out_x, float *out_y, float *out_z)
{
	switch (dist->model) {
	case T_DISTORTION_PINHOLE: {
		return pinhole_unproject(*dist, x, y, *out_x, *out_y, *out_z);
	};
	case T_DISTORTION_OPENCV_RADTAN_8: {
		return rt8_unproject(*dist, x, y, *out_x, *out_y, *out_z);
	}; break;
	case T_DISTORTION_FISHEYE_KB4: {
		return kb4_unproject(*dist, x, y, *out_x, *out_y, *out_z);
	}; break;
	// Return false so we don't get warnings on Release builds.
	default: assert(false); return false;
	}
}

bool
t_camera_models_unproject_and_flip(
    const t_camera_model_params *dist, const float x, const float y, float *out_x, float *out_y, float *out_z)
{
	bool ret = t_camera_models_unproject(dist, x, y, out_x, out_y, out_z);

	*out_z *= -1;
	*out_y *= -1;
	return ret;
}

void
t_camera_models_undistort(const t_camera_model_params *dist, const float x, const float y, float *out_x, float *out_y)
{
	return undistort(*dist, x, y, *out_x, *out_y);
}

bool
t_camera_models_project(const t_camera_model_params *dist, //
                        const float x,                     //
                        const float y,                     //
                        const float z,                     //
                        float *out_x,                      //
                        float *out_y)
{
	return project(*dist, x, y, z, *out_x, *out_y);
}

bool
t_camera_models_flip_and_project(const t_camera_model_params *dist, //
                                 const float x,                     //
                                 const float y,                     //
                                 const float z,                     //
                                 float *out_x,                      //
                                 float *out_y)
{
	float _y = y * -1;
	float _z = z * -1;

	return t_camera_models_project(dist, x, _y, _z, out_x, out_y);
}
