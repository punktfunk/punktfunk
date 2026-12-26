import { useBlocker } from "@tanstack/react-router";
import Section from "@unom/ui/section";
import { toast } from "@unom/ui/toast";
import { Pencil, Plus, Terminal, Trash2, Webhook, Zap } from "lucide-react";
import { AnimatePresence, motion } from "motion/react";
import { type FC, useContext, useEffect, useMemo, useState } from "react";
import { useListPairedClients } from "@/api/gen/clients/clients";
import { useGetHooks } from "@/api/gen/hooks/hooks";
import type { HookEntry } from "@/api/gen/model/hookEntry";
import { useListNativeClients } from "@/api/gen/native/native";
import { hookAction, hookFilterSummary, useSaveHooks } from "@/api/hooks";
import { SeatScopeContext, useProfileView, useSeat } from "@/api/seat";
import { useDialogs } from "@/components/dialogs";
import { PasswordConfirmDialog } from "@/components/password-confirm";
import { QueryState } from "@/components/query-state";
import { SeatScope, SeatTitle } from "@/components/seat-scope";
import { ROW, ROW_EXIT, ROW_GAP, staggerProps } from "@/components/stagger";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { apiErrorMessage } from "@/lib/errors";
import { useLocale } from "@/lib/i18n";
import { m } from "@/paraglide/messages";
import { HookForm } from "./HookForm";

/** A hook's row key. The list has no ids, so the entry object is the identity: removing a row
 * leaves the rows after it mounted, and an edit hands its row's key to the new entry. */
const rowIds = new WeakMap<HookEntry, number>();
let nextRowId = 0;
const rowKey = (h: HookEntry): number => {
	let id = rowIds.get(h);
	if (id === undefined) {
		id = nextRowId++;
		rowIds.set(h, id);
	}
	return id;
};

/** **Automation**, for the owner or a person whose seat has a host of its own. */
export const SectionAutomation: FC = () => (
	<SeatScope page="automation">
		<AutomationHere />
	</SeatScope>
);

/** A seat on a person's own account runs no hook: one sentence stands in for the list. */
export const AutomationHere: FC = () => {
	useLocale();
	const seat = useSeat();
	if (!seat?.own) return <Automation />;
	return (
		<Section maxWidth={false}>
			<motion.div variants={ROW} className="flex flex-col gap-card">
				<SeatTitle title={m.automation_title()} />
				<p className="max-w-prose text-sm text-muted-foreground">
					{m.seat_own_automation({ name: seat.name })}
				</p>
			</motion.div>
		</Section>
	);
};

/**
 * The event hooks of the page's host (`GET/PUT /api/v1/hooks`).
 *
 * The whole list is written in one PUT (the host has no per-hook route), so this edits a local copy
 * and saves explicitly — no auto-save. That is deliberate for a screen whose contents are shell
 * commands: a half-typed command should never reach the host because a poll landed. Both ways out
 * of the page, a navigation and a pick in its title, ask before they drop unsaved edits.
 */
const Automation: FC = () => {
	useLocale();
	const { confirm } = useDialogs();
	// A person's own console: their seat host takes the list as theirs, with no password, and
	// the box's device lists are not theirs to read.
	const person = useProfileView()?.person === true;
	const query = useGetHooks();
	const save = useSaveHooks();
	// Filters store the certificate; these two lists are what turn one back into a device name.
	const native = useListNativeClients({ query: { enabled: !person } });
	const moonlight = useListPairedClients({ query: { enabled: !person } });
	const deviceNames = useMemo(
		() =>
			new Map([
				...(native.data ?? []).map((c): [string, string] => [
					c.fingerprint,
					c.name,
				]),
				...(moonlight.data ?? []).map((c): [string, string] => [
					c.fingerprint,
					c.label ?? c.fingerprint.slice(0, 8),
				]),
			]),
		[native.data, moonlight.data],
	);

	const [hooks, setHooks] = useState<HookEntry[] | null>(null);
	const [editing, setEditing] = useState<{
		index: number;
		hook: HookEntry;
	} | null>(null);
	const [confirming, setConfirming] = useState(false);

	// Seed once: nothing else in the console writes hooks, so the server value cannot move
	// underneath an edit.
	const server = query.data?.hooks;
	useEffect(() => {
		if (hooks === null && server) setHooks(server);
	}, [server, hooks]);

	const list = hooks ?? server ?? [];
	const dirty =
		hooks !== null && JSON.stringify(hooks) !== JSON.stringify(server ?? []);

	const mayLeave = async () =>
		!dirty ||
		(await confirm({
			title: m.library_entry_leave_title(),
			description: m.automation_leave_body(),
			confirmLabel: m.library_entry_leave_confirm(),
			destructive: true,
		}));
	useBlocker({
		shouldBlockFn: async ({ current, next }) =>
			current.pathname !== next.pathname && !(await mayLeave()),
		enableBeforeUnload: () => dirty,
	});
	// Picking another seat remounts the page on that seat's host, with no navigation to block.
	const scope = useContext(SeatScopeContext);
	const guarded = scope && {
		...scope,
		pick: async (id: string | null) => {
			if (await mayLeave()) scope.pick(id);
		},
	};

	/** Puts `hook` in place of `old`, whose row key it keeps, so the row updates in place. */
	const replace = (index: number, old: HookEntry, hook: HookEntry) => {
		rowIds.set(hook, rowKey(old));
		setHooks((prev) => (prev ?? []).map((h, i) => (i === index ? hook : h)));
	};

	const upsert = (hook: HookEntry) => {
		if (!editing) return;
		if (editing.index < 0) setHooks((prev) => [...(prev ?? []), hook]);
		else replace(editing.index, editing.hook, hook);
		setEditing(null);
	};

	// Turned back on, the key goes: the entry then equals the stored one it came from.
	const setOn = (index: number, old: HookEntry, on: boolean) => {
		const { disabled: _, ...hook } = old;
		replace(index, old, on ? hook : { ...hook, disabled: true });
	};

	const remove = async (index: number) => {
		const ok = await confirm({
			title: m.automation_delete_confirm(),
			confirmLabel: m.automation_delete(),
			destructive: true,
		});
		if (!ok) return;
		setHooks((prev) => (prev ?? []).filter((_, i) => i !== index));
	};

	const commit = async (password?: string) => {
		await save.mutateAsync({ hooks: list, password });
		toast.success(m.automation_saved());
		// The host writes out the defaults a new hook left off, so its list becomes the edited
		// one: compared with the list as typed, it would read as unsaved.
		const saved = (await query.refetch()).data?.hooks;
		if (!saved) return;
		saved.forEach((h, i) => {
			if (list[i]) rowIds.set(h, rowKey(list[i]));
		});
		setHooks(saved);
	};
	// The person saves at once; a failure keeps the list as edited and says why.
	const saveOwn = async () => {
		try {
			await commit();
		} catch (e) {
			toast.error(apiErrorMessage(e) ?? m.automation_save_failed());
		}
	};

	return (
		<Section maxWidth={false}>
			<div className="flex flex-col gap-card">
				<motion.div variants={ROW} className="space-y-1">
					<SeatScopeContext.Provider value={guarded}>
						<SeatTitle title={m.automation_title()} />
					</SeatScopeContext.Provider>
					<p className="max-w-prose text-sm text-muted-foreground">
						{person ? m.person_automation_subtitle() : m.automation_subtitle()}
					</p>
				</motion.div>

				<Card>
					<CardHeader className="flex-row items-center justify-between space-y-0">
						<CardTitle className="flex items-center gap-2">
							<Zap className="size-4" />
							{m.automation_hooks_title()}
						</CardTitle>
						<Button
							size="sm"
							variant="outline"
							onClick={() =>
								setEditing({
									index: -1,
									hook: { on: "session.started", run: "" },
								})
							}
						>
							<Plus className="size-4" />
							{m.automation_add()}
						</Button>
					</CardHeader>
					<CardContent className="space-y-3">
						<QueryState
							isLoading={query.isLoading}
							error={query.error}
							refetch={query.refetch}
						>
							{/* Keyed branches, so the last hook deleted leaves before the empty line comes. */}
							<AnimatePresence mode="wait">
								{list.length === 0 ? (
									<motion.p
										key="empty"
										variants={ROW}
										exit={ROW_EXIT}
										className="text-sm text-muted-foreground"
									>
										{m.automation_empty()}
									</motion.p>
								) : (
									<motion.ul
										key="list"
										{...staggerProps(ROW_GAP)}
										exit={ROW_EXIT}
										className="flex flex-col gap-2"
									>
										<AnimatePresence>
											{list.map((h, i) => (
												<motion.li
													key={rowKey(h)}
													variants={ROW}
													exit={ROW_EXIT}
													className="flex items-start gap-3 rounded-lg border p-3"
												>
													<Checkbox
														className="mt-0.5"
														checked={!h.disabled}
														aria-label={m.automation_hook_on({
															action: hookAction(h),
														})}
														onCheckedChange={(on) => setOn(i, h, on === true)}
													/>
													{h.webhook ? (
														<Webhook className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
													) : (
														<Terminal className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
													)}
													<div className="min-w-0 flex-1 space-y-1">
														<div className="flex flex-wrap items-center gap-2">
															<Badge variant="secondary">{h.on}</Badge>
															{h.disabled && (
																<Badge variant="outline">
																	{m.common_off()}
																</Badge>
															)}
															{hookFilterSummary(h, deviceNames) && (
																<Badge variant="outline">
																	{hookFilterSummary(h, deviceNames)}
																</Badge>
															)}
															{!!h.debounce_ms && (
																<Badge variant="outline">
																	{m.automation_debounce_badge({
																		ms: h.debounce_ms,
																	})}
																</Badge>
															)}
															{h.elevated && (
																<Badge variant="outline">
																	{m.automation_elevated_badge()}
																</Badge>
															)}
														</div>
														<p className="truncate font-mono text-xs text-muted-foreground">
															{hookAction(h)}
														</p>
													</div>
													<Button
														variant="ghost"
														size="icon"
														aria-label={m.automation_edit()}
														onClick={() => setEditing({ index: i, hook: h })}
													>
														<Pencil className="size-4" />
													</Button>
													<Button
														variant="ghost"
														size="icon"
														aria-label={m.automation_delete()}
														onClick={() => remove(i)}
													>
														<Trash2 className="size-4 text-destructive" />
													</Button>
												</motion.li>
											))}
										</AnimatePresence>
									</motion.ul>
								)}
							</AnimatePresence>
						</QueryState>

						<AnimatePresence>
							{dirty && (
								<motion.div
									key="unsaved"
									variants={ROW}
									exit={ROW_EXIT}
									className="flex flex-wrap items-center gap-3 rounded-md bg-[var(--warning)]/10 px-3 py-2"
								>
									<span className="text-sm font-medium">
										{m.automation_unsaved()}
									</span>
									<div className="ml-auto flex gap-2">
										<Button
											variant="outline"
											size="sm"
											onClick={() => setHooks(server ?? [])}
										>
											{m.display_revert()}
										</Button>
										<Button
											size="sm"
											disabled={save.isPending}
											onClick={() => (person ? saveOwn() : setConfirming(true))}
										>
											{m.common_save()}
										</Button>
									</div>
								</motion.div>
							)}
						</AnimatePresence>
					</CardContent>
				</Card>
			</div>

			<HookForm
				value={editing?.hook ?? null}
				onCancel={() => setEditing(null)}
				onSave={upsert}
			/>

			{/* Saving installs commands the host will run on its own — same bar as an update or an
			    unreviewed install, so the same password. */}
			<PasswordConfirmDialog
				open={confirming}
				id="automation-password"
				title={m.automation_confirm_title()}
				body={m.automation_confirm_body()}
				submitLabel={m.common_save()}
				failedText={m.automation_save_failed()}
				onSubmit={commit}
				onClose={() => setConfirming(false)}
			/>
		</Section>
	);
};
