import { keepPreviousData, useQueryClient } from "@tanstack/react-query";
import { toast } from "@unom/ui/toast";
import {
	Boxes,
	Download,
	Filter,
	Lock,
	PackagePlus,
	Settings2,
	Trash2,
} from "lucide-react";
import { motion } from "motion/react";
import { type FC, type ReactNode, useMemo, useState } from "react";
import {
	getListLibraryScannersQueryKey,
	useDeleteProviderEntries,
	useListLibraryScanners,
	useSetLibraryScanner,
} from "@/api/gen/library/library";
import type { CatalogEntry } from "@/api/gen/model";
import type { PluginAccessSnapshot } from "@/api/gen/model/pluginAccessSnapshot";
import type { ScannerInfo } from "@/api/gen/model/scannerInfo";
import { useGetPluginCatalog } from "@/api/gen/store/store";
import { usePlugins } from "@/api/plugins";
import { useAs, usePluginsReachable, useProfileView, whose } from "@/api/seat";
import { installable, useInstallPlugin } from "@/api/store";
import { useDialogs } from "@/components/dialogs";
import { ROW, ROW_GAP, Stagger } from "@/components/stagger";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { MenuItem, MenuSeparator, RowMenu } from "@/components/ui/menu";
import { apiErrorMessage } from "@/lib/errors";
import { m } from "@/paraglide/messages";
import { EmulatorsCard } from "@/sections/Library/Emulators";
import {
	PendingAccess,
	RecordedAccess,
	usePluginAccess,
} from "@/sections/PluginAccess";
import { AddSourceRail, SourceGroup, SourceItem } from "./AddSource";
import { refreshLibrary } from "./helpers";
import { SourceSettingsDialog } from "./SourceSettings";

/**
 * The Sources tab: one card each for Game sources, Emulators and Art & metadata, with the
 * migration banner above them. Game sources: enablement, liveness, counts, actions, and folder
 * access, asked for and answered, in one list, because this is where missing games are visible. A host older than
 * v0.28.0 may still report built-in scanners, so the migration banner stays. A profile's view
 * switches only its own sources and their stream settings: the rest is the owner's library's.
 */
export const SourcesSection: FC<{
	/** The provider currently filtered to in the grid, or null for "everything". */
	activeFilter: string | null;
	onFilter: (provider: string | null) => void;
	/** Art & metadata: absent on a seat whose plugins the console can't reach. */
	metadata?: ReactNode;
}> = ({ activeFilter, onFilter, metadata }) => {
	const qc = useQueryClient();
	const { confirm } = useDialogs();
	const view = useProfileView();
	const as = useAs();
	const scanners = useListLibraryScanners(as, {
		query: { placeholderData: keepPreviousData },
	});
	const toggle = useSetLibraryScanner();
	const purge = useDeleteProviderEntries();
	const plugins = usePlugins();
	const catalog = useGetPluginCatalog({ query: { enabled: !view?.person } });
	const install = useInstallPlugin();
	const access = usePluginAccess();
	const [settingsFor, setSettingsFor] = useState<ScannerInfo | null>(null);
	const nameOf = useSourceNames();

	const onToggle = async (source: ScannerInfo) => {
		try {
			// The PUT answers with the full updated list — seed the query cache with it directly,
			// then refetch the library so the grid reflects the new source set.
			const list = await toggle.mutateAsync({
				id: source.id,
				data: { enabled: !source.enabled },
				params: as,
			});
			qc.setQueryData(getListLibraryScannersQueryKey(as), list);
			await refreshLibrary(qc);
		} catch {
			toast.error(m.library_sources_failed());
		}
	};

	const onPurge = async (source: ScannerInfo) => {
		const provider = source.provider ?? source.id;
		const count = source.entries ?? 0;
		const ok = await confirm({
			title: m.library_provider_purge_confirm({
				provider: source.label,
				count,
			}),
			description: m.library_provider_purge_body(),
			confirmLabel: m.common_remove(),
			destructive: true,
		});
		if (!ok) return;
		try {
			await purge.mutateAsync({ provider });
			refreshLibrary(qc);
			qc.invalidateQueries({ queryKey: getListLibraryScannersQueryKey() });
			if (activeFilter === provider) onFilter(null);
			toast.success(m.library_provider_purged({ provider: source.label }));
		} catch (e) {
			toast.error(apiErrorMessage(e) ?? m.library_provider_purge_failed());
		}
	};

	const onInstall = async (entry: CatalogEntry) => {
		try {
			// Install by (source, id) — the catalogued, integrity-pinned path. The raw-spec form is
			// for unverified installs and must never be reachable from a one-click rail.
			await install.mutateAsync({ source: entry.source, id: entry.id });
			toast.success(m.library_source_installing({ title: entry.title }));
		} catch (e) {
			toast.error(apiErrorMessage(e) ?? m.library_source_install_failed());
		}
	};

	// This is a secondary control: when the API is down the grid's own QueryState already tells the
	// story, so render nothing rather than a second error banner.
	if (!scanners.data) return null;
	// The host names only the stores that used to be built in; any other id it shows as itself.
	const sources = scanners.data.map((s) => ({
		...s,
		label: nameOf(s.id) ?? s.label,
	}));

	// Catalog rows that are library sources and not already installed — the "Add a source" rail.
	const installedPkgs = new Set(
		(catalog.data?.plugins ?? [])
			.filter((p) => p.installed_version)
			.map((p) => p.pkg),
	);
	// Compatible only: this rail is a row of Install buttons, and one for a scanner that cannot
	// run on this OS is a control that does nothing (design/web-console-overhaul.md §2.1). The
	// full catalog, incompatible entries included, is a checkbox away on the Store page. A launcher
	// found on this host leads.
	const available = installable(catalog.data?.plugins, null)
		.filter(
			(p) =>
				p.categories?.includes("library") &&
				!installedPkgs.has(p.pkg) &&
				p.compatible,
		)
		.sort((a, b) => Number(b.detected === true) - Number(a.detected === true));
	// Every live registration, NOT just the `library`-category ones. A plugin's nav categorisation
	// cannot decide whether its liveness badge is honest: a library plugin that registers without
	// `category` is live, and filtering on it here badges a running plugin "Stopped".
	const running = new Set((plugins.data ?? []).map((p) => p.id));
	// The host probed for these launchers and found none: their sources list nothing, and say so.
	const absent = new Set(
		(catalog.data?.plugins ?? [])
			.filter((p) => p.detected === false)
			.map((p) => p.id),
	);

	// The bridge-release nudge (design/library-scanner-plugins.md D9): a built-in scanner still
	// doing the work, with its replacement plugin uninstalled in the catalog. One click per
	// scanner, never a silent auto-install: installing code is an explicit operator act. A host
	// from v0.28.0 on reports no `builtin` source, so the banner never renders there.
	const migratable = sources
		.filter((s) => s.origin === "builtin" && s.enabled)
		.map((s) => ({
			source: s,
			entry: available.find((p) => p.id === s.id),
		}))
		.filter(
			(r): r is { source: ScannerInfo; entry: CatalogEntry } => !!r.entry,
		);

	// A tab panel: a switch mounts it late, so it enters by itself and staggers its cards.
	return (
		<Stagger className="flex flex-col gap-card">
			{!view && migratable.length > 0 && (
				<MigrationBanner
					rows={migratable}
					busy={catalog.data?.busy === true || install.isPending}
					onInstall={onInstall}
				/>
			)}
			<SourcesCard
				sources={sources}
				available={view ? [] : available}
				running={running}
				absent={absent}
				busyId={toggle.isPending ? (toggle.variables?.id ?? null) : null}
				installBusy={catalog.data?.busy === true || install.isPending}
				activeFilter={activeFilter}
				onToggle={onToggle}
				onFilter={onFilter}
				onSettings={setSettingsFor}
				{...(view
					? {
							profile: {
								name: view.name,
								ownerName: view.ownerName,
								person: view.person,
							},
						}
					: {
							onPurge,
							access: access.access.data,
							accessBusy: access.busy,
							onAccessDecision: access.onDecide,
						})}
				onInstall={onInstall}
			/>
			{(!view || view.person) && <EmulatorsCard />}
			{metadata}
			{settingsFor && (
				<SourceSettingsDialog
					source={settingsFor}
					stream
					form={!view}
					onClose={() => setSettingsFor(null)}
				/>
			)}
			{access.dialog}
		</Stagger>
	);
};

/**
 * "Game sources are moving to plugins" — shown only while a built-in scanner is still doing a job a
 * catalogued plugin could take over.
 *
 * One button per scanner rather than a single "migrate everything": installing a plugin is an
 * explicit operator act under the store's consent model, and per-scanner is also what makes it safe
 * to repeat — the claim suppresses the built-in idempotently (design/library-scanner-plugins.md
 * D2), so a half-finished migration is a valid state rather than a mess.
 */
export const MigrationBanner: FC<{
	rows: ReadonlyArray<{ source: ScannerInfo; entry: CatalogEntry }>;
	busy: boolean;
	onInstall: (entry: CatalogEntry) => void;
}> = ({ rows, busy, onInstall }) => (
	<Card>
		<CardHeader className="pb-3">
			<CardTitle className="flex items-center gap-2">
				<PackagePlus className="size-4" />
				{m.library_migrate_title()}
			</CardTitle>
		</CardHeader>
		<CardContent className="space-y-3">
			<p className="max-w-prose text-sm text-muted-foreground">
				{m.library_migrate_help()}
			</p>
			<div className="flex flex-wrap gap-2">
				{rows.map(({ source, entry }) => (
					<Button
						key={source.id}
						size="sm"
						variant="outline"
						disabled={busy}
						onClick={() => onInstall(entry)}
					>
						<Download className="size-4" />
						{m.library_migrate_install({ source: source.label })}
					</Button>
				))}
			</div>
		</CardContent>
	</Card>
);

/** A profile's view of the sources: whose they are, and the owner's library they follow. */
export interface SourcesProfile {
	name: string;
	ownerName: string;
	/** The person's own console: no plugin is theirs to see running, and no plugin form. */
	person?: boolean;
}

/** The Game sources card, presentational, including deterministic pending-access states for
 * Storybook. */
export const SourcesCard: FC<{
	sources: ScannerInfo[];
	/** Catalog rows offering a library source that isn't installed yet. */
	available: CatalogEntry[];
	/** Ids of every plugin whose lease is currently live, whatever its category. */
	running: Set<string>;
	/** Ids of the sources whose launcher the host looked for and didn't find. */
	absent?: Set<string>;
	/** Source id whose toggle is in flight, or null — only that row disables. */
	busyId: string | null;
	installBusy: boolean;
	activeFilter: string | null;
	onToggle: (source: ScannerInfo) => void;
	onFilter: (provider: string | null) => void;
	onSettings: (source: ScannerInfo) => void;
	/** Absent in a profile's view: removing a source's titles is the owner's library's. */
	onPurge?: (source: ScannerInfo) => void;
	onInstall: (entry: CatalogEntry) => void;
	access?: PluginAccessSnapshot[];
	accessBusy?: boolean;
	accessInitiallyOpen?: boolean;
	onAccessDecision?: (
		plugin: string,
		paths: string[],
		decision: "allow" | "deny" | "forget",
	) => void;
	/** A profile's view: each switch is its own, and one the owner turned off stays off. */
	profile?: SourcesProfile;
}> = ({
	sources,
	available,
	running,
	absent = new Set(),
	busyId,
	installBusy,
	activeFilter,
	onToggle,
	onFilter,
	onSettings,
	onPurge,
	onInstall,
	access = [],
	accessBusy = false,
	accessInitiallyOpen = false,
	onAccessDecision = () => {},
	profile,
}) => (
	<SourceGroup
		icon={<Boxes className="size-4" />}
		title={m.library_sources_title()}
		description={
			profile?.person
				? m.person_sources_help()
				: profile
					? m.profile_view_sources_help({ name: profile.name })
					: m.library_sources_help()
		}
	>
		<div className="space-y-4">
			<Stagger gap={ROW_GAP} className="flex flex-col divide-y">
				{sources.map((source) => (
					<SourceRow
						key={source.id}
						source={source}
						profile={profile}
						running={running.has(source.provider ?? source.id)}
						absent={absent.has(source.provider ?? source.id)}
						access={access.find(
							(row) => row.plugin === (source.provider ?? source.id),
						)}
						accessBusy={accessBusy}
						accessInitiallyOpen={accessInitiallyOpen}
						onAccessDecision={onAccessDecision}
						busy={busyId === source.id}
						filtered={
							activeFilter !== null &&
							activeFilter === (source.provider ?? source.id)
						}
						onToggle={() => onToggle(source)}
						onFilter={() => {
							const p = source.provider ?? source.id;
							onFilter(activeFilter === p ? null : p);
						}}
						onSettings={() => onSettings(source)}
						{...(onPurge ? { onPurge: () => onPurge(source) } : {})}
					/>
				))}
			</Stagger>
			<AddSourceRail
				entries={available}
				busy={installBusy}
				onInstall={onInstall}
			/>
		</div>
	</SourceGroup>
);

/**
 * One source: on/off, its name over what it is doing, Settings, the rest in ⋯. The folder requests
 * that explain missing games open below it, then the folders already allowed or refused. In a
 * profile's view the switch is the profile's own; a source the owner turned off has a lock and the
 * reason instead.
 */
const SourceRow: FC<{
	source: ScannerInfo;
	profile?: SourcesProfile | undefined;
	/** The plugin backing this source is currently registered (its lease is live). */
	running: boolean;
	/** The host found no launcher for this source. */
	absent: boolean;
	access?: PluginAccessSnapshot;
	accessBusy: boolean;
	accessInitiallyOpen: boolean;
	onAccessDecision: (
		plugin: string,
		paths: string[],
		decision: "allow" | "deny" | "forget",
	) => void;
	busy: boolean;
	filtered: boolean;
	onToggle: () => void;
	onFilter: () => void;
	onSettings: () => void;
	onPurge?: () => void;
}> = ({
	source,
	profile,
	running,
	absent,
	access,
	accessBusy,
	accessInitiallyOpen,
	onAccessDecision,
	busy,
	filtered,
	onToggle,
	onFilter,
	onSettings,
	onPurge,
}) => {
	const isPlugin = source.origin === "plugin";
	const reachable = usePluginsReachable();
	const [accessOpen, setAccessOpen] = useState(accessInitiallyOpen);
	const meta = [
		isPlugin &&
			!profile?.person &&
			(running ? m.library_source_running() : m.library_source_stopped()),
		absent && !source.entries
			? m.library_source_absent({ title: source.label })
			: source.entries != null &&
				m.library_provider_count({ count: source.entries }),
	]
		.filter(Boolean)
		.join(" · ");
	const locked = profile !== undefined && source.off_by === "box";
	const why = !profile
		? undefined
		: source.off_by === "box"
			? m.profile_view_source_off_owner({ owner: profile.ownerName })
			: source.off_by === "profile"
				? whose(profile.name, profile.person === true).sourceOff
				: undefined;
	return (
		<SourceItem
			lead={
				locked ? (
					// The owner's library turned it off: no switch here, the reason below.
					<Lock className="size-4 shrink-0 text-muted-foreground" aria-hidden />
				) : (
					<Checkbox
						checked={source.enabled}
						disabled={busy}
						aria-label={source.label}
						onCheckedChange={onToggle}
					/>
				)
			}
			title={source.label}
			meta={meta || undefined}
			detail={why}
			actions={
				isPlugin && (
					<>
						{/* The form is a plugin the console reaches; another seat's is not. A profile's
						    view, the person's own included, has only the stream settings, its own. */}
						{(reachable || profile !== undefined) && (
							<Button
								variant="ghost"
								size="icon"
								aria-label={m.library_source_settings()}
								title={m.library_source_settings()}
								onClick={onSettings}
							>
								<Settings2 className="size-4" />
							</Button>
						)}
						<RowMenu label={m.common_more_actions()}>
							<MenuItem onSelect={onFilter}>
								<Filter />
								{filtered
									? m.library_provider_show_all()
									: m.library_provider_filter()}
							</MenuItem>
							{onPurge && (
								<>
									<MenuSeparator />
									<MenuItem destructive onSelect={onPurge}>
										<Trash2 />
										{m.library_provider_purge()}
									</MenuItem>
								</>
							)}
						</RowMenu>
					</>
				)
			}
		>
			{access && access.pending.length > 0 && (
				<motion.div variants={ROW} className="mt-2 pl-7">
					<button
						type="button"
						className="text-left text-sm font-medium text-amber-600 hover:underline dark:text-amber-500"
						onClick={() => setAccessOpen((open) => !open)}
					>
						{accessLine(access, source.label)}
					</button>
					{accessOpen && (
						<motion.div variants={ROW}>
							<PendingAccess
								access={access}
								busy={accessBusy}
								onDecide={(paths, decision) =>
									onAccessDecision(access.plugin, paths, decision)
								}
							/>
						</motion.div>
					)}
				</motion.div>
			)}
			{access && (
				<div className="pl-7">
					<RecordedAccess
						access={access}
						busy={accessBusy}
						onDecide={(paths, decision) =>
							onAccessDecision(access.plugin, paths, decision)
						}
					/>
				</div>
			)}
		</SourceItem>
	);
};

/**
 * A source's request line: the folders it can't read first, then what it asks to install, then a
 * port. Rows on one folder count once, as the request list shows them.
 */
export const accessLine = (access: PluginAccessSnapshot, title: string) => {
	const folders = access.pending.filter(
		(row) => !row.port && !row.emulator && !row.core,
	);
	const installs = new Set(
		access.pending
			.filter((row) => row.emulator || row.core)
			.map((row) => row.path),
	);
	if (folders.length > 0)
		return m.library_source_access_pending({ title, count: folders.length });
	if (installs.size > 0)
		return m.library_source_install_pending({ title, count: installs.size });
	return m.library_source_port_pending({ title });
};

/**
 * A source's display name by id — the one id a source, its store claim and its provider share. The
 * plugin's own title wins (the kit's contract), then the host's label. A name that is only the id
 * again counts as none, so each caller keeps its own fallback.
 */
export const useSourceNames = (): ((id: string) => string | undefined) => {
	const scanners = useListLibraryScanners();
	const plugins = usePlugins();
	return useMemo(() => {
		const names = new Map<string, string>();
		for (const s of scanners.data ?? [])
			if (s.label !== s.id) names.set(s.id, s.label);
		for (const p of plugins.data ?? [])
			if (p.title !== p.id) names.set(p.id, p.title);
		return (id: string) => names.get(id);
	}, [scanners.data, plugins.data]);
};
