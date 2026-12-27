import { afterEach, beforeEach, expect, jest, test } from "bun:test";
import {
	DOWN_AFTER_MS,
	hostLink,
	linkOpen,
	linkSettled,
	linkShut,
	linkUnused,
} from "./host-link";

beforeEach(() => jest.useFakeTimers());
afterEach(() => {
	linkUnused();
	jest.useRealTimers();
});

test("a page load whose stream opens in time never reads down", () => {
	expect(hostLink()).toBe("up");
	linkShut();
	jest.advanceTimersByTime(DOWN_AFTER_MS - 1);
	expect(hostLink()).toBe("waiting");
	linkOpen();
	linkSettled();
	jest.advanceTimersByTime(DOWN_AFTER_MS);
	expect(hostLink()).toBe("up");
});

test("the wait counts from the first drop, however often the stream is refused", () => {
	linkShut();
	jest.advanceTimersByTime(DOWN_AFTER_MS - 1);
	linkShut();
	jest.advanceTimersByTime(1);
	expect(hostLink()).toBe("down");
	linkShut();
	expect(hostLink()).toBe("down");
});

test("the line goes when the stream opens, the cards settle after their refetch", () => {
	linkShut();
	jest.advanceTimersByTime(DOWN_AFTER_MS);
	linkOpen();
	expect(hostLink()).toBe("waiting");
	linkSettled();
	expect(hostLink()).toBe("up");
});

test("a refetch that ends after the stream dropped again does not read up", () => {
	linkShut();
	linkOpen();
	linkShut();
	linkSettled();
	expect(hostLink()).toBe("waiting");
	jest.advanceTimersByTime(DOWN_AFTER_MS);
	linkSettled();
	expect(hostLink()).toBe("down");
});
