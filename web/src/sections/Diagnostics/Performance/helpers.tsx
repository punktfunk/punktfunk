import { motion } from "motion/react";
import type { FC, ReactNode } from "react";
import { ROW } from "@/components/stagger";
import { fmtDateTime } from "@/lib/format";
import { m } from "@/paraglide/messages";

/** Locale-aware (see lib/format.ts) — a bare `toLocaleString` follows the BROWSER, not the app. */
export function fmtTimestamp(unixMs: number): string {
	return fmtDateTime(unixMs);
}

export function kindLabel(kind: string): string {
	if (kind === "gamestream") return m.stats_kind_gamestream();
	if (kind === "native") return m.stats_kind_native();
	if (kind === "web") return m.stats_kind_web();
	return kind;
}

export const Stat: FC<{ label: string; value: string }> = ({
	label,
	value,
}) => (
	<div className="flex flex-col">
		<dt className="text-xs text-muted-foreground">{label}</dt>
		<dd className="font-medium">{value}</dd>
	</div>
);

/** A titled chart. It enters as a row, so a group of them inside a `<Stagger>` arrives in turn. */
export const ChartBlock: FC<{
	title: string;
	desc?: string;
	children: ReactNode;
}> = ({ title, desc, children }) => (
	<motion.div variants={ROW} className="space-y-2">
		<div>
			<h3 className="text-sm font-medium">{title}</h3>
			{desc && <p className="text-xs text-muted-foreground">{desc}</p>}
		</div>
		{children}
	</motion.div>
);
