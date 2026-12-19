import type { Meta, StoryObj } from "@storybook/react-vite";
import { ApiError } from "@/api/fetcher";
import { getGetLibraryOverridesQueryKey } from "@/api/gen/library/library";
import type { PluginAccessSnapshot } from "@/api/gen/model/pluginAccessSnapshot";
import { type SeatScopeValue, scopeChoices } from "@/api/seat";
import { QueryState } from "@/components/query-state";
import { SeatScopeView } from "@/components/seat-scope";
import { LibraryHeader } from "@/sections/Library";
import { LibraryGrid } from "@/sections/Library/LibraryGrid";
import { MigrationBanner, SourcesCard } from "@/sections/Library/Sources";
import { SharedOverridesDialog } from "@/sections/Library/Stream";
import {
	library,
	overridesDoc,
	profilesDoor,
	profilesWindows,
} from "./lib/fixtures";
import { Routed } from "./lib/routed";
import { Seeded } from "./lib/seeded";

const noop = () => {};
const idle = { isLoading: false, error: null, refetch: noop };
// Cards link to the entry page, so every story renders inside a router.
const meta = {
	title: "Pages/Library",
	parameters: { layout: "padded" },
	decorators: [
		(Story) => (
			<Routed>
				<Story />
			</Routed>
		),
	],
} satisfies Meta;

export default meta;
type Story = StoryObj;

const LAUNCHER = {
	id: "steam:bigpicture",
	store: "steam",
	title: "Steam Big Picture",
	art: { portrait: null, hero: null, logo: null, header: null },
	role: "launcher" as const,
	launch: { kind: "steam_ui", value: "bigpicture" },
};

/** What the container hands the view: every handler a no-op, nothing narrowed, covers. */
const gridArgs = {
	games: { data: library, ...idle },
	launchers: [],
	total: library.length,
	platforms: [],
	hasMore: false,
	loadingMore: false,
	onMore: noop,
	query: "",
	onQuery: noop,
	platform: null,
	onPlatform: noop,
	filtered: false,
	view: "grid" as const,
	onView: noop,
	onDelete: noop,
	deletingId: null,
	onToggleHidden: noop,
	hidingId: null,
};

/** A host with two more profiles: the pick, on the owner's library. */
const choices = scopeChoices("library", profilesWindows.slice(0, 3), "windows");
const scope: SeatScopeValue = {
	page: "library",
	choices,
	current: choices[0] ?? null,
	pick: noop,
};

/** **Whose library** on the header: the owner's is the default. */
export const WhoseLibrary: Story = {
	render: () => (
		<SeatScopeView {...scope}>
			<LibraryHeader />
		</SeatScopeView>
	),
};

/** A door whose owner's host is not running: its library is read from there. */
const door = scopeChoices("library", profilesDoor, "linux", true);
export const SeatDown: Story = {
	render: () => (
		<SeatScopeView
			page="library"
			choices={door}
			current={door[0] ?? null}
			door
			pick={noop}
		>
			<div className="flex flex-col gap-card">
				<LibraryHeader />
				<QueryState
					isLoading={false}
					error={
						new ApiError(502, {
							error: "The seat didn't answer. Start it, then try again.",
						})
					}
					refetch={noop}
				>
					{null}
				</QueryState>
			</div>
		</SeatScopeView>
	),
};

export const Populated: Story = {
	render: () => <LibraryGrid {...gridArgs} />,
};

/** The same titles as lines: many more fit a screen. */
export const AsList: Story = {
	render: () => <LibraryGrid {...gridArgs} view="rows" />,
};

/** One page of a large library: the count says how much is left, and the list goes on. */
export const FirstPageOfMany: Story = {
	render: () => (
		<LibraryGrid
			{...gridArgs}
			total={5120}
			hasMore
			platforms={[
				{ platform: "PS2", count: 1840 },
				{ platform: "SNES", count: 1211 },
				{ platform: "N64", count: 388 },
			]}
		/>
	),
};

/** A search that finds nothing is a miss, not a fresh host. */
export const NoMatches: Story = {
	render: () => (
		<LibraryGrid
			{...gridArgs}
			games={{ data: [], ...idle }}
			total={0}
			query="zzz"
			filtered
		/>
	),
};

/** Launcher entries (`design/library-scanner-plugins.md` D4) get their own rail above the grid. */
export const WithLaunchers: Story = {
	render: () => <LibraryGrid {...gridArgs} launchers={[LAUNCHER]} />,
};

/**
 * A hidden title, as only the operator's console ever sees it — every other surface has it filtered
 * out upstream. The poster dims but the badge and the un-hide button stay at full contrast, because
 * this card is the only route back.
 */
export const WithHidden: Story = {
	render: () => (
		<LibraryGrid
			{...gridArgs}
			games={{
				data: library.map((g, i) => (i === 1 ? { ...g, hidden: true } : g)),
				...idle,
			}}
		/>
	),
};

/** What `GET /library` resolves per title: a shared override's name, or a game's own values. */
const withStream = library.map((g) =>
	g.id === "steam:1245620" || g.id === "steam:1086940"
		? {
				...g,
				overrides: {
					name: "1080p60 DualSense",
					lines: 1080,
					hz: 60,
					gamepad: "dualsense",
				},
			}
		: g.id === "steam:413150"
			? { ...g, overrides: { lines: 1440, hz: 120, hdr: false } }
			: g,
);

/** The host's stream settings, as a badge on the cover and on the line. */
export const StreamBadges: Story = {
	render: () => (
		<LibraryGrid {...gridArgs} games={{ data: withStream, ...idle }} />
	),
};

export const StreamBadgesAsList: Story = {
	render: () => (
		<LibraryGrid
			{...gridArgs}
			view="rows"
			games={{ data: withStream, ...idle }}
		/>
	),
};

/** Selection mode: two titles checked, and the one action for them. */
export const Selecting: Story = {
	render: () => (
		<LibraryGrid
			{...gridArgs}
			games={{ data: withStream, ...idle }}
			selection={{
				active: true,
				ids: new Set(["steam:1086940", "custom:retroarch"]),
				onActive: noop,
				onToggle: noop,
				sets: [
					{ id: "a1b2c3d4e5f6", name: "1080p60 DualSense" },
					{ id: "0f1e2d3c4b5a", name: "4K" },
				],
				onApply: noop,
				busy: false,
			}}
		/>
	),
};

/** **Shared overrides**, from the header: each with what uses it, its values, rename, delete. */
export const SharedOverrides: Story = {
	render: () => (
		<Seeded data={[[getGetLibraryOverridesQueryKey(), overridesDoc]]}>
			<LibraryHeader onShared={noop} />
			<SharedOverridesDialog onClose={noop} />
		</Seeded>
	),
};

export const Empty: Story = {
	render: () => (
		<LibraryGrid {...gridArgs} games={{ data: [], ...idle }} total={0} />
	),
};

/** A catalog row for the "Add a source" rail — only the fields the card actually reads. */
const catalogEntry = (
	over: Partial<Parameters<typeof SourcesCard>[0]["available"][number]>,
) =>
	({
		id: "steam",
		pkg: "@punktfunk/plugin-steam",
		title: "Steam",
		description: "Steam library scanner",
		author: "unom",
		version: "0.1.0",
		source: "unom",
		tier: "verified",
		platforms: [],
		compatible: true,
		update_available: false,
		categories: ["library"],
		...over,
	}) as Parameters<typeof SourcesCard>[0]["available"][number];

const sourcesArgs = {
	available: [],
	running: new Set<string>(),
	busyId: null,
	installBusy: false,
	activeFilter: null,
	onToggle: noop,
	onFilter: noop,
	onSettings: noop,
	onPurge: noop,
	onInstall: noop,
};

const STEAM_SOURCE = {
	id: "steam",
	label: "Steam",
	enabled: true,
	origin: "plugin" as const,
	provider: "steam",
	entries: 7,
};

const steamAccess = (write = false): PluginAccessSnapshot[] => [
	{
		plugin: "steam",
		grants: [],
		pending: [
			{
				path: "/mnt/games1",
				write,
				reason: "Steam library folder",
				at: "2026-09-18T12:00:00Z",
			},
			{
				path: "/mnt/games2",
				write: false,
				reason: "Steam library folder",
				at: "2026-09-18T12:00:01Z",
			},
		],
		denied: [],
	},
];

/** Built-in scanners only, one turned off. */
export const Sources: Story = {
	render: () => (
		<SourcesCard
			{...sourcesArgs}
			sources={[
				{ id: "steam", label: "Steam", enabled: true, origin: "builtin" },
				{ id: "lutris", label: "Lutris", enabled: false, origin: "builtin" },
				{
					id: "heroic",
					label: "Heroic (Epic / GOG / Amazon)",
					enabled: true,
					origin: "builtin",
				},
			]}
		/>
	),
};

/** Mid-migration: a claimed plugin source beside the remaining built-ins, one plugin stopped. */
export const SourcesWithPlugins: Story = {
	render: () => (
		<SourcesCard
			{...sourcesArgs}
			sources={[
				{
					id: "steam",
					label: "Steam",
					enabled: true,
					origin: "plugin",
					provider: "steam",
					entries: 214,
				},
				{
					id: "lutris",
					label: "Lutris",
					enabled: false,
					origin: "plugin",
					provider: "lutris",
					entries: 12,
				},
				{
					id: "heroic",
					label: "Heroic (Epic / GOG / Amazon)",
					enabled: true,
					origin: "builtin",
				},
			]}
			running={new Set(["steam"])}
			available={[
				catalogEntry({ pkg: "@punktfunk/plugin-heroic", title: "Heroic" }),
			]}
		/>
	),
};

export const SourcePendingReadAccess: Story = {
	render: () => (
		<SourcesCard
			{...sourcesArgs}
			sources={[STEAM_SOURCE]}
			running={new Set(["steam"])}
			access={steamAccess()}
			accessInitiallyOpen
		/>
	),
};

export const SourcePendingWriteAccess: Story = {
	render: () => (
		<SourcesCard
			{...sourcesArgs}
			sources={[STEAM_SOURCE]}
			running={new Set(["steam"])}
			access={steamAccess(true)}
			accessInitiallyOpen
		/>
	),
};

/** One library allowed, one refused: both stay in view under the source. */
export const SourceRecordedAccess: Story = {
	render: () => (
		<SourcesCard
			{...sourcesArgs}
			sources={[STEAM_SOURCE]}
			running={new Set(["steam"])}
			access={[
				{
					plugin: "steam",
					grants: [
						{
							path: "/run/media/deck/games/steamapps",
							write: false,
							at: "2026-09-18T12:00:00Z",
							by: "console",
						},
					],
					pending: [],
					denied: ["/mnt/games2/steamapps"],
				},
			]}
		/>
	),
};

/** Nothing installed, two launchers detected on this box. */
export const SourcesEmptyWithDetected: Story = {
	render: () => (
		<SourcesCard
			{...sourcesArgs}
			sources={[]}
			available={[
				catalogEntry({ detected: true }),
				catalogEntry({
					pkg: "@punktfunk/plugin-lutris",
					title: "Lutris",
					detected: true,
				}),
				catalogEntry({
					pkg: "@punktfunk/plugin-heroic",
					title: "Heroic",
					detected: false,
				}),
			]}
		/>
	),
};

/** The migration nudge — one button per still-built-in scanner, never an auto-install. */
export const Migration: Story = {
	render: () => (
		<MigrationBanner
			rows={[
				{
					source: {
						id: "steam",
						label: "Steam",
						enabled: true,
						origin: "builtin",
					},
					entry: catalogEntry({}),
				},
				{
					source: {
						id: "lutris",
						label: "Lutris",
						enabled: true,
						origin: "builtin",
					},
					entry: catalogEntry({
						pkg: "@punktfunk/plugin-lutris",
						id: "lutris",
						title: "Lutris",
					}),
				},
			]}
			busy={false}
			onInstall={noop}
		/>
	),
};
