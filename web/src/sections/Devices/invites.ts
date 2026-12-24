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
import type { InviteInfo } from "@/api/gen/model/inviteInfo";
import type { InviteList } from "@/api/gen/model/inviteList";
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
 * The host ties access to the invite's end only for its default access, Controller only. Any
 * other level falls back to the shortest expiry the picker has.
 */
export const settleAccess = (draft: AccessDraft): AccessDraft =>
	draft.expiry === "invite" && draft.grants !== PRESET_CONTROLLER
		? { ...draft, expiry: "session" }
		: draft;

/** The create call's body. With no access field the host gives its default access. */
export const inviteBody = (
	draft: AccessDraft,
	lifetime: number,
): CreateInvite => ({
	lifetime_secs: lifetime,
	...(draft.expiry === "invite" ? {} : grantFields(draft, true)),
});

export async function makeInvite(
	qc: QueryClient,
	body: CreateInvite,
	password: string,
): Promise<InviteInfo> {
	// The console's server reads the password from the body and strips it.
	const made = await createInvite({ ...body, password } as CreateInvite);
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
	}
};

/** A host without a server still offers the button: it opens the choice of one. */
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
