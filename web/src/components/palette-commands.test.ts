// The palette offers a host action only on the host's word, and only the way its page would.
import { expect, test } from "bun:test";
import type {
	ActionInfo,
	ApiDisplayInfo,
	DisplayStateResponse,
	RuntimeStatus,
	SessionRow,
	StatsStatus,
	UpdateStatus,
} from "@/api/gen/model";
import { offeredCommands } from "./palette-commands";

const status = (...sessions: Partial<SessionRow>[]) =>
	({ sessions }) as RuntimeStatus;
const displays = (...states: string[]) =>
	({
		displays: states.map((state) => ({ state }) as ApiDisplayInfo),
	}) as DisplayStateResponse;
const update = (over: Partial<UpdateStatus>) =>
	({ check_disabled: false, ...over }) as UpdateStatus;
const restart = (over: Partial<ActionInfo> = {}) => ({
	actions: [
		{ id: "power.reboot", available: true, permitted: true },
		{ id: "host.restart", available: true, permitted: true, ...over },
	] as ActionInfo[],
});

test("no answer from the host offers nothing", () => {
	expect(offeredCommands({})).toEqual({
		streams: [],
		capture: undefined,
		release: false,
		checkUpdate: false,
		restart: undefined,
	});
});

test("a stream is offered by its device, with the seat that runs it", () => {
	const { streams } = offeredCommands({
		status: status(
			{ id: 1, client: "ab12", client_name: "Living Room TV" },
			{ id: 1, client: "cd34", seat: "anna" },
			{ client: "192.168.1.9", plane: "gamestream" },
		),
	});
	expect(streams).toEqual([
		{ id: 1, seat: null, device: "Living Room TV" },
		{ id: 1, seat: "anna", device: "cd34" },
	]);
});

test("a capture starts or stops, whichever applies", () => {
	const capture = (armed: boolean) =>
		offeredCommands({ capture: { armed } as StatsStatus }).capture;
	expect(capture(false)).toBe("start");
	expect(capture(true)).toBe("stop");
});

test("release needs a display kept after its stream", () => {
	expect(offeredCommands({ displays: displays("active") }).release).toBe(false);
	expect(
		offeredCommands({ displays: displays("active", "lingering") }).release,
	).toBe(true);
	expect(offeredCommands({ displays: displays("pinned") }).release).toBe(true);
});

test("an update check is not offered while it is off or an update runs", () => {
	const check = (over: Partial<UpdateStatus>) =>
		offeredCommands({ update: update(over) }).checkUpdate;
	expect(check({})).toBe(true);
	expect(check({ check_disabled: true })).toBe(false);
	expect(check({ job: {} as UpdateStatus["job"] })).toBe(false);
});

test("restart is Punktfunk's own, and only where the host can and the caller may", () => {
	expect(offeredCommands({ actions: restart() }).restart?.id).toBe(
		"host.restart",
	);
	expect(
		offeredCommands({ actions: restart({ available: false }) }).restart,
	).toBeUndefined();
	expect(
		offeredCommands({ actions: restart({ permitted: false }) }).restart,
	).toBeUndefined();
});
