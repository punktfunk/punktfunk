import type { Meta, StoryObj } from "@storybook/react-vite";
import type {
	CatalogEntry,
	CatalogResponse,
	InstalledView,
	Job,
	RuntimeView,
} from "@/api/gen/model";
import { getListPluginsQueryKey } from "@/api/gen/plugins/plugins";
import {
	getGetPluginCatalogQueryKey,
	getGetPluginRuntimeQueryKey,
	getListInstalledPluginsQueryKey,
	getListPluginJobsQueryKey,
} from "@/api/gen/store/store";
import { StoreHere } from "@/sections/Store";
import { Routed } from "./lib/routed";
import { Seeded } from "./lib/seeded";

// The Plugins page while the host works through installs: the activity list on top, each job's
// step on its own card or row. Only running jobs here: a finished one refreshes the store, which
// no host answers in a story. Store/Activity shows the finished steps.

const entry = (
	id: string,
	title: string,
	icon: string,
	categories: string[],
	extra: Partial<CatalogEntry> = {},
): CatalogEntry => ({
	id,
	pkg: `@punktfunk/plugin-${id}`,
	title,
	description: `${title}, from the unom catalog.`,
	icon,
	author: "unom",
	version: "0.3.0",
	source: "unom",
	tier: "verified",
	platforms: ["linux", "windows"],
	compatible: true,
	update_available: false,
	categories,
	...extra,
});

const CATALOG: CatalogResponse = {
	host: { version: "0.50.0", platform: "linux" },
	busy: false,
	sources: [],
	plugins: [
		entry("steam", "Steam", "gamepad-2", ["library"], {
			installed_version: "0.2.0",
			update_available: true,
		}),
		entry("heroic", "Heroic", "boxes", ["library"], {
			installed_version: "0.3.0",
		}),
		entry("lutris", "Lutris", "blocks", ["library"]),
		entry("igdb", "IGDB", "database", ["metadata"]),
		entry("play-history", "Play history", "", ["tools"]),
	],
};

const INSTALLED: InstalledView[] = [
	{
		pkg: "@punktfunk/plugin-steam",
		title: "Steam",
		version: "0.2.0",
		tier: "verified",
		source: "unom",
		entry_id: "steam",
		plugin_id: "steam",
		running: true,
		update_available: "0.3.0",
	},
	{
		pkg: "@punktfunk/plugin-heroic",
		title: "Heroic",
		version: "0.3.0",
		tier: "verified",
		source: "unom",
		entry_id: "heroic",
		plugin_id: "heroic",
		running: true,
	},
	{
		pkg: "@punktfunk/plugin-play-history",
		title: "Play history",
		version: "0.1.0",
		tier: "verified",
		source: "unom",
		entry_id: "play-history",
		plugin_id: "play-history",
		running: true,
	},
];

const RUNTIME: RuntimeView = {
	installed: true,
	enabled: true,
	running: true,
	unit: "punktfunk-scripting.service",
	principal: "punktfunk",
};

const job = (id: string, extra: Partial<Job>): Job => ({
	id: `job-${id}`,
	kind: "install",
	target: `@punktfunk/plugin-${id}`,
	pkg: `@punktfunk/plugin-${id}`,
	source: "unom",
	entry_id: id,
	state: "running",
	phase: "queued",
	log: [],
	started_at: 1_900_000_000,
	...extra,
});

const page = (installed: InstalledView[], jobs: Job[]): Story => ({
	render: () => (
		<Routed>
			<Seeded
				data={[
					[getGetPluginRuntimeQueryKey(), RUNTIME],
					[getGetPluginCatalogQueryKey(), CATALOG],
					[getListInstalledPluginsQueryKey(), installed],
					[getListPluginJobsQueryKey(), jobs],
					[
						getListPluginsQueryKey(),
						[
							{
								id: "play-history",
								title: "Play history",
								ui: {
									config: false,
									game: false,
									install: false,
									icon: "clapperboard",
									page: true,
									port: 1,
								},
							},
						],
					],
				]}
			>
				<StoreHere />
			</Seeded>
		</Routed>
	),
});

const meta = {
	title: "Pages/Plugins",
	parameters: { layout: "padded" },
} satisfies Meta;

export default meta;
type Story = StoryObj<typeof meta>;

/** Something is installed, so the page opens on Installed: Steam's update is starting. */
export const InstalledWithJobs = page(INSTALLED, [
	job("steam", { phase: "starting" }),
	job("lutris", { phase: "installing" }),
	job("igdb", { phase: "queued" }),
]);

/** Nothing installed, so the page opens on Browse: Lutris installs, IGDB waits behind it. */
export const BrowseWithJobs = page(
	[],
	[job("lutris", { phase: "verifying" }), job("igdb", { phase: "queued" })],
);
