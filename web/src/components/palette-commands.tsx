// The command palette's actions on the host. Each mirrors one button of a page: its call, its
// failure line, and the condition under which that page shows it.
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { toast } from "@unom/ui/toast";
import {
	ArrowUpCircle,
	Circle,
	LogOut,
	type LucideIcon,
	MonitorOff,
	RotateCw,
	Square,
	ZapOff,
} from "lucide-react";
import { type ReactNode, useState } from "react";
import { inSeat } from "@/api/fetcher";
import { useListActions } from "@/api/gen/actions/actions";
import {
	getGetDisplayStateQueryKey,
	useGetDisplayState,
	useReleaseDisplay,
} from "@/api/gen/display/display";
import { getGetStatusQueryKey, useGetStatus } from "@/api/gen/host/host";
import type {
	ActionInfo,
	ActionList,
	DisplayStateResponse,
	RuntimeStatus,
	StatsStatus,
	UpdateStatus,
} from "@/api/gen/model";
import { stopOneSession } from "@/api/gen/session/session";
import {
	getStatsCaptureStatusQueryKey,
	getStatsRecordingsListQueryKey,
	useStatsCaptureStart,
	useStatsCaptureStatus,
	useStatsCaptureStop,
} from "@/api/gen/stats/stats";
import { useGetUpdateStatus } from "@/api/gen/update/update";
import { apiErrorMessage } from "@/lib/errors";
import { usePerson } from "@/lib/person";
import { signOut } from "@/lib/sign-out";
import { m } from "@/paraglide/messages";
import { actionTitle, ConfirmDialog } from "@/sections/Host/PowerCard";
import { useUpdateCheck } from "@/sections/Host/UpdateCard";
import { jobRunning } from "@/sections/Host/updateView";

export interface PaletteCommand {
	id: string;
	icon: LucideIcon;
	label: string;
	/** What the command acts on. Shown beside the label and searched with it. */
	detail?: string;
	run: () => void;
}

/** One stream the palette can end. */
interface LiveStream {
	id: number;
	/** The profile whose seat host runs it; `null` is this host. */
	seat: string | null;
	device: string;
}

/** What the host allows right now. An answer that is missing offers no command. */
export function offeredCommands(host: {
	status?: RuntimeStatus;
	capture?: StatsStatus;
	displays?: DisplayStateResponse;
	update?: UpdateStatus;
	actions?: ActionList;
}) {
	return {
		// A row with no id is Moonlight's, whose only Stop ends every stream on the host.
		streams: (host.status?.sessions ?? []).flatMap((s): LiveStream[] =>
			s.id == null
				? []
				: [
						{
							id: s.id,
							seat: s.seat ?? null,
							device: s.client_name || s.client,
						},
					],
		),
		capture: host.capture && (host.capture.armed ? "stop" : "start"),
		release: host.displays?.displays.some((d) => d.state !== "active") ?? false,
		checkUpdate:
			!!host.update &&
			!host.update.check_disabled &&
			!jobRunning(host.update, null),
		restart: host.actions?.actions.find(
			(a) => a.id === "host.restart" && a.available && a.permitted,
		),
	};
}

const failed = (fallback: string) => (e: unknown) =>
	toast.error(apiErrorMessage(e) ?? fallback);

/**
 * The commands on offer, and the dialog a restart asks its password in. The caller renders the
 * dialog outside the palette, which closes when a command is picked. The host is asked only while
 * `open`. A person's own console offers nothing here.
 */
export function usePaletteCommands(open: boolean): {
	commands: PaletteCommand[];
	dialog: ReactNode;
} {
	const qc = useQueryClient();
	const navigate = useNavigate();
	const operator = usePerson() === null;
	const query = { enabled: open && operator, retry: false };
	const status = useGetStatus({ query });
	const capture = useStatsCaptureStatus({ query });
	const displays = useGetDisplayState({ query });
	const update = useGetUpdateStatus({ query });
	const actions = useListActions({ query });
	const [restarting, setRestarting] = useState<ActionInfo | null>(null);

	// A door lists the streams of its seats' hosts, and each host numbers its own.
	const endStream = useMutation({
		mutationFn: ({ id, seat }: LiveStream) =>
			inSeat(seat, () => stopOneSession(id)),
		onSuccess: () => qc.invalidateQueries({ queryKey: getGetStatusQueryKey() }),
		onError: failed(m.action_stop_failed()),
	});
	const start = useStatsCaptureStart();
	const stop = useStatsCaptureStop();
	const release = useReleaseDisplay();
	const check = useUpdateCheck();

	const refreshCapture = () =>
		qc.invalidateQueries({ queryKey: getStatsCaptureStatusQueryKey() });
	const startCapture = () =>
		start.mutate(undefined, {
			onSuccess: () => {
				refreshCapture();
				navigate({ to: "/diagnostics/performance" });
			},
			onError: failed(m.stats_start_failed()),
		});
	const stopCapture = () =>
		stop.mutate(undefined, {
			onSuccess: () => {
				refreshCapture();
				qc.invalidateQueries({ queryKey: getStatsRecordingsListQueryKey() });
			},
			onError: failed(m.stats_stop_failed()),
		});
	const releaseKept = () =>
		release.mutate(
			{ data: { slot: null } },
			{
				onSuccess: () =>
					qc.invalidateQueries({ queryKey: getGetDisplayStateQueryKey() }),
				onError: failed(m.apierr_worker_display_release_stopped()),
			},
		);
	// The Host page shows what the check found.
	const checkUpdate = () => {
		navigate({ to: "/host" });
		check.run();
	};

	const on = offeredCommands({
		status: status.data,
		capture: capture.data,
		displays: displays.data,
		update: update.data,
		actions: actions.data,
	});
	const { restart } = on;
	const commands: PaletteCommand[] = on.streams.map((s) => ({
		id: `end-stream ${s.seat ?? ""} ${s.id}`,
		icon: ZapOff,
		label: m.action_stop_session(),
		detail: s.device,
		run: () => endStream.mutate(s),
	}));
	if (on.release)
		commands.push({
			id: "release-displays",
			icon: MonitorOff,
			label: m.display_release_all(),
			run: releaseKept,
		});
	if (on.capture)
		commands.push({
			id: "capture",
			icon: on.capture === "stop" ? Square : Circle,
			label: on.capture === "stop" ? m.palette_stop_capture() : m.stats_start(),
			detail: m.nav_stats(),
			run: on.capture === "stop" ? stopCapture : startCapture,
		});
	if (on.checkUpdate)
		commands.push({
			id: "check-update",
			icon: ArrowUpCircle,
			label: m.host_check_update(),
			run: checkUpdate,
		});
	if (restart)
		commands.push({
			id: "restart",
			icon: RotateCw,
			label: actionTitle(restart),
			run: () => setRestarting(restart),
		});
	if (operator)
		commands.push({
			id: "sign-out",
			icon: LogOut,
			label: m.action_logout(),
			run: signOut,
		});

	return {
		commands,
		dialog: restarting && (
			<ConfirmDialog
				action={restarting}
				onClose={() => setRestarting(null)}
				onAccepted={(a) => {
					setRestarting(null);
					toast.success(m.host_power_sent({ action: actionTitle(a) }));
				}}
			/>
		),
	};
}
