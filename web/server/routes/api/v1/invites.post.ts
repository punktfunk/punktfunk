// POST /api/v1/invites — an invite's link lets a device outside this network ask to be let in, and
// it names the access that device gets. So making one asks for the console password again, like
// arming a pairing window (native/pair/arm.post.ts). Closing one only narrows and asks nothing.
//
// Wins over the `/api/**` catch-all by h3 route specificity.
import { defineEventHandler, readBody } from "h3";
import type { CreateInvite } from "../../../../src/api/gen/model";
import { confirmPassword } from "../../../util/confirm";
import { type AllFields, forwardJson } from "../../../util/forward";

export default defineEventHandler(async (event) => {
	const body = await readBody<CreateInvite & { password?: string }>(event);
	await confirmPassword(event, body?.password);
	// Rebuilt from the contract's own fields, so the password never goes upstream.
	const upstream = {
		lifetime_secs: body?.lifetime_secs,
		grants: body?.grants,
		expires_in_secs: body?.expires_in_secs,
		until_disconnect: body?.until_disconnect,
		until_invite_ends: body?.until_invite_ends,
		shares_screen: body?.shares_screen,
	} satisfies AllFields<CreateInvite>;
	return forwardJson(event, "/api/v1/invites", "POST", upstream);
});
