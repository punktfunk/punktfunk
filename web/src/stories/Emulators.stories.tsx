import type { Meta, StoryObj } from "@storybook/react-vite";
import { type ReactNode, useEffect } from "react";
import { userEvent, within } from "storybook/test";
import {
	getGetEmulatorRegistryQueryKey,
	getGetEmulatorSavesQueryKey,
	getGetEmulatorsQueryKey,
} from "@/api/gen/emulators/emulators";
import type {
	EmulatorStatus,
	EmulatorStep,
	FirmwareStatusView,
	SaveUnitView,
} from "@/api/gen/model";
import { m } from "@/paraglide/messages";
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
	purgeable: true,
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
	platforms: [
		{ id: "ngc", name: "Nintendo GameCube" },
		{ id: "wii", name: "Nintendo Wii" },
	],
	emulators: [
		{ id: "pcsx2", firmware: { ps2: {} }, saves: ["ps2"] },
		{ id: "rpcs3", firmware: { ps3: {} }, saves: ["ps3"] },
		{ id: "dolphin", saves: ["ngc", "wii"] },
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

const unit = (
	kind: string,
	name: string,
	size: number,
	shared = false,
): SaveUnitView => ({
	kind,
	name,
	shared,
	written_at_start: false,
	size,
	files: 1,
	modified: Date.UTC(2026, 11, 21, 19, 42),
});

/** What the host says it did with two of PCSX2's saves. */
const RESTORED: EmulatorStep[] = [
	{
		name: "Mcd001.ps2",
		target: "/home/enrico/.config/PCSX2/memcards/Mcd001.ps2",
		outcome: "applied",
	},
	{
		name: "Mcd002.ps2",
		target: "Mcd002.ps2",
		outcome: "skipped",
		note: "this copy has no place for it yet: start the game once, and it is restored the next time",
	},
];

/** Answers a restore while the story shows: no host behind it. */
const Restores = ({ children }: { children: ReactNode }) => {
	useEffect(() => {
		const real = window.fetch;
		window.fetch = (input, init) =>
			String(input).includes("/saves/import")
				? Promise.resolve(Response.json(RESTORED))
				: real(input, init);
		return () => {
			window.fetch = real;
		};
	}, []);
	return <>{children}</>;
};

const Host = ({
	rows = EMULATORS,
	children,
}: {
	rows?: EmulatorStatus[];
	children: ReactNode;
}) => (
	<Seeded
		data={[
			[getGetEmulatorsQueryKey(), rows],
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
			[
				getGetEmulatorSavesQueryKey("pcsx2", { platform: "ps2" }),
				[
					unit("memcard", "Mcd001.ps2", 8_650_752, true),
					unit("memcard", "Mcd002.ps2", 8_650_752, true),
					unit("state", "SLUS-20312 (0B9C6AD4).01.p2s", 21_400_000),
				],
			],
			[getGetEmulatorSavesQueryKey("rpcs3", { platform: "ps3" }), []],
			[
				getGetEmulatorSavesQueryKey("dolphin", { platform: "ngc" }),
				[unit("memcard", "MemoryCardA.USA.raw", 16_777_216, true)],
			],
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

const absent = (id: string, name: string, platform: string) => ({
	id,
	name,
	platforms: [platform],
	offered: true,
	detected: [],
	home: `${HOME}/${id}`,
});

/** One emulator installing, one being removed, and one each whose last try did not land. */
export const Installing: Story = {
	render: () => (
		<Host
			rows={[
				...EMULATORS,
				{
					...absent("ppsspp", "PPSSPP", "psp"),
					change: {
						path: `${HOME}/ppsspp`,
						removing: false,
						installing: true,
						seconds: 48,
						percent: 62,
					},
				},
				{
					...absent("cemu", "Cemu", "wiiu"),
					...managed("Cemu.AppImage", "2.6"),
					change: { path: `${HOME}/cemu`, removing: true, seconds: 12 },
				},
				{
					...absent("xemu", "xemu", "xbox"),
					...managed("xemu.AppImage", "0.8.110"),
					remove_error: "remove xemu.AppImage: permission denied",
				},
				{
					...absent("melonds", "melonDS", "nds"),
					install_error: "flathub.org didn't answer",
				},
			]}
		>
			<EmulatorsCard />
		</Host>
	),
};

/** Opens `name`'s ⋯ menu and picks `item`. */
async function pick(canvas: HTMLElement, name: string, item: string) {
	const page = within(canvas);
	const menus = await page.findAllByRole("button", {
		name: m.common_more_actions(),
	});
	const names = EMULATORS.map((e) => e.name);
	const more = menus[names.indexOf(name)];
	if (more) await userEvent.click(more);
	await userEvent.click(
		await within(document.body).findByRole("menuitem", { name: item }),
	);
}

/** Every save ticked, and the folder they go to. */
export const BackUpSaves: Story = {
	...Card,
	play: async ({ canvasElement }) => {
		await pick(canvasElement, "PCSX2", m.emulators_saves_backup());
		await userEvent.type(
			await within(document.body).findByLabelText(m.emulators_saves_folder()),
			"/home/enrico/Backups/ps2",
		);
	},
};

/** Dolphin plays two platforms, so the dialog asks which one's saves. */
export const BackUpByPlatform: Story = {
	...Card,
	play: ({ canvasElement }) =>
		pick(canvasElement, "Dolphin", m.emulators_saves_backup()),
};

/** Nothing to replace: one line, and no folder to ask for. */
export const RestoreNothing: Story = {
	...Card,
	play: ({ canvasElement }) =>
		pick(canvasElement, "RPCS3", m.emulators_saves_restore()),
};

/** The picked saves put back, each with what the host did. */
export const RestoreSaves: Story = {
	render: () => (
		<Restores>
			<Host>
				<EmulatorsCard />
			</Host>
		</Restores>
	),
	play: async ({ canvasElement }) => {
		await pick(canvasElement, "PCSX2", m.emulators_saves_restore());
		const body = within(document.body);
		await userEvent.click(await body.findByLabelText(/Mcd001/));
		await userEvent.click(await body.findByLabelText(/Mcd002/));
		await userEvent.type(
			await body.findByLabelText(m.emulators_saves_folder()),
			"/home/enrico/Backups/ps2",
		);
		await userEvent.click(
			await body.findByRole("button", { name: m.emulators_saves_restore() }),
		);
		await userEvent.type(
			await body.findByLabelText(m.store_spec_password()),
			"password{enter}",
		);
		await body.findByText(m.emulators_saves_restored());
	},
};

/** Remove asks first; the box deletes the emulator's data too, after the console password. */
export const Remove: Story = {
	...Card,
	play: async ({ canvasElement }) => {
		await pick(canvasElement, "PCSX2", m.emulators_remove());
		await userEvent.click(
			await within(document.body).findByLabelText(m.emulators_remove_purge()),
		);
	},
};
