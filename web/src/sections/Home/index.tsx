import {
	QueryClientProvider,
	useMutation,
	useQueries,
	useQueryClient,
} from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { toast } from "@unom/ui/toast";
import { History, Plus } from "lucide-react";
import { motion } from "motion/react";
import type { FC } from "react";
import { inSeat } from "@/api/fetcher";
import {
	getGetStatusQueryKey,
	useGetHostInfo,
	useGetStatus,
} from "@/api/gen/host/host";
import type { ActiveGame } from "@/api/gen/model/activeGame";
import type { CaptureMeta } from "@/api/gen/model/captureMeta";
import type { HostInfo } from "@/api/gen/model/hostInfo";
import type { ProfileAdmin } from "@/api/gen/model/profileAdmin";
import type { RuntimeStatus } from "@/api/gen/model/runtimeStatus";
import type { SessionRow } from "@/api/gen/model/sessionRow";
import type { SessionSummary } from "@/api/gen/model/sessionSummary";
import {
	endProfileSession,
	getListProfilesQueryKey,
	stopProfileSeat,
	useListProfiles,
} from "@/api/gen/profiles/profiles";
import {
	endGame as endGameRequest,
	getGetRecentSessionsQueryKey,
	getRecentSessions,
	stopOneSession,
	stopSession,
	useEndGame,
	useGetRecentSessions,
	useSetSessionAccess,
	useSetSessionAudio,
	useSetSessionPlayer,
	useStopOneSession,
	useStopSession,
} from "@/api/gen/session/session";
import {
	getStatsRecordingsListQueryKey,
	statsRecordingsList,
	useStatsRecordingsList,
} from "@/api/gen/stats/stats";
import { useLibraryEntries } from "@/api/library";
import { isFullSeat, type LiveSeat, otherSeats, seatClient } from "@/api/seat";
import { useDialogs } from "@/components/dialogs";
import type { AvatarProfile } from "@/components/profile-avatar";
import { ROW, ROW_GAP, staggerProps } from "@/components/stagger";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { apiErrorMessage } from "@/lib/errors";
import { seatDetail } from "@/lib/host-messages";
import { useLocale } from "@/lib/i18n";
import { usePerson } from "@/lib/person";
import { m } from "@/paraglide/messages";
import { ActivityCard } from "@/sections/Activity";
import { useInviteFlow } from "@/sections/Devices/InviteFlow";
import { InviteButton } from "@/sections/Devices/OpenInvites";
import { connectLink } from "@/sections/Host/ConnectQr";
import { CopyRow } from "@/sections/Host/CopyRow";
import { PersonHome } from "@/sections/Person/Home";
import { Attention } from "./Attention";
import {
	ControllerRowView,
	GameRowView,
	RecentSessionRow,
	recordingOf,
	SeatRowView,
	type SessionActions,
	SessionRowView,
} from "./NowRows";
import { HomeView } from "./view";

const failed = (fallback: string) => (e: unknown) =>
	toast.error(apiErrorMessage(e) ?? fallback);

/** How many past sessions Home shows; the host keeps only a handful anyway. */
const RECENT_MAX = 5;

/** The past sessions and recordings one host keeps: this one, or `seat`'s. */
export interface Past {
	seat?: LiveSeat;
	sessions: SessionSummary[];
	recordings?: CaptureMeta[];
}

const endedAt = (s: SessionSummary) => s.started_unix + s.duration_s;

/** The last few sessions of every host in `past`, the one that ended last first, each with the
 * recording it left on its own host. */
export const recentOf = (past: Past[]) =>
	past
		.flatMap(({ seat, sessions, recordings = [] }) =>
			sessions.map((session) => ({
				session,
				seat,
				recording: recordingOf(session, recordings)?.id,
			})),
		)
		.sort((a, b) => endedAt(b.session) - endedAt(a.session))
		.slice(0, RECENT_MAX);

/** The last few sessions, newest first, each linked to the performance recording it left. */
export const RecentSessionsCard: FC<{ past: Past[] }> = ({ past }) => (
	<Card>
		<CardHeader>
			<CardTitle className="flex items-center gap-2">
				<History className="size-4" />
				{m.home_recent_sessions()}
			</CardTitle>
		</CardHeader>
		<CardContent>
			<motion.ul {...staggerProps(ROW_GAP)} className="flex flex-col divide-y">
				{recentOf(past).map((row) => (
					<RecentSessionRow
						key={`${row.seat?.id ?? ""}:${row.session.id}:${row.session.started_unix}`}
						{...row}
					/>
				))}
			</motion.ul>
		</CardContent>
	</Card>
);

/**
 * The per-session verbs, against whichever host the surrounding query client reaches: the box's,
 * or a seat's through the box's proxy (`seatClient`).
 *
 * A row without an id is the compat plane, whose only handles are host-wide: its Stop stops every
 * session there, and says so first when more than one is live.
 */
function useSessionActions(active: number): SessionActions {
	const qc = useQueryClient();
	const { confirm } = useDialogs();
	const stopAll = useStopSession();
	const stopOne = useStopOneSession();
	const mute = useSetSessionAudio();
	const access = useSetSessionAccess();
	const player = useSetSessionPlayer();
	const invalidate = () =>
		qc.invalidateQueries({ queryKey: getGetStatusQueryKey() });
	return {
		onStop: async (row) => {
			if (row.id != null)
				return stopOne.mutate(
					{ id: row.id },
					{ onSuccess: invalidate, onError: failed(m.action_stop_failed()) },
				);
			if (
				active > 1 &&
				!(await confirm({
					title: m.action_stop_session_all_title(),
					description: m.action_stop_session_all_confirm({ count: active }),
					confirmLabel: m.action_stop_session_all(),
					destructive: true,
				}))
			)
				return;
			stopAll.mutate(
				{},
				{
					onSuccess: invalidate,
					onError: failed(m.action_stop_failed()),
				},
			);
		},
		onMute: (row, muted) =>
			row.id != null &&
			mute.mutate(
				{ id: row.id, data: { muted } },
				{ onSuccess: invalidate, onError: failed(m.action_mute_failed()) },
			),
		onAccess: (row, level) =>
			row.id != null &&
			access.mutate(
				{ id: row.id, data: { level } },
				{ onSuccess: invalidate, onError: failed(m.access_edit_failed()) },
			),
		onPlayer: (row, slot, share) =>
			row.id != null &&
			player.mutate(
				// `undefined`, not null: the host reads an omitted slot as the first-free claim.
				{ id: row.id, data: { slot: slot ?? undefined, share } },
				{ onSuccess: invalidate, onError: failed(m.action_player_failed()) },
			),
		busy:
			stopAll.isPending ||
			stopOne.isPending ||
			mute.isPending ||
			access.isPending ||
			player.isPending,
	};
}

/** The row the host's `stream`/`session` numbers describe. */
const representative = (s: RuntimeStatus, row: SessionRow) =>
	s.session_id != null ? row.id === s.session_id : row.plane === "gamestream";

/** Whether two rows are on one host. A box's status holds every seat's, each counting from 1. */
const sameSeat = (a: { seat?: string | null }, b: { seat?: string | null }) =>
	(a.seat ?? null) === (b.seat ?? null);

/** `s` with only the rows of the host that answered. A seat's show under its profile. */
export const ownRows = (s: RuntimeStatus): RuntimeStatus => ({
	...s,
	sessions: s.sessions.filter((r) => !r.seat),
	controllers: s.controllers?.filter((r) => !r.seat),
});

/**
 * A game no session streams, and no session ever will: waiting out its client's absence, left
 * running, or started on the host's own screen (`local`, which has no session at all).
 */
export const unstreamed = (g: ActiveGame) =>
	g.state === "grace" || g.state === "detached" || g.plane === "local";

/** The title a session streams, if the host launched one for it. A waiting game streams nowhere. */
export const gameOf = (s: RuntimeStatus, row: SessionRow) =>
	s.games.find(
		(g) =>
			!unstreamed(g) &&
			sameSeat(g, row) &&
			(g.session_id != null
				? g.session_id === row.id
				: row.id == null && g.plane === row.plane),
	);

/** Every session of one host as rows. */
const SessionRows: FC<{
	status: RuntimeStatus;
	actions: SessionActions;
	profileOf: (row: Pick<SessionRow, "profile">) => AvatarProfile | undefined;
	coverOf?: (game: ActiveGame) => string | undefined;
	seat?: boolean;
	end?: { label: string; onEnd: () => void };
}> = ({ status: s, actions, profileOf, coverOf, seat, end }) => (
	<>
		{s.sessions.map((row, i) => {
			const lead = representative(s, row);
			const game = gameOf(s, row);
			return (
				<SessionRowView
					key={`${row.plane}:${row.id ?? "compat"}:${i}`}
					row={row}
					profile={profileOf(row)}
					game={game}
					art={game && coverOf ? coverOf(game) : undefined}
					stream={lead ? s.stream : undefined}
					info={lead ? s.session : undefined}
					sharedWith={(row.shared_path_with ?? []).map((id) => {
						const other = s.sessions.find((o) => o.id === id);
						return other?.client_name || other?.client || `#${id}`;
					})}
					seat={seat}
					end={end}
					{...actions}
				/>
			);
		})}
		{(s.controllers ?? []).map((row) => (
			<ControllerRowView
				key={`controller:${row.id}`}
				row={row}
				profile={profileOf(row)}
				seat={seat}
				{...actions}
			/>
		))}
	</>
);

/**
 * An occupied seat's sessions, read from its own host through the box. A seat whose host does not
 * answer still gets its row: the profile, the occupant, and End.
 */
const SeatSessions: FC<{
	profile: ProfileAdmin;
	named: boolean;
	end: { label: string; onEnd: () => void; busy: boolean };
}> = ({ profile, named, end }) => {
	const status = useGetStatus({
		query: { refetchInterval: 2_000, retry: false },
	});
	const actions = useSessionActions(status.data?.active_sessions ?? 0);
	const s = status.data;
	if (!s || s.sessions.length + (s.controllers?.length ?? 0) === 0)
		return (
			<SeatRowView
				profile={profile}
				occupant={profile.seat?.occupant}
				facts={named ? m.home_own_desktop() : ""}
				action={{ label: end.label, onClick: end.onEnd, busy: end.busy }}
			/>
		);
	return (
		<SessionRows
			status={s}
			actions={actions}
			profileOf={() => profile}
			seat={named}
			end={end}
		/>
	);
};

/** Nothing streams: the address a device types, its QR code, and pairing a new device. */
const IdleConnect: FC<{ host: HostInfo }> = ({ host }) => (
	<motion.div variants={ROW} className="flex flex-wrap items-end gap-3">
		<div className="min-w-0 max-w-md flex-1 basis-64">
			<CopyRow
				label={m.connect_address()}
				value={host.local_ip}
				qr={connectLink(host)}
			/>
		</div>
		<Button asChild variant="outline">
			<Link to="/devices" search={{ pair: true }}>
				<Plus className="size-4" />
				{m.pairing_native_title()}
			</Link>
		</Button>
	</motion.div>
);

/** Home: the operator's, or in a person's own console, their own page. */
export const SectionHome: FC = () => {
	const me = usePerson();
	return me ? <PersonHome me={me} /> : <OperatorHome />;
};

/**
 * What each of `seats` keeps of its past. The keys extend the ones of this host's own lists, so an
 * event that refetches those refetches these.
 */
function useSeatsPast(seats: LiveSeat[]): Past[] {
	const sessions = useQueries({
		queries: seats.map(({ id }) => ({
			queryKey: [...getGetRecentSessionsQueryKey(), id],
			queryFn: () => inSeat(id, () => getRecentSessions()),
			retry: false,
		})),
	});
	const recordings = useQueries({
		queries: seats.map(({ id }) => ({
			queryKey: [...getStatsRecordingsListQueryKey(), id],
			queryFn: () => inSeat(id, () => statsRecordingsList()),
			retry: false,
		})),
	});
	return seats.map((seat, i) => ({
		seat,
		sessions: sessions[i]?.data?.sessions ?? [],
		recordings: recordings[i]?.data,
	}));
}

/** The operator's home: what needs attention, every session on every desktop, and what happened lately. */
const OperatorHome: FC = () => {
	useLocale();
	const qc = useQueryClient();
	const { confirm } = useDialogs();
	// Transitions arrive on the event stream; the timer covers the live numbers while streaming.
	const status = useGetStatus({
		query: {
			refetchInterval: (q) =>
				q.state.data?.video_streaming || (q.state.data?.games?.length ?? 0) > 0
					? 2_000
					: 15_000,
		},
	});
	const host = useGetHostInfo();
	const invites = useInviteFlow();
	// A host without profiles answers 404: no names, no seats.
	const profiles = useListProfiles({
		query: {
			retry: false,
			refetchInterval: (q) =>
				q.state.data?.some((p) => p.seat?.state === "starting")
					? 2_000
					: 15_000,
		},
	});
	const recent = useGetRecentSessions({ query: { retry: false } });
	const recordings = useStatsRecordingsList({ query: { retry: false } });
	const own = status.data && ownRows(status.data);
	const actions = useSessionActions(own?.sessions.length ?? 0);
	const endGame = useEndGame();
	// A seat's leftover game: its own host ends it, or stops the session it runs in.
	const endSeatGame = useMutation({
		mutationFn: ({ seat, app_id }: { seat: string; app_id: string | null }) =>
			inSeat(seat, () => endGameRequest({ app_id })),
	});
	const stopSeatSession = useMutation({
		mutationFn: ({ seat, id }: { seat: string; id: number | null }) =>
			inSeat(seat, () => (id == null ? stopSession() : stopOneSession(id))),
	});
	const stop = useStopSession();
	const seatAct = useMutation({
		mutationFn: ({ id, act }: { id: string; act: "end" | "stop" }) =>
			act === "end" ? endProfileSession(id) : stopProfileSeat(id),
		onSuccess: (row) =>
			qc.setQueryData<ProfileAdmin[]>(getListProfilesQueryKey(), (rows) =>
				rows?.map((p) => (p.id === row.id ? row : p)),
			),
		onError: failed(m.profiles_seat_failed()),
	});

	// Box art for every game on the host, streamed or left running.
	const entryOf = useLibraryEntries(
		(status.data?.games ?? []).map((g) => g.app_id),
	);
	const coverOf = (g: ActiveGame) => {
		const e = entryOf(g.app_id);
		return e?.art.portrait ?? e?.art.header ?? undefined;
	};

	const list = profiles.data ?? [];
	// One person, no seat words (R9).
	const named = list.length > 1;
	const profileOf = (row: Pick<SessionRow, "profile">) =>
		named && row.profile
			? (list.find((p) => p.id === row.profile?.id) ?? row.profile)
			: undefined;
	const door = host.data?.door === true;
	const past: Past[] = [
		{ sessions: recent.data?.sessions ?? [], recordings: recordings.data },
		...useSeatsPast(otherSeats(profiles.data, host.data?.os, door)),
	];
	const seats = list.filter(
		(p) =>
			isFullSeat(p, host.data?.os, door) &&
			(p.seat?.state === "occupied" ||
				p.seat?.state === "starting" ||
				status.data?.sessions.some((r) => r.seat === p.id) ||
				status.data?.controllers?.some((r) => r.seat === p.id)),
	);

	/**
	 * A game nobody streams ends directly, a `local` one included; a running one stops the session
	 * it runs in, on the host that runs it. `app_id: null` means "every unstreamed game" to the
	 * host, so a row without an id says so first when there are several.
	 */
	const onEndGame = async (game: ActiveGame) => {
		const games = status.data?.games ?? [];
		if (!unstreamed(game)) {
			const stopped = { onError: failed(m.action_stop_failed()) };
			const id = game.session_id ?? null;
			if (id != null) {
				const row = status.data?.sessions.find(
					(r) => r.id === id && sameSeat(r, game),
				);
				if (row?.seat) stopSeatSession.mutate({ seat: row.seat, id }, stopped);
				else if (row) actions.onStop(row);
				return;
			}
			if (game.seat) stopSeatSession.mutate({ seat: game.seat, id }, stopped);
			else stop.mutate({}, stopped);
			return;
		}
		const waiting = games.filter(
			(g) => unstreamed(g) && g.seat === game.seat,
		).length;
		if (
			!game.app_id &&
			waiting > 1 &&
			!(await confirm({
				title: m.games_end_all_waiting_title({ count: waiting }),
				description: m.games_end_all_waiting_confirm({ count: waiting }),
				confirmLabel: m.games_end_now(),
				destructive: true,
			}))
		)
			return;
		const ended = {
			onSuccess: () =>
				qc.invalidateQueries({ queryKey: getGetStatusQueryKey() }),
			onError: failed(m.games_end_failed()),
		};
		const app_id = game.app_id ?? null;
		if (game.seat) endSeatGame.mutate({ seat: game.seat, app_id }, ended);
		else endGame.mutate({ data: { app_id } }, ended);
	};

	const s = status.data;
	const streamed = (g: ActiveGame) =>
		s?.sessions.some((r) => gameOf(s, r) === g) ?? false;
	const orphans = (s?.games ?? []).filter((g) => !streamed(g));
	const live =
		(s?.sessions.length ?? 0) +
			(s?.controllers?.length ?? 0) +
			seats.length +
			orphans.length >
		0;

	return (
		<HomeView
			// A host that can make no invite shows no button here; the Devices page says why.
			actions={
				!invites.off && (
					<InviteButton disabled={!invites.list} onClick={invites.open} />
				)
			}
			attention={<Attention audio={s?.audio} />}
			status={status}
			live={live}
			idle={host.data && <IdleConnect host={host.data} />}
			now={
				own && (
					<>
						<SessionRows
							status={own}
							actions={actions}
							profileOf={profileOf}
							coverOf={coverOf}
						/>
						{seats.map((p) =>
							p.seat?.state === "starting" ? (
								<SeatRowView
									key={p.id}
									profile={p}
									starting
									facts={seatDetail(p.seat) || m.profiles_seat_starting()}
									action={{
										label: m.profiles_seat_stop(),
										onClick: () => seatAct.mutate({ id: p.id, act: "stop" }),
										busy: seatAct.isPending,
									}}
								/>
							) : (
								<QueryClientProvider key={p.id} client={seatClient(p.id, qc)}>
									<SeatSessions
										profile={p}
										named={named}
										end={{
											label: m.profiles_seat_end(),
											onEnd: () => seatAct.mutate({ id: p.id, act: "end" }),
											busy: seatAct.isPending,
										}}
									/>
								</QueryClientProvider>
							),
						)}
						{orphans.map((g, i) => (
							<GameRowView
								key={`${g.plane}:${g.app_id ?? g.title}:${i}`}
								game={g}
								art={coverOf(g)}
								onEnd={() => onEndGame(g)}
								isEnding={
									endGame.isPending ||
									endSeatGame.isPending ||
									stopSeatSession.isPending ||
									stop.isPending
								}
							/>
						))}
					</>
				)
			}
			sessions={
				past.some((p) => p.sessions.length > 0) ? (
					<RecentSessionsCard past={past} />
				) : null
			}
			recent={<ActivityCard />}
		/>
	);
};
