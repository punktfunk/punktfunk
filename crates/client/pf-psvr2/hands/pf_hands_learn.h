/*
 * pf_hands_learn: learns where a headset's four cameras really look, from the lights of the two controllers in
 * ordinary use, starting from the factory's numbers. One object per headset. No thread, no clock, no file, no
 * global state. Clock, axes and the handling of bad input are those of pf_hands.h.
 *
 * Every call but pf_hands_learn_work is cheap. The work is cut into pieces: pf_hands_learn_add stores an exposure
 * and says whether work is due, and pf_hands_learn_work does one piece. Call both from one thread of low priority,
 * never from a USB callback and never under a lock the tracker needs.
 */
#ifndef PF_HANDS_LEARN_H
#define PF_HANDS_LEARN_H

#include "pf_hands.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct pf_hands_learn pf_hands_learn;

/* What a rig must pass, one bit each. In pf_hands_learned.refused a set bit is a check that failed. */
enum {
	PF_LEARN_POSES = 1,     /* 40 hand poses in 8 cells of 6 cm: hands that moved */
	PF_LEARN_HALVES = 2,    /* odd and even seconds learned apart agree within 0.35 px */
	PF_LEARN_UNSEEN = 4,    /* the half not learned from is left with less than 0.4 px */
	PF_LEARN_LIGHTS = 8,    /* 40 lights in each learned camera, in each half */
	PF_LEARN_EXPLAINED = 16, /* each learned camera sees 80 % of the lights that face it */
	PF_LEARN_RANGE = 32,    /* within 5 degrees, 6 mm and 3 % of the factory */
	PF_LEARN_CAMERAS = 64,  /* three cameras learned, and one left out has hardly faced a light */
	PF_LEARN_NO_MEMORY = 1 << 30 /* no check, for tests only: see pf_hands_learn_ignore */
};

typedef struct pf_hands_learned
{
	/*
	 * The rig, for pf_hands_new. A camera not learned yet has a picture of 1 x 1 pixels, in which the tracker
	 * expects no light: give it none.
	 */
	pf_camera cameras[4];
	uint32_t version;     /* 0: none passed yet. Counts up with each rig worth swapping in */
	uint32_t learned;     /* bit c: camera c is learned */
	bool stale;           /* the rig handed out, or the known one, no longer fits. Ends with the next version */
	bool done;            /* learned well enough: only one exposure a second is still used */
	/* The newest fit, passed or not, for the log. */
	uint32_t refused;     /* the checks it failed */
	uint32_t fits, starts; /* how many fits and starts so far */
	uint32_t poses, cells;
	uint32_t lights[4];   /* lights matched in each camera */
	uint32_t faced[4];    /* lights that faced each camera squarely, matched or not */
	float explained[4];   /* the part of those that was matched */
	float left_px, halves_px, unseen_px; /* median left over; how far the halves differ; left over in the other half */
	float turned_deg[4], moved_mm[4], size[4]; /* against the factory; camera 0 is the frame */
} pf_hands_learned;

/*
 * factory: the cameras by the factory's numbers, as for pf_hands_new. known: a rig learned before, or NULL. It is
 * the first to be tried, and version stays 0 until a camera joins it, it proves wrong, or 400 poses say better. Of
 * its lenses fx alone is read, the rest is the factory's. A camera with a picture of 1 x 1 pixels in it is not
 * learned. A rig outside PF_LEARN_RANGE counts as none. NULL is returned for an argument pf_hands_new refuses.
 */
pf_hands_learn *
pf_hands_learn_new(const pf_camera factory[4],
                   const pf_camera known[4],
                   const pf_controller *left,
                   const pf_controller *right);

void
pf_hands_learn_free(pf_hands_learn *learn);

/*
 * The lights of one exposure, as given to pf_hands_lights. At most ten a second are kept, the others return at once.
 * Copies them and returns whether work is due. An exposure with more than 60 lights in one camera is not
 * used. An exposure not later than the one before is ignored, one more than 500 ms earlier too, once; the next one
 * then counts as the new clock.
 */
bool
pf_hands_learn_add(pf_hands_learn *learn, int64_t t_ns, const pf_light *const lights[4], const uint32_t count[4]);

/*
 * One piece of the work that is due: one search in one exposure, or one fit. Returns whether more is due. Between
 * two pieces the object may take an exposure, be asked for its result or be freed. The longest piece is a fit over
 * 400 poses, under 55 ms of processor time on an M-series Mac; a search is under 20 ms. When memory runs out, the
 * poses collected are lost and the result stays.
 */
bool
pf_hands_learn_work(pf_hands_learn *learn);

/* The newest rig that passed, false while none has. *out is written either way. */
bool
pf_hands_learn_result(const pf_hands_learn *learn, pf_hands_learned *out);

/*
 * For tests only, nothing in the app calls it: the checks in this mask no longer hold a rig back. They are still
 * reported. With PF_LEARN_NO_MEMORY the next piece of work ends as if memory had run out.
 */
void
pf_hands_learn_ignore(pf_hands_learn *learn, uint32_t checks);

#ifdef __cplusplus
}
#endif

#endif
