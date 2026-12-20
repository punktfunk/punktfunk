import type { Meta, StoryObj } from "@storybook/react-vite";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import type { CatalogEntry, CatalogResponse, Job } from "@/api/gen/model";
import { getGetPluginCatalogQueryKey } from "@/api/gen/store/store";
import { BrowseTab } from "@/sections/Store/Browse";

// The Browse tab over a fixture catalog: one heading per group, the group chips, and a launcher
// found on this host leading its group. The catalog query is seeded and never goes stale, so
// nothing fetches.

const entry = (
	id: string,
	title: string,
	categories: string[] | undefined,
	extra: Partial<CatalogEntry> = {},
): CatalogEntry => ({
	id,
	pkg: `@punktfunk/plugin-${id}`,
	title,
	description: `${title}, from the fixture catalog.`,
	icon: "gamepad-2",
	author: "unom",
	version: "0.1.0",
	source: "unom",
	tier: "verified",
	platforms: ["linux", "windows"],
	compatible: true,
	update_available: false,
	categories: categories ?? [],
	...extra,
});

const CATALOG: CatalogResponse = {
	host: { version: "0.41.0", platform: "linux" },
	busy: false,
	sources: [],
	plugins: [
		entry("epic", "Epic Games", ["library"]),
		entry("heroic", "Heroic", ["library"], { detected: false }),
		entry("steam", "Steam", ["library"], { detected: true }),
		entry("lutris", "Lutris", ["library"], { installed_version: "0.2.0" }),
		entry("igdb", "IGDB", ["metadata"]),
		entry("steamgriddb", "SteamGridDB", ["metadata"]),
		entry("play-history", "Play history", ["tools"]),
		entry("stats-black-box", "Stats black box", ["tools"]),
		entry("legacy", "Legacy scanner", undefined, {
			tier: "external",
			source: "community",
		}),
	],
};

const meta = {
	title: "Store/Browse",
	component: BrowseTab,
	parameters: { layout: "padded" },
	args: { jobs: [], onInstall: () => {}, onInstallSpec: () => {} },
	decorators: [
		(Story) => {
			const qc = useQueryClient();
			useState(() => {
				qc.setQueryDefaults(getGetPluginCatalogQueryKey(), {
					staleTime: Infinity,
				});
				qc.setQueryData(getGetPluginCatalogQueryKey(), CATALOG);
				return null;
			});
			return <Story />;
		},
	],
} satisfies Meta<typeof BrowseTab>;

export default meta;
type Story = StoryObj<typeof meta>;

export const Grouped: Story = {};

const job = (entry: string, phase: string): Job => ({
	id: `job-${entry}`,
	kind: "install",
	target: `@punktfunk/plugin-${entry}`,
	pkg: `@punktfunk/plugin-${entry}`,
	source: "unom",
	entry_id: entry,
	state: "running",
	phase,
	log: [],
	started_at: 1_900_000_000,
});

/** Epic installs and IGDB waits behind it: each card shows its step, every other card stays usable. */
export const CardsInProgress: Story = {
	args: { jobs: [job("epic", "installing"), job("igdb", "queued")] },
};
