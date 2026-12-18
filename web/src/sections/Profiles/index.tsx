import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "@unom/ui/toast";
import { type FC, useEffect, useState } from "react";
import { ApiError, apiFetch } from "@/api/fetcher";
import { useGetHostInfo } from "@/api/gen/host/host";
import type { DeskPad } from "@/api/gen/model/deskPad";
import type { DoorChange } from "@/api/gen/model/doorChange";
import type { PrefixGameChange } from "@/api/gen/model/prefixGameChange";
import type { ProfileAdmin } from "@/api/gen/model/profileAdmin";
import type { ProfileCreate } from "@/api/gen/model/profileCreate";
import type { SeatCheck } from "@/api/gen/model/seatCheck";
import type { SeatingChange } from "@/api/gen/model/seatingChange";
import {
	deleteProfile,
	endProfileSession,
	getGetSeatingQueryKey,
	getGetSeatsDoctorQueryKey,
	getListDeskPadsQueryKey,
	getListProfilesQueryKey,
	getWindowsAccountsQueryKey,
	setDoor,
	setProfileAvatar,
	setSeatPrefixGame,
	startProfileSeat,
	stopProfileSeat,
	useCreateProfile,
	useDeleteProfileAvatar,
	useGetSeating,
	useGetSeatsDoctor,
	useListDeskPads,
	useListProfiles,
	useSetDeskPadHolder,
	useSetDeskPadLabel,
	useSetSeating,
	useUpdateProfile,
	useWindowsAccounts,
} from "@/api/gen/profiles/profiles";
import { isFullSeat } from "@/api/seat";
import { useDialogs } from "@/components/dialogs";
import { PasswordConfirmDialog } from "@/components/password-confirm";
import { apiErrorMessage } from "@/lib/errors";
import { doorUnavailable, seatCheckText } from "@/lib/host-messages";
import { useLocale } from "@/lib/i18n";
import { m } from "@/paraglide/messages";
import { SignedInDevices } from "./devices";
import { useProfileLocks } from "./lock";
import { GameExitPreference } from "./session";
import {
	AddProfileDialog,
	DoctorDialog,
	DoorDialog,
	EditProfileDialog,
	ProfilesView,
	RemoveProfileDialog,
	SeatPasswordDialog,
	SeatsDialog,
} from "./view";

/** How long a door switch may take before the page says so: it restarts the host and console. */
const DOOR_SLOW_MS = 120_000;

type SeatAct = "start" | "stop" | "end";
const SEAT_ACT = {
	start: startProfileSeat,
	stop: stopProfileSeat,
	end: endProfileSession,
};

/** The Profiles page: the cards, **Add profile** and **Remove**. Edits are the operator's. */
export const SectionProfiles: FC = () => {
	useLocale();
	const qc = useQueryClient();
	const { promptText } = useDialogs();
	// A seat that is starting changes within seconds; the rest of the time the list is a glance.
	const profiles = useListProfiles({
		query: {
			refetchInterval: (q) =>
				q.state.data?.some((p) => p.seat?.state === "starting")
					? 2_000
					: 15_000,
		},
	});
	// A plug or a seat start moves a controller within seconds. The poll pauses in a hidden tab
	// (react-query's default) and stops for a host that can't lend or doesn't know the route.
	const deskPads = useListDeskPads({
		query: {
			refetchInterval: (q) =>
				q.state.data?.supported === false ||
				(q.state.error instanceof ApiError && q.state.error.status < 500)
					? false
					: 3_000,
		},
	});
	// The state a door switch was asked for, until the host that answers says it took.
	const [switching, setSwitching] = useState<boolean | null>(null);
	const host = useGetHostInfo({
		query: { refetchInterval: switching === null ? false : 2_000 },
	});
	const linux = host.data?.os?.startsWith("linux") ?? false;
	const windows = host.data?.os?.startsWith("windows") ?? false;
	const door = host.data?.door === true;
	// An off that didn't hand everything back leaves the switch on: the next off finishes it.
	const doorUnfinished = host.data?.door_off_unfinished === true;
	const doorOn = door || doorUnfinished;
	// Seats are the box's own on Windows, and a Linux door's.
	const seatHost = windows || door;
	const seating = useGetSeating({ query: { enabled: seatHost } });
	const seatsOn = seating.data?.enabled === true;
	// Local Windows accounts no profile holds, for take turns and a seat; only Windows has any.
	const winAccounts = useWindowsAccounts({ query: { enabled: windows } });
	const doctor = useGetSeatsDoctor({
		query: { enabled: seatHost && seatsOn, refetchInterval: 60_000 },
	});
	const [doorAsk, setDoorAsk] = useState<boolean | null>(null);
	useEffect(() => {
		if (switching === null) return;
		if (host.data?.door_switch_failed) {
			toast.error(m.profiles_door_failed());
			setSwitching(null);
			return;
		}
		if (doorOn !== switching) return;
		setSwitching(null);
		// Every list now answers from the other host.
		void qc.invalidateQueries();
	}, [doorOn, host.data?.door_switch_failed, switching, qc]);
	useEffect(() => {
		if (switching === null) return;
		const slow = setTimeout(() => {
			toast.error(m.profiles_door_slow());
			setSwitching(null);
		}, DOOR_SLOW_MS);
		return () => clearTimeout(slow);
	}, [switching]);
	const [seatsOpen, setSeatsOpen] = useState(false);
	const [doctorOpen, setDoctorOpen] = useState(false);
	// The Doctor row whose game the owner is giving the seats, while the password is asked.
	const [giving, setGiving] = useState<SeatCheck | null>(null);
	// The console's server reads the password from the body and strips it.
	const prefixGame = useMutation({
		mutationFn: (v: { appid: number; shared: boolean; password?: string }) =>
			setSeatPrefixGame(v.appid, {
				shared: v.shared,
				password: v.password,
			} as PrefixGameChange),
		onSettled: () =>
			qc.invalidateQueries({ queryKey: getGetSeatsDoctorQueryKey() }),
	});
	const onPrefixGame = (c: SeatCheck) => {
		const game = c.prefix_game;
		if (!game) return;
		if (!game.shared) {
			setGiving(c);
			return;
		}
		prefixGame.mutateAsync({ appid: game.appid, shared: false }).then(
			() =>
				toast.success(
					m.profiles_doctor_prefix_taken_back({ game: c.params?.game ?? "" }),
				),
			(e) =>
				toast.error(apiErrorMessage(e) ?? m.profiles_doctor_prefix_failed()),
		);
	};
	const ownerName = profiles.data?.find((p) => p.owner)?.display_name ?? "";
	const ownerId = profiles.data?.find((p) => p.owner)?.id;
	const [adding, setAdding] = useState(false);
	const [removing, setRemoving] = useState<ProfileAdmin | null>(null);
	const [editing, setEditing] = useState<ProfileAdmin | null>(null);
	const [passwordFor, setPasswordFor] = useState<ProfileAdmin | null>(null);
	const locks = useProfileLocks(profiles.data ?? []);
	const refresh = () =>
		qc.invalidateQueries({ queryKey: getListProfilesQueryKey() });
	const failed = (fallback: string) => (e: unknown) =>
		toast.error(apiErrorMessage(e) ?? fallback);

	// An existing account's password rides in the variables: gone from the cache once settled.
	const create = useCreateProfile({ mutation: { gcTime: 0 } });
	const update = useUpdateProfile();
	const clearPicture = useDeleteProfileAvatar();
	const picture = useMutation({
		mutationFn: ({ id, file }: { id: string; file: File }) =>
			setProfileAvatar(id, file, {
				headers: { "Content-Type": file.type || "image/png" },
			}),
	});
	const remove = useMutation({
		mutationFn: (v: { id: string; erase: boolean; password: string }) =>
			deleteProfile(
				v.id,
				{ erase: v.erase },
				{
					headers: { "content-type": "application/json" },
					body: JSON.stringify({ password: v.password }),
				},
			),
	});

	// The answer is the profile as the host sees it now.
	const seatAct = useMutation({
		mutationFn: ({ id, act }: { id: string; act: SeatAct }) =>
			SEAT_ACT[act](id),
		onSuccess: (row) =>
			qc.setQueryData<ProfileAdmin[]>(getListProfilesQueryKey(), (rows) =>
				rows?.map((p) => (p.id === row.id ? row : p)),
			),
		onError: failed(m.profiles_seat_failed()),
	});
	// A refused turn-on answers `enabled: false` with its checks; the password dialog shows the rest.
	const changeSeating = useSetSeating({
		mutation: {
			onSuccess: (next) => {
				qc.setQueryData(getGetSeatingQueryKey(), next);
				qc.invalidateQueries({ queryKey: getGetSeatsDoctorQueryKey() });
				refresh();
			},
		},
	});
	// The console password rides in the body; the console's server strips it before the host.
	const changeDoor = useMutation({
		mutationFn: (v: { on: boolean; password: string }) =>
			setDoor({ on: v.on, password: v.password } as DoorChange),
		onSuccess: (_done, v) => setSwitching(v.on),
	});
	// The answer is the list after the change; a poll that was on its way would say the old one.
	const lend = useSetDeskPadHolder({
		mutation: {
			onMutate: () => qc.cancelQueries({ queryKey: getListDeskPadsQueryKey() }),
			onSuccess: (next) => qc.setQueryData(getListDeskPadsQueryKey(), next),
			onError: failed(m.profiles_pads_failed()),
		},
	});
	const name = useSetDeskPadLabel({
		mutation: {
			onMutate: () => qc.cancelQueries({ queryKey: getListDeskPadsQueryKey() }),
			onSuccess: (next) => qc.setQueryData(getListDeskPadsQueryKey(), next),
			onError: failed(m.profiles_pads_rename_failed()),
		},
	});
	// An empty name gives the controller its own back; cancel (`null`) changes nothing.
	const onRenamePad = async (pad: DeskPad) => {
		const next = await promptText({
			title: m.profiles_pads_rename_title(),
			description: m.profiles_pads_rename_body(),
			label: m.profiles_pads_rename_label(),
			defaultValue: pad.label ?? "",
			placeholder: pad.name,
			confirmLabel: m.common_rename(),
		});
		if (next === null) return;
		name.mutate({ key: pad.key, data: { label: next.trim() || null } });
	};
	const act = (p: ProfileAdmin, a: SeatAct) =>
		seatAct.mutate({ id: p.id, act: a });
	const firstError = doctor.data?.diagnostics.find((d) => d.level === "error");
	const doctorError = doctor.error
		? (apiErrorMessage(doctor.error) ?? m.common_error())
		: null;
	const doctorLine =
		seatsOn && (doctor.data || doctor.error)
			? {
					message: doctor.data
						? firstError
							? seatCheckText(firstError)
							: null
						: doctorError,
					notes:
						doctor.data?.diagnostics.filter((d) => d.level === "warning")
							.length ?? 0,
					onOpen: () => {
						setDoctorOpen(true);
						void doctor.refetch();
					},
				}
			: null;

	const upload = (id: string, file: File) =>
		picture.mutate(
			{ id, file },
			{
				onSuccess: refresh,
				onError: () => toast.error(m.apierr_profile_picture_invalid()),
			},
		);

	const onCreate = (body: ProfileCreate, file: File | null) =>
		create.mutate(
			{ data: body },
			{
				onSuccess: (made) => {
					setAdding(false);
					if (file) upload(made.id, file);
					else refresh();
				},
				onError: failed(m.profiles_add_failed()),
				onSettled: () => create.reset(),
			},
		);

	const onRename = (p: ProfileAdmin, name: string) =>
		update.mutate(
			{ id: p.id, data: { display_name: name } },
			{ onSuccess: refresh, onError: failed(m.profiles_rename_failed()) },
		);
	// A seat with a host of its own keeps what a game's exit does per profile.
	const exitOf = (p: ProfileAdmin) =>
		!p.owner && isFullSeat(p, host.data?.os, door) ? (
			<GameExitPreference
				profile={p}
				{...(door && ownerId ? { via: ownerId } : {})}
				fixed={linux && door && !!p.seat?.account}
			/>
		) : undefined;

	const onRemove = async (id: string, erase: boolean, password: string) => {
		await remove.mutateAsync({ id, erase, password });
		refresh();
	};

	const busyId =
		(update.isPending ? update.variables?.id : undefined) ??
		(picture.isPending ? picture.variables?.id : undefined) ??
		(clearPicture.isPending ? clearPicture.variables?.id : undefined) ??
		(seatAct.isPending ? seatAct.variables?.id : undefined) ??
		null;

	return (
		<>
			<ProfilesView
				profiles={profiles}
				seats={
					seatHost
						? {
								onSeats: windows ? () => setSeatsOpen(true) : undefined,
								onStart: (p) => act(p, "start"),
								onStop: (p) => act(p, "stop"),
								onEnd: (p) => act(p, "end"),
								// Windows seals a password; Linux checks it once and keeps none.
								onPassword: windows ? setPasswordFor : undefined,
								doctor: doctorLine,
							}
						: undefined
				}
				door={
					linux
						? {
								on: doorOn,
								unfinished: doorUnfinished,
								changing: switching !== null,
								unavailable: host.data ? doorUnavailable(host.data) : undefined,
								onChange: () => setDoorAsk(!doorOn),
							}
						: undefined
				}
				onAdd={() => {
					// The pickers list what is free now: a profile added or removed since changes it.
					void qc.invalidateQueries({ queryKey: getWindowsAccountsQueryKey() });
					setAdding(true);
				}}
				onRename={setEditing}
				onPicture={(p, file) => upload(p.id, file)}
				onRemovePicture={(p) =>
					clearPicture.mutate(
						{ id: p.id },
						{
							onSuccess: refresh,
							onError: failed(m.apierr_profile_picture_invalid()),
						},
					)
				}
				onRemove={setRemoving}
				busyId={busyId}
				devices={
					linux && door ? (p) => <SignedInDevices profile={p} /> : undefined
				}
				onLock={locks.onLock}
				// A transient failure keeps the last list; a 4xx says this host has no such list.
				pads={
					!(
						deskPads.error instanceof ApiError && deskPads.error.status < 500
					) &&
					deskPads.data?.supported &&
					deskPads.data.pads.length > 0
						? {
								pads: deskPads.data.pads,
								busyKey:
									(lend.isPending ? lend.variables?.key : undefined) ??
									(name.isPending ? name.variables?.key : undefined) ??
									null,
								onGive: (pad, id) =>
									lend.mutate({ key: pad.key, data: { profile: id } }),
								onRename: onRenamePad,
							}
						: undefined
				}
			/>
			{locks.dialogs}
			{editing && (
				<EditProfileDialog
					key={editing.id}
					profile={editing}
					exit={exitOf(editing)}
					onRename={(name) => onRename(editing, name)}
					onClose={() => setEditing(null)}
				/>
			)}
			<AddProfileDialog
				open={adding}
				ownerName={ownerName}
				linux={linux}
				windows={windows}
				seatsOn={seatsOn}
				door={door}
				needsServer={
					seating.data?.checks.some(
						(c) => c.code === "windows_server" && c.level === "error",
					) === true
				}
				windowsAccounts={winAccounts.data ?? []}
				takenAccents={profiles.data?.map((p) => p.accent ?? "") ?? []}
				onCancel={() => setAdding(false)}
				onCreate={onCreate}
				isPending={create.isPending}
			/>
			{windows && (
				<SeatsDialog
					open={seatsOpen}
					seating={seating.data}
					isPending={changeSeating.isPending}
					preparing={
						changeSeating.isPending &&
						changeSeating.variables?.data.prepare === true
					}
					onChange={(change, password) =>
						changeSeating.mutateAsync({
							data: {
								enabled: change.enabled,
								allow_rdp_from_network: change.allowRdp,
								prepare: change.prepare,
								password,
							} as SeatingChange,
						})
					}
					onRestart={async (password) => {
						await apiFetch("/api/v1/actions/power.reboot", {
							method: "POST",
							headers: { "Content-Type": "application/json" },
							body: JSON.stringify({ password }),
						});
					}}
					onClose={() => setSeatsOpen(false)}
				/>
			)}
			{seatHost && (
				<DoctorDialog
					open={doctorOpen}
					doctor={doctor.data}
					error={doctorError}
					checking={doctor.isFetching}
					docs={windows ? "windows-seats#troubleshooting" : "profiles#on-linux"}
					onRecheck={() => void doctor.refetch()}
					onPrefixGame={onPrefixGame}
					onClose={() => setDoctorOpen(false)}
				/>
			)}
			<PasswordConfirmDialog
				open={giving !== null}
				id="prefix-game-password"
				title={m.profiles_doctor_prefix_title({
					game: giving?.params?.game ?? "",
				})}
				body={m.profiles_doctor_prefix_body({
					game: giving?.params?.game ?? "",
				})}
				submitLabel={m.profiles_doctor_prefix_give()}
				busyLabel={m.profiles_doctor_prefix_giving()}
				failedText={m.profiles_doctor_prefix_failed()}
				onSubmit={async (password) => {
					const appid = giving?.prefix_game?.appid;
					if (appid === undefined) return;
					await prefixGame.mutateAsync({ appid, shared: true, password });
				}}
				onClose={() => setGiving(null)}
			/>
			<DoorDialog
				open={doorAsk !== null}
				turningOn={doorAsk === true}
				onConfirm={async (password) => {
					await changeDoor.mutateAsync({ on: doorAsk === true, password });
				}}
				onCancel={() => setDoorAsk(null)}
			/>
			<RemoveProfileDialog
				windows={windows}
				profile={removing}
				onCancel={() => setRemoving(null)}
				onRemove={onRemove}
			/>
			<SeatPasswordDialog
				profile={passwordFor}
				onUpdate={async (id, password) => {
					await update.mutateAsync({ id, data: { seat_password: password } });
					refresh();
				}}
				onClose={() => setPasswordFor(null)}
			/>
		</>
	);
};
