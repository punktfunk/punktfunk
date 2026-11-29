import { expect, test } from "bun:test";
import { ApiError } from "./fetcher";
import { jobPollMs } from "./store";

test("a job is polled until it settles or the host forgets it", () => {
	expect(jobPollMs({ data: undefined, error: null })).toBe(1_000);
	expect(jobPollMs({ data: { state: "running" }, error: null })).toBe(1_000);
	expect(jobPollMs({ data: { state: "done" }, error: null })).toBe(false);
	expect(jobPollMs({ data: { state: "failed" }, error: null })).toBe(false);
	// A blip keeps polling; a 404 is a job the host no longer has.
	expect(jobPollMs({ data: undefined, error: new ApiError(502, null) })).toBe(
		1_000,
	);
	expect(jobPollMs({ data: undefined, error: new ApiError(404, null) })).toBe(
		false,
	);
});
