import type { Meta, StoryObj } from "@storybook/react-vite";
import type { CatalogEntry, Job } from "@/api/gen/model";
import { StoreActivity } from "@/sections/Store/Activity";

// The Plugins page's activity list, from fixture jobs: it fetches nothing, so every step a job
// shows can be checked without a host.

const entry = (id: string, title: string): CatalogEntry => ({
	id,
	pkg: `@punktfunk/plugin-${id}`,
	title,
	description: "",
	icon: "gamepad-2",
	author: "unom",
	version: "0.2.0",
	source: "unom",
	tier: "verified",
	platforms: ["linux"],
	compatible: true,
	update_available: false,
	categories: [],
});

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

const meta = {
	title: "Store/Activity",
	component: StoreActivity,
	parameters: { layout: "padded" },
	args: {
		onDismiss: () => {},
		lost: new Set(),
		entries: [
			entry("steam", "Steam"),
			entry("heroic", "Heroic"),
			entry("igdb", "IGDB"),
			entry("lutris", "Lutris"),
			entry("romm", "RomM"),
		],
	},
} satisfies Meta<typeof StoreActivity>;

export default meta;
type Story = StoryObj<typeof meta>;

/**
 * One job at each step a person meets: lost to a host restart, failed, not running yet, starting,
 * installing, waiting.
 */
export const SeveralJobs: Story = {
	args: {
		lost: new Set(["job-romm"]),
		jobs: [
			job("romm", { phase: "installing" }),
			job("lutris", {
				state: "failed",
				phase: "installing",
				error: "the registry answered 404 for @punktfunk/plugin-lutris@0.2.0",
				log: [
					"bun add v1.5.0",
					"error: GET https://registry.example/@punktfunk%2fplugin-lutris - 404",
				],
				finished_at: 1_900_000_030,
			}),
			job("igdb", {
				state: "done",
				phase: "done",
				started: false,
				finished_at: 1_900_000_060,
			}),
			job("steam", { phase: "starting" }),
			job("heroic", {
				phase: "installing",
				walk: { path: "C:\\Users\\Anna\\Games", seconds: 12, removing: false },
			}),
			job("scratch", {
				target: "@somebody/plugin-scratch@0.1.0",
				pkg: null,
				source: null,
				entry_id: null,
			}),
		],
	},
};
