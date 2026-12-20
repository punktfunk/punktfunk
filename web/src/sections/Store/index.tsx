import Section from "@unom/ui/section";
import { toast } from "@unom/ui/toast";
import { motion } from "motion/react";
import { type FC, useMemo, useState } from "react";
import { ApiError } from "@/api/fetcher";
import type { CatalogEntry, InstalledView } from "@/api/gen/model";
import { useGetPluginCatalog } from "@/api/gen/store/store";
import { useOwnAccount, useSeat } from "@/api/seat";
import {
	catalogEntryFor,
	installable,
	type PendingUpdate,
	planUpdates,
	type UpdatePlan,
	useInstalledPlugins,
	useInstallPlugin,
	useStoreJobs,
	useUninstall,
} from "@/api/store";
import { useDialogs } from "@/components/dialogs";
import { passwordFailure } from "@/components/password-confirm";
import { SeatScope, SeatTitle } from "@/components/seat-scope";
import { ROW, Stagger } from "@/components/stagger";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { useLocale } from "@/lib/i18n";
import { usePerson } from "@/lib/person";
import { m } from "@/paraglide/messages";
import { StoreActivity, useStoreActivity } from "./Activity";
import { BrowseTab } from "./Browse";
import {
	InstallDialog,
	SpecInstallDialog,
	UpdateAllDialog,
} from "./InstallDialogs";
import { InstalledTab } from "./Installed";
import { jobForPkg, openingTab, type StoreTab } from "./jobs";
import { SourcesTab } from "./Sources";

/**
 * The plugin store: browse a catalog, manage what's installed, and choose which catalogs this host
 * trusts. Each tab owns its own queries; this container owns only what spans them: the
 * install/uninstall mutations, the confirm dialogs their trust tier dictates, and the host's job
 * list, which every tab shows its progress from.
 */
export const SectionStore: FC = () => (
	<SeatScope page="plugins">
		<StoreHere />
	</SeatScope>
);

/** A seat on a person's own Linux account runs no plugin: one sentence stands in for the store. */
export const StoreHere: FC = () => {
	useLocale();
	const seat = useSeat();
	if (seat?.own !== "linux") return <Store />;
	return (
		<Section maxWidth={false}>
			<motion.div variants={ROW} className="flex flex-col gap-card">
				<SeatTitle title={m.store_title()} />
				<p className="text-sm text-muted-foreground">
					{m.seat_own_unmanaged({ name: seat.name })}
				</p>
			</motion.div>
		</Section>
	);
};

const Store: FC = () => {
	useLocale();
	const { confirm } = useDialogs();
	const own = useOwnAccount();
	const person = usePerson() !== null;
	// The catalog entry awaiting its install confirmation, and the raw-spec dialog's open state.
	const [target, setTarget] = useState<CatalogEntry | null>(null);
	const [specOpen, setSpecOpen] = useState(false);
	// The plan awaiting its one confirmation. A SNAPSHOT taken when the button was pressed: the
	// installed list refetches on a timer, and the operator confirms the list they were shown.
	const [updateAllTarget, setUpdateAllTarget] = useState<UpdatePlan | null>(
		null,
	);

	const catalog = useGetPluginCatalog();
	const offered = useMemo(
		() => installable(catalog.data?.plugins, own),
		[catalog.data, own],
	);
	const jobs = useStoreJobs();
	// Also queried by the Installed tab; react-query serves both from one fetch. Here it is what
	// "Update all" counts, less the plugins a job is already working on.
	const installed = useInstalledPlugins();
	const activity = useStoreActivity(jobs.data, installed.data);
	const busy = activity.busy;
	const planned = useMemo(
		() => planUpdates(installed.data, offered),
		[installed.data, offered],
	);
	const plan = {
		...planned,
		updates: planned.updates.filter((u) => !jobForPkg(busy, u.plugin.pkg)),
	};
	// The page opens where the work is, decided once the installed list first answers; after that
	// the operator's own choice stands.
	const [chosen, setTab] = useState<StoreTab | null>(null);
	const tab = chosen ?? openingTab(installed);
	if (chosen === null && tab !== null) setTab(tab);
	const install = useInstallPlugin();
	const uninstall = useUninstall();

	/** A refused request as a toast. 409 means the host's queue is full, not that we're broken. */
	const failed = (e: unknown, fallback: string) =>
		toast.error(
			e instanceof ApiError && e.status === 409
				? m.store_queue_full()
				: fallback,
		);

	const onConfirmEntry = async (entry: CatalogEntry) => {
		setTarget(null);
		try {
			activity.queued(
				(await install.mutateAsync({ source: entry.source, id: entry.id })).job,
			);
		} catch (e) {
			failed(e, m.store_install_failed());
		}
	};

	const onConfirmSpec = async (spec: string, password: string) => {
		try {
			activity.queued(
				(await install.mutateAsync({ spec, accept_unverified: true, password }))
					.job,
			);
		} catch (e) {
			// A refused password keeps the dialog open with everything the operator typed still in
			// it; anything else closes it as an ordinary install failure.
			if (passwordFailure(e)) throw e;
			failed(e, m.store_install_failed());
		}
	};

	// An update from the Installed tab installs the CATALOG version — so it goes through the very
	// same tier-appropriate dialog a fresh install would, warning included.
	const onUpdate = (plugin: InstalledView) => {
		const entry = catalogEntryFor(plugin, offered);
		if (!entry) {
			toast.error(m.store_update_no_entry());
			return;
		}
		setTarget(entry);
	};

	/** Sends every confirmed update at once; the host queues them and installs them together. */
	const onConfirmUpdateAll = async (updates: PendingUpdate[]) => {
		setUpdateAllTarget(null);
		const sent = await Promise.allSettled(
			updates.map(async ({ entry }) =>
				activity.queued(
					(await install.mutateAsync({ source: entry.source, id: entry.id }))
						.job,
				),
			),
		);
		const refused = sent.filter((r) => r.status === "rejected").length;
		if (refused > 0)
			toast.error(m.store_update_all_refused({ count: refused }));
	};

	const onUninstall = async (plugin: InstalledView) => {
		const ok = await confirm({
			title: m.store_uninstall_confirm({ title: plugin.title ?? plugin.pkg }),
			description: m.store_uninstall_body(),
			confirmLabel: m.store_uninstall(),
			destructive: true,
		});
		if (!ok) return;
		try {
			activity.queued(
				(await uninstall.mutateAsync({ data: { pkg: plugin.pkg } })).job,
			);
		} catch (e) {
			failed(e, m.store_uninstall_failed());
		}
	};

	return (
		<Section maxWidth={false}>
			<div className="flex flex-col gap-card">
				<motion.div
					variants={ROW}
					className="flex flex-wrap items-start justify-between gap-4"
				>
					<div className="space-y-1">
						<SeatTitle title={m.store_title()} />
						<p className="text-sm text-muted-foreground">
							{person ? m.person_store_subtitle() : m.store_subtitle()}
						</p>
					</div>
				</motion.div>

				<StoreActivity
					jobs={activity.jobs}
					lost={activity.lost}
					entries={catalog.data?.plugins}
					onDismiss={activity.dismiss}
				/>

				<Tabs value={tab ?? ""} onValueChange={(v) => setTab(v as StoreTab)}>
					<motion.div variants={ROW}>
						<TabsList>
							<TabsTrigger value="browse">{m.store_tab_browse()}</TabsTrigger>
							{/* The count shows from every tab, so "Update all" is found without looking for it. */}
							<TabsTrigger value="installed">
								{m.store_tab_installed()}
								{plan.updates.length > 0 && (
									<>
										{/* The digit is shorthand for the sentence beside it; a screen reader
										    gets the sentence, not a tab label that ends in a bare number. */}
										<span
											aria-hidden="true"
											className="ml-2 rounded-full bg-primary px-1.5 py-0.5 text-[0.6875rem] font-medium leading-none tabular-nums text-primary-foreground"
										>
											{plan.updates.length}
										</span>
										<span className="sr-only">
											{m.store_updates_pending({ count: plan.updates.length })}
										</span>
									</>
								)}
							</TabsTrigger>
							{/* Which catalogs a host trusts stays the operator's choice. */}
							{!person && (
								<TabsTrigger value="sources">
									{m.store_tab_sources()}
								</TabsTrigger>
							)}
						</TabsList>
					</motion.div>

					{/* A tab switch mounts its panel late: the panel enters by itself and staggers its cards. */}
					<TabsContent value="browse">
						<Stagger className="contents">
							<BrowseTab
								jobs={busy}
								onInstall={setTarget}
								onInstallSpec={() => setSpecOpen(true)}
							/>
						</Stagger>
					</TabsContent>
					<TabsContent value="installed">
						<Stagger className="contents">
							<InstalledTab
								onUpdate={onUpdate}
								onUpdateAll={() => setUpdateAllTarget(plan)}
								onUninstall={onUninstall}
								updateCount={plan.updates.length}
								jobs={busy}
							/>
						</Stagger>
					</TabsContent>
					<TabsContent value="sources">
						<Stagger className="contents">
							<SourcesTab />
						</Stagger>
					</TabsContent>
				</Tabs>

				<InstallDialog
					entry={target}
					isPending={install.isPending}
					onCancel={() => setTarget(null)}
					onConfirm={onConfirmEntry}
				/>
				<UpdateAllDialog
					updates={updateAllTarget?.updates ?? null}
					skipped={updateAllTarget?.skipped ?? []}
					isPending={install.isPending}
					onCancel={() => setUpdateAllTarget(null)}
					onConfirm={onConfirmUpdateAll}
				/>
				<SpecInstallDialog
					open={specOpen}
					onClose={() => setSpecOpen(false)}
					onConfirm={onConfirmSpec}
				/>
			</div>
		</Section>
	);
};
