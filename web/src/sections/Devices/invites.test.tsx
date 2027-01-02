// Friend invites: the choice of a server, the sheet's defaults, the steps from the link to a device
// that plays, the request dialog, and the questions before invites end.
import { afterEach, expect, test } from "bun:test";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { FC } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ApiError } from "@/api/fetcher";
import { getListInvitesQueryKey } from "@/api/gen/invites/invites";
import type { InviteDevice } from "@/api/gen/model/inviteDevice";
import type { InviteInfo } from "@/api/gen/model/inviteInfo";
import type { InviteKnock } from "@/api/gen/model/inviteKnock";
import type { InviteList } from "@/api/gen/model/inviteList";
import type { SessionRow } from "@/api/gen/model/sessionRow";
import { DialogsProvider } from "@/components/dialogs";
import { Dialog } from "@/components/ui/dialog";
import { baseLocale, overwriteGetLocale } from "@/paraglide/runtime";
import { Route } from "@/routes/devices";
import { type AccessDraft, PRESET_CONTROLLER, PRESET_VIEW } from "./access";
import { InviteFlow } from "./InviteFlow";
import { InviteForm, SendView, ServerChoice } from "./InviteSheet";
import { GuestView, RequestView } from "./InviteViews";
import {
	answerKnock,
	changeServerAsk,
	chosenServer,
	closeInviteAsk,
	DAY,
	givenAccess,
	guestSees,
	HOUR,
	hasOpenInvites,
	INVITE_ACCESS,
	inviteBody,
	inviteStatus,
	inviteStep,
	isOwnServer,
	linkToShare,
	makeInvite,
	putOff,
	refusalText,
	saveInviteServer,
	seesNow,
} from "./invites";
import { InviteRow, KnockRow, useInvites } from "./OpenInvites";
import { sessionOf } from "./pairedRows";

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
	grants: PRESET_CONTROLLER,
	shares_screen: true,
	first_unix: NOW,
	...more,
});
const device = (more: Partial<InviteDevice> = {}): InviteDevice => ({
	name: "Tom's Deck",
	fingerprint: "ab".repeat(32),
	code: "4F2A 91C3 07BE D512",
	admitted_unix: NOW,
	connected: false,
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

const form = (changing: boolean) =>
	renderToStaticMarkup(
		<InviteForm
			onCreate={() => {}}
			onCancel={() => {}}
			isPending={false}
			failure={null}
			error={null}
			changing={changing}
		/>,
	);

test("the form sums the defaults up and shows no control", () => {
	const html = form(false);
	for (const fact of ["Controller only", "Sees your screen", "24 hours"])
		expect(html).toContain(fact);
	expect(html).not.toContain("aria-pressed");
	expect(html).not.toContain("Access level");
	expect(isOff(html, "Change")).toBe(false);
	expect(html).toContain("Console password");
	expect(isOff(html, "Create invite")).toBe(true);
});

test("Change shows the controls, on a day and the operator's screen", () => {
	const html = form(true);
	expect(html).toContain("Access level");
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

const send = (
	it: InviteInfo,
	more: Partial<Parameters<typeof SendView>[0]> = {},
) =>
	renderToStaticMarkup(
		<Dialog>
			<SendView
				invite={it}
				own={false}
				status={inviteStatus(it, false, NOW)}
				sees={null}
				onDone={() => {}}
				{...more}
			/>
		</Dialog>,
	);

test("Punktfunk's server shares the web link, an own one the app's", () => {
	const it = invite();
	expect(linkToShare(it, isOwnServer(list()))).toBe(it.web_link);
	expect(linkToShare(it, isOwnServer(list({ server: OWN })))).toBe(it.link);
	const ready = (own: boolean) => send(it, { own });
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
				device({ name: "Deck", fingerprint: "aa" }),
				device({ name: "Pixel", fingerprint: "bb" }),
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
	const older = invite({ state: "server_outdated" });
	expect(inviteStatus(older, true, NOW).text).toContain("Update your invite");
	expect(inviteStatus(older, false, NOW).text).toContain("later");
	const host = inviteStatus(invite({ state: "host_outdated" }), false, NOW);
	expect(host).toMatchObject({ warn: true });
	expect(host.text).toContain("Update this host");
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
				<InviteFlow>
					<Header />
				</InviteFlow>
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

test("the steps go from the link to the request, the approval and the connection", () => {
	const approved = { invite: "5f0c9a1e", code: knock().code };
	expect(inviteStep([invite()], null)).toBeNull();
	const asks = inviteStep([invite({ knocks: [knock()] })], null);
	expect(asks).toMatchObject({ at: "approve", asks: [{ knock: knock() }] });

	// Approve is pressed before the host's list says so.
	const waiting = invite({ knocks: [knock({ state: "approved" })] });
	expect(inviteStep([waiting], null)).toBeNull();
	expect(inviteStep([waiting], approved)).toMatchObject({
		at: "connected",
		guest: { name: "Tom's Deck", device: undefined },
	});
	const here = invite({ devices: [device({ connected: true })] });
	expect(inviteStep([here], approved)).toMatchObject({
		guest: { device: { connected: true } },
	});

	// Approved again after an earlier visit: it isn't here until this request is through.
	const again = { ...here, knocks: waiting.knocks };
	expect(inviteStep([again], approved)).toMatchObject({
		guest: { device: undefined },
	});

	// A device that never connected leaves the list: back to the link.
	expect(inviteStep([invite()], approved)).toBeNull();
	// Another device that asks comes before the one that was let in.
	const more = { ...here, knocks: [knock({ id: "c0de", code: "0000" })] };
	expect(inviteStep([more], approved)?.at).toBe("approve");
	// The same code let in by another invite is not this approval.
	expect(inviteStep([{ ...here, id: "other" }], approved)).toBeNull();
});

test("Later hides that one request, and a new one opens the dialog again", () => {
	const one = invite({ knocks: [knock()] });
	const asked = inviteStep([one], null);
	const later = putOff([one], [], asked?.at === "approve" ? asked.asks : []);
	expect(later).toEqual(["9b2c"]);
	expect(inviteStep([one], null, later)).toBeNull();
	const two = invite({ knocks: [knock(), knock({ id: "c0de" })] });
	expect(inviteStep([two], null, later)).toMatchObject({
		asks: [{ knock: { id: "c0de" } }],
	});
	// A request that is gone is forgotten.
	expect(putOff([invite()], later, [])).toEqual([]);
});

test("the request shows each device, its code and what it gets", () => {
	const it = invite();
	const view = (knocks: InviteKnock[], answering: string | null = null) =>
		renderToStaticMarkup(
			<Dialog>
				<RequestView
					asks={knocks.map((k) => ({ invite: it, knock: k }))}
					answering={answering}
					onAnswer={() => {}}
					onLater={() => {}}
				/>
			</Dialog>,
		);
	const one = view([knock({ name: "<b>x</b>" })]);
	expect(one).toContain("&lt;b&gt;x&lt;/b&gt;");
	for (const text of [
		"A friend&#x27;s device asks to join",
		"Compare this device code",
		"Linux",
		"4F2A 91C3 07BE D512",
		"Controller only",
		"Sees your screen",
		"Later</button>",
	])
		expect(one).toContain(text);
	// A device paired by hand keeps what it has, whatever the invite gives.
	const own = view([knock({ grants: PRESET_VIEW, shares_screen: false })]);
	expect(own).toContain("View only");
	expect(own).toContain("Gets a separate screen");
	const two = view([knock(), knock({ id: "c0de", name: "iPad" })], "9b2c");
	expect(two).toContain("2 devices ask to join");
	expect(two.match(/Approve<\/button>/g)).toHaveLength(2);
	// Only the device whose answer is on its way is held.
	expect(two.match(/disabled=""/g)).toHaveLength(2);
});

test("the sheet says what the friend would see now", () => {
	expect(seesNow({ kind: "monitor", label: "Dell" })).toContain("your monitor");
	expect(seesNow({ kind: "stream", label: "TV" })).toContain("stream on TV");
	expect(seesNow({ kind: "stream", label: null })).toContain("your stream");
	expect(seesNow({ kind: "new", label: null })).toContain("empty screen");
	const html = send(invite(), { sees: "Right now: this" });
	expect(html).toContain("Right now: this");
	expect(html).toContain("Your friend can open the link");
});

test("a connected device is named with what it sees", () => {
	const session = (more: Partial<SessionRow>): SessionRow[] => [
		{
			id: 1,
			plane: "native",
			client: "ab".repeat(8),
			...more,
		} as SessionRow,
	];
	const sees = (more: Partial<SessionRow>) =>
		guestSees("Deck", sessionOf(session(more), device().fingerprint));
	expect(sees({ monitor: "DP-1", join: true })).toContain("sees your monitor");
	expect(sees({ monitor: null, join: true })).toContain("sees your stream");
	expect(sees({ join: false })).toContain("a screen of its own");
	expect(sees({ client: "cd".repeat(8) })).toBe("Deck is connected.");

	const view = (seen: string | null) =>
		renderToStaticMarkup(
			<Dialog>
				<GuestView
					name="Deck"
					sees={seen}
					onEditAccess={() => {}}
					onAnother={() => {}}
					onDone={() => {}}
				/>
			</Dialog>,
		);
	expect(view(null)).toContain("Waiting for the device to connect.");
	const here = view("Deck is connected.");
	expect(here).toContain("Your friend is here");
	for (const label of ["Edit access", "Invite another friend", "Done"])
		expect(isOff(here, label)).toBe(false);
});

test("a device on its way shows the access its invite gives", () => {
	const ends = (over: Partial<InviteInfo>) =>
		givenAccess(invite({ expires_unix: 9_000, ...over }), 1_000).expiresUnix;
	expect(ends({ until_invite_ends: true })).toBe(9_000);
	expect(ends({ until_invite_ends: false, access_secs: 60 })).toBe(1_060);
	expect(ends({ until_invite_ends: false, access_secs: null })).toBeNull();
});

test("the address opens a sheet by its flag alone", () => {
	const search = Route.options.validateSearch as (s: object) => object;
	expect(search({ invite: "" })).toEqual({ invite: true });
	expect(search({ invite: true, pair: true })).toEqual({
		invite: true,
		pair: true,
	});
	expect(search({ invite: "no", pair: "" })).toEqual({});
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
