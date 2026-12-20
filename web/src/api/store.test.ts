import { expect, test } from "bun:test";
import { jobsPollMs } from "./store";

test("the job list is polled while a job is unfinished", () => {
	expect(jobsPollMs(undefined)).toBe(false);
	expect(jobsPollMs([])).toBe(false);
	expect(jobsPollMs([{ state: "done" }, { state: "failed" }])).toBe(false);
	expect(jobsPollMs([{ state: "done" }, { state: "running" }])).toBe(1_000);
});

test("the job list is asked again while its request fails", () => {
	expect(jobsPollMs(undefined, true)).toBe(5_000);
	expect(jobsPollMs([{ state: "done" }], true)).toBe(5_000);
	expect(jobsPollMs([{ state: "running" }], true)).toBe(1_000);
});
