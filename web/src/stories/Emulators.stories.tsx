import type { Meta, StoryObj } from "@storybook/react-vite";
import type { ReactNode } from "react";
import {
	getGetEmulatorRegistryQueryKey,
	getGetEmulatorsQueryKey,
} from "@/api/gen/emulators/emulators";
import type { EmulatorStatus, FirmwareStatusView } from "@/api/gen/model";
import { EmulatorsCard } from "@/sections/Library/Emulators";
import { Seeded } from "./lib/seeded";

/** The Emulators card of the operator's Sources tab, on a host with a few of them. */
const meta = { title: "Pages/Emulators" } satisfies Meta;

export default meta;
type Story = StoryObj;

const HOME = "/home/enrico/.local/share/punktfunk/emulators";
const managed = (exe: string, version: string) => ({
	managed: {
		channel: "github",
		exe: `${HOME}/${exe}`,
		version,
		installed_at: "2026-11-01T10:00:00Z",
	},
	detected: [],
});
const found = (exe: string, cores?: string[]) => ({
	detected: [{ kind: "native", exe, cores }],
});

const EMULATORS: EmulatorStatus[] = [
	{ id: "pcsx2", name: "PCSX2", platforms: ["ps2"], version: "2.4.0" },
	{ id: "rpcs3", name: "RPCS3", platforms: ["ps3"], version: "0.0.38" },
	{ id: "dolphin", name: "Dolphin", platforms: ["ngc", "wii"] },
	{ id: "flycast", name: "Flycast", platforms: ["dc"] },
	{
		id: "retroarch",
		name: "RetroArch",
		platforms: ["snes", "psx", "saturn", "tg16"],
		cores: ["snes9x", "swanstation", "mednafen_saturn", "mednafen_pce"],
	},
].map(({ version, cores, ...e }) => ({
	...e,
	offered: true,
	home: `${HOME}/${e.id}`,
	...(version ? managed(e.id, version) : found(`/usr/bin/${e.id}`, cores)),
}));

const REGISTRY = {
	emulators: [
		{ id: "pcsx2", firmware: { ps2: {} } },
		{ id: "rpcs3", firmware: { ps3: {} } },
		{ id: "dolphin" },
		{ id: "flycast", firmware: { dc: {} } },
		{
			id: "retroarch",
			firmware: { psx: {}, saturn: {}, tg16: {} },
			cores: {
				snes: "snes9x",
				psx: "swanstation",
				saturn: "mednafen_saturn",
				tg16: "mednafen_pce",
			},
		},
	],
};

const firmware = (
	id: string,
	view: Pick<FirmwareStatusView, "platform" | "any_of"> &
		Partial<FirmwareStatusView>,
): [readonly unknown[], FirmwareStatusView] => [
	[...getGetEmulatorsQueryKey(), id, "firmware", view.platform],
	{ ok: false, optional: false, found: [], ...view },
];

const Host = ({ children }: { children: ReactNode }) => (
	<Seeded
		data={[
			[getGetEmulatorsQueryKey(), EMULATORS],
			[getGetEmulatorRegistryQueryKey(), REGISTRY],
			firmware("pcsx2", {
				platform: "ps2",
				any_of: ["*.bin"],
				note: "a dumped PlayStation 2 BIOS",
			}),
			firmware("rpcs3", {
				platform: "ps3",
				any_of: ["PS3UPDAT.PUP"],
				ok: true,
			}),
			firmware("flycast", {
				platform: "dc",
				any_of: ["dc_boot.bin", "dc_flash.bin"],
				ok: true,
				optional: true,
				found: [{ name: "dc_boot.bin", md5: "0", known: false }],
			}),
			firmware("retroarch", {
				platform: "psx",
				any_of: ["scph*.bin"],
				ok: true,
				found: [{ name: "scph5501.bin", md5: "0" }],
			}),
			firmware("retroarch", {
				platform: "saturn",
				any_of: ["sega_101.bin", "mpr-17933.bin"],
			}),
			firmware("retroarch", {
				platform: "tg16",
				any_of: ["syscard3.pce"],
				note: "for CD games",
			}),
		]}
	>
		{children}
	</Seeded>
);

/** Firmware missing, there, not a good dump, and two of RetroArch's three platforms without it. */
export const Card: Story = {
	render: () => (
		<Host>
			<EmulatorsCard />
		</Host>
	),
};
