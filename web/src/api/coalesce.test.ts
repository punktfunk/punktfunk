import { expect, test } from "bun:test";
import { coalesce } from "./coalesce";

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

test("a burst runs once at once and once more at the end of the window", async () => {
	const scope = {};
	let runs = 0;
	const run = () => {
		runs += 1;
	};
	for (let i = 0; i < 5; i++) coalesce(scope, "library", run, 20);
	expect(runs).toBe(1);
	await wait(60);
	expect(runs).toBe(2);
	await wait(60);
	expect(runs).toBe(2);
});

test("a single call runs once, and one after the window starts a new one", async () => {
	const scope = {};
	let runs = 0;
	const run = () => {
		runs += 1;
	};
	coalesce(scope, "status", run, 20);
	await wait(60);
	expect(runs).toBe(1);
	coalesce(scope, "status", run, 20);
	expect(runs).toBe(2);
});

test("a run that throws does not hold its key for good", async () => {
	const scope = {};
	let runs = 0;
	const run = () => {
		runs += 1;
		if (runs === 1) throw new Error("an observer threw");
	};
	expect(() => coalesce(scope, "downloads", run, 20)).toThrow();
	await wait(60);
	coalesce(scope, "downloads", run, 20);
	expect(runs).toBe(2);
});

test("another id or another cache has its own window", () => {
	let runs = 0;
	const run = () => {
		runs += 1;
	};
	const a = {};
	coalesce(a, "library", run, 20);
	coalesce(a, "status", run, 20);
	coalesce({}, "library", run, 20);
	expect(runs).toBe(3);
});
