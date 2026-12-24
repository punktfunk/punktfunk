# Vendored: pieces of Monado's Mac port (cut and patched)

- **Upstream:** <https://github.com/NikNakk/monado>, the Mac port of
  [Monado](https://gitlab.freedesktop.org/monado/monado), commit
  `9982f4a64007da95a35dc10a0c29c7aa90ab0753` (2026-11-08).
- **Licence:** Boost Software License 1.0 (`LICENSES/BSL-1.0.txt`). Every file keeps its
  copyright and SPDX header.
- **Used by:** `../../hands/pf_hands.cpp`, which gives these pieces their C interface, and
  `../../hands/pf_hands_learn.cpp`, which learns how the cameras stand to each other.
- **Watch:** the row in `compliance/vendored-components.md`.

Paths below are the same here and upstream. Nothing here comes from PSVR2Toolkit.

## Copied unchanged

- `src/xrt/include/xrt/`: `xrt_defines.h`, `xrt_compiler.h`, `xrt_results.h`
- `src/xrt/include/tracking/t_constellation.h`
- `src/xrt/auxiliary/math/`: `m_eigen_interop.hpp`, `m_mathinclude.h`
- `src/xrt/tracking/constellation/joint_pose_solver.cpp`: one pose from all cameras

`xrt_compiler.h` includes `xrt_windows.h` and `xrt_config_os.h` under MSVC. Both are left out:
no Windows build compiles the solver.

## Copied and changed

- `src/xrt/auxiliary/math/m_base.cpp`: cut to eight functions and their helpers, bodies
  unchanged. `m_api.h`: cut to its defines and the declarations of those eight.
- `src/xrt/auxiliary/tracking/t_camera_models.h`, `.hpp`, `.cpp`: `t_tracking.h`, and with it
  Monado's frame types and log, is not included; the enum `t_camera_distortion_model` is copied
  from it into `t_camera_models.h`. `t_camera_model_params_from_t_camera_calibration` and its
  helper `interpret_as_rt8` are gone. The unused includes of `m_vec2.h` and `m_matrix_2x2.h` are
  replaced by `<assert.h>`.
- `src/xrt/tracking/constellation/t_constellation_tracker_internal.hpp`: cut to
  `JointDeviceState`, without its `Loss` record. Added: its `last_calm_ns` and `was_confirmed`, `JointDevice`, `JointCameraView`
  and the declarations of `joint_process`, `joint_predict`, `joint_down`, `joint_silent` and `joint_push`, so the joint step runs
  without the tracker object, its threads and its cameras. Added too: `joint_searched`,
  `joint_unconfirmed` and `joint_slipped`, which tell the caller what became of a device and change nothing.
- `t_constellation_tracker_joint.cpp` beside it: cut to the order of work of one exposure, as
  `joint_process`: follow each device from its prediction, then search for the ones not found by
  the stereo and the oriented first-pose searches over the free blobs, and confirm over three
  solves. Gone: the worker thread, the exposure assembly, timing, counters, log, loss accounting,
  the data recorder and the `PRIOR_REACQUIRE` branch. The oriented search is always on, with a
  coverage of 0.5; the comment on `kOrientedMinCoverage` is ours. `K_CONFIRM`, `K_SIGMA`,
  `K_GATE`, `K_FIRST` and `K_RMS` keep upstream's values.
  - B, `K_OWN`: a device found again within 0.1 s keeps its track if its turn is the motion
    sensor's within 10 degrees and it moved slower than 12 m/s.
  - D, `K_REALIGN`: the alignment of the motion sensor's turn is taken afresh at every exposure.
  - `kTippedDeg`: a fit that puts down in another place than the motion sensor does is refused, in all three
    steps, while the expected turn's down agrees with the sensor's (`kLevelDeg`). A device that
    keeps turning for 0.25 s without a solve is let go (`kCalmRadS`), one with no confirmed pose yet
    after 0.25 s at any rate (`was_confirmed`).
    At rest no fit puts down further off than `kLevelDeg` either, so fewer small slips add up. One that tips
    the device by less passes, and in some attitudes a larger one still gets in by steps.
  - `joint_silent`: a device without a motion report within 100 ms of the exposure is followed, unchecked,
    but not searched for.
- `joint_pose_solver.hpp`: added `WorkBudget`, `budget_spend` and `budget_refine_steps`, the work
  one exposure's first-pose searches may do, in steps of about 1 ns on an Apple M-series core. And
  `Refused`, the candidates a search refused, by rule. `joint_process` adds the ones that tip the device over.
- `stereo_bootstrap.cpp`, `.hpp` and `oriented_bootstrap.cpp`, `.hpp`: a budget pointer in the
  parameters. A search charges its steps and ends without a pose when the budget runs out; with
  budget left it does exactly what upstream's does. The results have a `Refused`, which is counted
  and never read there. The comment on the oriented search's coverage of 0.5 is ours: upstream's says
  the orientation prior rules out a pose slipped round the ring.
- `t_imu_optical_filter.cpp`, `.h`:
  - F1, `K_START`: `initial_velocity_sigma_m_s` is 5 m/s, was 0.5.
  - F2, `K_LIMIT`: push noise of 10 m/s2 for a sample at the accelerometer's end.
    `t_imu_optical_filter_push_imu` takes a `limited` flag.
  - F3, `K_AFTER`: `reinit_after_rejections` is 2, was 5.
  - F4, `K_HOLD`: ahead of the last motion sample its push goes on, turning with the controller,
    in steps of 4 ms.
  - E, `K_RESPEED`: a restart after refused poses starts at the speed from the refused pose to
    the new one, sigma 1 m/s.
  - A restart keeps how surely the biases are known, not only their values.
  - `gyro_noise_per_rate`, 0.02: gyro noise in proportion to the turn rate.
  - Added: `t_imu_optical_filter_get_relation_far`, `_copy`, `_covered`, `_seen`, `_hold` and
    `_finite`.

## Used by the learner

`pf_hands_learn.cpp` is ours and calls `stereo_bootstrap` with `WorkBudget`, unchanged. It adds no
file and no change to this folder. One rule in it follows Monado: of two hands found in one exposure
the one with more matches, by more than two, or else the smaller error goes first, as in
`t_constellation_tracker_joint.cpp`. The fit of the cameras, the vote that names their lights and the
checks are not from Monado.

## Not copied

The tracker object, its threads, log and debug window, the frame types, the blob watchers, the
dataset reader, the replay tool, the correspondence search, and the `pssense` driver. Its light
table is the source of `../../src/hands/light_table.rs`, which says so.

## Re-sync

Diff the new commit against the one above for the paths listed, port what applies by hand and
keep this list current. `cargo test -p pf-psvr2 --features hands` then checks the solver on
made-up motion. Of the changes above it sees nine: each of these, taken out, fails a test.

- B, `K_OWN`, and D, `K_REALIGN`
- a restart keeps how surely the biases are known
- `gyro_noise_per_rate`
- `kTippedDeg`
- the limit at rest of `kLevelDeg`
- `joint_silent`
- `kCalmRadS`
- `was_confirmed`

It does not see F1, F2, F3, F4 and E: with any one of them taken out every test still passes. For
those, run `tests/hands_sitting.rs` on a recording before and after, and compare the two outputs.
No test takes out the work budget.
