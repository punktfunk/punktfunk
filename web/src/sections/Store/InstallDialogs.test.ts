// The facts the install dialog shows: only those the catalog has, the review as a plain day.
import { expect, test } from "bun:test";
import { baseLocale, overwriteGetLocale } from "@/paraglide/runtime";
import { entryFacts } from "./InstallDialogs";

overwriteGetLocale(() => baseLocale);

test("each fact the catalog has is one phrase, in order", () => {
	expect(
		entryFacts({
			license: "MIT OR Apache-2.0",
			min_host: "0.15.0",
			reviewed_at: "2026-07-20",
		}),
	).toEqual([
		"License: MIT OR Apache-2.0",
		"Needs Punktfunk 0.15.0 or newer",
		"Reviewed by unom on Jul 20, 2026",
	]);
});

test("an absent fact or an unreadable date is left out", () => {
	expect(entryFacts({})).toEqual([]);
	expect(
		entryFacts({ license: "MIT", min_host: null, reviewed_at: "soon" }),
	).toEqual(["License: MIT"]);
});
