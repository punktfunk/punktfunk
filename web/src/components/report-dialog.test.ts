import { expect, test } from "bun:test";
import { deviceLogSent } from "./report-dialog";

const log = (fingerprint_prefix: string, received_ms: number) => ({
	id: `${received_ms}`,
	device_name: "Deck",
	fingerprint_prefix,
	received_ms,
	size_bytes: 1,
});
const session = { client: "aabbccddeeff", started_unix: 1_000 };

test("a log counts for a session when its own device sent it after the start", () => {
	expect(deviceLogSent([log("aabbccddeeff0011", 1_000_500)], session)).toBe(
		true,
	);
	expect(deviceLogSent([log("aabbccddeeff0011", 999_000)], session)).toBe(
		false,
	);
	expect(deviceLogSent([log("ffeeddccbbaa0011", 1_000_500)], session)).toBe(
		false,
	);
});

test("without a session any device's log counts", () => {
	expect(deviceLogSent([])).toBe(false);
	expect(deviceLogSent([log("ffeeddccbbaa0011", 5)])).toBe(true);
});
