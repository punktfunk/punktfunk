import { AlertTriangle, Ban, Check, Download, Search } from "lucide-react";
import { motion } from "motion/react";
import { type FC, useMemo, useState } from "react";
import type { CatalogEntry, Job } from "@/api/gen/model";
import { useGetPluginCatalog } from "@/api/gen/store/store";
import { pluginIcon } from "@/api/plugins";
import { useSeat } from "@/api/seat";
import { installable } from "@/api/store";
import { QueryState } from "@/components/query-state";
import {
	FADE,
	ROW,
	ROW_GAP,
	Stagger,
	staggerProps,
} from "@/components/stagger";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useLocale } from "@/lib/i18n";
import { usePerson } from "@/lib/person";
import { platformName } from "@/lib/platform";
import { isBoolean, useLocalPref } from "@/lib/prefs";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages";
import { JobStatus } from "./Activity";
import { GROUPS, type Group, groupCatalog, groupOf } from "./categories";
import { jobForEntry } from "./jobs";
import { RunnerBanner } from "./Runner";
import { SourceChip, TierBadge } from "./TierBadge";

/** The same names the Library section gives its game and art sources. */
const GROUP_LABEL: Record<Group, () => string> = {
	library: m.library_sources_title,
	metadata: m.library_metadata_title,
	tools: m.store_category_tools,
	other: m.store_category_other,
};

/** Case-insensitive substring match across the fields an operator would actually search by. */
function matches(entry: CatalogEntry, needle: string): boolean {
	if (!needle) return true;
	const q = needle.toLowerCase();
	return [
		entry.title,
		entry.description,
		entry.pkg,
		entry.author,
		GROUP_LABEL[groupOf(entry)](),
	].some((f) => f.toLowerCase().includes(q));
}

/**
 * Container: the catalog, one heading per group. Owns the catalog query plus the local search,
 * group and source filters; installing is escalated to the parent, which owns the tier-appropriate
 * dialog and the host's job list, so this subsection never installs anything itself. A card whose
 * entry has an unfinished job shows its step. A seat on a person's own Windows account lists only
 * the entries its host installs, and no raw spec.
 */
export const BrowseTab: FC<{
	/** The jobs that still cover their card or row, oldest first. */
	jobs: Job[];
	onInstall: (entry: CatalogEntry) => void;
	onInstallSpec: () => void;
}> = ({ jobs, onInstall, onInstallSpec }) => {
	const locale = useLocale();
	const catalog = useGetPluginCatalog();
	const seat = useSeat();
	const own = seat?.own ?? null;
	// A person installs from the catalog alone: a raw package is the operator's call.
	const person = usePerson() !== null;
	// Sources that could not be fetched — the difference between "this host has no plugins" and
	// "the console could not find out".
	const failedSources = (catalog.data?.sources ?? []).filter(
		(src) => src.error || src.stale,
	);
	const [query, setQuery] = useState("");
	const [source, setSource] = useState<string | null>(null);
	const [group, setGroup] = useState<Group | null>(null);
	// A Linux operator should not scroll past Windows plugins to find theirs
	// (design/web-console-overhaul.md D9). The host decides what `compatible` means; this only
	// decides whether to show the rest. Off by default, remembered per browser.
	const [allPlatforms, setAllPlatforms] = useLocalPref(
		"pf-store-all-platforms",
		false,
		isBoolean,
	);

	const entries = useMemo(
		() => installable(catalog.data?.plugins, own),
		[catalog.data, own],
	);
	const sources = catalog.data?.sources ?? [];
	const forHost = useMemo(
		() => entries.filter((e) => allPlatforms || e.compatible),
		[entries, allPlatforms],
	);
	const hiddenCount = entries.length - forHost.length;
	const present = GROUPS.filter((g) => forHost.some((e) => groupOf(e) === g));
	const shown = useMemo(
		() =>
			groupCatalog(
				forHost.filter(
					(e) =>
						(source === null || e.source === source) &&
						(group === null || groupOf(e) === group) &&
						matches(e, query),
				),
				locale,
			),
		[forHost, source, group, query, locale],
	);

	return (
		<div className="flex flex-col gap-card">
			<RunnerBanner />
			{seat?.own === "windows" && (
				<motion.p variants={ROW} className="text-sm text-muted-foreground">
					{m.seat_own_verified({ name: seat.name })}
				</motion.p>
			)}

			<motion.div
				variants={ROW}
				className="flex flex-col gap-3 sm:flex-row sm:items-center"
			>
				<div className="relative sm:max-w-xs sm:flex-1">
					<Search className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
					<Input
						type="search"
						className="pl-9"
						aria-label={m.store_search_placeholder()}
						placeholder={m.store_search_placeholder()}
						value={query}
						onChange={(e) => setQuery(e.target.value)}
					/>
				</div>
				{/* One chip per source, so an operator can see a third-party catalog's entries alone.
				    Beside the search they take its height. */}
				{sources.length > 1 && (
					<Stagger gap={ROW_GAP} className="flex flex-wrap gap-2">
						<Button
							size="sm"
							className="sm:h-input-height"
							variant={source === null ? "default" : "outline"}
							aria-pressed={source === null}
							onClick={() => setSource(null)}
						>
							{m.store_filter_all()}
						</Button>
						{sources.map((s) => (
							<Button
								key={s.name}
								size="sm"
								className="sm:h-input-height"
								variant={source === s.name ? "default" : "outline"}
								aria-pressed={source === s.name}
								onClick={() => setSource(s.name)}
							>
								{s.name}
							</Button>
						))}
					</Stagger>
				)}
				{/* Only offered when it would reveal something — an all-compatible catalog does
				    not need a filter for the empty set. */}
				{(hiddenCount > 0 || allPlatforms) && (
					<motion.div
						variants={FADE}
						className="flex items-center gap-2 sm:ml-auto"
					>
						<Checkbox
							id="store-all-platforms"
							checked={allPlatforms}
							onCheckedChange={(v) => setAllPlatforms(v === true)}
						/>
						<Label
							htmlFor="store-all-platforms"
							className="text-sm font-normal text-muted-foreground"
						>
							{m.store_all_platforms()}
						</Label>
					</motion.div>
				)}
			</motion.div>

			{present.length > 1 && (
				<Stagger gap={ROW_GAP} className="flex flex-wrap gap-2">
					{[null, ...present].map((g) => (
						<Button
							key={g ?? "all"}
							size="sm"
							variant={group === g ? "default" : "outline"}
							aria-pressed={group === g}
							onClick={() => setGroup(g)}
						>
							{g === null ? m.store_category_all() : GROUP_LABEL[g]()}
						</Button>
					))}
				</Stagger>
			)}

			<QueryState
				isLoading={catalog.isLoading}
				error={catalog.error}
				refetch={catalog.refetch}
			>
				{shown.length === 0 ? (
					<Card>
						<CardContent
							flush
							className="p-8 text-center text-sm text-muted-foreground"
						>
							{entries.length > 0
								? m.store_no_match()
								: failedSources.length > 0
									? // An all-sources-failed catalog is a SUCCESSFUL request that happens to
										// carry nothing, so "no plugins available" would report a broken fetch as
										// an empty store. Name the sources that failed.
										m.store_all_sources_failed({
											sources: failedSources.map((f) => f.name).join(", "),
										})
									: m.store_empty()}
						</CardContent>
					</Card>
				) : (
					<div className="@container">
						<Stagger className="flex flex-col gap-8">
							{shown.map(([g, list]) => (
								<motion.section
									key={g}
									{...staggerProps()}
									className="flex flex-col gap-3"
								>
									<motion.h2 variants={ROW} className="text-base font-semibold">
										{GROUP_LABEL[g]()}{" "}
										<span className="font-normal text-muted-foreground">
											{list.length}
										</span>
									</motion.h2>
									<Stagger className="grid grid-cols-1 gap-card @xl:grid-cols-2 @4xl:grid-cols-3">
										{list.map((entry) => (
											<StoreCard
												key={`${entry.source}/${entry.id}`}
												entry={entry}
												job={jobForEntry(jobs, entry)}
												onInstall={() => onInstall(entry)}
											/>
										))}
									</Stagger>
								</motion.section>
							))}
						</Stagger>
					</div>
				)}
			</QueryState>

			{/* The ONLY way to the raw-spec install. Deliberately a quiet footer link, not a button on
			    a card: an unverified install should take a decision, never a stray click. */}
			{!own && !person && (
				<motion.div variants={ROW} className="text-center">
					<button
						type="button"
						onClick={onInstallSpec}
						className="text-xs text-muted-foreground underline underline-offset-4 transition-colors hover:text-foreground"
					>
						{m.store_spec_open()}
					</button>
				</motion.div>
			)}
		</div>
	);
};

/**
 * These cards have no header, so their `CardContent` is the first child and keeps its top inset
 * (`INSET_AFTER_SIBLING` in `components/ui/card.tsx`). tailwind-merge keeps `p-card` beside the
 * base `p-padding-card`, which the stylesheet emits later, so only the top takes `--spacing-card`.
 */
const HEADERLESS_CARD_PADDING = "p-card pt-card sm:pt-card";

/**
 * One catalog entry. Blocked entries shout; incompatible ones grey out; neither can be installed.
 * While `job` runs, its step stands where the Install or Update button was.
 */
export const StoreCard: FC<{
	entry: CatalogEntry;
	/** The unfinished job on this entry, if any. */
	job?: Job;
	onInstall: () => void;
}> = ({ entry, job, onInstall }) => {
	const Icon = pluginIcon(entry.icon);
	const blocked = entry.blocked != null;
	const installed = entry.installed_version != null;
	const installable = !blocked && entry.compatible;

	return (
		<Card
			className={cn(
				"flex flex-col",
				blocked && "ring-2 ring-destructive/60",
				!entry.compatible && !blocked && "opacity-60",
			)}
		>
			<CardContent
				className={cn("flex flex-1 flex-col gap-3", HEADERLESS_CARD_PADDING)}
			>
				<div className="flex items-start gap-3">
					<span className="flex size-10 shrink-0 items-center justify-center rounded-md bg-primary/15">
						<Icon className="size-5 text-foreground" />
					</span>
					<div className="min-w-0 flex-1">
						<h3 className="truncate font-medium" title={entry.title}>
							{entry.title}
						</h3>
						<p className="truncate text-xs text-muted-foreground">
							{m.store_by_author({ author: entry.author })} · v{entry.version}
						</p>
					</div>
				</div>

				<div className="flex flex-wrap items-center gap-2">
					<TierBadge tier={entry.tier} />
					{/* Attribution, never verification: an external entry names who curated it. */}
					{entry.tier === "external" && <SourceChip source={entry.source} />}
					{/* Tri-state: no probe for this platform is "unknown", never "not installed". */}
					{entry.detected === true && (
						<Badge variant="secondary">{m.library_source_detected()}</Badge>
					)}
				</div>

				<p className="line-clamp-3 text-sm text-muted-foreground">
					{entry.description}
				</p>

				<div className="flex flex-wrap gap-1.5">
					{entry.platforms.map((p) => (
						<Badge key={p} variant="secondary" className="font-normal">
							{platformName(p) ?? p}
						</Badge>
					))}
				</div>

				{blocked && (
					<p className="flex items-start gap-2 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm font-medium text-destructive">
						<Ban className="mt-0.5 size-4 shrink-0" />
						<span>{m.store_blocked({ reason: entry.blocked ?? "" })}</span>
					</p>
				)}

				{!entry.compatible && !blocked && (
					<p className="flex items-start gap-2 text-xs text-amber-600 dark:text-amber-500">
						<AlertTriangle className="mt-px size-3.5 shrink-0" />
						<span>{entry.incompatible_reason ?? m.store_incompatible()}</span>
					</p>
				)}

				{/* Footer pinned to the bottom so cards in a row line their actions up. */}
				<div className="mt-auto flex items-center gap-3 pt-1">
					{job ? (
						<JobStatus job={job} />
					) : entry.update_available ? (
						<Button size="sm" disabled={!installable} onClick={onInstall}>
							<Download className="size-4" />
							{m.store_update_to({ version: entry.version })}
						</Button>
					) : installed ? (
						<span className="inline-flex items-center gap-1.5 text-sm text-muted-foreground">
							<Check className="size-4" />
							{m.store_installed_label()}
						</span>
					) : (
						<Button size="sm" disabled={!installable} onClick={onInstall}>
							<Download className="size-4" />
							{m.store_install()}
						</Button>
					)}
					{entry.homepage && (
						<a
							href={entry.homepage}
							target="_blank"
							rel="noreferrer"
							className="ml-auto text-xs text-muted-foreground underline underline-offset-4 transition-colors hover:text-foreground"
						>
							{m.store_homepage()}
						</a>
					)}
				</div>
			</CardContent>
		</Card>
	);
};
