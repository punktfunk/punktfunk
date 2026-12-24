// Redeems the management-token HMAC ticket a local launcher minted, so opening the console from
// the desktop lands logged in. The ticket reaches the browser inside a 0600 file, never in argv.
import {
	createError,
	defineEventHandler,
	getQuery,
	sendRedirect,
	useSession,
} from "h3";
import { type SessionData, sessionConfig, sessionEpoch } from "../../util/auth";
import { ownerHandoffKeys, verifyHandoff } from "../../util/handoff";
import { mgmtToken } from "../../util/mgmt";
import { safeNextPath } from "../../util/paths";
import { endSession } from "../../util/person";

/** Tickets already redeemed, so a captured one cannot be replayed inside its TTL. Process-lifetime
 * on purpose: a console restart invalidates everything outstanding, which fails closed. Entries
 * older than the TTL are swept on each call, so it cannot grow without bound. */
const redeemed = new Map<string, number>();

export default defineEventHandler(async (event) => {
	const key = mgmtToken();
	if (!key) {
		// Without the token the console can verify nothing — and it also cannot reach the host at
		// all, so there is nothing behind this door worth opening.
		throw createError({
			statusCode: 503,
			statusMessage: "handoff not configured",
		});
	}

	// On a door the owner's own host signs too: its `ctl console-url` holds that host's token.
	const verdict = await verifyHandoff(
		String(getQuery(event).t ?? ""),
		[key, ...ownerHandoffKeys()],
		redeemed,
	);
	if (!verdict.ok) {
		// One status for every rejection. Telling a caller *which* way their ticket was wrong is
		// free information for someone probing, and the operator's own ticket never fails.
		throw createError({
			statusCode: 401,
			statusMessage: "invalid handoff ticket",
		});
	}

	const session = await useSession<SessionData>(event, sessionConfig());
	await session.update({ authenticated: true, epoch: sessionEpoch() });
	// The operator signed in: a person's console in this browser ends rather than outranking them.
	await endSession(event);
	// Land on the console proper rather than returning JSON: a browser the desktop just launched is
	// behind this request, and the person driving it wants the page.
	const { next } = getQuery(event);
	const page = safeNextPath(typeof next === "string" ? next : undefined);
	return sendRedirect(event, page, 302);
});
