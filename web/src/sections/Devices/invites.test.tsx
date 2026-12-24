// Friend invites: the choice of a server, the sheet's defaults, the link that is copied, a device
// that asks to join, and the questions before invites end.
import { afterEach, expect, test } from "bun:test";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { FC } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ApiError } from "@/api/fetcher";
import { getListInvitesQueryKey } from "@/api/gen/invites/invites";
import type { InviteInfo } from "@/api/gen/model/inviteInfo";
import type { InviteKnock } from "@/api/gen/model/inviteKnock";
import type { InviteList } from "@/api/gen/model/inviteList";
import { DialogsProvider } from "@/components/dialogs";
import { baseLocale, overwriteGetLocale } from "@/paraglide/runtime";
import { type AccessDraft, PRESET_CONTROLLER, PRESET_VIEW } from "./access";
import { InviteForm, InviteReady, ServerChoice } from "./InviteSheet";
import {
	answerKnock,
	changeServerAsk,
	chosenServer,
	closeInviteAsk,
	DAY,
	HOUR,
	hasOpenInvites,
	INVITE_ACCESS,
	inviteBody,
	inviteStatus,
	isOwnServer,
	linkToShare,
	makeInvite,
	refusalText,
	saveInviteServer,
} from "./invites";
import { InviteRow, KnockRow, useInvites } from "./OpenInvites";

overwriteGetLocale(() => baseLocale);

const PUNKTFUNK = "invite.punktfunk.example";
const OWN = "invite.example.org:9770";
const NOW = 1_700_000_000;

const invite = (more: Partial<InviteInfo> = {}): InviteInfo => ({
	id: "5f0c9a1e",
	link: "punktfunk://invite/CODE?server=x",
	web_link: "https://punktfunk.example/invite#CODE?server=x",
	created_unix: NOW,
	expires_unix: NOW + DAY,
	state: "registered",
	grants: PRESET_CONTROLLER,
	access_level: "controller",
	until_disconnect: false,
	until_invite_ends: true,
	shares_screen: true,
	knocks: [],
	devices: [],
	...more,
});
const knock = (more: Partial<InviteKnock> = {}): InviteKnock => ({
	id: "9b2c",
	name: "Tom's Deck",
	platform: "linux",
	code: "4F2A 91C3 07BE D512",
	state: "waiting",
	first_unix: NOW,
	...more,
});
const list = (more: Partial<InviteList> = {}): InviteList => ({
	server: PUNKTFUNK,
	punktfunk_server: PUNKTFUNK,
	invites: [],
	...more,
});
const refusal = (code: string) => ({ error: code, code });

const realFetch = globalThis.fetch;
afterEach(() => {
	globalThis.fetch = realFetch;
});

/** Each call with its body, answered with `status`. */
function answer(status: number, body?: unknown): [string, unknown][] {
	const calls: [string, unknown][] = [];
	globalThis.fetch = (async (
		url: string | URL | Request,
		init?: RequestInit,
	) => {
		const sent = typeof init?.body === "string" ? JSON.parse(init.body) : null;
		calls.push([`${init?.method ?? "GET"} ${String(url)}`, sent]);
		return new Response(body === undefined ? null : JSON.stringify(body), {
			status,
		});
	}) as typeof fetch;
	return calls;
}

/** The attributes of the button that reads `label`. */
const button = (html: string, label: string): string => {
	const end = html.indexOf(`${label}</button>`);
	expect(end).toBeGreaterThan(-1);
	return html.slice(html.lastIndexOf("<button", end), end);
};
const isOff = (html: string, label: string) =>
	button(html, label).includes('disabled=""');

test("the choice preselects nothing, explains itself and calls no server", () => {
	const calls = answer(200, {});
	const html = renderToStaticMarkup(
		<ServerChoice
			punktfunkServer={PUNKTFUNK}
			onChoose={() => {}}
			onCancel={() => {}}
			isPending={false}
			error={null}
		/>,
	);
	expect(html.match(/type="radio"/g)).toHaveLength(2);
	expect(html).not.toContain('checked=""');
	expect(isOff(html, "Next")).toBe(true);
	expect(html).toContain("No stream passes through it.");
	expect(html).toMatch(
		/href="https:\/\/punktfunk\.unom\.io\/legal\/privacy" target="_blank"/,
	);
	expect(html).toContain("/docs/run-an-invite-server");
	expect(calls).toEqual([]);
});

test("only a pick gives a server, and an own one needs its address", () => {
	expect(chosenServer(null, OWN, PUNKTFUNK)).toBeNull();
	expect(chosenServer("own", "  ", PUNKTFUNK)).toBeNull();
	expect(chosenServer("own", ` ${OWN} `, PUNKTFUNK)).toBe(OWN);
	expect(chosenServer("punktfunk", OWN, PUNKTFUNK)).toBe(PUNKTFUNK);
});

test("each choice writes the setting on this host and nowhere else", async () => {
	for (const server of [PUNKTFUNK, OWN]) {
		const calls = answer(200, { settings: [] });
		await saveInviteServer(new QueryClient(), server);
		expect(calls).toEqual([
			["PATCH /api/v1/host/settings", { invite_server: server }],
		]);
	}
});

test("the sheet starts at a day, Controller only, on the operator's screen", () => {
	const html = renderToStaticMarkup(
		<InviteForm
			onCreate={() => {}}
			onCancel={() => {}}
			isPending={false}
			failure={null}
			error={null}
		/>,
	);
	const pressed = (label: string) =>
		button(html, label).includes('aria-pressed="true"');
	expect(["1 hour", "24 hours", "7 days"].map(pressed)).toEqual([
		false,
		true,
		false,
	]);
	expect(["My screen", "A screen of their own"].map(pressed)).toEqual([
		true,
		false,
	]);
	expect(html).toContain(
		"/docs/friends-over-the-internet#what-your-friend-sees",
	);
	expect(isOff(html, "Create invite")).toBe(true);
});

test("every access is sent whole, with one end or none", () => {
	const draft = { ...INVITE_ACCESS, grants: PRESET_VIEW };
	const sent = (expiry: AccessDraft["expiry"], shares = true) =>
		inviteBody({ ...draft, expiry }, shares, DAY);
	const whole = {
		lifetime_secs: DAY,
		shares_screen: true,
		grants: PRESET_VIEW,
		until_disconnect: false,
		until_invite_ends: false,
	};
	expect(sent("invite")).toEqual({ ...whole, until_invite_ends: true });
	expect(sent("session")).toEqual({ ...whole, until_disconnect: true });
	expect(sent("4h")).toEqual({ ...whole, expires_in_secs: 4 * HOUR });
	// The host ends access with the invite when it hears nothing, so "Never" is said.
	expect(sent("forever")).toEqual(whole);
	expect(sent("forever", false).shares_screen).toBe(false);
});

test("making an invite carries the console password", async () => {
	const calls = answer(201, invite());
	const made = await makeInvite(
		new QueryClient(),
		inviteBody(INVITE_ACCESS, true, DAY),
		"pw",
	);
	expect(made.id).toBe("5f0c9a1e");
	expect(calls).toEqual([
		[
			"POST /api/v1/invites",
			{
				lifetime_secs: DAY,
				shares_screen: true,
				grants: PRESET_CONTROLLER,
				until_disconnect: false,
				until_invite_ends: true,
				password: "pw",
			},
		],
	]);
});

test("Punktfunk's server shares the web link, an own one the app's", () => {
	const it = invite();
	expect(linkToShare(it, isOwnServer(list()))).toBe(it.web_link);
	expect(linkToShare(it, isOwnServer(list({ server: OWN })))).toBe(it.link);
	const ready = (own: boolean) =>
		renderToStaticMarkup(
			<InviteReady invite={it} own={own} onDone={() => {}} />,
		);
	expect(ready(false)).toContain(it.web_link);
	expect(ready(false)).not.toContain(it.link);
	expect(ready(true).indexOf(it.link)).toBeLessThan(
		ready(true).indexOf(it.web_link),
	);
	expect(ready(true)).toContain("opens a page on the Punktfunk website");
	expect(ready(true).match(/Copy link/g)).toHaveLength(2);
});

test("a device that asks shows its code, and its name stays text", () => {
	const row = (k: InviteKnock) =>
		renderToStaticMarkup(
			<KnockRow knock={k} busy={false} onAnswer={() => {}} />,
		);
	const html = row(knock({ name: "<img src=x>" }));
	expect(html).toContain("&lt;img src=x&gt;");
	expect(html).not.toContain("<img");
	expect(html).toContain("Linux");
	expect(html).toContain("4F2A 91C3 07BE D512");
	expect(html.indexOf("Compare this device code")).toBeLessThan(
		html.indexOf("4F2A"),
	);
	expect(html).toContain("Approve</button>");
	const approved = row(knock({ state: "approved" }));
	expect(approved).not.toContain("Approve</button>");
	expect(approved).toContain("Deny</button>");
});

test("Approve and Deny each make one call without a password", async () => {
	const asked = { invite: "5f0c9a1e", knock: "9b2c" };
	const at = "POST /api/v1/invites/5f0c9a1e/knocks/9b2c";
	const calls = answer(204);
	await answerKnock(new QueryClient(), { ...asked, approve: true });
	await answerKnock(new QueryClient(), { ...asked, approve: false });
	expect(calls).toEqual([
		[`${at}/approve`, null],
		[`${at}/deny`, null],
	]);
	answer(404, refusal("invite_knock_gone"));
	const failed = await answerKnock(new QueryClient(), {
		...asked,
		approve: true,
	}).catch((e) => e);
	expect(failed).toBeInstanceOf(ApiError);
	expect(refusalText(failed, "")).toContain("isn't asking to join any more");
});

test("a row says how long, who joined, and whose server is silent", () => {
	const row = (it: InviteInfo, own = false) =>
		renderToStaticMarkup(
			<InviteRow
				invite={it}
				own={own}
				nowUnix={NOW}
				busy={false}
				answering={null}
				onAnswer={() => {}}
				onClose={() => {}}
			/>,
		);
	const joined = row(
		invite({
			devices: [
				{ name: "Deck", fingerprint: "aa", code: "", admitted_unix: NOW },
				{ name: "Pixel", fingerprint: "bb", code: "", admitted_unix: NOW },
			],
		}),
	);
	expect(joined).toContain("24 h left");
	expect(joined).toContain("Joined: Deck, Pixel");
	expect(joined).toContain("Sees your screen");
	expect(row(invite({ shares_screen: false }))).toContain(
		"Gets a separate screen",
	);
	const ended = row(invite({ expires_unix: NOW }));
	expect(ended).toContain("Ended");
	expect(ended).not.toContain("Copy link");
	const silent = invite({ state: "no_answer" });
	expect(inviteStatus(silent, false, NOW).text).toContain("this host");
	expect(inviteStatus(silent, true, NOW).text).toContain("your invite server");
});

const Header: FC = () => {
	const { button, note } = useInvites();
	return (
		<>
			{button}
			{note}
		</>
	);
};
const header = (data?: InviteList) => {
	const qc = new QueryClient();
	if (data) qc.setQueryData(getListInvitesQueryKey(), data);
	return renderToStaticMarkup(
		<QueryClientProvider client={qc}>
			<DialogsProvider>
				<Header />
			</DialogsProvider>
		</QueryClientProvider>,
	);
};

test("the button is off with its reason, and on when only a server is missing", () => {
	const label = "Invite a friend";
	for (const [code, reason] of [
		["invite_pairing_off", "lets devices in without pairing"],
		["invite_seats", "host that has seats"],
	] as const) {
		const html = header(list({ unavailable: refusal(code) }));
		expect(isOff(html, label)).toBe(true);
		expect(html).toContain(reason);
	}
	const unchosen = header(
		list({ server: null, unavailable: refusal("invite_no_server") }),
	);
	expect(isOff(unchosen, label)).toBe(false);
	expect(unchosen).not.toContain("invite-unavailable");
	expect(isOff(header(list()), label)).toBe(false);
});

test("Close and a server change say what ends", () => {
	expect(closeInviteAsk().title).toBe("Close this invite?");
	for (const ask of [closeInviteAsk(), changeServerAsk()]) {
		expect(ask.description).toContain("stay connected and can't rejoin.");
		expect(ask.destructive).toBe(true);
	}
	expect(changeServerAsk().description).toContain("Your open invites end");
});

test("a server change asks only while the host has an invite", async () => {
	answer(200, list({ invites: [invite()] }));
	expect(await hasOpenInvites(new QueryClient())).toBe(true);
	answer(200, list());
	expect(await hasOpenInvites(new QueryClient())).toBe(false);
	answer(503, { error: "this host keeps no invites" });
	expect(await hasOpenInvites(new QueryClient())).toBe(false);
});
