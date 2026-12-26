import type { EmulatorStatus, FirmwareStatusView } from "@/api/gen/model";

/** What this page reads of a row of `GET emulators/catalog`, which the spec leaves untyped. */
export interface RegistryRow {
	id: string;
	/** Platform id to what it needs. */
	firmware?: Record<string, unknown>;
	/** RetroArch alone: platform id to the core that plays it. */
	cores?: Record<string, string>;
}

export interface Registry {
	emulators?: RegistryRow[];
}

/** The platforms whose firmware `e` is asked about: RetroArch needs one only with its core. */
export function firmwarePlatforms(
	e: EmulatorStatus,
	row: RegistryRow | undefined,
): string[] {
	return Object.keys(row?.firmware ?? {}).filter((platform) => {
		const core = row?.cores?.[platform];
		return !core || e.detected.some((copy) => copy.cores?.includes(core));
	});
}

type Check = FirmwareStatusView | null | undefined;

/**
 * An emulator's firmware checks as its row tells them. `wrong` has files, none of them a known
 * good dump. `there` stays false when all it could mean is optional firmware nobody added.
 */
export function firmwareState(checks: Check[]): {
	missing: FirmwareStatusView[];
	wrong: FirmwareStatusView[];
	there: boolean;
} {
	const needs = checks.filter((c): c is FirmwareStatusView => !!c);
	const wrong = needs.filter(
		(c) => c.found.length > 0 && c.found.every((f) => f.known === false),
	);
	const missing = needs.filter((c) => !c.ok && !wrong.includes(c));
	const there = needs.some(
		(c) => c.ok && !wrong.includes(c) && (c.found.length > 0 || !c.optional),
	);
	return { missing, wrong, there };
}

/** The files `c` accepts, or its patterns such as `*.bin` when it names no file. */
export function neededFirmware(
	c: FirmwareStatusView,
	either: (names: string[]) => string,
): string {
	const names = c.any_of.filter((n) => !/[*?]/.test(n));
	return either(names.length > 0 ? names : c.any_of);
}
