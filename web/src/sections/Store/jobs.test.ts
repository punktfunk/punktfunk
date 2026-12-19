import { describe, expect, test } from "bun:test";
import type { Job } from "@/api/gen/model";
import {
	finishedIds,
	jobForEntry,
	jobForPkg,
	jobStep,
	openingTab,
	startedSince,
	type Tracked,
	track,
	visibleJobs,
} from "./jobs";

const job = (id: string, extra: Partial<Job> = {}): Job => ({
	id,
	kind: "install",
	target: `@punktfunk/plugin-${id}`,
	state: "running",
	phase: "queued",
	log: [],
	started_at: 1_000,
	...extra,
});

describe("jobStep", () => {
	test("an install walks five steps", () => {
		const step = (phase: string) => jobStep(job("a", { phase }));
		expect(step("queued")).toBe("waiting");
		expect(step("verifying")).toBe("checking");
		for (const phase of [
			"installing",
			"checking",
			"rolling back",
			"recording",
			"refreshing credentials",
		])
			expect(step(phase)).toBe("installing");
		for (const phase of ["restarting runner", "starting runner", "starting"])
			expect(step(phase)).toBe("starting");
		expect(
			jobStep(job("a", { state: "done", phase: "done", started: true })),
		).toBe("ready");
	});

	test("an install is ready only when the host saw its plugin start", () => {
		const done = (started?: boolean | null) =>
			jobStep(job("a", { state: "done", started }));
		expect(done(true)).toBe("ready");
		expect(done(false)).toBe("not-running");
		expect(done(undefined)).toBe("installed");
		expect(done(null)).toBe("installed");
	});

	test("a removal waits, removes, and is removed", () => {
		const removal = (extra: Partial<Job>) =>
			jobStep(job("a", { kind: "uninstall", ...extra }));
		expect(removal({ phase: "queued" })).toBe("waiting");
		expect(removal({ phase: "removing" })).toBe("removing");
		expect(removal({ phase: "restarting runner" })).toBe("removing");
		expect(removal({ state: "done", phase: "done" })).toBe("removed");
	});

	test("a failure keeps no step of its own phase", () => {
		expect(jobStep(job("a", { state: "failed", phase: "installing" }))).toBe(
			"failed",
		);
	});

	test("an unknown phase id is the job's working step", () => {
		expect(jobStep(job("a", { phase: "warming caches" }))).toBe("installing");
		expect(
			jobStep(job("a", { kind: "uninstall", phase: "warming caches" })),
		).toBe("removing");
	});
});

describe("matching", () => {
	const jobs = [
		job("install", {
			source: "community",
			entry_id: "steam",
			pkg: "@punktfunk/plugin-steam",
			phase: "installing",
		}),
		job("removal", { kind: "uninstall", pkg: "@punktfunk/plugin-steam" }),
		job("other", {
			source: "unom",
			entry_id: "heroic",
			pkg: "@punktfunk/plugin-heroic",
		}),
	];

	test("a card shows its own source's oldest job, the one working", () => {
		expect(jobForEntry(jobs, { source: "community", id: "steam" })?.id).toBe(
			"install",
		);
		expect(jobForEntry(jobs, { source: "unom", id: "steam" })).toBeUndefined();
	});

	test("a row shows its package's oldest job, removals included", () => {
		expect(jobForPkg(jobs, "@punktfunk/plugin-steam")?.id).toBe("install");
		expect(jobForPkg(jobs, "@punktfunk/plugin-heroic")?.id).toBe("other");
		expect(jobForPkg(jobs, "@punktfunk/plugin-lutris")).toBeUndefined();
	});
});

describe("visibleJobs", () => {
	const ids = (list: Job[]) => list.map((j) => j.id);
	const none = new Set<string>();
	const first = [
		job("running"),
		job("before", { state: "failed" }),
		job("mine", { state: "failed" }),
	];
	const old = finishedIds(first);

	test("the first answer's finished jobs predate the visit", () => {
		expect(ids(visibleJobs(first, old, none, none))).toEqual(["running"]);
	});

	test("a job that finishes later shows, until dismissed", () => {
		const later = [
			job("running", { state: "done" }),
			job("before", { state: "failed" }),
			job("fast", { state: "failed" }),
		];
		expect(ids(visibleJobs(later, old, none, none))).toEqual([
			"running",
			"fast",
		]);
		expect(ids(visibleJobs(later, old, none, new Set(["fast"])))).toEqual([
			"running",
		]);
	});

	test("a job this page queued shows even if the first answer held it", () => {
		expect(ids(visibleJobs(first, old, new Set(["mine"]), none))).toEqual([
			"running",
			"mine",
		]);
		expect(
			ids(visibleJobs(first, old, new Set(["mine"]), new Set(["mine"]))),
		).toEqual(["running"]);
	});

	test("an unfinished job always shows", () => {
		expect(
			ids(visibleJobs([job("running")], none, none, new Set(["running"]))),
		).toEqual(["running"]);
	});
});

test("a not-running install leaves once the installed list runs it", () => {
	const igdb = job("igdb", {
		state: "done",
		started: false,
		pkg: "@punktfunk/plugin-igdb",
	});
	const row = (running: boolean) => [
		{ pkg: "@punktfunk/plugin-igdb", tier: "verified", running },
	];
	expect(startedSince(igdb, row(false))).toBe(false);
	expect(startedSince(igdb, row(true))).toBe(true);
	expect(startedSince(igdb, undefined)).toBe(false);
	expect(startedSince({ ...igdb, started: true }, row(true))).toBe(false);
});

test("the page opens where the work is", () => {
	expect(openingTab({ data: undefined, error: null })).toBeNull();
	expect(openingTab({ data: [], error: null })).toBe("browse");
	expect(
		openingTab({
			data: [{ pkg: "a", tier: "verified", running: true }],
			error: null,
		}),
	).toBe("installed");
	expect(openingTab({ data: undefined, error: new Error("down") })).toBe(
		"browse",
	);
});

describe("track", () => {
	const none = new Set<string>();
	/** Reads `answers` in turn; the ids each answer ends, and the last state. */
	const read = (answers: Job[][], own = none) => {
		let t: Tracked | null = null;
		const ends: string[][] = [];
		for (const jobs of answers) {
			const r = track(t, jobs, own);
			t = r.next;
			ends.push(r.ended);
		}
		return { t: t as Tracked, ends };
	};

	test("each finished job refreshes the store once", () => {
		const { ends } = read([
			[job("a"), job("old", { state: "done" })],
			[job("a", { state: "done" }), job("old", { state: "done" })],
			[job("a", { state: "done" }), job("old", { state: "done" })],
		]);
		expect(ends).toEqual([[], ["a"], []]);
	});

	test("reading the same answer twice ends nothing twice", () => {
		const done = [job("a", { state: "failed" })];
		const first = track(null, [job("a")], none).next;
		const once = track(first, done, none);
		expect(once.ended).toEqual(["a"]);
		expect(track(once.next, done, none).ended).toEqual([]);
	});

	test("a job the host stops listing while unfinished is lost, once", () => {
		const { t, ends } = read([[job("a", { phase: "installing" })], [], []]);
		expect(ends).toEqual([[], ["a"], []]);
		expect(t.lost.map((j) => [j.id, j.phase])).toEqual([["a", "installing"]]);
	});

	test("a job this page queued shows though the first answer held it finished", () => {
		const first = [job("mine", { state: "failed" })];
		const mine = new Set(["mine"]);
		const { t, ends } = read([first, first], mine);
		expect(ends).toEqual([["mine"], []]);
		expect(visibleJobs(first, t.old, mine, none).map((j) => j.id)).toEqual([
			"mine",
		]);
	});

	test("a dismissed job stays gone across later answers", () => {
		const done = [job("a", { state: "failed" })];
		const { t } = read([[job("a")], done, done, done]);
		const dismissed = new Set(["a"]);
		expect(visibleJobs(done, t.old, none, dismissed)).toEqual([]);
	});
});
