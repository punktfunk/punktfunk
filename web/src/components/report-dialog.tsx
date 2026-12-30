import { toast } from "@unom/ui/toast";
import { ArrowUpRight, Download, MessageSquareWarning } from "lucide-react";
import { type FC, useState } from "react";
import { useListGpus } from "@/api/gen/gpu/gpu";
import { useGetHostInfo, useListCompositors } from "@/api/gen/host/host";
import { useClientLogsList } from "@/api/gen/logs/logs";
import type { ClientLogMeta } from "@/api/gen/model/clientLogMeta";
import type { SessionSummary } from "@/api/gen/model/sessionSummary";
import { Button } from "@/components/ui/button";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@/components/ui/dialog";
import { downloadDiagnostics, reportUrl } from "@/lib/report";
import { m } from "@/paraglide/messages";

/**
 * Whether `session`'s device sent its log since the session began; without a session, whether any
 * device sent one. A session's client is the start of its device's fingerprint.
 */
export const deviceLogSent = (
	sent: readonly ClientLogMeta[],
	session?: Pick<SessionSummary, "client" | "started_unix">,
): boolean =>
	sent.some(
		(log) =>
			!session ||
			(log.fingerprint_prefix.startsWith(session.client) &&
				log.received_ms >= session.started_unix * 1000),
	);

/** What the dialog shows. `logSent` is undefined until the host has said. */
export const ReportContent: FC<{
	device?: string;
	logSent?: boolean;
	working: boolean;
	onDownload: () => void;
	formUrl: string;
}> = ({ device, logSent, working, onDownload, formUrl }) => (
	<DialogContent>
		<DialogHeader>
			<DialogTitle>{m.logs_report_problem()}</DialogTitle>
			<DialogDescription>{m.report_body()}</DialogDescription>
		</DialogHeader>
		{logSent !== undefined && (device || !logSent) && (
			<p className="rounded-md border p-3 text-sm" role="status">
				{!device
					? m.logs_devices_empty()
					: logSent
						? m.report_device_log_sent({ device })
						: m.report_device_log_missing({ device })}
			</p>
		)}
		<p className="text-xs text-muted-foreground">{m.report_privacy_note()}</p>
		<DialogFooter>
			<Button asChild variant="outline">
				<a href={formUrl} target="_blank" rel="noreferrer">
					{m.report_open_form()}
					<ArrowUpRight className="size-3 shrink-0" aria-hidden />
				</a>
			</Button>
			<Button onClick={onDownload} disabled={working}>
				<Download className="size-4" />
				{working ? m.logs_export_all_working() : m.report_download()}
			</Button>
		</DialogFooter>
	</DialogContent>
);

/** Downloads the diagnostics file, about `session`, on `seat` when it ran there, or the host. */
export const useDiagnosticsDownload = (session?: number, seat?: string) => {
	const [working, setWorking] = useState(false);
	const onDownload = async () => {
		setWorking(true);
		try {
			await downloadDiagnostics(session, seat);
		} catch {
			toast.error(m.logs_export_all_failed());
		} finally {
			setWorking(false);
		}
	};
	return { working, onDownload };
};

/**
 * "Report a problem": the file to attach, the device's log when it is missing from that file, and
 * the bug form. `session` is a finished session, on `seat` when a seat's host ran it; without one
 * the file is about the host.
 */
export const ReportButton: FC<{
	session?: SessionSummary;
	seat?: string;
	size?: "sm";
	className?: string;
}> = ({ session, seat, size, className }) => {
	const [open, setOpen] = useState(false);
	const { working, onDownload } = useDiagnosticsDownload(session?.id, seat);
	// Polled while the dialog is open: its text asks for the device's log.
	const sent = useClientLogsList({
		query: { enabled: open, refetchInterval: 3_000 },
	});
	const info = useGetHostInfo({ query: { enabled: open } });
	// A door forwards these to the owner's host and would start a stopped one, so a door's report
	// names the version and system only.
	const plain = {
		query: { enabled: open && info.data?.door === false, retry: false },
	};
	const compositors = useListCompositors(plain);
	const gpus = useListGpus(plain);
	return (
		<>
			<Button
				variant="outline"
				size={size}
				className={className}
				onClick={() => setOpen(true)}
			>
				<MessageSquareWarning className={size ? "size-3.5" : "size-4"} />
				{m.logs_report_problem()}
			</Button>
			<Dialog open={open} onOpenChange={setOpen}>
				<ReportContent
					device={session && (session.client_name || session.client)}
					logSent={sent.data && deviceLogSent(sent.data, session)}
					working={working}
					onDownload={onDownload}
					formUrl={reportUrl(info.data, compositors.data, gpus.data)}
				/>
			</Dialog>
		</>
	);
};
