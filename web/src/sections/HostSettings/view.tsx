// Host → Settings (design/host-settings-console.md §5).
//
// The host sends every setting it acts on, in order; this page groups them, filters them, and
// renders one row each. A setting that host.env or a command-line flag pins is shown locked with
// its source named, never as a control that saves and does nothing.

import { useNavigate, useSearch } from "@tanstack/react-router";
import Section from "@unom/ui/section";
import { Lock, RotateCcw, Search } from "lucide-react";
import { motion } from "motion/react";
import { type FC, type ReactNode, useEffect, useRef, useState } from "react";
import {
	type HostSettingsState,
	SettingGroup,
	type SettingState,
} from "@/api/gen/model";
import { DocsLink } from "@/components/docs-link";
import { QueryState } from "@/components/query-state";
import { ROW, Stagger } from "@/components/stagger";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardTitle } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import type { Loadable } from "@/lib/query";
import { m } from "@/paraglide/messages";
import { useGpuRowShown } from "../Host/GpuRow";
import { Control, labelOf } from "./controls";
import { GROUP_LABEL, SETTING_COPY } from "./copy";
import { useSessionGameFields } from "./SessionGameRows";
import { found, SettingsSearch } from "./search";

const ADVANCED_KEY = "pf-host-settings-advanced";

/** Per browser. Read after mount, so the server render and the first client render agree. */
function useAdvanced(): [boolean, (on: boolean) => void] {
	const [on, setOn] = useState(false);
	useEffect(() => {
		try {
			setOn(window.localStorage.getItem(ADVANCED_KEY) === "1");
		} catch {
			// Storage blocked: the switch still works for this visit.
		}
	}, []);
	const set = (next: boolean) => {
		setOn(next);
		try {
			window.localStorage.setItem(ADVANCED_KEY, next ? "1" : "0");
		} catch {
			// As above.
		}
	};
	return [on, set];
}

const matches = (row: SettingState, q: string) =>
	found(
		[
			labelOf(row),
			SETTING_COPY[row.id]?.hint?.() ?? "",
			row.id,
			row.env,
			row.origin ?? "",
		],
		q,
	);

/**
 * The groups to show, in the host's order, each with its settings. A search `q` reaches advanced
 * rows too: an env name typed in is the migration path. `extra` names the groups whose rows from
 * another plane show, so a group with no setting of its own is there for them.
 */
export function settingGroups(
	settings: SettingState[],
	q: string,
	advanced: boolean,
	extra: SettingGroup[],
): { group: SettingGroup; rows: SettingState[] }[] {
	return Object.values(SettingGroup)
		.map((group) => ({
			group,
			rows: settings.filter(
				(row) =>
					row.group === group &&
					(q ? matches(row, q) : advanced || !row.advanced),
			),
		}))
		.filter(({ group, rows }) => rows.length > 0 || extra.includes(group));
}

const same = (a: unknown, b: unknown) =>
	JSON.stringify(a) === JSON.stringify(b);

/** A stored value other than the default, which nothing outside the console pins. */
export const resettable = (row: SettingState): boolean =>
	row.source !== "env" &&
	row.source !== "flag" &&
	row.stored != null &&
	!same(row.stored, row.default);

const Status: FC<{ row: SettingState }> = ({ row }) => {
	if (row.source === "env" || row.source === "flag") {
		return (
			<p className="flex items-center gap-1.5 text-xs text-muted-foreground">
				<Lock className="size-3 shrink-0" aria-hidden />
				{row.source === "env"
					? m.host_settings_locked_env({ name: row.origin ?? row.env })
					: m.host_settings_locked_flag({ name: row.origin ?? "" })}
			</p>
		);
	}
	if (row.restart_pending) {
		return (
			<p className="text-xs text-amber-600 dark:text-amber-500">
				{m.host_settings_restart_pending()}
			</p>
		);
	}
	if (row.apply === "restart") {
		return (
			<p className="text-xs text-muted-foreground">
				{m.host_settings_applies_restart()}
			</p>
		);
	}
	return null;
};

const SettingRow: FC<{
	row: SettingState;
	busy: boolean;
	onSet: (id: string, value: unknown) => unknown;
	playingApps?: string[];
}> = ({ row, busy, onSet, playingApps }) => {
	const locked = row.source === "env" || row.source === "flag";
	const hint = SETTING_COPY[row.id]?.hint?.();
	return (
		<li className="flex flex-col gap-3 py-4 first:pt-1 last:pb-1 md:flex-row md:items-start md:justify-between md:gap-8">
			<div className="min-w-0 space-y-1 md:max-w-md">
				<div className="flex flex-wrap items-center gap-2">
					<span className="text-sm font-medium">{labelOf(row)}</span>
					{row.advanced && (
						<Badge variant="outline">{m.host_settings_advanced_badge()}</Badge>
					)}
				</div>
				{hint && (
					<p className="text-xs text-muted-foreground">
						{hint}{" "}
						{/* The page links the configuration reference once; a row links only a page of its own. */}
						{row.docs !== "configuration" && <DocsLink path={row.docs} />}
					</p>
				)}
				<Status row={row} />
			</div>
			<div className="flex w-full items-start justify-between gap-1 md:w-auto md:justify-end">
				<div className="min-w-0">
					<Control
						row={row}
						disabled={busy || locked}
						onSet={(v) => onSet(row.id, v)}
						playingApps={playingApps}
					/>
				</div>
				{resettable(row) && (
					<Button
						size="sm"
						variant="ghost"
						title={m.common_reset()}
						aria-label={`${m.common_reset()} ${labelOf(row)}`}
						disabled={busy}
						onClick={() => onSet(row.id, null)}
					>
						<RotateCcw className="size-4" aria-hidden />
					</Button>
				)}
			</div>
		</li>
	);
};

export const HostSettingsView: FC<{
	state: Loadable<HostSettingsState>;
	/** Setting ids with a write in flight. */
	pending: ReadonlySet<string>;
	onSet: (id: string, value: unknown) => unknown;
	/** Puts every changed setting back to its default. */
	onResetAll: () => void;
	playingApps?: string[];
	/** Above the groups: what waits for a restart. */
	banner?: ReactNode;
	/** Rows another plane serves, at the end of their group (Session's game rows, Video's GPU). */
	extra?: Partial<Record<SettingGroup, ReactNode>>;
	/** Above the settings: who this host is, and what needs doing about its updates. */
	top?: ReactNode;
}> = ({
	state,
	pending,
	onSet,
	onResetAll,
	playingApps,
	banner,
	extra = {},
	top,
}) => {
	// `?q` (the command palette's settings) starts the search at that setting.
	const { q: asked } = useSearch({ strict: false }) as { q?: string };
	const [query, setQuery] = useState(asked ?? "");
	useEffect(() => {
		if (asked) setQuery(asked);
	}, [asked]);
	const [advanced, setAdvanced] = useAdvanced();
	const q = query.trim().toLowerCase();

	// Each of these planes says itself whether the search finds a row of it.
	const hit: Partial<Record<SettingGroup, boolean>> = {
		video: useGpuRowShown(q),
		session: useSessionGameFields(q).length > 0,
	};
	const extraShown = (Object.keys(extra) as SettingGroup[]).filter(
		(group) => !q || hit[group],
	);
	const groups = settingGroups(
		state.data?.settings ?? [],
		q,
		advanced,
		extraShown,
	);

	// One group at a time, named in the URL (`/host#session`). A search shows every match instead.
	const [tab, setTab] = useState("");
	useEffect(() => setTab(window.location.hash.slice(1)), []);
	const active = groups.some((g) => g.group === tab)
		? tab
		: (groups[0]?.group ?? "");
	const navigate = useNavigate();
	const pick = (group: string) => {
		setTab(group);
		navigate({
			to: ".",
			hash: group,
			replace: true,
			resetScroll: false,
			hashScrollIntoView: false,
		});
	};
	// On a phone the strip scrolls: keep the open tab in sight. A deep link lands on the tabs.
	const strip = useRef<HTMLDivElement>(null);
	useEffect(() => {
		if (!active) return;
		strip.current
			?.querySelector('[data-state="active"]')
			?.scrollIntoView({ block: "nearest", inline: "nearest" });
	}, [active]);
	// The server renders this too, where there is no window.
	const linked = useRef(
		typeof window !== "undefined" && Boolean(window.location.hash),
	);
	useEffect(() => {
		if (!linked.current || !active) return;
		linked.current = false;
		strip.current?.scrollIntoView({ block: "start" });
	}, [active]);
	// The tab names the group; a search stacks several, so then each card does.
	const card = ({ group, rows }: (typeof groups)[number]) => (
		<Card key={group}>
			<CardContent className="space-y-2">
				{q && (
					<CardTitle>
						<h2>{GROUP_LABEL[group]()}</h2>
					</CardTitle>
				)}
				<ul className="divide-y">
					{rows.map((row) => (
						<SettingRow
							key={row.id}
							row={row}
							busy={pending.has(row.id)}
							onSet={onSet}
							playingApps={
								row.id === "audio_voice_apps" ? playingApps : undefined
							}
						/>
					))}
					{extraShown.includes(group) && extra[group]}
				</ul>
			</CardContent>
		</Card>
	);

	return (
		<Section maxWidth={false}>
			<div className="flex flex-col gap-card">
				<motion.h1 variants={ROW} className="text-2xl font-semibold">
					{m.nav_host()}
				</motion.h1>
				{top}
				<QueryState
					isLoading={state.isLoading}
					error={state.error}
					refetch={state.refetch}
				>
					{/* The search and Show advanced act on the settings, so they arrive with them: the
					    toolbar, the strip, then the open panel, as one cascade. */}
					<Stagger className="flex min-w-0 flex-col gap-card">
						<motion.div
							variants={ROW}
							className="flex flex-wrap items-center gap-x-4 gap-y-3"
						>
							<p className="min-w-0 flex-1 basis-72 text-sm text-muted-foreground">
								{m.host_settings_intro()}{" "}
								<DocsLink path="configuration#settings-in-the-web-console" />
							</p>
							<div className="flex w-full flex-wrap items-center gap-x-4 gap-y-2 sm:ml-auto sm:w-auto">
								<div className="relative w-full sm:w-64">
									<Search
										className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground"
										aria-hidden
									/>
									<Input
										type="search"
										className="pl-8"
										placeholder={m.host_settings_search()}
										aria-label={m.host_settings_search()}
										value={query}
										onChange={(e) => setQuery(e.target.value)}
									/>
								</div>
								<div className="flex items-center gap-2">
									<Checkbox
										id="host-settings-advanced"
										checked={advanced}
										onCheckedChange={(v) => setAdvanced(v === true)}
									/>
									<Label
										htmlFor="host-settings-advanced"
										className="font-normal whitespace-nowrap"
									>
										{m.host_settings_advanced()}
									</Label>
								</div>
								{state.data?.settings.some(resettable) && (
									<Button
										size="sm"
										variant="outline"
										disabled={pending.size > 0}
										onClick={onResetAll}
									>
										<RotateCcw className="size-4" aria-hidden />
										{m.host_settings_reset_all()}
									</Button>
								)}
							</div>
						</motion.div>
						{banner}
						{groups.length === 0 ? (
							<motion.p
								variants={ROW}
								className="text-sm text-muted-foreground"
							>
								{m.host_settings_no_match({ query: query.trim() })}
							</motion.p>
						) : q ? (
							<SettingsSearch.Provider value={q}>
								{groups.map(card)}
							</SettingsSearch.Provider>
						) : (
							<Tabs
								value={active}
								onValueChange={pick}
								className="flex min-w-0 flex-col gap-card"
							>
								{/* The groups outgrow a phone: the strip scrolls, the page does not. */}
								<motion.div
									ref={strip}
									variants={ROW}
									className="-mx-4 overflow-x-auto px-4 sm:mx-0 sm:px-0"
								>
									<TabsList aria-label={m.host_settings_sections()}>
										{groups.map(({ group }) => (
											<TabsTrigger key={group} value={group}>
												{GROUP_LABEL[group]()}
											</TabsTrigger>
										))}
									</TabsList>
								</motion.div>
								{groups.map((g) => (
									// As tall as the viewport at least: a shorter panel would pull the page
									// up when the strip sits at the top, and the tabs would jump.
									<TabsContent
										key={g.group}
										value={g.group}
										className="min-h-[calc(100dvh-9rem)]"
									>
										{card(g)}
									</TabsContent>
								))}
							</Tabs>
						)}
					</Stagger>
				</QueryState>
			</div>
		</Section>
	);
};
