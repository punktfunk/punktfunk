// The rows behind a recording's per-minute link charts.
import type { LinkMinute } from "@/api/gen/model/linkMinute";

/** One minute as the charts plot it: counts as recorded, rates in Mbit/s, ranges as pairs. */
export type LinkRow = {
	/** Seconds between the session's first row and this one's start. */
	t: number;
	secs: number;
	head: number | null;
	mid: number | null;
	tail: number | null;
	unrecovered: number | null;
	sockDrops: number | null;
	fec: [number, number];
	target: [number, number];
	sent: number;
	link: number | null;
	backoffs: number;
	keyframeReq: number;
	idr: number;
	rfi: number;
	rfiDeclined: number;
	resent: number;
};

/**
 * A recording's link rows as chart rows, one list per session in the order the sessions first
 * appear. Two sessions that ran at once interleave in the recording.
 *
 * A minute without a loss report from the client has no loss values: a zero would read as "no
 * loss". A link rate of 0 means the client reported none.
 */
export function linkSessions(link: readonly LinkMinute[]): LinkRow[][] {
	const sessions = new Map<number, LinkRow[]>();
	for (const l of link) {
		const rows = sessions.get(l.session_id) ?? [];
		sessions.set(l.session_id, rows);
		const prev = rows.at(-1);
		const heard = l.windows > 0;
		rows.push({
			t: prev ? prev.t + prev.secs : 0,
			secs: l.secs,
			head: heard ? l.loss_head : null,
			mid: heard ? l.loss_mid : null,
			tail: heard ? l.loss_tail : null,
			unrecovered: heard ? l.unrecovered : null,
			sockDrops: heard ? l.sock_drops : null,
			fec: [l.fec_min_pct, l.fec_max_pct],
			target: [l.abr_min_kbps / 1000, l.abr_max_kbps / 1000],
			sent: l.egress_kbps / 1000,
			link: l.link_kbps > 0 ? l.link_kbps / 1000 : null,
			backoffs: l.abr_backoffs,
			keyframeReq: l.keyframe_req,
			idr: l.idr,
			rfi: l.rfi,
			rfiDeclined: l.rfi_declined,
			resent: l.resend_pkts,
		});
	}
	return [...sessions.values()];
}

/** A link this many times the stream's own top rate is no limit to it. */
const LINK_NEAR = 3;

/**
 * Top of the bitrate axis, in Mbit/s: the stream's rates plus headroom, and the link rate where
 * it comes near them. A gigabit link would press a 40 Mbit/s stream flat against the axis.
 */
export function bitrateCeiling(rows: readonly LinkRow[]): number {
	const stream = Math.max(...rows.flatMap((r) => [r.target[1], r.sent]));
	const near = rows
		.map((r) => r.link ?? 0)
		.filter((link) => link <= stream * LINK_NEAR);
	return Math.max(stream, ...near) * 1.2 || 1;
}
