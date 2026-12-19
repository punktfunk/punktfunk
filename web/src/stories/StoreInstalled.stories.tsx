import type { Meta, StoryObj } from "@storybook/react-vite";
import type {
	CatalogEntry,
	InstalledView,
	Job,
	PluginSummary,
} from "@/api/gen/model";
import type { PluginAccessSnapshot } from "@/api/gen/model/pluginAccessSnapshot";
import { InstalledList } from "@/sections/Store/Installed";
import { Routed } from "./lib/routed";

// The installed-plugins list, driven straight from fixtures — it fetches nothing, so the header's
// "Update all" affordance and a row whose job is running can be checked without a host.

const meta = {
	title: "Store/InstalledList",
	component: InstalledList,
	parameters: { layout: "padded" },
	decorators: [
		(Story) => (
			<Routed>
				<Story />
			</Routed>
		),
	],
	args: {
		onUpdate: () => {},
		onUpdateAll: () => {},
		onUninstall: () => {},
		jobs: [],
		entries: [
			{
				id: "rom-manager",
				pkg: "@punktfunk/plugin-rom-manager",
				title: "ROM Manager",
				description: "",
				icon: "gamepad-2",
				author: "unom",
				version: "0.3.2",
				source: "unom official",
				tier: "verified",
				platforms: ["linux"],
				compatible: true,
				update_available: true,
				categories: [],
			} satisfies CatalogEntry,
		],
		plugins: [
			{
				id: "rom-manager",
				title: "ROM Manager",
				ui: { config: false, game: false, install: false, page: true, port: 1 },
			} satisfies PluginSummary,
		],
	},
} satisfies Meta<typeof InstalledList>;

export default meta;
type Story = StoryObj<typeof meta>;

const ROWS: InstalledView[] = [
	{
		pkg: "@punktfunk/plugin-rom-manager",
		title: "ROM Manager",
		version: "0.3.1",
		tier: "verified",
		source: "unom official",
		entry_id: "rom-manager",
		plugin_id: "rom-manager",
		running: true,
		update_available: "0.3.2",
	},
	{
		pkg: "@punktfunk/plugin-playnite",
		title: "Playnite",
		version: "0.2.0",
		tier: "external",
		source: "community catalog",
		entry_id: "playnite",
		running: true,
		update_available: "0.2.1",
	},
	{
		pkg: "@somebody/plugin-scratch",
		version: "0.1.0",
		tier: "unverified",
		running: false,
	},
];

const ACCESS: PluginAccessSnapshot[] = [
	{
		plugin: "rom-manager",
		grants: [
			{
				path: "/mnt/roms",
				write: false,
				at: "2026-09-18T12:00:00Z",
				by: "console",
			},
			{
				path: "/home/player/Emulation",
				write: true,
				at: "2026-09-18T12:01:00Z",
				by: "cli",
			},
		],
		pending: [],
		denied: ["/home/player/Downloads"],
	},
];

const loaded = (data: InstalledView[]) => ({
	data,
	isLoading: false,
	error: null,
});

/** Nothing to update: the header carries its title alone. */
export const UpToDate: Story = {
	args: {
		installed: loaded(ROWS.map(({ update_available, ...p }) => p)),
		updateCount: 0,
	},
};

/** Two updates on offer — the bulk action appears beside the title. */
export const UpdatesAvailable: Story = {
	args: { installed: loaded(ROWS), updateCount: 2 },
};

const JOB: Job = {
	id: "job-1",
	kind: "install",
	target: "@punktfunk/plugin-playnite",
	pkg: "@punktfunk/plugin-playnite",
	source: "community catalog",
	entry_id: "playnite",
	state: "running",
	phase: "restarting runner",
	log: [],
	started_at: 1_900_000_000,
};

/** Playnite's update is starting: its step stands where Update was, and only its row waits. */
export const RowInProgress: Story = {
	args: { installed: loaded(ROWS), updateCount: 1, jobs: [JOB] },
};

export const RecordedFolderAccess: Story = {
	args: { installed: loaded(ROWS), updateCount: 2, access: ACCESS },
};

export const Empty: Story = { args: { installed: loaded([]), updateCount: 0 } };
