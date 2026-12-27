import { expect, test } from "bun:test";
import type { LinkMinute } from "@/api/gen/model/linkMinute";
import { bitrateCeiling, linkSessions } from "./link";

const minute = (over: Partial<LinkMinute> = {}): LinkMinute => ({
	session_id: 7,
	secs: 60,
	windows: 80,
	loss_windows: 0,
	loss_max_ppm: 0,
	loss_mean_ppm: 0,
	unrecovered: 0,
	rfi: 0,
	rfi_declined: 0,
	anchor_p: 0,
	intra_refresh: 0,
	acked_p: 0,
	keyframe_req: 0,
	idr: 0,
	fec_min_pct: 5,
	fec_max_pct: 20,
	abr_min_kbps: 20_000,
	abr_max_kbps: 40_000,
	abr_backoffs: 0,
	retargets: 0,
	gaps: 0,
	egress_kbps: 38_000,
	link_kbps: 1_000_000,
	shape: "auto",
	resend_pkts: 0,
	loss_head: 0,
	loss_mid: 0,
	loss_tail: 0,
	sock_drops: 0,
	...over,
});

test("interleaved sessions each count from their own first row", () => {
	const sessions = linkSessions([
		minute(),
		minute({ session_id: 9 }),
		minute({ loss_mid: 3 }),
		minute({ session_id: 9, secs: 12 }),
		minute({ secs: 23 }),
	]);
	expect(sessions.map((rows) => rows.map((r) => [r.t, r.secs]))).toEqual([
		[
			[0, 60],
			[60, 60],
			[120, 23],
		],
		[
			[0, 60],
			[60, 12],
		],
	]);
	expect(sessions[0]?.[1]?.mid).toBe(3);
	expect(linkSessions([])).toEqual([]);
});

test("a value nobody reported is a gap, and rates read in Mbit/s", () => {
	const [rows] = linkSessions([minute({ windows: 0, link_kbps: 0 })]);
	expect(rows?.[0]).toMatchObject({
		head: null,
		unrecovered: null,
		link: null,
		target: [20, 40],
		sent: 38,
	});
});

test("the bitrate axis follows the stream, and the link only where it is near", () => {
	const top = (...link: number[]) =>
		bitrateCeiling(
			linkSessions(link.map((link_kbps) => minute({ link_kbps })))[0] ?? [],
		);
	expect(top(1_000_000)).toBeCloseTo(48);
	expect(top(1_000_000, 100_000)).toBeCloseTo(120);
	expect(top(0)).toBeCloseTo(48);
});
