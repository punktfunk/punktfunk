import { getRouteApi, useNavigate } from "@tanstack/react-router";
import { KeyRound, Plus, Smartphone } from "lucide-react";
import { type FC, useCallback, useEffect, useState } from "react";
import { useGetHostInfo, useGetStatus } from "@/api/gen/host/host";
import { useGetPairingStatus } from "@/api/gen/pairing/pairing";
import { Button } from "@/components/ui/button";
import { MenuItem, RowMenu } from "@/components/ui/menu";
import { fmtClockDuration } from "@/lib/format";
import { useLocale } from "@/lib/i18n";
import { m } from "@/paraglide/messages";
import { useInviteFlow } from "./InviteFlow";
import { MoonlightPairingSection } from "./MoonlightPairingCard";
import { useInvites } from "./OpenInvites";
import { PairedRowView, usePairedDevices } from "./PairedDevices";
import { type BoundDevice, PairSheet, useNativePairing } from "./PairSheet";
import { PendingRow, usePendingDevices, WaitingRow } from "./PendingDevices";
import { isStreaming } from "./pairedRows";
import { DevicesView } from "./view";

const route = getRouteApi("/devices");

/**
 * Devices: pair a device, invite a friend, see what is paired. One list; the Pair sheet and the
 * approve, access and display dialogs mount once here.
 */
export const SectionDevices: FC = () => {
	useLocale();
	// A knock from the internet is admitted only by a PIN bound to its fingerprint: its row hands
	// the device to the Pair sheet, which arms for it.
	const [boundTo, setBoundTo] = useState<BoundDevice | null>(null);
	const clearBound = useCallback(() => setBoundTo(null), []);
	const native = useNativePairing(boundTo, clearBound);
	const [sheet, setSheet] = useState<"app" | "moonlight" | null>(null);
	// Arriving with `?pair` opens the sheet; closing it drops the flag, so a reload does not reopen.
	const { pair, invite } = route.useSearch();
	const navigate = useNavigate();
	useEffect(() => {
		if (pair) setSheet("app");
	}, [pair]);
	// `?invite` opens the invite sheet once the host said it can make one, and is dropped then.
	const { list, off, open: openInvite } = useInviteFlow();
	const answered = list !== undefined;
	useEffect(() => {
		if (!invite || !answered) return;
		if (!off) openInvite();
		void navigate({ to: "/devices", search: {}, replace: true });
	}, [invite, answered, off, openInvite, navigate]);
	// Moonlight pairs only while the host runs the compat planes (`--gamestream`, off by default).
	const host = useGetHostInfo();
	const gamestream = host.data?.gamestream === true;
	const moonlight = useGetPairingStatus({
		query: { enabled: gamestream, refetchInterval: 2_000 },
	});
	const pending = usePendingDevices();
	const paired = usePairedDevices();
	const invites = useInvites();
	const status = useGetStatus({ query: { refetchInterval: 15_000 } });
	const streaming = (fingerprint: string) =>
		isStreaming(status.data?.sessions ?? [], fingerprint);

	const armed = native.status.data?.armed && native.pin;
	const waiting = [
		armed && (
			<WaitingRow
				key="armed"
				lead={<KeyRound className="size-4" />}
				title={m.devices_armed({
					pin: native.pin ?? "",
					time: fmtClockDuration(native.status.data?.expires_in_secs ?? 0),
				})}
				details={
					boundTo ? m.pairing_native_bound_for({ name: boundTo.name }) : null
				}
				actions={
					<Button
						size="sm"
						variant="outline"
						disabled={native.isDisarming}
						onClick={native.onDisarm}
					>
						{m.common_cancel()}
					</Button>
				}
			/>
		),
		gamestream && moonlight.data?.pin_pending && (
			<WaitingRow
				key="moonlight"
				lead={<Smartphone className="size-4" />}
				title={m.devices_moonlight_waiting()}
				actions={
					<Button size="sm" onClick={() => setSheet("moonlight")}>
						{m.devices_moonlight_enter()}
					</Button>
				}
			/>
		),
		...(pending.pending.data ?? []).map((p) => (
			<PendingRow
				key={p.id}
				device={p}
				onApprove={pending.onApprove}
				onArmFor={(d) => {
					setBoundTo({ fingerprint: d.fingerprint, name: d.name });
					setSheet("app");
				}}
				onDeny={pending.onDeny}
				busy={pending.pendingId === p.id}
			/>
		)),
	].filter(Boolean);

	return (
		<>
			<DevicesView
				actions={
					<>
						<Button onClick={() => setSheet("app")}>
							<Plus className="size-4" />
							{m.pairing_native_title()}
						</Button>
						{invites.button}
						{paired.rows.length > 0 && (
							<RowMenu
								label={m.common_more_actions()}
								disabled={paired.isUnpairingAll}
							>
								<MenuItem destructive onSelect={paired.onUnpairAll}>
									{m.action_unpair_all()}
								</MenuItem>
							</RowMenu>
						)}
					</>
				}
				actionsNote={invites.note}
				waiting={waiting}
				invites={invites.rows}
				paired={paired.rows.map((r) => (
					<PairedRowView
						key={`${r.protocol}:${r.fingerprint}`}
						{...paired.rowProps(r)}
						streaming={r.protocol === "native" && streaming(r.fingerprint)}
					/>
				))}
				pairedState={{ ...paired.list, refetch: paired.refetch }}
			/>
			<PairSheet
				open={sheet !== null}
				onOpenChange={(open) => {
					if (open) return;
					setSheet(null);
					if (pair)
						void navigate({ to: "/devices", search: {}, replace: true });
					// A bound window that was never armed has nothing left to name.
					if (!native.pin) clearBound();
				}}
				pairing={native}
				boundTo={boundTo}
				onClearBound={clearBound}
				moonlight={gamestream ? <MoonlightPairingSection /> : undefined}
				step={sheet ?? "app"}
				onStep={setSheet}
			/>
			{pending.dialog}
			{paired.dialogs}
		</>
	);
};
