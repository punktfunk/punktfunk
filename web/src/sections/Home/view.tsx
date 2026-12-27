import Section from "@unom/ui/section";
import { motion } from "motion/react";
import type { FC, ReactNode } from "react";
import type { RuntimeStatus } from "@/api/gen/model/runtimeStatus";
import { QueryState } from "@/components/query-state";
import { ROW, ROW_GAP, Stagger, staggerProps } from "@/components/stagger";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import type { Loadable } from "@/lib/query";
import { m } from "@/paraglide/messages";

/**
 * The Home LAYOUT — one question: what needs attention? The live page (`index.tsx`) and the
 * stories fill the same slots.
 *
 * `attention` sits above the status query on purpose: a host whose `/status` fails is exactly
 * when its health checks are worth reading. With nothing live, *Now* says so and offers `idle`,
 * the way in for a device; the past sessions are a card of their own.
 */
export const HomeView: FC<{
	/** The page's actions, beside its title. */
	actions?: ReactNode;
	attention?: ReactNode;
	status: Loadable<RuntimeStatus>;
	live: boolean;
	now: ReactNode;
	/** Under "Nothing is streaming": how a device connects. A `ROW` motion element, so it staggers in. */
	idle?: ReactNode;
	/** The last few sessions, as a card; absent while the host remembers none. */
	sessions?: ReactNode;
	recent?: ReactNode;
}> = ({ actions, attention, status, live, now, idle, sessions, recent }) => (
	<Section maxWidth={false}>
		<div className="flex flex-col gap-card">
			<motion.div
				variants={ROW}
				className="flex flex-wrap items-center justify-between gap-3"
			>
				<h1 className="text-2xl font-semibold">{m.nav_home()}</h1>
				{actions && (
					<div className="flex flex-wrap items-center gap-1">{actions}</div>
				)}
			</motion.div>
			{attention}
			<Card>
				<CardHeader>
					<CardTitle>{m.home_now()}</CardTitle>
				</CardHeader>
				<CardContent>
					<QueryState
						isLoading={status.isLoading}
						error={status.error}
						refetch={status.refetch}
					>
						{/* Each branch mounts once /status answers: its own container staggers it. */}
						{live ? (
							<motion.ul
								{...staggerProps(ROW_GAP)}
								className="flex flex-col divide-y"
							>
								{now}
							</motion.ul>
						) : (
							<Stagger className="space-y-4">
								<motion.p
									variants={ROW}
									className="text-sm text-muted-foreground"
								>
									{m.home_now_empty()}
								</motion.p>
								{idle}
							</Stagger>
						)}
					</QueryState>
				</CardContent>
			</Card>
			{sessions}
			{recent}
		</div>
	</Section>
);
