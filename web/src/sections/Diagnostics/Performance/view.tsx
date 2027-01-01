import { motion } from "motion/react";
import type { FC, ReactNode } from "react";
import { ROW, Stagger } from "@/components/stagger";
import { m } from "@/paraglide/messages";

/**
 * The Performance segment's LAYOUT — the single source of how the cards stack. Both the live page
 * (`index.tsx`, slots = the self-contained `*Section` containers) and Storybook (slots = the pure
 * cards with mock state) fill these slots, so the arrangement can never drift between them. `live`
 * and `detail` are nullable slots — the page passes them only when armed / a recording is selected.
 * `pick` chooses the host the cards read, on a host with seats.
 */
export const StatsView: FC<{
	pick?: ReactNode;
	control: ReactNode;
	live: ReactNode;
	recordings: ReactNode;
	detail: ReactNode;
}> = ({ pick, control, live, recordings, detail }) => (
	<Stagger className="flex flex-col gap-card">
		<motion.div
			variants={ROW}
			className="flex flex-wrap items-center justify-between gap-3"
		>
			<p className="text-sm text-muted-foreground">{m.stats_subtitle()}</p>
			{pick}
		</motion.div>
		{control}
		{live}
		{recordings}
		{detail}
	</Stagger>
);
