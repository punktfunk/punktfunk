import type { QueryClient } from "@tanstack/react-query";
import { ApiError } from "@/api/fetcher";
import {
	getGetHostSettingsQueryKey,
	patchHostSettings,
} from "@/api/gen/host/host";
import {
	approveInviteKnock,
	createInvite,
	denyInviteKnock,
	getListInvitesQueryKey,
	getListInvitesQueryOptions,
} from "@/api/gen/invites/invites";
import type { CreateInvite } from "@/api/gen/model/createInvite";
import type { InviteDevice } from "@/api/gen/model/inviteDevice";
import type { InviteInfo } from "@/api/gen/model/inviteInfo";
import type { InviteKnock } from "@/api/gen/model/inviteKnock";
import type { InviteList } from "@/api/gen/model/inviteList";
import type { SessionRow } from "@/api/gen/model/sessionRow";
import type { SharedScreen } from "@/api/gen/model/sharedScreen";
import type { ConfirmOptions } from "@/components/dialogs";
import { apiErrorMessage } from "@/lib/errors";
import { m } from "@/paraglide/messages";
import { type AccessDraft, grantFields, PRESET_CONTROLLER } from "./access";

/** Which invite server the operator picked in the choice dialog; null while none is picked. */
export type ServerPick = "punktfunk" | "own" | null;

/** The `invite_server` value a pick stands for, or null while there is nothing to save. */
export const chosenServer = (
	pick: ServerPick,
	address: string,
	punktfunkServer: string,
): string | null => {
	if (pick === "punktfunk") return punktfunkServer;
	return (pick === "own" && address.trim()) || null;
};

const refetchInvites = (qc: QueryClient) =>
	qc.invalidateQueries({ queryKey: getListInvitesQueryKey() });

/** Resolves once the list was read again, so the sheet sees the server the host now has. */
export async function saveInviteServer(
	qc: QueryClient,
	server: string,
): Promise<void> {
	const next = await patchHostSettings({ invite_server: server });
	qc.setQueryData(getGetHostSettingsQueryKey(), next);
	await refetchInvites(qc);
}

export const HOUR = 3600;
export const DAY = 24 * HOUR;
export const WEEK = 7 * DAY;

export const INVITE_ACCESS: AccessDraft = {
	grants: PRESET_CONTROLLER,
	expiry: "invite",
	customHours: 4,
};

/**
 * The create call's body. Without any duration field the host ends access with the invite, so
 * access that never expires has to say `until_invite_ends: false`.
 */
export const inviteBody = (
	draft: AccessDraft,
	sharesScreen: boolean,
	lifetime: number,
): CreateInvite => ({
	lifetime_secs: lifetime,
	shares_screen: sharesScreen,
	...grantFields(draft, true),
	until_invite_ends: draft.expiry === "invite",
});

export async function makeInvite(
	qc: QueryClient,
	body: CreateInvite,
	password: string,
): Promise<InviteInfo> {
	// The console's server reads the password from the body and strips it.
	const made = await createInvite({ ...body, password } as CreateInvite);
	// Listed at once: an invite that is missing from the list has ended.
	qc.setQueryData<InviteList>(
		getListInvitesQueryKey(),
		(list) =>
			list && {
				...list,
				invites: [...list.invites.filter((i) => i.id !== made.id), made],
			},
	);
	void refetchInvites(qc);
	return made;
}

/** Lets a waiting device in or turns it away, and resolves once the list was read again. */
export async function answerKnock(
	qc: QueryClient,
	answer: { invite: string; knock: string; approve: boolean },
): Promise<void> {
	const send = answer.approve ? approveInviteKnock : denyInviteKnock;
	try {
		await send(answer.invite, answer.knock);
	} finally {
		await refetchInvites(qc);
	}
}

/** A device that waits for the operator's answer, with the invite it came through. */
export interface Ask {
	invite: InviteInfo;
	knock: InviteKnock;
}

/** A device the operator let in. `device` is absent until it connected for the first time. */
export interface Guest {
	invite: InviteInfo;
	name: string;
	device?: InviteDevice;
}

/** The access a device gets that is let in through `invite` now, as the host works it out. */
export const givenAccess = (invite: InviteInfo, nowUnix: number) => ({
	grants: invite.grants,
	expiresUnix: invite.until_invite_ends
		? invite.expires_unix
		: invite.access_secs == null
			? null
			: nowUnix + invite.access_secs,
	untilDisconnect: invite.until_disconnect,
});

/** The request the operator approved. A device can come through two invites with one code. */
export interface Approved {
	invite: string;
	code: string;
}

export type InviteStep =
	| { at: "approve"; asks: Ask[] }
	| { at: "connected"; guest: Guest };

/**
 * Where the open invites stand: a device that asks comes first, then the one the operator approved.
 * Null while nobody asks and nobody was let in, or when an approved device let its time to connect
 * run out. `later` holds the ids of requests that were put off.
 */
export function inviteStep(
	invites: InviteInfo[],
	approved: Approved | null,
	later: readonly string[] = [],
): InviteStep | null {
	const asks = invites.flatMap((invite) =>
		invite.knocks
			.filter((k) => k.state === "waiting" && !later.includes(k.id))
			.map((knock) => ({ invite, knock })),
	);
	if (asks.length > 0) return { at: "approve", asks };
	const invite = invites.find((i) => i.id === approved?.invite);
	const knock = invite?.knocks.find((k) => k.code === approved?.code);
	// The request leaves the list as the device connects. Until then a device with the same code is
	// the same one from an earlier visit.
	const device = knock
		? undefined
		: invite?.devices.find((d) => d.code === approved?.code);
	const name = device?.name ?? knock?.name;
	return invite && name !== undefined
		? { at: "connected", guest: { invite, name, device } }
		: null;
}

/** `later` with every request of `asks` added, and the ones no device waits on dropped. */
export const putOff = (
	invites: InviteInfo[],
	later: readonly string[],
	asks: Ask[],
): string[] => {
	const open = new Set(invites.flatMap((i) => i.knocks.map((k) => k.id)));
	return [
		...new Set([
			...later.filter((id) => open.has(id)),
			...asks.map((a) => a.knock.id),
		]),
	];
};

/** What a friend invited to the operator's screen would get if they connected now. */
export const seesNow = ({ kind, label }: SharedScreen): string => {
	switch (kind) {
		case "stream":
			return label
				? m.invite_now_stream({ device: label })
				: m.invite_now_stream_unnamed();
		case "monitor":
			return m.invite_now_monitor();
		case "new":
			return m.invite_now_new();
	}
};

/** What a connected device sees. A session that joined one of a monitor names the monitor too. */
export const guestSees = (
	device: string,
	session: SessionRow | undefined,
): string => {
	if (!session) return m.invite_connected({ device });
	if (session.monitor) return m.invite_connected_monitor({ device });
	if (session.join) return m.invite_connected_stream({ device });
	return m.invite_connected_own({ device });
};

/** Whether the operator runs the invite server, rather than Punktfunk. */
export const isOwnServer = (list: InviteList): boolean =>
	list.server != null && list.server !== list.punktfunk_server;

/** What Copy link copies: the web page for Punktfunk's server, the app's link for an own one. */
export const linkToShare = (invite: InviteInfo, own: boolean): string =>
	own ? invite.link : invite.web_link;

/** The host still lists an invite past its end while a device it let in plays. */
export const hasEnded = (invite: InviteInfo, nowUnix: number): boolean =>
	invite.expires_unix <= nowUnix;

/** How an invite stands, in words; `warn` when its link does not work and should. */
export const inviteStatus = (
	invite: InviteInfo,
	own: boolean,
	nowUnix: number,
): { text: string; warn: boolean } => {
	if (hasEnded(invite, nowUnix))
		return { text: m.invite_state_ended(), warn: false };
	switch (invite.state) {
		case "connecting":
			return { text: m.invite_state_connecting(), warn: false };
		case "registered":
			return { text: m.invite_state_ready(), warn: false };
		case "no_answer":
			return {
				text: own ? m.invite_state_no_answer_own() : m.invite_state_no_answer(),
				warn: true,
			};
		case "host_outdated":
			return { text: m.invite_state_host_outdated(), warn: true };
		case "server_outdated":
			return {
				text: own
					? m.invite_state_server_outdated_own()
					: m.invite_state_server_outdated(),
				warn: true,
			};
	}
};

/** A host without a server still offers an invite: the sheet opens with the choice of one. */
export const isUnavailable = (list: InviteList): boolean =>
	list.unavailable != null && list.unavailable.code !== "invite_no_server";

export const closeInviteAsk = (): ConfirmOptions => ({
	title: m.invite_close_title(),
	description: m.invite_close_body(),
	confirmLabel: m.common_close(),
	destructive: true,
});

export const changeServerAsk = (): ConfirmOptions => ({
	title: m.setting_invite_server_change_title(),
	description: m.setting_invite_server_change_body(),
	confirmLabel: m.common_change(),
	destructive: true,
});

/** Whether a new invite server would end an invite. A host that can't list any holds none. */
export const hasOpenInvites = (qc: QueryClient): Promise<boolean> =>
	qc.fetchQuery({ ...getListInvitesQueryOptions(), staleTime: 0 }).then(
		(list) => list.invites.length > 0,
		() => false,
	);

/** The server's sentence for a refused call, else `fallback`. */
export const refusalText = (e: unknown, fallback: string): string =>
	(e instanceof ApiError && apiErrorMessage(e)) || fallback;
