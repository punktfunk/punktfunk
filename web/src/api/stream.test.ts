import { afterEach, beforeEach, expect, jest, test } from "bun:test";
import { openStream, reopenDelay } from "./stream";

/** An `EventSource` the test drives: it answers when told to. */
class FakeSource extends EventTarget {
	static CONNECTING = 0;
	static OPEN = 1;
	static CLOSED = 2;
	static made: FakeSource[] = [];
	readyState = 0;
	constructor(readonly url: string) {
		super();
		FakeSource.made.push(this);
	}
	close() {
		this.readyState = 2;
	}
	/** The browser's answer: `open`, `retry` (a dropped connection) or `refuse` (not a 200). */
	answer(how: "open" | "retry" | "refuse") {
		this.readyState = how === "open" ? 1 : how === "retry" ? 0 : 2;
		this.dispatchEvent(new Event(how === "open" ? "open" : "error"));
	}
}

const real = globalThis.EventSource;
beforeEach(() => {
	jest.useFakeTimers();
	FakeSource.made = [];
	globalThis.EventSource = FakeSource as unknown as typeof EventSource;
});
afterEach(() => {
	jest.useRealTimers();
	globalThis.EventSource = real;
});
const latest = () => FakeSource.made[FakeSource.made.length - 1] as FakeSource;

test("the wait doubles from 1 s and stops at 30 s", () => {
	expect([0, 1, 2, 3, 4, 5, 6, 50].map(reopenDelay)).toEqual([
		1_000, 2_000, 4_000, 8_000, 16_000, 30_000, 30_000, 30_000,
	]);
});

test("a refused stream is opened again, later each time, until one opens", () => {
	let wired = 0;
	const stop = openStream("/x", () => {
		wired += 1;
	});
	latest().answer("refuse");
	jest.advanceTimersByTime(999);
	expect(FakeSource.made.length).toBe(1);
	jest.advanceTimersByTime(1);
	expect(FakeSource.made.length).toBe(2);
	latest().answer("refuse");
	jest.advanceTimersByTime(1_999);
	expect(FakeSource.made.length).toBe(2);
	jest.advanceTimersByTime(1);
	expect(FakeSource.made.length).toBe(3);
	// An open one starts the count over.
	latest().answer("open");
	latest().answer("refuse");
	jest.advanceTimersByTime(1_000);
	expect(FakeSource.made.length).toBe(4);
	expect(wired).toBe(4);
	stop();
});

test("a drop the browser retries itself is left to the browser", () => {
	const stop = openStream("/x", () => {});
	latest().answer("open");
	latest().answer("retry");
	jest.advanceTimersByTime(60_000);
	expect(FakeSource.made.length).toBe(1);
	stop();
});

test("nothing opens after the stream is stopped", () => {
	const stop = openStream("/x", () => {});
	latest().answer("refuse");
	stop();
	jest.advanceTimersByTime(60_000);
	expect(FakeSource.made.length).toBe(1);
	expect(latest().readyState).toBe(FakeSource.CLOSED);
});
