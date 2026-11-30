import type { PartialAnimationTheme } from "@unom/ui/animation";
import { type HTMLMotionProps, motion } from "motion/react";
import type { FC } from "react";

/** The house cadence, in seconds between siblings. */
export const STAGGER_GAP = 0.1;

/** Rows are lighter than cards: a tighter gap, a shorter rise. */
export const ROW_GAP = 0.05;
export const ROW = { from: { opacity: 0, y: 6 }, enter: { opacity: 1, y: 0 } };
/** For a part of a row that arrives after the row: a rise inside it would jolt the line. */
export const FADE = { from: { opacity: 0 }, enter: { opacity: 1 } };

/** Something leaving while the operator watches. An object, so the element keeps inheriting. */
export const ROW_EXIT = { opacity: 0, y: 6, transition: { duration: 0.15 } };
export const CARD_EXIT = { opacity: 0, transition: { duration: 0.15 } };

/** The eleventh sibling on starts with the tenth: 35 rows would otherwise take 1.7 s. */
const LAST_SLOT = 9;

/** A sibling's delay: `gap` per place before it, capped at the tenth. */
export const capped = (gap: number) => (i: number) =>
	Math.min(i, LAST_SLOT) * gap;

/**
 * The stagger-container contract as plain props, for a container that must be a specific element
 * (`motion.nav`, `motion.ul`) rather than the `<Stagger>` div below.
 *
 * Both variants are named: a motion element only propagates a variant it names. The timing sits in
 * `enter`, not on `transition`: motion staggers children that mount together into a container that
 * already animated by its variant's `delayChildren`, so data that answers late still cascades.
 */
export const staggerProps = (gap: number = STAGGER_GAP) => ({
	variants: {
		enter: { transition: { delayChildren: capped(gap) } },
		from: {},
	},
});

/** `@unom/ui`'s theme with `Section`'s timing moved into `enter`, as `staggerProps` does. */
export const ANIMATION_THEME: PartialAnimationTheme = {
	section: {
		variants: { container: { ...staggerProps().variants, exit: {} } },
	},
};

/**
 * The console's on-mount cadence: siblings arrive one after another, not all on the same frame.
 *
 * `Card`, `Button` and `Checkbox` inherit `from`/`enter` from their nearest motion ancestor, which
 * owns the timing. `<Section>` staggers its descendants; a card does not, so a grid of cards inside
 * a card lands at once unless this wraps it.
 *
 * A container that mounts after its ancestor animated (loaded data, a tab panel) enters by itself
 * and staggers its children; siblings that mount together into one stagger among themselves.
 *
 * `root` is only for a group with no motion ancestor at all (a bare page, a portal): it runs
 * `from → enter` itself. Under a `<Section>` or a card it would run beside the page's cadence.
 * A child that names a variant label (`exit="exit"`) stops inheriting; give it an object.
 */
export const Stagger: FC<
	HTMLMotionProps<"div"> & {
		/** Seconds between siblings. */
		gap?: number;
		/** Drive the enter animation instead of inheriting it — see above. */
		root?: boolean;
	}
> = ({ gap, root = false, ...props }) => (
	<motion.div
		{...(root ? { initial: "from", animate: "enter" } : {})}
		{...staggerProps(gap)}
		{...props}
	/>
);
