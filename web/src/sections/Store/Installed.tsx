import { Link } from "@tanstack/react-router";
import {
	ArrowUpCircle,
	ArrowUpRight,
	BadgeCheck,
	Ban,
	Circle,
	type LucideIcon,
	Package,
	Trash2,
} from "lucide-react";
import { AnimatePresence, motion } from "motion/react";
import type { FC, ReactNode } from "react";
import type {
	CatalogEntry,
	InstalledView,
	Job,
	PluginSummary,
} from "@/api/gen/model";
import type { PluginAccessSnapshot } from "@/api/gen/model/pluginAccessSnapshot";
import { useGetPluginCatalog } from "@/api/gen/store/store";
import { pluginIcon, uiPlugins, usePlugins } from "@/api/plugins";
import { catalogEntryFor, useInstalledPlugins } from "@/api/store";
import { QueryState } from "@/components/query-state";
import { ROW, ROW_EXIT, ROW_GAP, Stagger } from "@/components/stagger";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { usePerson } from "@/lib/person";
import type { Loadable } from "@/lib/query";
import { m } from "@/paraglide/messages";
import {
	type AccessDecision,
	AllowPort,
	PendingAccess,
	RecordedAccess,
	usePluginAccess,
} from "@/sections/PluginAccess";
import { JobStatus } from "./Activity";
import { jobForPkg } from "./jobs";
import { RunnerBanner, RunnerCardSection } from "./Runner";
import { SourceChip, TierBadge } from "./TierBadge";

/**
 * Installed plugins plus their recorded folder access, then the plugin runner. This container
 * owns those queries and the access decisions; package updates and removals stay with the parent
 * dialogs, and the job list comes from the parent.
 */
export const InstalledTab: FC<{
	onUpdate: (plugin: InstalledView) => void;
	onUpdateAll: () => void;
	onUninstall: (plugin: InstalledView) => void;
	/** How many plugins "Update all" would install; the button hides at zero. */
	updateCount: number;
	/** The jobs that still cover their card or row, oldest first. */
	jobs: Job[];
}> = ({ onUpdate, onUpdateAll, onUninstall, updateCount, jobs }) => {
	const installed = useInstalledPlugins();
	const catalog = useGetPluginCatalog();
	const access = usePluginAccess();
	const plugins = usePlugins();
	return (
		<div className="flex flex-col gap-card">
			<RunnerBanner />
			<InstalledList
				installed={installed}
				onUpdate={onUpdate}
				onUpdateAll={onUpdateAll}
				onUninstall={onUninstall}
				updateCount={updateCount}
				jobs={jobs}
				entries={catalog.data?.plugins}
				plugins={plugins.data}
				access={access.access.data}
				accessBusy={access.busy}
				onAccessDecision={access.onDecide}
			/>
			<RunnerCardSection />
			{access.dialog}
		</div>
	);
};

const InstalledAccess: FC<{
	plugin: InstalledView;
	access: PluginAccessSnapshot[];
	busy: boolean;
	onDecision: (
		plugin: string,
		paths: string[],
		decision: AccessDecision,
	) => void;
}> = ({ plugin, access, busy, onDecision }) => {
	// A person's Sources page lists the box's sources, so their own plugins ask here.
	const person = usePerson() !== null;
	const id = plugin.plugin_id ?? plugin.entry_id;
	const snapshot = access.find((row) => row.plugin === id);
	if (!id || (!snapshot && !plugin.takes_ports)) return null;
	const onDecide = (paths: string[], decision: AccessDecision) =>
		onDecision(id, paths, decision);
	return (
		<>
			{snapshot && person && snapshot.pending.length > 0 && (
				<PendingAccess access={snapshot} busy={busy} onDecide={onDecide} />
			)}
			{snapshot && (
				<RecordedAccess access={snapshot} busy={busy} onDecide={onDecide} />
			)}
			{plugin.takes_ports && <AllowPort busy={busy} onDecide={onDecide} />}
		</>
	);
};

/**
 * One installed-plugin row with provenance, runtime state, package actions, and recorded access.
 * A row whose package has an unfinished job shows its step and disables its own actions. The
 * operator answers pending requests on the matching Library source; a person answers them here,
 * as their Sources page lists the box's sources.
 */
export const InstalledList: FC<{
	installed: Loadable<InstalledView[]>;
	onUpdate: (plugin: InstalledView) => void;
	onUpdateAll: () => void;
	onUninstall: (plugin: InstalledView) => void;
	updateCount: number;
	/** The jobs that still cover their card or row, oldest first. */
	jobs: Job[];
	/** The catalog, for each row's icon. */
	entries?: CatalogEntry[];
	/** The plugin directory: a row's page, and its icon when the catalog has none. */
	plugins?: PluginSummary[];
	access?: PluginAccessSnapshot[];
	accessBusy?: boolean;
	onAccessDecision?: (
		plugin: string,
		paths: string[],
		decision: AccessDecision,
	) => void;
}> = ({
	installed,
	onUpdate,
	onUpdateAll,
	onUninstall,
	updateCount,
	jobs,
	entries,
	plugins,
	access = [],
	accessBusy = false,
	onAccessDecision = () => {},
}) => {
	const rows = installed.data ?? [];
	const pages = new Set(uiPlugins(plugins).map((p) => p.id));
	const iconOf = (p: InstalledView) =>
		pluginIcon(
			catalogEntryFor(p, entries)?.icon ||
				plugins?.find((d) => d.id === p.plugin_id)?.ui?.icon,
		);
	return (
		<Card>
			<CardContent flush>
				{/* The bulk action sits with the list it acts on, the way Sources' "Refresh all" does. */}
				<CardHeader className="flex-row flex-wrap items-center justify-between gap-3 space-y-0">
					<CardTitle className="flex items-center gap-2">
						<Package className="size-4" />
						{m.store_installed_title()}
					</CardTitle>
					{updateCount > 0 && (
						<Button size="sm" onClick={onUpdateAll}>
							<ArrowUpCircle className="size-4" />
							{m.store_update_all_count({ count: updateCount })}
						</Button>
					)}
				</CardHeader>

				<QueryState
					isLoading={installed.isLoading}
					error={installed.error}
					refetch={installed.refetch}
				>
					{/* Keyed branches, so the last plugin removed leaves before the empty line comes. */}
					<AnimatePresence mode="wait">
						{rows.length === 0 ? (
							<motion.p
								key="empty"
								variants={ROW}
								exit={ROW_EXIT}
								className="p-padding-card pt-0 text-sm text-muted-foreground"
							>
								{m.store_installed_empty()}
							</motion.p>
						) : (
							<Stagger
								key="list"
								gap={ROW_GAP}
								exit={ROW_EXIT}
								className="divide-y px-padding-card pb-2"
							>
								<AnimatePresence>
									{rows.map((p) => (
										<InstalledRow
											key={p.pkg}
											plugin={p}
											icon={iconOf(p)}
											page={!!p.plugin_id && pages.has(p.plugin_id)}
											job={jobForPkg(jobs, p.pkg)}
											onUpdate={() => onUpdate(p)}
											onUninstall={() => onUninstall(p)}
										>
											<InstalledAccess
												plugin={p}
												access={access}
												busy={accessBusy}
												onDecision={onAccessDecision}
											/>
										</InstalledRow>
									))}
								</AnimatePresence>
							</Stagger>
						)}
					</AnimatePresence>
				</QueryState>
			</CardContent>
		</Card>
	);
};

/**
 * One installed plugin: its icon, its name (a link when it has a page), then whether it runs, its
 * version and where it came from. Update shows when there is one, Open when it has a page, and
 * Uninstall stays at the top right. Update and Open move to a second line when they don't fit
 * beside the name; on a row under 19rem they always do, as no button fits there. While `job` runs,
 * its step stands where Update was and the row's actions wait. A verified package is the usual
 * case, so it gets a tick rather than a badge.
 */
const InstalledRow: FC<{
	plugin: InstalledView;
	icon: LucideIcon;
	page: boolean;
	job?: Job;
	onUpdate: () => void;
	onUninstall: () => void;
	children?: ReactNode;
}> = ({
	plugin: p,
	icon: Icon,
	page,
	job,
	onUpdate,
	onUninstall,
	children,
}) => {
	const title = p.title ?? p.pkg;
	const open = page && p.plugin_id;
	const update = !job && p.update_available != null;
	return (
		<motion.div variants={ROW} exit={ROW_EXIT} className="@container py-3">
			<div className="relative flex items-start gap-2">
				<div className="flex min-w-0 flex-1 flex-wrap items-start gap-x-3 gap-y-2">
					<div className="flex min-w-[min(100%,11rem)] flex-1 items-start gap-3">
						<span className="my-0.5 flex size-9 shrink-0 items-center justify-center rounded-md bg-primary/15">
							<Icon aria-hidden className="size-4 text-foreground" />
						</span>
						<div className="min-w-0 flex-1" title={p.pkg}>
							<div className="flex flex-wrap items-center gap-x-2 @max-[19rem]:pr-11">
								{open ? (
									<Link
										to="/plugins/$pluginId/$"
										params={{ pluginId: open, _splat: "" }}
										className="min-w-0 font-medium [overflow-wrap:anywhere] hover:underline"
									>
										{title}
									</Link>
								) : (
									<span className="min-w-0 font-medium [overflow-wrap:anywhere]">
										{title}
									</span>
								)}
								{p.tier === "verified" ? (
									<span
										className="shrink-0"
										title={m.store_tier_verified_hint()}
									>
										<BadgeCheck
											className="size-4 text-[var(--success)]"
											aria-label={m.store_tier_verified()}
										/>
									</span>
								) : (
									<TierBadge tier={p.tier} className="shrink-0" />
								)}
							</div>
							<div className="flex flex-wrap items-center gap-x-1.5 gap-y-1 text-xs text-muted-foreground">
								<span className="flex min-w-0 items-center gap-1.5">
									<Circle
										className={
											p.running
												? "size-2 shrink-0 fill-[var(--success)] text-[var(--success)]"
												: "size-2 shrink-0 fill-muted-foreground text-muted-foreground"
										}
									/>
									<span className="min-w-0">
										{p.running ? m.store_running() : m.store_stopped()} ·{" "}
										{p.version ? `v${p.version}` : m.store_version_unknown()}
									</span>
								</span>
								{p.tier === "external" && p.source && (
									<SourceChip source={p.source} />
								)}
							</div>
						</div>
					</div>
					{(job || update || open) && (
						<div className="ml-auto flex min-h-10 flex-wrap items-center justify-end gap-2 @max-[19rem]:basis-full">
							{job && <JobStatus job={job} />}
							{update && (
								<Button
									size="sm"
									onClick={onUpdate}
									aria-label={m.store_update_to({
										version: p.update_available ?? "",
									})}
								>
									<ArrowUpCircle className="size-4" />
									{/* Under 14.5rem the version alone, so Update and Open share a line. */}
									<span className="@max-[14.5rem]:hidden">
										{m.store_update_to({ version: p.update_available ?? "" })}
									</span>
									<span className="@min-[14.5rem]:hidden">
										{p.update_available}
									</span>
								</Button>
							)}
							{open && (
								<Button asChild size="sm" variant="outline">
									<Link
										to="/plugins/$pluginId/$"
										params={{ pluginId: open, _splat: "" }}
									>
										<ArrowUpRight className="size-4" />
										{m.common_open()}
									</Link>
								</Button>
							)}
						</div>
					)}
				</div>
				<div className="flex h-10 items-center @max-[19rem]:absolute @max-[19rem]:top-0 @max-[19rem]:right-0">
					{/* aria-disabled, not disabled, so focus stays on it while the job runs. */}
					<Button
						variant="ghost"
						size="icon"
						aria-label={m.store_uninstall()}
						title={m.store_uninstall()}
						aria-disabled={job ? true : undefined}
						className="text-destructive hover:text-destructive aria-disabled:cursor-not-allowed aria-disabled:opacity-50!"
						onClick={job ? undefined : onUninstall}
					>
						<Trash2 />
					</Button>
				</div>
			</div>
			{p.blocked != null && (
				<p className="mt-2 flex items-start gap-2 rounded-md border border-destructive/40 bg-destructive/10 px-2 py-1 text-xs font-medium text-destructive">
					<Ban className="mt-px size-3.5 shrink-0" />
					<span>{m.store_blocked({ reason: p.blocked })}</span>
				</p>
			)}
			{children}
		</motion.div>
	);
};
