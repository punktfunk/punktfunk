import { describe, expect, it } from "bun:test";
import type { EmulatorStatus, FirmwareStatusView } from "@/api/gen/model";
import {
	firmwarePlatforms,
	firmwareState,
	neededFirmware,
	savePlatforms,
	unitsFrom,
} from "./EmulatorFacts";

const check = (v: Partial<FirmwareStatusView>): FirmwareStatusView => ({
	platform: "ps2",
	ok: false,
	optional: false,
	any_of: ["*.bin"],
	found: [],
	...v,
});
const file = (known?: boolean) => ({ name: "a.bin", md5: "0", known });

describe("firmwareState", () => {
	it("is silent without a need, and on optional firmware nobody added", () => {
		const none = { missing: [], wrong: [], there: false };
		expect(firmwareState([null, undefined])).toEqual(none);
		expect(firmwareState([check({ ok: true, optional: true })])).toEqual(none);
	});

	it("tells missing firmware from a file that is no good dump", () => {
		const missing = check({});
		const wrong = check({ found: [file(false)] });
		expect(firmwareState([missing, wrong])).toEqual({
			missing: [missing],
			wrong: [wrong],
			there: false,
		});
	});

	it("counts a dump the catalog has no hash for, and an installer's own mark", () => {
		expect(firmwareState([check({ ok: true, found: [file()] })]).there).toBe(
			true,
		);
		expect(firmwareState([check({ ok: true })]).there).toBe(true);
	});

	it("warns about a bad dump of optional firmware", () => {
		const bad = check({ ok: true, optional: true, found: [file(false)] });
		expect(firmwareState([bad])).toEqual({
			missing: [],
			wrong: [bad],
			there: false,
		});
	});
});

describe("neededFirmware", () => {
	const either = (names: string[]) => names.join("|");
	it("names files, else the pattern", () => {
		expect(
			neededFirmware(
				check({ any_of: ["syscard3.pce", "*.bin"], note: "for CD games" }),
				either,
			),
		).toBe("syscard3.pce");
		expect(neededFirmware(check({ note: "a dumped BIOS" }), either)).toBe(
			"*.bin",
		);
	});
});

describe("firmwarePlatforms", () => {
	const at = (cores?: string[]): EmulatorStatus => ({
		id: "x",
		name: "X",
		home: "/x",
		platforms: [],
		offered: true,
		detected: [{ kind: "native", exe: "/x/x", cores }],
	});
	it("asks about every platform of an emulator without cores", () => {
		expect(firmwarePlatforms(at(), { id: "x", firmware: { ps2: {} } })).toEqual(
			["ps2"],
		);
		expect(firmwarePlatforms(at(), undefined)).toEqual([]);
	});
	it("asks RetroArch only about the cores a copy has", () => {
		const row = {
			id: "x",
			firmware: { psx: {}, saturn: {} },
			cores: { psx: "swanstation", saturn: "mednafen_saturn" },
		};
		expect(firmwarePlatforms(at(["swanstation"]), row)).toEqual(["psx"]);
		expect(firmwarePlatforms(at(), row)).toEqual([]);
	});
});

describe("saves", () => {
	it("lists RetroArch's saves once, and others by platform", () => {
		const saves = ["ngc", "wii"];
		expect(savePlatforms({ id: "x", saves })).toEqual(saves);
		expect(savePlatforms({ id: "x", saves, cores: { ngc: "c" } })).toEqual([
			"ngc",
		]);
		expect(savePlatforms({ id: "x" })).toEqual([]);
	});

	it("reads each save from the folder under its own name", () => {
		const unit = { kind: "memcard", name: "Mcd001.ps2" };
		const files = ["/backup", "/backup/", "/", "C:\\Saves\\"].map(
			(dir) => unitsFrom(dir, [unit])[0]?.file,
		);
		expect(files).toEqual([
			"/backup/Mcd001.ps2",
			"/backup/Mcd001.ps2",
			"/Mcd001.ps2",
			"C:\\Saves/Mcd001.ps2",
		]);
	});
});
