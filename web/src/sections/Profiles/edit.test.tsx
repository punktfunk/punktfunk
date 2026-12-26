// What **Edit profile** sends, and when the page marks the default profile.
import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { ProfileAdmin } from "@/api/gen/model/profileAdmin";
import { baseLocale, overwriteGetLocale } from "@/paraglide/runtime";
import { ProfilesView, profileChange } from "./view";

overwriteGetLocale(() => baseLocale);

const profile = (
	id: string,
	more: Partial<ProfileAdmin> = {},
): ProfileAdmin => ({
	id,
	display_name: id,
	accent: "#3b82f6",
	owner: false,
	home: "desktop",
	last_used_unix: 0,
	default: false,
	...more,
});
const KID = profile("Kid");
const same = { name: "Kid", accent: "#3b82f6", home: "desktop" } as const;

test("an edit sends only what changed", () => {
	expect(profileChange(KID, { ...same, name: " Kid " })).toBeNull();
	expect(profileChange(KID, { ...same, name: "Leon" })).toEqual({
		display_name: "Leon",
	});
	expect(
		profileChange(KID, { ...same, accent: "#22c55e", home: "bigpicture" }),
	).toEqual({ accent: "#22c55e", home: "bigpicture" });
});

test("a profile with no colour sends none until one is picked", () => {
	const plain = profile("Kid", { accent: null });
	expect(profileChange(plain, { ...same, accent: "" })).toBeNull();
	expect(profileChange(plain, same)).toEqual({ accent: "#3b82f6" });
});

const noop = () => {};
const badges = (data: ProfileAdmin[]) =>
	renderToStaticMarkup(
		<ProfilesView
			profiles={{ data, isLoading: false, error: null }}
			onAdd={noop}
			onRename={noop}
			onPicture={noop}
			onRemovePicture={noop}
			onRemove={noop}
			busyId={null}
		/>,
	).split(">Default<").length - 1;

test("the default is marked among several profiles, where the host names it", () => {
	const owner = profile("Enrico", { owner: true, default: true });
	expect(badges([owner, KID])).toBe(1);
	expect(badges([owner])).toBe(0);
	// An older host leaves the field out.
	const older = [owner, KID].map(
		({ default: _, ...p }) => p as unknown as ProfileAdmin,
	);
	expect(badges(older)).toBe(0);
});
