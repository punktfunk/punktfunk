import { motion } from "motion/react";
import type { FC, ReactNode } from "react";
import { ROW, Stagger } from "@/components/stagger";
import { m } from "@/paraglide/messages";

/**
 * The Performance segment's LAYOUT — the single source of how the cards stack. Both the live page
 * (`index.tsx`, slots = the self-contained `*Section` containers) and Storybook (slots = the pure
 * cards with mock state) fill these slots, so the arrangement can never drift between them. `live`
 * and `detail` are nullable slots — the page passes them only when armed / a recording is selected.
 */
export const StatsView: FC<{
	control: ReactNode;
	live: ReactNode;
	recordings: ReactNode;
	detail: ReactNode;
}> = ({ control, live, recordings, detail }) => (
	<Stagger className="flex flex-col gap-card">
		<motion.p variants={ROW} className="text-sm text-muted-foreground">
			{m.stats_subtitle()}
		</motion.p>
		{control}
		{live}
		{recordings}
		{detail}
	</Stagger>
);
