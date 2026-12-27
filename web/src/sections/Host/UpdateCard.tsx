import { useQueryClient } from "@tanstack/react-query";
import { toast } from "@unom/ui/toast";
import { ArrowUpCircle } from "lucide-react";
import { type FC, useState } from "react";
import { ApiError, apiFetch } from "@/api/fetcher";
import type { UpdateStatus } from "@/api/gen/model";
import {
	getGetUpdateStatusQueryKey,
	useForceUpdateCheck,
	useGetUpdateStatus,
} from "@/api/gen/update/update";
import { PasswordConfirmDialog } from "@/components/password-confirm";
import { QueryState } from "@/components/query-state";
import { CARD_EXIT } from "@/components/stagger";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Spinner } from "@/components/ui/spinner";
import { apiErrorCode, apiErrorMessage } from "@/lib/errors";
import { fmtDateTimeSecs } from "@/lib/format";
import { updateError } from "@/lib/host-messages";
import type { Loadable } from "@/lib/query";
import { m } from "@/paraglide/messages";
import {
	type Applying,
	type JobWait,
	jobRunning,
	nextJobWait,
	updateCardView,
} from "./updateView";

/**
 * Asks the host to look for an update now. A check that changes nothing on screen still answers,
 * or the click looks dead.
 */
export function useUpdateCheck() {
	const qc = useQueryClient();
	const check = useForceUpdateCheck();
	const run = () =>
		check.mutate(undefined, {
			onSuccess: (fresh) => {
				qc.setQueryData(getGetUpdateStatusQueryKey(), fresh);
				if (fresh.manifest && !fresh.available && !fresh.last_error) {
					toast.success(m.update_up_to_date());
				}
			},
			// The host's own words for a throttled check; a bare 429 gets the generic line.
			onError: (e) =>
				toast.error(
					!apiErrorCode(e) && e instanceof ApiError && e.status === 429
						? m.update_apply_throttled()
						: (apiErrorMessage(e) ?? m.update_error()),
				),
		});
	return { run, busy: check.isPending };
}

/**
 * The host update: check everywhere, one-click apply where the host reports `apply` as `full`
 * or `staged`. The apply flow survives the console's own backends dying: once an
 * apply is accepted, the card renders from the LAST status snapshot (React Query keeps data
 * across failed polls) and treats poll errors as "the host is restarting", until the target
 * version answers or a timeout. A host job this page did not start (after a reload) times out
 * from the moment the page first sees it.
 */
export function useUpdate() {
	const [applying, setApplying] = useState<Applying>(null);
	const [wait, setWait] = useState<JobWait>(null);

	const status = useGetUpdateStatus({
		// Poll fast while an apply is in flight so the post-restart status lands promptly.
		query: { refetchInterval: applying ? 3_000 : 60_000 },
	});
	const check = useUpdateCheck();

	const s = status.data;
	// The apply resolved: either the host answers with the target version (reconcile wrote
	// last_result across the restart), or ANY apply outcome finished since 60 s before our
	// start — which covers failure, "staged, reboot to finish", and "your package source had
	// nothing newer yet" (where the version deliberately doesn't change).
	if (applying && s) {
		if (
			s.current_version === applying.target ||
			(s.last_result &&
				s.last_result.finished_unix * 1000 >= applying.startedAt - 60_000)
		) {
			setApplying(null);
		}
	}
	// A job this page did not start (after a reload) is timed from the moment it is first seen.
	const nextWait = nextJobWait(Boolean(s?.job), applying, wait, Date.now());
	if (nextWait !== wait) setWait(nextWait);

	return {
		state: status,
		onCheck: check.run,
		checkBusy: check.busy,
		applying,
		wait,
		onApplied: (target: string) =>
			setApplying({ target, startedAt: Date.now() }),
		// Also stops waiting on the host's job: its snapshot may never refresh.
		onGiveUp: () => {
			setApplying(null);
			setWait({ since: Date.now(), gaveUp: true });
		},
	};
}

export type Update = ReturnType<typeof useUpdate>;

/**
 * Whether the update needs more than the Host strip's line: one exists or is running, the
 * check failed, the manifest is stale, or the last one did not simply succeed.
 */
export function updateNeedsCard(u: Update): boolean {
	const s = u.state.data;
	const r = s?.last_result;
	return Boolean(
		u.applying ||
			jobRunning(s, u.wait) ||
			s?.available ||
			s?.last_error ||
			s?.manifest?.stale ||
			(r && (!r.ok || r.staged)),
	);
}

/** The strip's line: whether this host is current. */
export function updateLine(u: Update): string | undefined {
	const s = u.state.data;
	if (!s) return undefined;
	if (u.applying || jobRunning(s, u.wait)) return m.host_updating();
	if (s.available) return m.update_available_badge();
	return s.manifest && !s.last_error ? m.host_up_to_date() : undefined;
}

/**
 * The card under the strip: a headline that says what is happening, the one action that moves it
 * on (Update now) beside it, the two versions, then whichever panel and notes apply. The strip
 * keeps Check for update, so the card only says when the last check ran. Its exit runs under the
 * page's `AnimatePresence`.
 */
export const UpdateCard: FC<{
	state: Loadable<UpdateStatus>;
	applying: Applying;
	wait: JobWait;
	onApplied: (target: string) => void;
	/** Leave the applying state after a timeout — otherwise the card waits forever. */
	onGiveUp: () => void;
}> = ({ state, applying, wait, onApplied, onGiveUp }) => {
	const view = updateCardView(
		state.data,
		applying,
		wait,
		state.error,
		Date.now(),
	);
	const { body } = view;
	return (
		<Card exit={CARD_EXIT}>
			<CardHeader className="flex-row flex-wrap items-center justify-between gap-3 space-y-0">
				<CardTitle className="flex items-center gap-2">
					<ArrowUpCircle className="size-4" />
					{view.showBadge ? m.update_available_badge() : m.update_title()}
				</CardTitle>
				{body?.panel.kind === "apply" && (
					<ApplyButton status={body.status} onApplied={onApplied} />
				)}
			</CardHeader>
			<CardContent className="space-y-4">
				<QueryState
					isLoading={state.isLoading}
					// Polls fail while an apply restarts the host: the view hides that error and the
					// last snapshot stays on screen.
					error={view.error}
					refetch={state.refetch}
				>
					{body && (
						<>
							<dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-6 gap-y-1 text-sm">
								<dt className="text-muted-foreground">{m.update_current()}</dt>
								<dd>
									<span className="font-medium">
										{body.status.current_version}
									</span>
									<span className="text-muted-foreground">
										{" · "}
										{body.status.channel}
										{" · "}
										<span title={m.update_install_kind()}>
											{body.status.install_kind}
										</span>
									</span>
								</dd>
								<dt className="text-muted-foreground">{m.update_latest()}</dt>
								<dd>
									{body.latest.kind === "published" ? (
										<>
											<span className="font-medium">{body.latest.version}</span>
											{body.latest.notesUrl && (
												<>
													<span className="text-muted-foreground">{" · "}</span>
													<a
														href={body.latest.notesUrl}
														target="_blank"
														rel="noreferrer"
														className="underline underline-offset-2"
													>
														{m.update_notes()}
													</a>
												</>
											)}
										</>
									) : (
										<span className="text-muted-foreground">
											{body.latest.kind === "empty-channel"
												? m.update_none_published()
												: m.update_never_checked()}
										</span>
									)}
								</dd>
							</dl>

							{body.panel.kind === "progress" ? (
								<ApplyProgress
									status={body.status}
									windows={body.status.install_kind === "windows-installer"}
									reconnecting={view.pollFailing}
									timedOut={view.timedOut}
									snapshotStale={view.pollFailing}
									onGiveUp={onGiveUp}
								/>
							) : body.panel.kind === "apply" ? (
								<p className="text-sm text-muted-foreground">
									{m.update_apply_ready({
										version: body.status.manifest?.version ?? "",
									})}
								</p>
							) : body.panel.kind === "how-to" ? (
								<div className="space-y-2">
									{body.status.install_kind === "mac-app" ? (
										<>
											<p className="text-sm">{m.update_how_mac()}</p>
											<a
												href={body.status.channel_hint}
												target="_blank"
												rel="noreferrer"
												className="block break-all text-sm underline underline-offset-2"
											>
												{body.status.channel_hint}
											</a>
										</>
									) : (
										<>
											<p className="text-sm">{m.update_how()}</p>
											<CommandLine command={body.status.channel_hint} />
										</>
									)}
									{body.panel.optInHint && (
										<>
											<p className="pt-2 text-sm text-muted-foreground">
												{m.update_opt_in()}
											</p>
											<CommandLine command={body.panel.optInHint} />
										</>
									)}
								</div>
							) : (
								body.panel.kind === "up-to-date" && (
									<p className="text-sm text-muted-foreground">
										{m.update_up_to_date()}
									</p>
								)
							)}

							{body.lastResult && (
								<LastResult
									result={body.lastResult}
									kind={body.status.install_kind}
								/>
							)}

							{body.stale && (
								<p className="rounded-md border border-amber-500/40 bg-amber-500/10 p-3 text-sm">
									{m.update_stale()}
								</p>
							)}
							{/* An empty channel is a normal state, not a failed check: the host never
							    reports it together with a last error. */}
							{body.emptyChannel && (
								<p className="text-sm text-muted-foreground">
									{m.update_not_published({ channel: body.status.channel })}
								</p>
							)}
							{body.lastError && (
								<p className="text-sm text-destructive">
									{m.update_error()} — {body.lastError}
								</p>
							)}
							{body.check.kind === "disabled" ? (
								<p className="text-xs text-muted-foreground">
									{m.update_disabled()}
								</p>
							) : (
								body.check.kind === "button" &&
								body.check.lastChecked !== null && (
									<p className="text-xs text-muted-foreground">
										{m.update_last_checked()}{" "}
										{fmtDateTimeSecs(body.check.lastChecked)}
									</p>
								)
							)}
						</>
					)}
				</QueryState>
			</CardContent>
		</Card>
	);
};

/** The one-click leg: Update now and its password-confirm dialog. */
const ApplyButton: FC<{
	status: UpdateStatus;
	onApplied: (target: string) => void;
}> = ({ status, onApplied }) => {
	const [open, setOpen] = useState(false);
	const [needsForce, setNeedsForce] = useState(false);
	const target = status.manifest?.version ?? "";

	const submit = async (password: string) => {
		try {
			await apiFetch("/api/v1/update/apply", {
				method: "POST",
				headers: { "Content-Type": "application/json" },
				body: JSON.stringify({ password, force: needsForce }),
			});
		} catch (e) {
			if (apiErrorCode(e) === "update_session_active") {
				// A live stream: the dialog stays open as the explicit "drop the stream" step, and
				// its description says why.
				setNeedsForce(true);
				return "";
			}
			throw e;
		}
		onApplied(target);
	};

	return (
		<>
			<Button size="sm" onClick={() => setOpen(true)}>
				{m.update_apply_button()}
			</Button>
			<PasswordConfirmDialog
				open={open}
				id="update-apply-password"
				title={m.update_apply_confirm_title({ version: target })}
				body={
					needsForce
						? m.update_apply_force_warning()
						: m.update_apply_confirm_body()
				}
				submitLabel={
					needsForce ? m.update_apply_force_button() : m.update_apply_button()
				}
				busyLabel={m.update_apply_working()}
				destructive={needsForce}
				onSubmit={submit}
				onClose={() => {
					setOpen(false);
					setNeedsForce(false);
				}}
			/>
		</>
	);
};

/** The in-flight panel: download progress → applying → restarting → reconnecting. */
const ApplyProgress: FC<{
	status: UpdateStatus;
	/** Only the Windows installer writes the log the timeout names. */
	windows: boolean;
	reconnecting: boolean;
	timedOut: boolean;
	/** The rendered snapshot can no longer be refreshed — its `job` may describe a vanished host. */
	snapshotStale: boolean;
	onGiveUp: () => void;
}> = ({ status, windows, reconnecting, timedOut, snapshotStale, onGiveUp }) => {
	const job = status.job;
	const pct =
		job?.total_bytes && job.total_bytes > 0
			? Math.min(100, Math.round((job.received_bytes / job.total_bytes) * 100))
			: null;
	const stageLabel = (() => {
		if (reconnecting) return m.update_stage_reconnecting();
		switch (job?.stage) {
			case "downloading":
				return pct === null
					? m.update_stage_downloading_indeterminate()
					: m.update_stage_downloading({ pct: String(pct) });
			case "verifying":
				return m.update_stage_verifying();
			case "applying":
				return m.update_stage_applying();
			default:
				return m.update_stage_restarting();
		}
	})();
	return (
		<div className="space-y-2">
			<div className="flex items-center gap-3">
				<Spinner className="size-4" />
				<p className="text-sm font-medium">
					{m.update_applying_title({
						version: job?.target_version ?? status.manifest?.version ?? "",
					})}
				</p>
			</div>
			<p className="text-sm text-muted-foreground">{stageLabel}</p>
			{job?.stage === "downloading" && pct !== null && (
				<div className="h-1.5 w-full overflow-hidden rounded bg-muted">
					<div
						className="h-full rounded bg-primary transition-all"
						style={{ width: `${pct}%` }}
					/>
				</div>
			)}
			{/* A job we can still SEE progressing (e.g. the Deck's tens-of-minutes source rebuild) is
			    not "timed out" — the warning is for the host being GONE longer than a restart
			    explains. A stale snapshot's job does not count as seeing one. */}
			{timedOut && (!job || snapshotStale) && (
				<div className="space-y-2 rounded-md border border-amber-500/40 bg-amber-500/10 p-3 text-sm">
					<p>
						{windows
							? m.update_apply_timeout()
							: m.update_apply_timeout_service()}
					</p>
					{/* Without this the card stays in "applying" until a status that may never
					    arrive, and the operator cannot re-check. */}
					<Button variant="outline" size="sm" onClick={onGiveUp}>
						{m.update_apply_give_up()}
					</Button>
				</div>
			)}
		</div>
	);
};

/**
 * Durable outcome of the last apply (written by the host across its own restart).
 *
 * Equal versions mean the apply changed nothing. A source build says that in its own
 * words: it has no package source to be behind, and its version carries the commit,
 * so equal really does mean the checkout never moved. Only the Windows installer writes an
 * installer log; elsewhere the log is the helper's journal or the Deck's rebuild log.
 */
const LastResult: FC<{
	result: NonNullable<UpdateStatus["last_result"]>;
	kind: string;
}> = ({ result, kind }) =>
	result.ok ? (
		<p className="rounded-md border border-emerald-500/40 bg-emerald-500/10 p-3 text-sm">
			{result.staged
				? m.update_result_staged({ to: result.to })
				: result.from === result.to
					? kind === "steamos-source"
						? m.update_result_noop_source()
						: m.update_result_noop()
					: m.update_result_ok({ from: result.from, to: result.to })}
		</p>
	) : (
		<div className="space-y-1 rounded-md border border-destructive/40 bg-destructive/5 p-3 text-sm">
			<p className="font-medium text-destructive">
				{m.update_result_failed({ to: result.to })}
			</p>
			{result.error && <p>{updateError(result)}</p>}
			{result.log_path && (
				<p className="text-xs text-muted-foreground">
					{kind === "windows-installer"
						? m.update_result_log()
						: m.update_result_log_other()}{" "}
					<code>{result.log_path}</code>
				</p>
			)}
		</div>
	);

/** The copy-pastable update command, with a small clipboard affordance. */
const CommandLine: FC<{ command: string }> = ({ command }) => {
	const [copied, setCopied] = useState(false);
	const copy = () => {
		navigator.clipboard
			.writeText(command)
			.then(() => {
				setCopied(true);
				setTimeout(() => setCopied(false), 2000);
			})
			.catch(() => {
				/* clipboard denied — the text is selectable, nothing to do */
			});
	};
	return (
		<div className="flex min-w-0 flex-1 items-center gap-2">
			<code className="min-w-0 flex-1 overflow-x-auto rounded bg-muted px-2 py-1.5 text-xs">
				{command}
			</code>
			<Button variant="ghost" size="sm" onClick={copy}>
				{copied ? m.update_copied() : m.update_copy()}
			</Button>
		</div>
	);
};
