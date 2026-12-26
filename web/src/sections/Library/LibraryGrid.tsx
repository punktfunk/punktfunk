import {
	keepPreviousData,
	useInfiniteQuery,
	useQueryClient,
} from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { toast } from "@unom/ui/toast";
import { LayoutGrid, Rows3, Search, SquareCheck, X } from "lucide-react";
import { AnimatePresence, motion } from "motion/react";
import { type FC, useCallback, useEffect, useRef, useState } from "react";
import { useDownloads } from "@/api/downloads";
import { inSeat } from "@/api/fetcher";
import {
	deleteCustomGame,
	getGetLibraryPageQueryKey,
	getLibraryPage,
	setAgeAllowed,
	useDeleteCustomGame,
	useGetLibraryPage,
	useSetGameOverrides,
	useSetLibraryEntryHidden,
} from "@/api/gen/library/library";
import type { Download } from "@/api/gen/model/download";
import type { OperatorGameEntry } from "@/api/gen/model/operatorGameEntry";
import type { OverrideEntry } from "@/api/gen/model/overrideEntry";
import type { PlatformCount } from "@/api/gen/model/platformCount";
import { useAs, useProfileView } from "@/api/seat";
import { useDialogs } from "@/components/dialogs";
import { LauncherIcon } from "@/components/launcher-icon";
import { QueryState } from "@/components/query-state";
import {
	ROW,
	ROW_EXIT,
	ROW_GAP,
	Stagger,
	staggerProps,
} from "@/components/stagger";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import {
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "@/components/ui/select";
import { Spinner } from "@/components/ui/spinner";
import { apiErrorMessage } from "@/lib/errors";
import { useLocale } from "@/lib/i18n";
import { useLocalPref } from "@/lib/prefs";
import type { Loadable } from "@/lib/query";
import { useDebounced } from "@/lib/use-debounced";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages";
import { isAbort, useDesktop } from "./desktop";
import { GameCard } from "./GameCard";
import { GameRow } from "./GameRow";
import { customId, dropTitle, refreshLibrary } from "./helpers";
import { DownloadsList } from "./Install";
import { setList } from "./overrides";
import { useSourceNames } from "./Sources";
import { refreshOverrides, useOverrideDocs } from "./Stream";

/** The host's own words for `age`: titles with no rating, and those the profile's limit holds. */
const AGE_NONE = "none";
const AGE_HELD = "held";

/** Titles asked for at a time: a few rows of a wide grid, a screen and a half of the list. */
const PAGE = 60;
/** The stagger between cards of a page. A page enters in under a second, not one card a beat. */
const CARD_GAP = 0.012;
/** The `<Select>` value for no platform filter; a platform is never named this. */
const ALL = "__all__";

export type LibraryView = "grid" | "rows";
const isView = (v: unknown): v is LibraryView => v === "grid" || v === "rows";

/**
 * Container: the library OVERVIEW. The host pages the list by cursor and searches it, so a
 * library of thousands costs one page at a time; this owns the filters, the pages, per-title
 * delete and hide. A card or row opens the entry's own page. A profile's view lists the titles
 * as that profile has them and changes only its own values: no downloads, and a delete only of a
 * game the profile alone has.
 */
export const LibraryGridSection: FC<{
	/** Show only entries owned by this provider, or everything when null. */
	providerFilter?: string | null;
	/** The source the games are narrowed to, named, and how to widen them again. */
	source?: { label: string; onClear: () => void };
	/** Opens where sources are added: the way out of an empty library. */
	onSources?: () => void;
}> = ({ providerFilter, source, onSources }) => {
	const locale = useLocale();
	const qc = useQueryClient();
	const { confirm } = useDialogs();
	const profile = useProfileView();
	const as = useAs();
	const [query, setQuery] = useState("");
	const q = useDebounced(query.trim(), 250);
	const [platform, setPlatform] = useState<string | null>(null);
	const [install, setInstall] = useState<InstallFilter | null>(null);
	// **Held back** is about one profile's limit, so that pick ends with the profile's view.
	const [agePick, setAgePick] = useState<{
		age: string | null;
		as: string | undefined;
	}>({ age: null, as: undefined });
	const age =
		agePick.age === AGE_HELD && agePick.as !== as?.as ? null : agePick.age;
	const downloads = useDownloads();
	const [view, setView] = useLocalPref<LibraryView>(
		"pf-library-view",
		"grid",
		isView,
	);

	const filters = {
		role: "game",
		limit: PAGE,
		...(q ? { q } : {}),
		...(platform ? { platform } : {}),
		...(install ? { install } : {}),
		...(age ? { age } : {}),
		...(providerFilter ? { provider: providerFilter } : {}),
		...as,
	};
	const games = useInfiniteQuery({
		queryKey: [...getGetLibraryPageQueryKey(filters), "pages"],
		queryFn: ({ pageParam, signal }) =>
			getLibraryPage(
				{ ...filters, ...(pageParam ? { cursor: pageParam } : {}) },
				{ signal },
			),
		initialPageParam: undefined as string | undefined,
		getNextPageParam: (last) => last.next_cursor ?? undefined,
		// Typing must not blank the grid between two answers.
		placeholderData: keepPreviousData,
	});
	const launchers = useGetLibraryPage(
		{
			role: "launcher",
			limit: 200,
			...(providerFilter ? { provider: providerFilter } : {}),
			...as,
		},
		{ query: { placeholderData: keepPreviousData } },
	);

	const refresh = () => void refreshLibrary(qc);
	const remove = useDeleteCustomGame();

	// A refused delete has to say so. The host has real reasons to say no (a provider-owned entry
	// answers 409 with what to do instead), and an un-caught `mutateAsync` rejection reports none.
	const onDelete = async (entry: OperatorGameEntry) => {
		const ok = await confirm({
			title: m.library_delete_confirm(),
			description: m.library_delete_body(),
			confirmLabel: m.common_delete(),
			destructive: true,
		});
		if (!ok) return;
		try {
			await remove.mutateAsync({ id: customId(entry) });
		} catch (e) {
			toast.error(apiErrorMessage(e) ?? m.library_delete_failed());
			return;
		}
		refresh();
	};

	// A game only the profile has is deleted on its desktop, which may have to start first: a
	// toast says so and can cancel. The box lists the game a moment longer, so it leaves here now.
	const desktop = useDesktop(profile?.ownGames ? profile : null);
	const [deletingOwn, setDeletingOwn] = useState<string | null>(null);
	const onDeleteOwn = async (entry: OperatorGameEntry) => {
		const ok = await confirm({
			title: m.library_delete_confirm(),
			description: m.library_delete_body(),
			confirmLabel: m.common_delete(),
			destructive: true,
		});
		if (!ok || !profile) return;
		const waiting = `delete-${entry.id}`;
		setDeletingOwn(entry.id);
		try {
			await desktop.run(
				() => deleteCustomGame(entry.id),
				(cancel) =>
					toast.loading(
						m.profile_view_desktop_wait_delete({ name: profile.name }),
						{
							id: waiting,
							duration: Number.POSITIVE_INFINITY,
							action: { label: m.common_cancel(), onClick: cancel },
						},
					),
			);
			dropTitle(qc, entry.id);
		} catch (e) {
			if (!isAbort(e))
				toast.error(apiErrorMessage(e) ?? m.library_delete_failed());
		} finally {
			toast.dismiss(waiting);
			setDeletingOwn((id) => (id === entry.id ? null : id));
		}
	};

	const setHidden = useSetLibraryEntryHidden();
	const nameOf = useSourceNames();

	// Same error discipline as delete: the host can refuse (it cannot persist the settings file).
	const onToggleHidden = async (entry: OperatorGameEntry) => {
		try {
			await setHidden.mutateAsync({
				id: entry.id,
				data: { hidden: entry.hidden !== true },
				params: as,
			});
		} catch (e) {
			toast.error(apiErrorMessage(e) ?? m.library_hide_failed());
			return;
		}
		refresh();
	};

	// Past the profile's age limit, or back behind it. The limit is the box's: a seat's own host
	// takes no change to it, so the call goes past the seat this page reads.
	const [allowing, setAllowing] = useState<string | null>(null);
	const onToggleAllowed = async (entry: OperatorGameEntry) => {
		if (!as || !profile) return;
		setAllowing(entry.id);
		try {
			const allowed = entry.age_limit !== "allowed";
			await inSeat(null, () => setAgeAllowed(entry.id, { allowed }, as));
			refresh();
		} catch (e) {
			toast.error(
				apiErrorMessage(e) ?? m.library_age_failed({ name: profile.name }),
			);
		} finally {
			setAllowing(null);
		}
	};

	// Selection mode: one action, a shared override for every checked title, one call each.
	const [selecting, setSelecting] = useState(false);
	const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
	const [applying, setApplying] = useState(false);
	const overrides = useOverrideDocs(selecting);
	const setGame = useSetGameOverrides();
	const leave = () => {
		setSelecting(false);
		setPicked(new Set());
	};
	useEffect(() => {
		if (!selecting) return;
		// An Escape that closed a menu or a dialog is theirs.
		const onKey = (e: KeyboardEvent) => {
			if (e.key !== "Escape" || e.defaultPrevented) return;
			setSelecting(false);
			setPicked(new Set());
		};
		window.addEventListener("keydown", onKey);
		return () => window.removeEventListener("keydown", onKey);
	}, [selecting]);
	const onApply = async (entry: OverrideEntry) => {
		setApplying(true);
		let failed = 0;
		for (const id of picked) {
			try {
				await setGame.mutateAsync({ id, data: entry, params: as });
			} catch {
				failed++;
			}
		}
		await refreshOverrides(qc);
		setApplying(false);
		if (failed > 0)
			toast.error(m.library_stream_bulk_failed({ count: failed }));
		else leave();
	};

	const first = games.data?.pages[0];
	const byApp = new Map((downloads.data ?? []).map((d) => [d.app_id, d]));
	return (
		<>
			{!profile && <DownloadsList />}
			<LibraryGrid
				games={{
					data: games.data?.pages.flatMap((p) => p.items),
					isLoading: games.isLoading,
					error: games.error,
					refetch: () => void games.refetch(),
				}}
				launchers={launchers.data?.items ?? []}
				total={first?.total ?? 0}
				platforms={first?.platforms ?? []}
				hasMore={games.hasNextPage}
				loadingMore={games.isFetchingNextPage}
				onMore={() => void games.fetchNextPage()}
				query={query}
				onQuery={setQuery}
				platform={platform}
				onPlatform={setPlatform}
				install={install}
				onInstall={setInstall}
				notInstalled={first?.not_installed ?? 0}
				age={age}
				onAge={(next) => setAgePick({ age: next, as: as?.as })}
				ageLimits={first?.age_limits ?? []}
				{...(first?.age_limit ? { ageLimit: first.age_limit } : {})}
				onToggleAllowed={onToggleAllowed}
				allowingId={allowing}
				downloadOf={(id) => byApp.get(id)}
				filtered={
					q !== "" ||
					platform !== null ||
					install !== null ||
					age !== null ||
					!!providerFilter
				}
				source={source}
				onSources={onSources}
				view={view}
				onView={setView}
				{...(profile
					? {
							who: profile.name,
							...(profile.ownGames ? { onDelete: onDeleteOwn } : {}),
						}
					: { onDelete })}
				// The custom id whose delete is in flight (if any), so only that title's button disables.
				deletingId={
					remove.isPending ? (remove.variables?.id ?? null) : deletingOwn
				}
				onToggleHidden={onToggleHidden}
				// Keyed by ENTRY id, not custom id — hiding addresses any store's entry, not just ours.
				hidingId={
					setHidden.isPending ? (setHidden.variables?.id ?? null) : null
				}
				nameOf={nameOf}
				selection={{
					active: selecting,
					ids: picked,
					onActive: (on) => (on ? setSelecting(true) : leave()),
					onToggle: (id) =>
						setPicked((prev) => {
							const next = new Set(prev);
							if (!next.delete(id)) next.add(id);
							return next;
						}),
					sets: setList(overrides.sets, locale).map((s) => ({
						id: s.id,
						name: s.name ?? s.id,
					})),
					...(profile
						? {
								sameAs: m.profile_view_same_as_owner({
									owner: profile.ownerName,
								}),
							}
						: {}),
					onApply: (entry) => void onApply(entry),
					busy: applying,
				}}
			/>
		</>
	);
};

/** On this host, or not yet: the filter appears once any title isn't installed. */
type InstallFilter = "installed" | "missing";

/** Selection mode: checkboxes on the titles, and one action for all the checked ones. */
export interface LibrarySelection {
	active: boolean;
	ids: ReadonlySet<string>;
	onActive: (active: boolean) => void;
	onToggle: (id: string) => void;
	/** The shared overrides to pick from, by name. */
	sets: { id: string; name: string }[];
	/** A profile's view: following the owner's library again, by name (*Same as Enrico*). */
	sameAs?: string;
	/** Every checked title takes `entry`. */
	onApply: (entry: OverrideEntry) => void;
	busy: boolean;
}

/** `Select` values for "Device decides" and "Same as Enrico" in the selection bar; a set id is
 * 12 hex. */
const NO_SET = "device";
const SAME_AS = "same";

export interface LibraryGridProps {
	/** The titles loaded so far, every page in order. */
	games: Loadable<OperatorGameEntry[]>;
	launchers: OperatorGameEntry[];
	/** Titles matching the filters on the host, loaded or not. */
	total: number;
	platforms: PlatformCount[];
	hasMore: boolean;
	loadingMore: boolean;
	onMore: () => void;
	query: string;
	onQuery: (q: string) => void;
	platform: string | null;
	onPlatform: (p: string | null) => void;
	install?: InstallFilter | null;
	onInstall?: (f: InstallFilter | null) => void;
	/** Titles not installed under the other filters; the install filter shows when any are. */
	notInstalled?: number;
	/** The age filter's pick: a rating, or one of `AGE_*`. */
	age?: string | null;
	onAge?: (age: string | null) => void;
	/** The ratings worth filtering by; the age filter shows when there are any, or a limit. */
	ageLimits?: string[];
	/** The age limit of the profile whose view this is. */
	ageLimit?: string;
	onToggleAllowed?: (entry: OperatorGameEntry) => void;
	/** Entry id of the title whose allow is in flight, or null. */
	allowingId?: string | null;
	/** A title's download, while it has one. */
	downloadOf?: (id: string) => Download | undefined;
	/** A search or filter is narrowing the list: an empty result is a miss, not a fresh host. */
	filtered: boolean;
	source?: { label: string; onClear: () => void };
	onSources?: () => void;
	view: LibraryView;
	onView: (v: LibraryView) => void;
	/** With `who`, offered only on a game that profile alone has: the rest are the owner's. */
	onDelete?: (entry: OperatorGameEntry) => void;
	/** Custom id of the title whose delete is in flight, or null — only that one disables. */
	deletingId: string | null;
	onToggleHidden: (entry: OperatorGameEntry) => void;
	/** Entry id of the title whose hide/un-hide is in flight, or null. */
	hidingId: string | null;
	/** A source's display name by id, for the store and owner badges. */
	nameOf?: (id: string) => string | undefined;
	/** Selection mode for the bulk action; absent, the titles only open their pages. */
	selection?: LibrarySelection;
	/** The profile whose view this is, by name: its hides and own values are marked as its. */
	who?: string;
}

/** The checked count, the shared override chooser, and Done. Escape leaves too. */
const SelectionBar: FC<{ selection: LibrarySelection }> = ({ selection }) => {
	const { ids, sets, sameAs, onApply, onActive, busy } = selection;
	// In a profile's view `{}` follows the owner's library again, so Device decides is `none`.
	const entryOf = (v: string): OverrideEntry =>
		v === SAME_AS
			? {}
			: v === NO_SET
				? sameAs
					? { none: true }
					: {}
				: { set: v };
	return (
		<motion.div
			variants={ROW}
			exit={ROW_EXIT}
			className="sticky bottom-4 z-30 flex flex-wrap items-center gap-3 rounded-card border bg-card p-3"
		>
			<p className="text-sm font-medium tabular-nums" aria-live="polite">
				{m.library_stream_selected({ count: ids.size })}
			</p>
			<div className="min-w-0 flex-1 sm:max-w-64">
				<Select
					value=""
					onValueChange={(v) => onApply(entryOf(v))}
					disabled={busy || ids.size === 0}
				>
					<SelectTrigger aria-label={m.library_stream_bulk()}>
						<SelectValue placeholder={m.library_stream_bulk()} />
					</SelectTrigger>
					<SelectContent>
						{sameAs && <SelectItem value={SAME_AS}>{sameAs}</SelectItem>}
						<SelectItem value={NO_SET}>{m.library_stream_device()}</SelectItem>
						{sets.map((s) => (
							<SelectItem key={s.id} value={s.id}>
								{s.name}
							</SelectItem>
						))}
					</SelectContent>
				</Select>
			</div>
			{busy && <Spinner className="size-4" />}
			<Button
				variant="outline"
				className="ml-auto"
				onClick={() => onActive(false)}
			>
				{m.common_done()}
			</Button>
		</motion.div>
	);
};

/** A launcher, as a chip that opens its page: its mark and its name. Dimmed while hidden. */
const LauncherChip: FC<{ game: OperatorGameEntry }> = ({ game }) => (
	<motion.span variants={ROW}>
		<Link
			to="/library/$gameId"
			params={{ gameId: game.id }}
			title={
				game.hidden
					? m.library_hidden_badge()
					: game.age_limit === "held"
						? m.library_age_held()
						: undefined
			}
			className={cn(
				"inline-flex h-8 items-center gap-2 rounded-full border bg-card px-3 text-sm font-medium transition-colors hover:bg-primary/10 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
				(game.hidden || game.age_limit === "held") && "opacity-50",
			)}
		>
			<span className="size-4 shrink-0 text-muted-foreground [&>svg]:size-full">
				<LauncherIcon icon={game.icon} />
			</span>
			{game.title}
		</Link>
	</motion.span>
);

/** Calls `onSeen` while the element is within a screen of the viewport. */
const Sentinel: FC<{ onSeen: () => void; active: boolean }> = ({
	onSeen,
	active,
}) => {
	const ref = useRef<HTMLDivElement>(null);
	const seen = useRef(onSeen);
	seen.current = onSeen;
	useEffect(() => {
		const el = ref.current;
		if (!el || !active || typeof IntersectionObserver === "undefined") return;
		const io = new IntersectionObserver(
			(entries) => {
				if (entries.some((e) => e.isIntersecting)) seen.current();
			},
			{ rootMargin: "800px 0px" },
		);
		io.observe(el);
		return () => io.disconnect();
	}, [active]);
	return <div ref={ref} aria-hidden className="h-px" />;
};

/** Three posters across a phone, up to seven across a wide desk. */
const GRID =
	"grid grid-cols-3 gap-3 @md:grid-cols-4 @md:gap-4 @2xl:grid-cols-5 @4xl:grid-cols-6 @6xl:grid-cols-7";

/** The library: a toolbar, the launchers as chips, and the titles as covers or as a list. */
export const LibraryGrid: FC<LibraryGridProps> = ({
	games,
	launchers,
	total,
	platforms,
	hasMore,
	loadingMore,
	onMore,
	query,
	onQuery,
	platform,
	onPlatform,
	install = null,
	onInstall,
	notInstalled = 0,
	age = null,
	onAge,
	ageLimits = [],
	ageLimit,
	onToggleAllowed,
	allowingId = null,
	downloadOf,
	filtered,
	source,
	onSources,
	view,
	onView,
	onDelete,
	deletingId,
	onToggleHidden,
	hidingId,
	nameOf,
	selection,
	who,
}) => {
	const shown = games.data ?? [];
	const selecting = selection?.active === true;
	// The cards are memoised, and a download's poll re-renders this grid every second. Each
	// handler reaches the latest props through a ref, so its identity never changes.
	const latest = useRef({
		onDelete,
		onToggleHidden,
		onToggleAllowed,
		selection,
	});
	latest.current = { onDelete, onToggleHidden, onToggleAllowed, selection };
	const deleteGame = useCallback(
		(game: OperatorGameEntry) => latest.current.onDelete?.(game),
		[],
	);
	const toggleHidden = useCallback(
		(game: OperatorGameEntry) => latest.current.onToggleHidden(game),
		[],
	);
	const toggleAllowed = useCallback(
		(game: OperatorGameEntry) => latest.current.onToggleAllowed?.(game),
		[],
	);
	const selectGame = useCallback(
		(game: OperatorGameEntry) => latest.current.selection?.onToggle(game.id),
		[],
	);
	const props = (game: OperatorGameEntry) => {
		const download = downloadOf?.(game.id);
		return {
			game,
			...(onDelete && (!who || game.own) ? { onDelete: deleteGame } : {}),
			...(who ? { who } : {}),
			deleting: deletingId === customId(game),
			onToggleHidden: toggleHidden,
			hiding: hidingId === game.id,
			onToggleAllowed: toggleAllowed,
			allowing: allowingId === game.id,
			nameOf,
			...(download ? { download } : {}),
			...(selection
				? {
						selecting,
						selected: selection.ids.has(game.id),
						onSelect: selectGame,
					}
				: {}),
		};
	};
	const empty = shown.length === 0;
	return (
		<QueryState
			isLoading={games.isLoading}
			error={games.error}
			refetch={games.refetch}
		>
			{/* Mounts with the first page, so its cascade runs over the toolbar, the launchers and the
			    covers, never over a spinner: in the page's next slot, or at once when it mounts later. */}
			<Stagger className="flex flex-col gap-card">
				{/* Search and the view on one line at every width; the filters and the count below. */}
				<motion.div variants={ROW} className="flex items-center gap-2">
					<div className="relative min-w-0 flex-1 sm:max-w-sm">
						<Search className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
						<Input
							type="search"
							className="pl-9"
							aria-label={m.library_search_placeholder()}
							placeholder={m.library_search_placeholder()}
							value={query}
							onChange={(e) => onQuery(e.target.value)}
						/>
					</div>
					<p
						className="hidden text-sm text-muted-foreground sm:ml-auto sm:block"
						aria-live="polite"
					>
						{shown.length < total
							? m.library_count_shown({ shown: shown.length, count: total })
							: m.library_count({ count: total })}
					</p>
					<div className="flex shrink-0 gap-1">
						{selection && (
							<Button
								variant={selecting ? "default" : "outline"}
								aria-pressed={selecting}
								onClick={() => selection.onActive(!selecting)}
							>
								<SquareCheck className="size-4" />
								<span className="sr-only sm:not-sr-only">
									{m.library_stream_select()}
								</span>
							</Button>
						)}
						<Button
							size="icon"
							variant={view === "grid" ? "default" : "outline"}
							aria-pressed={view === "grid"}
							aria-label={m.library_view_grid()}
							title={m.library_view_grid()}
							onClick={() => onView("grid")}
						>
							<LayoutGrid className="size-4" />
						</Button>
						<Button
							size="icon"
							variant={view === "rows" ? "default" : "outline"}
							aria-pressed={view === "rows"}
							aria-label={m.library_view_rows()}
							title={m.library_view_rows()}
							onClick={() => onView("rows")}
						>
							<Rows3 className="size-4" />
						</Button>
					</div>
				</motion.div>
				<motion.div
					variants={ROW}
					className="-mt-2 flex flex-wrap items-center gap-2 empty:hidden"
				>
					{(platforms.length > 1 || platform !== null) && (
						<div className="min-w-0 flex-1 sm:w-56 sm:flex-none">
							<Select
								value={platform ?? ALL}
								onValueChange={(v) => onPlatform(v === ALL ? null : v)}
							>
								<SelectTrigger aria-label={m.library_platform_label()}>
									<SelectValue />
								</SelectTrigger>
								<SelectContent>
									<SelectItem value={ALL}>
										{m.library_platform_all()}
									</SelectItem>
									{platforms.map((p) => (
										<SelectItem key={p.platform} value={p.platform}>
											{m.library_platform_option({
												platform: p.platform,
												count: p.count,
											})}
										</SelectItem>
									))}
								</SelectContent>
							</Select>
						</div>
					)}
					{onInstall && (notInstalled > 0 || install !== null) && (
						<div className="min-w-0 flex-1 sm:w-48 sm:flex-none">
							<Select
								value={install ?? ALL}
								onValueChange={(v) =>
									onInstall(v === ALL ? null : (v as InstallFilter))
								}
							>
								<SelectTrigger aria-label={m.library_install_filter_label()}>
									<SelectValue />
								</SelectTrigger>
								<SelectContent>
									<SelectItem value={ALL}>
										{m.library_install_filter_all()}
									</SelectItem>
									<SelectItem value="installed">
										{m.library_install_filter_installed()}
									</SelectItem>
									<SelectItem value="missing">
										{m.library_install_filter_missing({ count: notInstalled })}
									</SelectItem>
								</SelectContent>
							</Select>
						</div>
					)}
					{onAge && (ageLimits.length > 0 || age !== null || ageLimit) && (
						<div className="min-w-0 flex-1 sm:w-56 sm:flex-none">
							<Select
								value={age ?? ALL}
								onValueChange={(v) => onAge(v === ALL ? null : v)}
							>
								<SelectTrigger aria-label={m.lib_age_rating()}>
									<SelectValue />
								</SelectTrigger>
								<SelectContent>
									<SelectItem value={ALL}>{m.lib_age_any()}</SelectItem>
									{(ageLimit || age === AGE_HELD) && (
										<SelectItem value={AGE_HELD}>
											{m.library_age_held()}
										</SelectItem>
									)}
									{ageLimits.map((rating) => (
										<SelectItem key={rating} value={rating}>
											{m.lib_age_up_to({ rating })}
										</SelectItem>
									))}
									<SelectItem value={AGE_NONE}>
										{m.library_age_none()}
									</SelectItem>
								</SelectContent>
							</Select>
						</div>
					)}
					{source && (
						<Button
							size="sm"
							variant="secondary"
							title={m.library_filter_clear()}
							onClick={source.onClear}
						>
							{m.library_filter_source({ source: source.label })}
							<X className="size-3.5" />
						</Button>
					)}
					<p className="basis-full text-sm text-muted-foreground sm:hidden">
						{shown.length < total
							? m.library_count_shown({ shown: shown.length, count: total })
							: m.library_count({ count: total })}
					</p>
				</motion.div>

				{who && ageLimit && (
					<motion.p
						variants={ROW}
						className="-mt-2 max-w-prose text-sm text-muted-foreground"
					>
						{m.library_age_limited({ name: who, rating: ageLimit })}
					</motion.p>
				)}

				{/* A launcher is a door, not a game: one chip each, not a poster. */}
				{launchers.length > 0 && (
					<Stagger gap={ROW_GAP} className="flex flex-wrap items-center gap-2">
						<motion.span
							variants={ROW}
							className="mr-1 text-xs font-medium text-muted-foreground/70"
						>
							{m.library_launchers_title()}
						</motion.span>
						{launchers.map((g) => (
							<LauncherChip key={g.id} game={g} />
						))}
					</Stagger>
				)}
				{empty && launchers.length === 0 && !filtered ? (
					<Card>
						{/* `flush`, not a bare `p-8`: the default `sm:pt-0` would survive the override
						    (tailwind-merge only resolves conflicts within a variant) and eat the top
						    inset at ≥640px — see the CardContent doc comment. */}
						<CardContent
							flush
							className="p-8 text-center text-sm text-muted-foreground"
						>
							{/* A fresh host has no sources, so "no games" is the expected first-run
							    state. Point at the fix instead of leaving a bare empty grid. */}
							<p>{m.library_empty()}</p>
							{!who && <p className="mt-2">{m.library_empty_add_source()}</p>}
							{onSources && (
								<Button className="mt-4" variant="outline" onClick={onSources}>
									{m.library_open_sources()}
								</Button>
							)}
						</CardContent>
					</Card>
				) : empty && filtered ? (
					<Card>
						<CardContent
							flush
							className="p-8 text-center text-sm text-muted-foreground"
						>
							{m.library_no_matches()}
						</CardContent>
					</Card>
				) : view === "rows" ? (
					<Card>
						<motion.ul
							{...staggerProps(ROW_GAP)}
							className="divide-y divide-border"
						>
							{shown.map((g) => (
								<GameRow key={g.id} {...props(g)} />
							))}
						</motion.ul>
					</Card>
				) : (
					<div className="@container">
						<Stagger gap={CARD_GAP} className={GRID}>
							{shown.map((g) => (
								<GameCard key={g.id} {...props(g)} />
							))}
						</Stagger>
					</div>
				)}
				<AnimatePresence>
					{selection && selecting && <SelectionBar selection={selection} />}
				</AnimatePresence>
				{hasMore && (
					<div className="flex flex-col items-center gap-2">
						<Sentinel onSeen={onMore} active={!loadingMore} />
						<Button variant="outline" disabled={loadingMore} onClick={onMore}>
							{loadingMore && <Spinner className="size-4" />}
							{m.library_load_more()}
						</Button>
					</div>
				)}
			</Stagger>
		</QueryState>
	);
};
