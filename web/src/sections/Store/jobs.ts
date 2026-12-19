// What the Plugins page makes of the host's job list: the step a person sees, which card or row a
// job belongs to, which finished jobs still show, and the tab the page opens on.
import type { InstalledView, Job } from "@/api/gen/model";
import { m } from "@/paraglide/messages";

/** Where a job stands, in the words a person sees. Host phase ids never reach the screen. */
export type JobStep =
	| "waiting"
	| "checking"
	| "installing"
	| "starting"
	| "ready"
	| "installed"
	| "not-running"
	| "removing"
	| "removed"
	| "failed"
	| "lost";

/** Install phase ids with a step of their own. Every other running install phase is Installing. */
const INSTALL_STEPS: Record<string, JobStep> = {
	verifying: "checking",
	"restarting runner": "starting",
	"starting runner": "starting",
	starting: "starting",
};

/**
 * The step of `job`. A finished install is Ready only when the host saw its plugin start, and
 * plain Installed when nothing waited for it. An unknown phase id is the job's working step
 * (Installing or Removing), so a phase the host adds later still reads as progress.
 */
export function jobStep(
	job: Pick<Job, "kind" | "state" | "phase" | "started">,
): JobStep {
	const removal = job.kind === "uninstall";
	if (job.state === "failed") return "failed";
	if (job.state === "done") {
		if (removal) return "removed";
		if (job.started == null) return "installed";
		return job.started ? "ready" : "not-running";
	}
	if (job.phase === "queued") return "waiting";
	if (removal) return "removing";
	return INSTALL_STEPS[job.phase] ?? "installing";
}

const STEP_LABELS: Record<JobStep, () => string> = {
	waiting: m.store_step_waiting,
	checking: m.store_step_checking,
	installing: m.store_phase_installing,
	starting: m.store_step_starting,
	ready: m.store_step_ready,
	installed: m.store_installed_label,
	"not-running": m.store_step_not_running,
	removing: m.store_phase_removing,
	removed: m.store_step_removed,
	failed: m.store_step_failed,
	lost: m.store_job_lost,
};

export const stepLabel = (step: JobStep): string => STEP_LABELS[step]();

export const unfinished = (job: Pick<Job, "state">): boolean =>
	job.state === "running";

/**
 * The oldest of `jobs` on catalog entry `entry`, the one working or next. `jobs` are those that
 * still cover their card. Two sources can carry the same package.
 */
export const jobForEntry = (
	jobs: Job[],
	entry: { source: string; id: string },
): Job | undefined =>
	jobs.find((j) => j.source === entry.source && j.entry_id === entry.id);

/** The oldest of `jobs` on package `pkg`, an install or a removal. */
export const jobForPkg = (jobs: Job[], pkg: string): Job | undefined =>
	jobs.find((j) => j.pkg === pkg);

/** The ids of the finished jobs in `jobs`. Taken from a visit's first answer, they predate the visit. */
export const finishedIds = (jobs: Job[]): ReadonlySet<string> =>
	new Set(jobs.filter((j) => !unfinished(j)).map((j) => j.id));

/**
 * The jobs the activity list shows, oldest first: every unfinished job, and each finished one not
 * in `hidden` that this page queued (`own`) or that was not finished in the visit's first answer
 * (`old`). No timestamp decides, as the browser's clock and the host's need not agree.
 */
export function visibleJobs(
	jobs: Job[],
	old: ReadonlySet<string>,
	own: ReadonlySet<string>,
	hidden: ReadonlySet<string>,
): Job[] {
	return jobs.filter(
		(j) =>
			unfinished(j) || (!hidden.has(j.id) && (own.has(j.id) || !old.has(j.id))),
	);
}

/** Whether the installed list now runs the plugin that `job` finished with not running yet. */
export const startedSince = (
	job: Job,
	installed: InstalledView[] | undefined,
): boolean =>
	jobStep(job) === "not-running" &&
	!!installed?.some((p) => p.running && p.pkg === job.pkg);

/** What the activity list keeps between job list answers. */
export interface Tracked {
	/** Finished in the visit's first answer, so older than the visit. */
	old: ReadonlySet<string>;
	/** The last snapshot of each listed job seen unfinished. */
	watched: ReadonlyMap<string, Job>;
	/** Jobs whose end has refreshed the store. */
	ended: ReadonlySet<string>;
	/** Last snapshots of jobs the host stopped listing while unfinished, as a host restart does. */
	lost: readonly Job[];
}

/**
 * Reads one job list answer into `prev`, null before the first. `ended` names the jobs that ended
 * since, each once: a shown job that finished, or a watched one the host stopped listing, which
 * also becomes lost. Reading the same answer again changes nothing.
 */
export function track(
	prev: Tracked | null,
	jobs: Job[],
	own: ReadonlySet<string>,
): { next: Tracked; ended: string[] } {
	const old = prev?.old ?? finishedIds(jobs);
	const done = new Set(prev?.ended);
	const watched = new Map<string, Job>();
	const lost = [...(prev?.lost ?? [])];
	const ended: string[] = [];
	for (const j of visibleJobs(jobs, old, own, done)) {
		if (unfinished(j)) watched.set(j.id, j);
		else ended.push(j.id);
	}
	const listed = new Set(jobs.map((j) => j.id));
	for (const [id, j] of prev?.watched ?? []) {
		if (listed.has(id)) continue;
		ended.push(id);
		lost.push(j);
	}
	for (const id of ended) done.add(id);
	return { next: { old, watched, ended: done, lost }, ended };
}

export type StoreTab = "browse" | "installed" | "sources";

/** The tab the page opens on: Installed when something is installed, else Browse. Null while unknown. */
export function openingTab(installed: {
	data?: InstalledView[];
	error: unknown;
}): StoreTab | null {
	if (installed.data) return installed.data.length > 0 ? "installed" : "browse";
	return installed.error ? "browse" : null;
}
