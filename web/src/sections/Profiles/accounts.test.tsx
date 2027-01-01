// When **Launcher accounts** shows in the edit dialog, and what a card says about whose a game is.
import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { OperatorGameEntry } from "@/api/gen/model/operatorGameEntry";
import type { SourceAccounts } from "@/api/gen/model/sourceAccounts";
import { baseLocale, overwriteGetLocale } from "@/paraglide/runtime";
import { AccountBadge } from "../Library/GameCard";
import { AccountsView } from "./accounts";

overwriteGetLocale(() => baseLocale);

const ANN = { id: "1", name: "Ann" };
const BEN = { id: "2", name: "Ben" };
const steam = (more: Partial<SourceAccounts> = {}): SourceAccounts => ({
	source: "steam",
	label: "Steam",
	accounts: [ANN, BEN],
	chosen: [],
	...more,
});
const noop = () => {};
const view = (sources: SourceAccounts[], error: string | null = null) =>
	renderToStaticMarkup(
		<AccountsView
			sources={sources}
			error={error}
			onRetry={noop}
			busy={false}
			onChoose={noop}
		/>,
	);
/** The labels in order, each with whether its box is ticked. */
const boxes = (html: string) =>
	html
		.split("<label")
		.slice(1)
		.map((row) => [
			row.match(/truncate">([^<]+)</)?.[1],
			row.includes('aria-checked="true"'),
		]);

test("a launcher with one account asks nothing", () => {
	expect(view([steam({ accounts: [ANN] })])).toBe("");
	expect(view([])).toBe("");
	expect(view([], "No answer")).toContain("No answer");
});

test("no pick is every account, and a pick unticks it", () => {
	expect(boxes(view([steam()]))).toEqual([
		["All accounts", true],
		["Ann", false],
		["Ben", false],
	]);
	expect(boxes(view([steam({ chosen: ["2"] })]))).toEqual([
		["All accounts", false],
		["Ann", false],
		["Ben", true],
	]);
});

test("a card names the accounts and says when the game is left out", () => {
	const badge = (more: Partial<OperatorGameEntry>) =>
		renderToStaticMarkup(
			<AccountBadge game={{ id: "a", title: "a", ...more } as never} />,
		);
	expect(badge({})).toBe("");
	expect(badge({ accounts: ["Ann"] })).toContain("Belongs to Ann");
	expect(badge({ accounts: ["Ann"], by_account: "other" })).toContain(
		"Not shown: belongs to Ann",
	);
	expect(badge({ by_account: "hidden" })).toContain("Hidden in launcher");
});
