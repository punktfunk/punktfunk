import { toast } from "@unom/ui/toast";
import { Download } from "lucide-react";
import { type FC, useEffect, useMemo, useState } from "react";
import { useGetHostInfo } from "@/api/gen/host/host";
import { useListProfiles } from "@/api/gen/profiles/profiles";
import { isFullSeat } from "@/api/seat";
import {
	ReportButton,
	useDiagnosticsDownload,
} from "@/components/report-dialog";
import { Button } from "@/components/ui/button";
import { useLocale } from "@/lib/i18n";
import { m } from "@/paraglide/messages";
import { ChecksSection } from "./ChecksCard";
import { ClientLogsSection } from "./ClientLogsCard";
import {
	detectShareMode,
	downloadText,
	logFilename,
	logsToText,
	type ShareMode,
	shareLogs,
} from "./export";
import { LogsCard, type SourceChoice } from "./LogsCard";
import {
	deviceSource,
	HOST_SOURCE,
	hostRows,
	mergeRows,
	PLUGINS_SOURCE,
	seatSource,
} from "./rows";
import {
	type SeatSource,
	useDeviceLogs,
	useHostLog,
	useSeatLogs,
} from "./useLogSources";
import { LogsView } from "./view";

/** `12:04` — a chip has room for when a bundle landed, not for the date it landed on. */
const fmtClock = (ms: number): string => {
	const d = new Date(ms);
	const p = (n: number) => String(n).padStart(2, "0");
	return `${p(d.getHours())}:${p(d.getMinutes())}`;
};

/**
 * Troubleshooting: the host's health checks over one viewer that holds every log this host can
 * reach — its own, the plugin runner's, and whatever paired devices have uploaded.
 *
 * "Export all" and the report are one file about the whole host, whatever the viewer shows.
 */
export const SectionLogs: FC = () => {
	useLocale();

	const host = useHostLog();
	const devices = useDeviceLogs();
	// Every seat with a host of its own: its log is a source like the box's, one chip each.
	const profiles = useListProfiles({ query: { retry: false } });
	const info = useGetHostInfo();
	const seats = useMemo<SeatSource[]>(
		() =>
			(profiles.data ?? [])
				.filter((p) => isFullSeat(p, info.data?.os, info.data?.door === true))
				.map((p) => ({
					id: p.id,
					label: m.logs_source_seat({ name: p.display_name }),
					live:
						p.seat?.state === "occupied" ||
						p.seat?.state === "ready" ||
						p.seat?.state === "starting",
				})),
		[profiles.data, info.data],
	);

	// Host and plugins on by default: a device bundle is a deliberate act of correlation, not
	// something to be opted out of.
	const [selected, setSelected] = useState<Set<string>>(
		() => new Set([HOST_SOURCE, PLUGINS_SOURCE]),
	);
	// On a door the owner's host streams and runs the plugins: its log opens selected too.
	const ownerId = profiles.data?.find((p) => p.owner)?.id;
	const ownerSeat =
		info.data?.door === true
			? seats.find((s) => s.id === ownerId)?.id
			: undefined;
	useEffect(() => {
		if (ownerSeat) setSelected((s) => new Set(s).add(seatSource(ownerSeat)));
	}, [ownerSeat]);
	const [shareMode, setShareMode] = useState<ShareMode | null>(null);
	const { working, onDownload } = useDiagnosticsDownload();

	// Probed after mount: the server render has no `navigator`, and guessing there would mismatch
	// on hydration. Until then the share button is simply absent.
	useEffect(() => {
		setShareMode(detectShareMode());
	}, []);

	const fromHost = useMemo(() => hostRows(host.entries), [host.entries]);
	const { rows: fromSeats, shown: shownSeats } = useSeatLogs(seats, selected);

	// Only SELECTED device bundles reach the merge: a bundle switched off again keeps its rows.
	const rows = useMemo(
		() =>
			mergeRows([
				fromHost,
				fromSeats,
				...devices.bundles
					.filter((b) => selected.has(deviceSource(b.meta.id)))
					.map((b) => b.rows),
			]),
		[fromHost, fromSeats, devices.bundles, selected],
	);

	const sources = useMemo<SourceChoice[]>(
		() => [
			{
				id: HOST_SOURCE,
				label: m.logs_source_host(),
				selected: selected.has(HOST_SOURCE),
			},
			{
				id: PLUGINS_SOURCE,
				label: m.logs_source_plugins(),
				selected: selected.has(PLUGINS_SOURCE),
			},
			...shownSeats.map((seat) => ({
				id: seatSource(seat.id),
				label: seat.label,
				selected: selected.has(seatSource(seat.id)),
			})),
			...devices.bundles.map((b) => ({
				id: deviceSource(b.meta.id),
				label: b.meta.device_name,
				hint: fmtClock(b.meta.received_ms),
				selected: selected.has(deviceSource(b.meta.id)),
				state:
					b.state === "loading"
						? ("loading" as const)
						: b.state === "error"
							? ("error" as const)
							: undefined,
			})),
		],
		[shownSeats, devices.bundles, selected],
	);

	const onToggleSource = (id: string) => {
		const turningOn = !selected.has(id);
		setSelected((prev) => {
			const next = new Set(prev);
			if (next.has(id)) next.delete(id);
			else next.add(id);
			return next;
		});
		// Switching a device on is what asks for its bundle — including after a failure, so a
		// second click is a retry rather than a no-op.
		if (!turningOn) return;
		const bundle = devices.bundles.find((b) => deviceSource(b.meta.id) === id);
		if (bundle && bundle.state !== "loaded" && bundle.state !== "loading") {
			void devices.load(bundle.meta);
		}
	};

	const devicesEmpty =
		!devices.list.isLoading &&
		!devices.list.error &&
		devices.bundles.length === 0;

	return (
		<LogsView
			checks={<ChecksSection />}
			actions={
				<div className="flex flex-wrap gap-2">
					<ReportButton />
					<Button
						variant="outline"
						onClick={() => onDownload()}
						disabled={working}
					>
						<Download className="size-4" />
						{working ? m.logs_export_all_working() : m.logs_export_all()}
					</Button>
				</div>
			}
			viewer={
				<LogsCard
					rows={rows}
					sources={sources}
					onToggleSource={onToggleSource}
					devicesEmpty={devicesEmpty}
					manage={
						<ClientLogsSection list={devices.list} onDeleted={devices.forget} />
					}
					follow={host.follow}
					onFollow={host.setFollow}
					onClear={host.clear}
					onDownload={(shown) =>
						downloadText(logsToText(shown), logFilename(new Date()))
					}
					onShare={async (shown) => {
						const outcome = await shareLogs(
							logsToText(shown),
							logFilename(new Date()),
						);
						if (outcome === "copied") toast.success(m.logs_copied());
						else if (outcome === "failed") toast.error(m.logs_share_failed());
					}}
					shareMode={shareMode}
					dropped={host.dropped}
					error={host.error}
					isLoading={host.isLoading}
					onRetry={() => host.refetch()}
				/>
			}
		/>
	);
};
