// Container for Host's settings: the settings query, one-setting writes, the restart flow, and
// the app list the voice-chat picker suggests from. Everything visual is in `view.tsx`.
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "@unom/ui/toast";
import { type FC, type ReactNode, useEffect, useState } from "react";
import { useListActions } from "@/api/gen/actions/actions";
import {
	getGetHostSettingsQueryKey,
	patchHostSettings,
	useGetHostSettings,
	useGetPlayingApps,
} from "@/api/gen/host/host";
import { useDialogs } from "@/components/dialogs";
import { PasswordConfirmDialog } from "@/components/password-confirm";
import { apiErrorMessage } from "@/lib/errors";
import { useLocale } from "@/lib/i18n";
import { touchesPlane } from "@/lib/password-gates";
import { m } from "@/paraglide/messages";
import { changeServerAsk, hasOpenInvites } from "../Devices/invites";
import { GpuRow } from "../Host/GpuRow";
import { ConfirmDialog } from "../Host/PowerCard";
import { labelOf } from "./controls";
import { RestartBanner } from "./RestartBanner";
import { SessionGameRows } from "./SessionGameRows";
import { HostSettingsView, resettable } from "./view";

/** How long a restart may take before the page stops waiting and says so. */
const RESTART_PATIENCE_MS = 90_000;

export const HostSettings: FC<{ top?: ReactNode }> = ({ top }) => {
	useLocale();
	const qc = useQueryClient();
	const { confirm } = useDialogs();
	// Set when a restart is accepted; the page polls until the new process answers.
	const [restartingSince, setRestartingSince] = useState<number | null>(null);
	const restarting = restartingSince != null;
	const state = useGetHostSettings({
		query: { refetchInterval: restarting ? 2_000 : false },
	});
	const actions = useListActions();
	const restartAction = actions.data?.actions.find(
		(a) => a.id === "host.restart",
	);
	const [confirming, setConfirming] = useState(false);
	const hasVoiceApps = !!state.data?.settings.some(
		(s) => s.id === "audio_voice_apps",
	);
	const apps = useGetPlayingApps({
		query: { enabled: hasVoiceApps, refetchInterval: 15_000 },
	});
	const [pending, setPending] = useState<ReadonlySet<string>>(new Set());

	// The old process reports the pending list until it exits, so an empty list fetched after
	// the restart was accepted can only come from the new one.
	useEffect(() => {
		if (restartingSince == null) return;
		if (
			state.data?.restart_pending.length === 0 &&
			state.dataUpdatedAt > restartingSince
		) {
			setRestartingSince(null);
			toast.success(m.host_settings_restarted());
		}
	}, [restartingSince, state.data, state.dataUpdatedAt]);

	useEffect(() => {
		if (restartingSince == null) return;
		const giveUp = setTimeout(() => {
			setRestartingSince(null);
			toast.error(m.host_settings_restart_slow());
		}, RESTART_PATIENCE_MS);
		return () => clearTimeout(giveUp);
	}, [restartingSince]);

	const settle = (ids: string[], busy: boolean) =>
		setPending((prev) => {
			const next = new Set(prev);
			for (const id of ids) {
				if (busy) next.add(id);
				else next.delete(id);
			}
			return next;
		});

	// A plane setting waits for the console password; until then the control shows the stored value.
	const [asking, setAsking] = useState<{
		patch: Record<string, unknown>;
		title: string;
		body: string;
	} | null>(null);

	// The answer is the whole new state, so it replaces the cache outright.
	const save = async (patch: Record<string, unknown>, password?: string) => {
		// The console's server reads the password from the body and strips it.
		const next = await patchHostSettings({ ...patch, password });
		qc.setQueryData(getGetHostSettingsQueryKey(), next);
	};
	/** A new invite server ends the open invites, so the person is asked first. */
	const keepsInvites = async (patch: Record<string, unknown>) =>
		"invite_server" in patch &&
		(await hasOpenInvites(qc)) &&
		!(await confirm(changeServerAsk()));
	const write = async (patch: Record<string, unknown>) => {
		const ids = Object.keys(patch);
		settle(ids, true);
		try {
			await save(patch);
		} catch (e) {
			toast.error(apiErrorMessage(e) ?? m.host_settings_save_failed());
			qc.invalidateQueries({ queryKey: getGetHostSettingsQueryKey() });
		} finally {
			settle(ids, false);
		}
	};
	const onSet = async (id: string, value: unknown) => {
		const patch = { [id]: value };
		if (!touchesPlane(patch))
			return (await keepsInvites(patch)) ? false : write(patch);
		const row = state.data?.settings.find((s) => s.id === id);
		setAsking({
			patch,
			title: m.host_settings_confirm_title({ name: row ? labelOf(row) : "" }),
			body: m.host_settings_confirm_body(),
		});
	};
	const onResetAll = async () => {
		const rows = (state.data?.settings ?? []).filter(resettable);
		const patch = Object.fromEntries(rows.map((row) => [row.id, null]));
		if (await keepsInvites(patch)) return;
		const title = m.host_settings_reset_all_confirm();
		const body = m.host_settings_reset_all_body();
		if (touchesPlane(patch)) return setAsking({ patch, title, body });
		const ok = await confirm({
			title,
			description: body,
			confirmLabel: m.host_settings_reset_all(),
			destructive: true,
		});
		if (ok) await write(patch);
	};

	const waiting = (state.data?.settings ?? [])
		.filter((s) => s.restart_pending)
		.map(labelOf);

	return (
		<>
			<HostSettingsView
				// A host that is restarting fails its polls; that is the wait, not an error.
				state={{ ...state, error: restarting ? null : state.error }}
				pending={pending}
				onSet={onSet}
				onResetAll={onResetAll}
				playingApps={apps.data?.apps}
				extra={{ video: <GpuRow />, session: <SessionGameRows /> }}
				top={top}
				banner={
					<RestartBanner
						names={waiting}
						action={restartAction}
						restarting={restarting}
						onRestart={() => setConfirming(true)}
					/>
				}
			/>
			<PasswordConfirmDialog
				open={asking !== null}
				id="host-settings-password"
				title={asking?.title}
				body={asking?.body}
				submitLabel={m.common_save()}
				failedText={m.host_settings_save_failed()}
				onSubmit={async (password) => {
					if (asking) await save(asking.patch, password);
				}}
				onClose={() => setAsking(null)}
			/>
			{confirming && restartAction && (
				<ConfirmDialog
					action={restartAction}
					onClose={() => setConfirming(false)}
					onAccepted={() => {
						setConfirming(false);
						setRestartingSince(Date.now());
					}}
				/>
			)}
		</>
	);
};
