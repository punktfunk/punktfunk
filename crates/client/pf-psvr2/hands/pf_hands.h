/*
 * pf_hands: finds and follows the two PS VR2 Sense controllers from the headset's light lists and the
 * controllers' motion reports. One object per headset. No thread, no clock, no file, no log, no global state:
 * every time is an argument, and nothing happens between calls.
 *
 * Clock: every t_ns, at_ns and the times inside pf_hand are on one clock, the light clock, chosen by the caller.
 * Two moments on it are 1 ns apart when they are 1 ns apart in the world. Times beyond +-2^61 ns are refused.
 *
 * Axes: OpenXR. x right, y up, z backwards; a camera looks along its -z. A quaternion is x, y, z, w. The head
 * pose's world has gravity along -y. A quaternion more than 1 % from unit length is refused.
 *
 * Bad input is refused, never kept: a call that refuses changes nothing. Not thread-safe: calls on one pf_hands
 * must not overlap. Different objects are independent. Build it without -ffast-math and -ffinite-math-only: it
 * tests for NaN.
 */
#ifndef PF_HANDS_H
#define PF_HANDS_H

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct pf_hands pf_hands;

enum { PF_HANDS_LEFT = 0, PF_HANDS_RIGHT = 1 };

typedef struct pf_pose
{
	float position[3];    /* metres */
	float orientation[4]; /* x, y, z, w */
} pf_pose;

/*
 * One headset camera. The lens is the four-term Kannala-Brandt model (fisheye, as OpenCV's): the caller fits it
 * to the factory's own lens formula and moves each light by what is left (see pf_hands_lights).
 */
typedef struct pf_camera
{
	float fx, fy, cx, cy; /* pixels */
	float kb4[4];         /* k1..k4 */
	int width, height;    /* pixels */
	pf_pose in_head;      /* the camera in the frame of the pose passed to pf_hands_lights */
} pf_camera;

/* One light of a controller, in the controller's light frame. */
typedef struct pf_led
{
	float position[3]; /* metres */
	float normal[3];   /* unit length, where the light faces */
} pf_led;

/*
 * One controller: its 17 lights and its motion sensor. The library holds no light table or device number of its
 * own: src/hands/light_table.rs has the table.
 */
typedef struct pf_controller
{
	pf_led leds[17];
	float imu_turn[4];     /* turns a vector from the motion sensor's axes into the light frame */
	float imu_place[3];    /* the motion sensor in the light frame, metres */
	float accel_end[3];    /* where each accelerometer axis ends, m/s^2: a reading this large is clipped */
	float led_visibility;  /* radians, half angle: a light is seen within this angle of its normal */
	float gyro_end;        /* rad/s: a turn rate this large is clipped */
} pf_controller;

/* A light's centre in a camera's picture, pixels, after the caller's lens correction. */
typedef struct pf_light
{
	float x, y;
} pf_light;

/* A controller's pose at one moment, in the head pose's world (see pf_hands_lights). */
typedef struct pf_hand
{
	float position[3];         /* metres: the light frame's origin */
	float orientation[4];      /* x, y, z, w: the light frame */
	float velocity[3];         /* m/s */
	float angular_velocity[3]; /* rad/s, in the world */
	bool place_valid;          /* the position may be used: a pose within 300 ms, and turn_tracked */
	bool place_tracked;        /* a pose from the lights within 250 ms of at_ns, and turn_tracked */
	bool turn_tracked;         /* a motion report of this side no older than 250 ms at at_ns */
	int64_t seen_ns;           /* exposure time of the newest pose the filter took, 0 if none yet */
} pf_hand;

/*
 * What the solver did for one hand since it was last asked. A search is one for a first pose: a hand that the lights
 * of an exposure do not carry on from the exposure before is searched for in it, once more when the exposure is solved
 * a second time. A candidate is a pose that a search holds against the lights. Those refused are counted for the
 * searches that found nothing, each by one rule. Only slip counts for the others too, and for a hand carried on.
 */
typedef struct pf_counts
{
	uint32_t poses;          /* confirmed poses from the lights */
	uint32_t matched;        /* the lights those poses explain, of all cameras together */
	uint32_t searches;
	uint32_t found;          /* searches that found the hand */
	uint32_t out_of_budget;  /* searches that ended without it because an exposure's work was spent */
	uint32_t no_candidate;   /* searches in which too few lights belonged together to try a pose */
	uint32_t bad_fit;        /* candidates too far from the lights, or with fewer than five of them */
	uint32_t low_coverage;   /* candidates that fit, but too many lights that should show are missing */
	uint32_t rival;          /* candidates whose lights the other controller explains as well */
	uint32_t unconfirmed;    /* times a found hand was lost before its third solve in a row */
	uint32_t filter_refused; /* confirmed poses that the motion filter refused as too far from its own */
	uint32_t slip;           /* poses refused because they tip the controller over, by its motion sensor */
} pf_counts;

/*
 * Makes the tracker for one headset: cameras[0..3] in the camera order of the light lists, and the two
 * controllers. Returns NULL if an argument is unusable: a missing pointer, a number that is not finite, a focal
 * length or size not above zero, a quaternion or light normal more than 1 % from unit length, an end not above zero,
 * a visibility angle outside (0, pi].
 */
pf_hands *
pf_hands_new(const pf_camera cameras[4], const pf_controller *left, const pf_controller *right);

void
pf_hands_free(pf_hands *hands);

/*
 * The lever from the wrist to a controller's motion sensor, metres, in the sensor's axes. When an accelerometer
 * axis is at its end, its reading comes from the turn rate, its change and this lever instead. The caller fits it
 * from readings inside the range and may change it at any time; zero (the start) keeps the clipped reading. A
 * lever that is not finite is ignored.
 */
void
pf_hands_lever(pf_hands *hands, int side, const float lever[3]);

/*
 * One motion report of one controller, as soon as it has arrived. t_ns is the moment it was measured, on the light
 * clock: the caller fits the controller's clock to it. gyro: rad/s, accel: m/s^2, both in the sensor's axes, as
 * reported. turn: the controller's own orientation from the same report (sensor axes, its own world with gravity
 * along -y), or NULL; it finds a hand before its first pose from the lights and refuses a pose that tips the
 * controller over: by more than 7 to 10 degrees at rest, by more still in motion. One more than 1 % from unit length
 * counts as NULL.
 * A report with a number that is not finite is dropped. Against the report before it: up to 500 ms older, or less
 * than 1 ms later, it is dropped; more than 500 ms away either way, the hand starts again as in a new object and is
 * found again from the lights. A hand placed before and then lost is not searched for in an exposure with no report
 * within 100 ms of it, and no search is counted.
 *
 * Between two reports the library draws straight lines, a point about every 4 ms. A pose waiting for this report
 * is taken now, and an exposure that missed a hand is solved once more when every side's motion covers it.
 */
void
pf_hands_motion(pf_hands *hands, int side, int64_t t_ns, const float gyro[3], const float accel[3], const float turn[4]);

/*
 * The lights of one exposure of the four cameras, as soon as they have arrived, in exposure order. t_ns is the
 * exposure's moment. head: the pose, at that moment, of the frame the cameras' in_head poses are given in; the
 * caller carries the headset's own pose to the exposure. lights[c][0..count[c]-1]: the centres seen by camera c,
 * moved by the caller onto the four-term lens model; at most 250 a camera are used, a light that is not finite is
 * left out. A camera with none passes count 0. The exposure is solved before the call returns, within a fixed
 * amount of work: a search that runs out of it finds nothing in this exposure, and the exposure is not solved again.
 * An exposure not later than the one before is ignored; one more than 500 ms earlier restarts both hands. A head
 * pose that is not finite drops the exposure.
 */
void
pf_hands_lights(pf_hands *hands,
                int64_t t_ns,
                pf_pose head,
                const pf_light *const lights[4],
                const uint32_t count[4]);

/*
 * Where a controller is at at_ns, which may lie up to 250 ms after the newest motion report; past that the flags
 * are false. Returns false, and leaves *out alone, until a pose from the lights has met a motion report of this
 * side (lights seen before any report do not count), and if any number it would give is not finite.
 */
bool
pf_hands_pose(const pf_hands *hands, int side, int64_t at_ns, pf_hand *out);

/*
 * What the solver did for a hand since the last call for it, or since pf_hands_new. A hand that starts again keeps
 * its counts.
 */
void
pf_hands_take_counts(pf_hands *hands, int side, pf_counts *out);

#ifdef __cplusplus
}
#endif

#endif
