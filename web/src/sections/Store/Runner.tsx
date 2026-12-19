import { toast } from "@unom/ui/toast";
import { ChevronRight, Container, Play, Power, PowerOff } from "lucide-react";
import { AnimatePresence, motion } from "motion/react";
import type { FC } from "react";
import type { RuntimeView } from "@/api/gen/model";
import { useGetPluginRuntime } from "@/api/gen/store/store";
import { useSetRuntime } from "@/api/store";
import { ROW, ROW_EXIT } from "@/components/stagger";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { m } from "@/paraglide/messages";

// The plugin/script runner is the service every plugin actually executes inside. Installing a plugin
// while it's off or missing gets you nothing running, so Browse and Installed carry a banner and
// Installed carries the full switch.

/** Small helper both surfaces share: fire the toggle, surface a failure as a toast. */
function useRunnerToggle() {
	const set = useSetRuntime();
	const toggle = (enabled: boolean) => {
		set.mutate(
			{ data: { enabled } },
			{
				onError: () => toast.error(m.store_runner_failed()),
			},
		);
	};
	return { toggle, isPending: set.isPending };
}

/**
 * Banner at the top of Browse and Installed: nothing installed here would start. An installed
 * runner that is not running offers Enable, and a failing one says why instead of "switched off";
 * a missing runner gets the "not installed" sentence and no button. Renders nothing while the
 * runner runs, and fades out once it comes up.
 */
export const RunnerBanner: FC = () => {
	const runtime = useGetPluginRuntime();
	const { toggle, isPending } = useRunnerToggle();
	const s = runtime.data;
	const off = s?.installed === true && !s.running;

	return (
		<AnimatePresence>
			{s && !s.running && (
				<motion.div
					key={off ? "runner-off" : "runner-missing"}
					variants={ROW}
					exit={ROW_EXIT}
					className="flex flex-col gap-3 rounded-lg border border-amber-600/40 bg-amber-500/10 p-4 text-sm text-amber-600 sm:flex-row sm:items-center dark:border-amber-500/40 dark:text-amber-500"
				>
					<PowerOff className="size-5 shrink-0" />
					<p className="flex-1">
						{off
							? s.detail || m.store_runner_banner()
							: m.store_runner_not_installed()}
					</p>
					{off && (
						<Button size="sm" disabled={isPending} onClick={() => toggle(true)}>
							<Play className="size-4" />
							{m.store_runner_enable()}
						</Button>
					)}
				</motion.div>
			)}
		</AnimatePresence>
	);
};

/**
 * Container: the runner switch below the installed list. Like the library's source toggles this is
 * a secondary control — it stays out of the way until the query resolves rather than stacking a
 * second error banner on top of the installed list's own.
 */
export const RunnerCardSection: FC = () => {
	const runtime = useGetPluginRuntime();
	const { toggle, isPending } = useRunnerToggle();
	if (!runtime.data) return null;
	return (
		<RunnerCard status={runtime.data} busy={isPending} onToggle={toggle} />
	);
};

/**
 * The runner card: what the service is, whether it's up, and the one switch that changes it. Its
 * service name, account and the host's detail sit folded under Details. The switch follows
 * `running`, not `enabled`: an enabled-but-stopped runner must offer a way back up, and enable is
 * what starts it.
 */
export const RunnerCard: FC<{
	status: RuntimeView;
	busy: boolean;
	onToggle: (enabled: boolean) => void;
}> = ({ status, busy, onToggle }) => (
	<Card>
		<CardHeader className="pb-3">
			<CardTitle className="flex items-center justify-between gap-3">
				<span className="flex items-center gap-2">
					<Container className="size-4" />
					{m.store_runner_title()}
				</span>
				{!status.installed ? (
					<Badge variant="outline">{m.store_runner_state_missing()}</Badge>
				) : status.running ? (
					<Badge variant="success">{m.store_runner_state_running()}</Badge>
				) : status.enabled ? (
					<Badge variant="outline">{m.store_runner_state_stopped()}</Badge>
				) : (
					<Badge variant="secondary">{m.store_runner_state_disabled()}</Badge>
				)}
			</CardTitle>
		</CardHeader>
		<CardContent className="space-y-3">
			<p className="max-w-prose text-sm text-muted-foreground">
				{status.installed
					? m.store_runner_help()
					: m.store_runner_not_installed()}
			</p>
			{status.installed && (
				<Button
					size="sm"
					variant={status.running ? "outline" : "default"}
					disabled={busy}
					onClick={() => onToggle(!status.running)}
				>
					{status.running ? (
						<PowerOff className="size-4" />
					) : (
						<Power className="size-4" />
					)}
					{status.running ? m.store_runner_disable() : m.store_runner_enable()}
				</Button>
			)}
			<details className="group text-xs text-muted-foreground">
				<summary className="flex cursor-pointer list-none items-center gap-1 transition-colors marker:content-none hover:text-foreground [&::-webkit-details-marker]:hidden">
					<ChevronRight className="size-3.5 transition-transform group-open:rotate-90" />
					{m.common_details()}
				</summary>
				<div className="mt-2 space-y-1">
					<dl className="flex flex-wrap gap-x-8 gap-y-1">
						<div className="flex gap-2">
							<dt>{m.store_runner_unit()}</dt>
							<dd className="font-mono text-foreground">{status.unit}</dd>
						</div>
						{status.principal && (
							<div className="flex gap-2">
								<dt>{m.store_runner_principal()}</dt>
								<dd className="font-mono text-foreground">
									{status.principal}
								</dd>
							</div>
						)}
					</dl>
					{status.detail && <p>{status.detail}</p>}
				</div>
			</details>
		</CardContent>
	</Card>
);
