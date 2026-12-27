import { useQueryClient } from "@tanstack/react-query";
import { toast } from "@unom/ui/toast";
import { motion } from "motion/react";
import {
	type FC,
	type ReactNode,
	useContext,
	useEffect,
	useState,
} from "react";
import type {
	GameOnNewLaunch,
	GameOnSessionEnd,
	SessionSettings,
} from "@/api/gen/model";
import {
	getGetSessionSettingsQueryKey,
	useGetSessionSettings,
	useSetSessionSettings,
} from "@/api/gen/session/session";
import { usePlatform } from "@/api/platform";
import { capped, ROW, ROW_GAP } from "@/components/stagger";
import { Input } from "@/components/ui/input";
import { Segmented } from "@/components/ui/segmented";
import { apiErrorMessage } from "@/lib/errors";
import { m } from "@/paraglide/messages";
import { found, SettingsSearch } from "./search";

const END_POLICIES: GameOnSessionEnd[] = ["keep", "on_quit", "always"];
const NEW_LAUNCH_POLICIES: GameOnNewLaunch[] = ["keep", "end"];

const END_POLICY_LABEL: Record<GameOnSessionEnd, () => string> = {
	keep: () => m.session_game_end_keep(),
	on_quit: () => m.session_game_end_on_quit(),
	always: () => m.session_game_end_always(),
};

const NEW_LAUNCH_LABEL: Record<GameOnNewLaunch, () => string> = {
	keep: () => m.session_game_new_launch_keep(),
	end: () => m.session_game_new_launch_end(),
};

/** Each row by the setting it writes, in the order they show. */
const TEXT = {
	session_on_game_exit: {
		label: m.session_game_on_exit,
		hint: m.session_game_on_exit_help,
	},
	game_on_session_end: {
		label: m.session_game_end_game,
		hint: m.session_game_end_game_help,
	},
	// What a new launch owes the last game, not what a session owes its game.
	game_on_new_launch: {
		label: m.session_game_new_launch,
		hint: m.session_game_new_launch_help,
	},
	disconnect_grace_seconds: {
		label: m.session_game_grace,
		hint: m.session_game_grace_help,
	},
};
type Field = keyof typeof TEXT;
const FIELDS = Object.keys(TEXT) as Field[];

/**
 * The fields whose rows show under the search `q`: the host acts on them, and the search finds
 * their label or hint. The reconnect window only means something while games always close.
 */
export const sessionGameFields = (
	settings: SessionSettings | undefined,
	enforces: (field: Field) => boolean,
	q: string,
): Field[] =>
	settings
		? FIELDS.filter(
				(f) =>
					enforces(f) &&
					(f !== "disconnect_grace_seconds" ||
						settings.game_on_session_end === "always") &&
					found([TEXT[f].label(), TEXT[f].hint()], q),
			)
		: [];

/** `sessionGameFields` on what this host answers. */
export function useSessionGameFields(q: string): Field[] {
	const { data } = useGetSessionSettings();
	const { acts } = usePlatform();
	return sessionGameFields(data?.settings, (f) => acts("session", f), q);
}

/**
 * Whether a launched game and its streaming session share a fate (design/session-game-lifetime.md),
 * as rows of Host → Session. They are session settings, not display ones: a kept display and a
 * kept game are separate decisions with separate timers. Every row saves on change.
 *
 * Their own plane (`/session/settings`), so `enforced` there gates each row. The page's search
 * narrows them (`SettingsSearch`).
 */
export const SessionGameRows: FC = () => {
	const qc = useQueryClient();
	const q = useGetSessionSettings();
	const save = useSetSessionSettings();
	const server = q.data?.settings;
	const fields = useSessionGameFields(useContext(SettingsSearch));
	// Free text while typed; the host clamps to 10..=86400 on write and answers with what it stored.
	const [grace, setGrace] = useState("");
	useEffect(() => {
		if (server) setGrace(String(server.disconnect_grace_seconds ?? 300));
	}, [server]);

	if (!server) return null;
	const busy = save.isPending;
	const apply = (patch: Partial<SessionSettings>) =>
		save.mutate(
			{ data: { ...server, ...patch } },
			{
				onSuccess: () => {
					qc.invalidateQueries({ queryKey: getGetSessionSettingsQueryKey() });
					toast.success(m.session_game_saved());
				},
				onError: (e) =>
					toast.error(apiErrorMessage(e) ?? m.host_settings_save_failed()),
			},
		);
	const end = server.game_on_session_end ?? "keep";
	const launch = server.game_on_new_launch ?? "keep";

	return (
		<>
			{fields.includes("session_on_game_exit") && (
				<Row field="session_on_game_exit">
					<Segmented
						busy={busy}
						value={server.session_on_game_exit}
						options={[
							[true, m.session_game_on_exit_end()],
							[false, m.session_game_on_exit_keep()],
						]}
						onPick={(v) => apply({ session_on_game_exit: v })}
					/>
				</Row>
			)}
			{fields.includes("game_on_session_end") && (
				<Row
					field="game_on_session_end"
					notes={[end === "always" ? m.session_game_always_warning() : null]}
				>
					<Segmented
						busy={busy}
						value={end}
						options={END_POLICIES.map(
							(p) => [p, END_POLICY_LABEL[p]()] as const,
						)}
						onPick={(p) => apply({ game_on_session_end: p })}
					/>
				</Row>
			)}
			{fields.includes("game_on_new_launch") && (
				<Row
					field="game_on_new_launch"
					notes={[launch === "end" ? m.session_game_new_launch_scope() : null]}
				>
					<Segmented
						busy={busy}
						value={launch}
						options={NEW_LAUNCH_POLICIES.map(
							(p) => [p, NEW_LAUNCH_LABEL[p]()] as const,
						)}
						onPick={(p) => apply({ game_on_new_launch: p })}
					/>
				</Row>
			)}
			{fields.includes("disconnect_grace_seconds") && (
				<Row field="disconnect_grace_seconds">
					<span className="flex items-center gap-2">
						{/* Not `InputNumber`: that commits while typing, and this writes on blur. */}
						<Input
							aria-label={m.session_game_grace()}
							type="number"
							min={10}
							max={86400}
							className="w-28"
							value={grace}
							disabled={busy}
							onChange={(e) => setGrace(e.target.value)}
							onBlur={() => {
								const n = Number(grace);
								if (!Number.isFinite(n))
									return setGrace(
										String(server.disconnect_grace_seconds ?? 300),
									);
								if (n !== server.disconnect_grace_seconds)
									apply({ disconnect_grace_seconds: n });
							}}
						/>
						<span className="text-sm text-muted-foreground">
							{m.display_keep_alive_seconds()}
						</span>
					</span>
				</Row>
			)}
		</>
	);
};

/**
 * The shape of a Host → Settings row: what it is on the left, its control on the right. The rows
 * answer after their card arrived, so each waits its turn in the row cadence (no `layout`, so a
 * row's own delay never replays).
 */
const Row: FC<{
	field: Field;
	notes?: (string | null)[];
	children: ReactNode;
}> = ({ field, notes = [], children }) => (
	<motion.li
		variants={ROW}
		transition={{ delay: capped(ROW_GAP)(FIELDS.indexOf(field)) }}
		className="flex flex-col gap-3 py-4 first:pt-1 last:pb-1 md:flex-row md:items-start md:justify-between md:gap-8"
	>
		<div className="min-w-0 space-y-1 md:max-w-md">
			<span className="text-sm font-medium">{TEXT[field].label()}</span>
			<p className="text-xs text-muted-foreground">{TEXT[field].hint()}</p>
			{notes
				.filter((n): n is string => !!n)
				.map((n) => (
					<p key={n} className="text-xs text-muted-foreground">
						{n}
					</p>
				))}
		</div>
		<div className="md:shrink-0">{children}</div>
	</motion.li>
);
