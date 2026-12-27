import { useQueryClient } from "@tanstack/react-query";
import {
	AlertTriangle,
	CheckCircle2,
	ChevronRight,
	X,
	XCircle,
} from "lucide-react";
import { AnimatePresence, motion } from "motion/react";
import { type FC, useCallback, useEffect, useRef, useState } from "react";
import type { CatalogEntry, InstalledView, Job } from "@/api/gen/model";
import { catalogEntryFor, invalidateStore } from "@/api/store";
import {
	CARD_EXIT,
	ROW,
	ROW_EXIT,
	ROW_GAP,
	staggerProps,
} from "@/components/stagger";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Spinner } from "@/components/ui/spinner";
import { m } from "@/paraglide/messages";
import {
	type JobStep,
	jobStep,
	startedSince,
	stepLabel,
	type Tracked,
	track,
	unfinished,
	visibleJobs,
} from "./jobs";

/** How long a plain success stays in the list before it leaves by itself. */
const SUCCESS_LINGER_MS = 4_000;

const NONE: ReadonlySet<string> = new Set();

const adding = (id: string) => (ids: ReadonlySet<string>) =>
	ids.has(id) ? ids : new Set(ids).add(id);

/**
 * The activity list's jobs, from the host's list, read by `track`. `queued` adds a job this page
 * sent, which shows whatever the first answer held. Each job's end refreshes the store once, and
 * until that refresh resolves the job still covers its card or row (`busy`), so no stale Install
 * or Update button comes back. A not-running install is dismissed once `installed` runs it.
 */
export function useStoreActivity(
	jobs: Job[] | undefined,
	installed: InstalledView[] | undefined,
) {
	const qc = useQueryClient();
	const [own, setOwn] = useState<ReadonlySet<string>>(NONE);
	const [dismissed, setDismissed] = useState<ReadonlySet<string>>(NONE);
	const [tracked, setTracked] = useState<Tracked | null>(null);
	const [refreshing, setRefreshing] = useState<ReadonlySet<string>>(NONE);
	const last = useRef<Tracked | null>(null);

	useEffect(() => {
		if (!jobs) return;
		const { next, ended } = track(last.current, jobs, own);
		last.current = next;
		setTracked(next);
		if (ended.length === 0) return;
		setRefreshing((r) => new Set([...r, ...ended]));
		invalidateStore(qc).finally(() =>
			setRefreshing((r) => new Set([...r].filter((id) => !ended.includes(id)))),
		);
	}, [jobs, own, qc]);

	const dismiss = useCallback((id: string) => setDismissed(adding(id)), []);
	const queued = useCallback((id: string) => setOwn(adding(id)), []);

	useEffect(() => {
		for (const j of jobs ?? []) if (startedSince(j, installed)) dismiss(j.id);
	}, [jobs, installed, dismiss]);

	const list = jobs ?? [];
	const lost = tracked?.lost.filter((j) => !dismissed.has(j.id)) ?? [];
	return {
		jobs: tracked
			? [...lost, ...visibleJobs(list, tracked.old, own, dismissed)]
			: [],
		lost: new Set(lost.map((j) => j.id)) as ReadonlySet<string>,
		// A job the last read saw unfinished covers its card until its end is read and refreshed.
		busy: list.filter(
			(j) =>
				unfinished(j) ||
				refreshing.has(j.id) ||
				(tracked?.watched.has(j.id) && !tracked.ended.has(j.id)),
		),
		dismiss,
		queued,
	};
}

/** A job's step, where the card's or row's own action button stands while the job covers it. */
export const JobStatus: FC<{ job: Job }> = ({ job }) => (
	<span className="inline-flex h-8 shrink-0 items-center gap-2 text-sm text-muted-foreground">
		<Spinner aria-hidden className="size-4" />
		{stepLabel(jobStep(job))}
	</span>
);

const StepIcon: FC<{ step: JobStep }> = ({ step }) => {
	const box = "size-5 shrink-0";
	if (step === "failed")
		return <XCircle aria-hidden className={`${box} text-destructive`} />;
	if (step === "not-running" || step === "lost")
		return (
			<AlertTriangle aria-hidden className={`${box} text-[var(--warning)]`} />
		);
	if (step === "ready" || step === "removed")
		return (
			<CheckCircle2 aria-hidden className={`${box} text-[var(--success)]`} />
		);
	if (step === "installed")
		return (
			<CheckCircle2 aria-hidden className={`${box} text-muted-foreground`} />
		);
	return <Spinner aria-hidden className={box} />;
};

/** Steps that leave the list by themselves. */
const PASSING: ReadonlySet<JobStep> = new Set([
	"ready",
	"installed",
	"removed",
]);

/**
 * Keeps the parent's height equal to this element's, in pixels, so a CSS transition on the parent
 * can run: `auto` does not animate. The parent's curve is motion's default for `layout`, so the
 * rows slide in step with the card's edge.
 */
const fitParent = (el: HTMLElement | null) => {
	const parent = el?.parentElement;
	if (!parent) return;
	const observer = new ResizeObserver(() => {
		parent.style.height = `${el.offsetHeight}px`;
	});
	observer.observe(el);
	return () => observer.disconnect();
};

/**
 * The plugin installs and removals of this visit, one row each, newest last, after the jobs the
 * host lost. A failure or a lost job stays until dismissed, a plugin that is not running yet until
 * dismissed or running; a success or a plain Installed leaves by itself. The card is absent while
 * the list is empty. One hidden live line, always mounted, says each step a job reaches.
 */
export const StoreActivity: FC<{
	jobs: Job[];
	/** The jobs among `jobs` that the host stopped listing while unfinished. */
	lost: ReadonlySet<string>;
	/** The catalog, for each job's plugin title. */
	entries?: CatalogEntry[];
	onDismiss: (id: string) => void;
}> = ({ jobs, lost, entries, onDismiss }) => {
	const [news, setNews] = useState("");
	const pending = useRef<string[]>([]);
	// Steps reached in one answer are said together.
	const announce = useCallback((line: string) => {
		pending.current.push(line);
		if (pending.current.length > 1) return;
		queueMicrotask(() => {
			setNews(pending.current.join(". "));
			pending.current = [];
		});
	}, []);

	return (
		<>
			<p className="sr-only" aria-live="polite">
				{news}
			</p>
			<AnimatePresence>
				{jobs.length > 0 && (
					<Card key="activity" exit={CARD_EXIT}>
						<div className="overflow-clip transition-[height] duration-[450ms] ease-[cubic-bezier(0.4,0,0.1,1)] motion-reduce:transition-none">
							<CardContent ref={fitParent}>
								<motion.ul {...staggerProps(ROW_GAP)} className="divide-y">
									<AnimatePresence>
										{jobs.map((job) => (
											<ActivityRow
												key={job.id}
												job={job}
												step={lost.has(job.id) ? "lost" : jobStep(job)}
												title={
													catalogEntryFor(job, entries)?.title ?? job.target
												}
												onDismiss={onDismiss}
												announce={announce}
											/>
										))}
									</AnimatePresence>
								</motion.ul>
							</CardContent>
						</div>
					</Card>
				)}
			</AnimatePresence>
		</>
	);
};

/**
 * One job: its plugin and step, the folder-access walk, a failure's reason, and its log. A success
 * waits to leave while the pointer or focus is inside it. Dismissing moves focus to the next row's
 * dismiss button, else to the selected tab.
 */
const ActivityRow: FC<{
	job: Job;
	step: JobStep;
	title: string;
	onDismiss: (id: string) => void;
	announce: (line: string) => void;
}> = ({ job, step, title, onDismiss, announce }) => {
	const ref = useRef<HTMLLIElement>(null);
	// The catalog's title can arrive after the job: that is no new step to say.
	const titleRef = useRef(title);
	titleRef.current = title;
	const [focused, setFocused] = useState(false);
	const [hovered, setHovered] = useState(false);
	const label = stepLabel(step);
	const working = step !== "lost" && unfinished(job);
	const success = PASSING.has(step);

	useEffect(() => announce(`${titleRef.current}, ${label}`), [announce, label]);
	useEffect(() => {
		if (!success || focused || hovered) return;
		const timer = setTimeout(() => onDismiss(job.id), SUCCESS_LINGER_MS);
		return () => clearTimeout(timer);
	}, [success, focused, hovered, job.id, onDismiss]);

	const dismiss = () => {
		const rows = [...(ref.current?.parentElement?.children ?? [])];
		const next = rows
			.slice(rows.indexOf(ref.current as Element) + 1)
			.map((r) => r.querySelector<HTMLElement>("[data-dismiss]"))
			.find(Boolean);
		(
			next ??
			document.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')
		)?.focus();
		onDismiss(job.id);
	};

	return (
		<motion.li
			ref={ref}
			layout="position"
			variants={ROW}
			exit={ROW_EXIT}
			className="flex flex-col gap-2 py-3 first:pt-0 last:pb-0"
			onFocus={() => setFocused(true)}
			onBlur={(e) => {
				if (!e.currentTarget.contains(e.relatedTarget)) setFocused(false);
			}}
			onPointerEnter={() => setHovered(true)}
			onPointerLeave={() => setHovered(false)}
		>
			<div className="flex items-start gap-3">
				<StepIcon step={step} />
				<div className="min-w-0 flex-1">
					<p className="flex flex-wrap items-baseline gap-x-2 text-sm">
						<span className="min-w-0 truncate font-medium">{title}</span>
						<span className="text-muted-foreground">{label}</span>
					</p>
					{working && job.walk && (
						<p className="break-all text-xs text-muted-foreground">
							{m.store_job_walk({
								path: job.walk.path,
								seconds: job.walk.seconds,
							})}
						</p>
					)}
					{step === "lost" && (
						<p className="text-xs text-muted-foreground">
							{m.store_job_lost_hint()}
						</p>
					)}
				</div>
				{!working && (
					<Button
						data-dismiss
						variant="ghost"
						size="icon"
						className="-my-1.5 size-8"
						aria-label={m.common_dismiss()}
						title={m.common_dismiss()}
						onClick={dismiss}
					>
						<X className="size-4" />
					</Button>
				)}
			</div>

			{step === "failed" && job.error && (
				<p className="ml-8 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-sm text-destructive">
					{job.error}
				</p>
			)}

			{job.log.length > 0 && (
				<details className="group ml-8">
					<summary className="flex cursor-pointer list-none items-center gap-1 text-xs text-muted-foreground transition-colors marker:content-none hover:text-foreground [&::-webkit-details-marker]:hidden">
						<ChevronRight className="size-3.5 transition-transform group-open:rotate-90" />
						{m.store_job_log()}
					</summary>
					<pre className="mt-2 max-h-64 overflow-auto rounded-md bg-muted p-3 text-left text-xs text-muted-foreground">
						<code>{job.log.join("\n")}</code>
					</pre>
				</details>
			)}
		</motion.li>
	);
};
