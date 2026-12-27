import { motion } from "motion/react";
import { type FC, Fragment, type ReactNode, useMemo } from "react";
import {
	Area,
	Bar,
	CartesianGrid,
	ComposedChart,
	Legend,
	Line,
	Tooltip,
	XAxis,
	YAxis,
} from "recharts";
import type { LinkMinute } from "@/api/gen/model/linkMinute";
import { ROW } from "@/components/stagger";
import { fmtClockDuration, fmtNumber, fmtSpan } from "@/lib/format";
import { m } from "@/paraglide/messages";
import {
	axisTick,
	ChartFrame,
	gridStroke,
	legendStyle,
	tooltipStyle,
} from "./charts";
import { ChartBlock } from "./helpers";
import { bitrateCeiling, type LinkRow, linkSessions } from "./link";

type Key = keyof LinkRow;

const AXIS_W = 44;

/** A value, or a range as `20–40`; a range that did not move is one value. */
function fmtRange(v: unknown, digits: number): string {
	const ends = (Array.isArray(v) ? v : [v]).map((n) =>
		fmtNumber(Number(n), digits),
	);
	return [...new Set(ends)].join("–");
}

/**
 * The frame the three charts share: a slot per minute since the session's first row. The rows are
 * evenly spaced, so the slots are to scale; only a session's last one can be shorter, and the
 * tooltip gives each its span.
 */
const MinuteChart: FC<{
	rows: LinkRow[];
	format: (v: unknown, key: Key) => string;
	/** The left axis' top. Without one the left axis fits the counts and a right axis joins it; with
	 * one the right axis' room stays empty, so a minute sits at the same place in all three. */
	ceiling?: number;
	children: ReactNode;
}> = ({ rows, format, ceiling, children }) => {
	const counts = {
		tick: axisTick,
		stroke: gridStroke,
		width: AXIS_W,
		allowDecimals: false,
		domain: [0, (max: number) => Math.max(max, 5)] as [
			number,
			(max: number) => number,
		],
		tickFormatter: (v: number) => fmtNumber(v),
	};
	return (
		<ChartFrame>
			<ComposedChart
				data={rows}
				margin={{ top: 6, right: ceiling ? 8 + AXIS_W : 8, left: 0, bottom: 0 }}
			>
				<CartesianGrid strokeDasharray="3 3" stroke={gridStroke} />
				<XAxis
					dataKey="t"
					scale="band"
					tick={axisTick}
					stroke={gridStroke}
					interval="preserveStartEnd"
					minTickGap={24}
					tickFormatter={(t: number) => fmtSpan(Math.round(t / 60) * 60)}
				/>
				<YAxis
					yAxisId="left"
					{...counts}
					{...(ceiling && { domain: [0, ceiling], allowDataOverflow: true })}
				/>
				{!ceiling && <YAxis yAxisId="right" orientation="right" {...counts} />}
				<Tooltip
					contentStyle={tooltipStyle}
					includeHidden
					itemSorter={() => 0}
					formatter={(v, _name, item) => format(v, item.dataKey as Key)}
					labelFormatter={(label, [first]) => {
						const row: LinkRow | undefined = first?.payload;
						const start = Number(label);
						return `${fmtClockDuration(start)}–${fmtClockDuration(start + (row?.secs ?? 0))}`;
					}}
				/>
				<Legend wrapperStyle={legendStyle} itemSorter={null} />
				{children}
			</ComposedChart>
		</ChartFrame>
	);
};

/** What every series here says about itself. */
const series = (
	dataKey: Key,
	name: string,
	stroke: string,
	yAxisId: "left" | "right" = "left",
) => ({ dataKey, name, stroke, yAxisId, isAnimationActive: false });

const line = (...args: Parameters<typeof series>) => ({
	...series(...args),
	type: "monotone" as const,
	dot: false,
});

const bar = (...args: Parameters<typeof series>) => ({
	...series(...args),
	fill: args[2],
	fillOpacity: 0.5,
	maxBarSize: 48,
});

/** A line of the tooltip with no mark on the chart. */
const fact = (dataKey: Key, name: string) => ({
	...line(dataKey, name, "var(--muted-foreground)"),
	hide: true,
	legendType: "none" as const,
});

const LossChart: FC<{ rows: LinkRow[] }> = ({ rows }) => (
	<MinuteChart
		rows={rows}
		format={(v, key) =>
			key === "fec" ? `${fmtRange(v, 0)} %` : fmtRange(v, 0)
		}
	>
		<Bar {...bar("head", m.stats_link_loss_head(), "#6c5bf3")} stackId="loss" />
		<Bar {...bar("mid", m.stats_link_loss_mid(), "#22a2f2")} stackId="loss" />
		<Bar {...bar("tail", m.stats_link_loss_tail(), "#1fb6a8")} stackId="loss" />
		<Line
			{...line("unrecovered", m.stats_link_unrecovered(), "#f25c8a", "right")}
		/>
		<Line {...fact("fec", m.stats_link_fec())} />
		<Line {...fact("sockDrops", m.stats_link_sock_drops())} />
	</MinuteChart>
);

/** A link far above the stream is a line of the tooltip: on the axis it would flatten the rest. */
const BitrateChart: FC<{ rows: LinkRow[] }> = ({ rows }) => {
	const ceiling = bitrateCeiling(rows);
	const linkShows = rows.some((r) => r.link != null && r.link <= ceiling);
	return (
		<MinuteChart
			rows={rows}
			ceiling={ceiling}
			format={(v, key) => fmtRange(v, key === "backoffs" ? 0 : 1)}
		>
			<Area
				{...series("target", m.stats_bitrate_target(), "#94a3b8")}
				type="monotone"
				fill="#94a3b8"
				fillOpacity={0.3}
			/>
			<Line {...line("sent", m.stats_link_sent(), "#1fb6a8")} />
			<Line
				{...(linkShows
					? line("link", m.stats_link_rate(), "#f2a922")
					: fact("link", m.stats_link_rate()))}
			/>
			<Line {...fact("backoffs", m.stats_link_backoffs())} />
		</MinuteChart>
	);
};

const RecoveryChart: FC<{ rows: LinkRow[] }> = ({ rows }) => (
	<MinuteChart rows={rows} format={(v) => fmtRange(v, 0)}>
		<Bar {...bar("resent", m.stats_link_resent(), "#1fb6a8", "right")} />
		<Line {...line("keyframeReq", m.stats_link_keyframe_req(), "#f25c8a")} />
		<Line {...line("idr", m.stats_link_idr(), "#f2a922")} />
		<Line {...line("rfi", m.stats_link_rfi(), "#22a2f2")} />
		<Line
			{...line("rfiDeclined", m.stats_link_rfi_declined(), "#9b6cf3")}
			strokeDasharray="4 3"
		/>
	</MinuteChart>
);

/**
 * The link's history, minute by minute: what was lost, what the bitrate did, what recovery took.
 * Each session has its own three charts, under a heading when the recording holds several.
 */
export const LinkCharts: FC<{ link: readonly LinkMinute[] }> = ({ link }) => {
	const sessions = useMemo(() => linkSessions(link), [link]);
	return sessions.map((rows, i) => (
		<Fragment key={i}>
			{sessions.length > 1 && (
				<motion.h3 variants={ROW} className="font-medium">
					{m.stats_link_session({ number: i + 1 })}
				</motion.h3>
			)}
			<ChartBlock
				title={m.stats_link_loss_title()}
				desc={m.stats_link_loss_desc()}
			>
				<LossChart rows={rows} />
			</ChartBlock>
			<ChartBlock title={m.stats_link_bitrate_title()}>
				<BitrateChart rows={rows} />
			</ChartBlock>
			<ChartBlock
				title={m.stats_link_recovery_title()}
				desc={m.stats_link_recovery_desc()}
			>
				<RecoveryChart rows={rows} />
			</ChartBlock>
		</Fragment>
	));
};
