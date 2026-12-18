// PUT /api/v1/profiles/prefix-games/{appid} — giving the seats a game from the owner's own Proton
// prefix lets every seat read that game's folder, so it asks for the console password
// (util/confirm.ts). Taking it back only narrows and does not. Wins over the catch-all and the
// `[id]` route by h3 route specificity.
import { defineEventHandler, getRouterParam } from "h3";
import type { PrefixGameChange } from "../../../../../../src/api/gen/model";
import { confirmWhen, type When } from "../../../../../util/confirm";
import { type AllFields, forwardJson } from "../../../../../util/forward";

export const when: When = ({ body }) => body.shared === true;

export default defineEventHandler(async (event) => {
	const appid = getRouterParam(event, "appid") ?? "";
	const body = await confirmWhen<PrefixGameChange>(event, when);
	const upstream = {
		shared: body.shared === true,
	} satisfies AllFields<PrefixGameChange>;
	return forwardJson(
		event,
		`/api/v1/profiles/prefix-games/${encodeURIComponent(appid)}`,
		"PUT",
		upstream,
	);
});
