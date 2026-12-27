// The settings search finds every row of the page: a plain setting, and the GPU and game rows
// that other planes serve.
import { expect, test } from "bun:test";
import type {
	GpuState,
	SessionSettings,
	SettingGroup,
	SettingState,
} from "@/api/gen/model";
import { baseLocale, overwriteGetLocale } from "@/paraglide/runtime";
import { gpuRowShown } from "../Host/GpuRow";
import { sessionGameFields } from "./SessionGameRows";
import { settingGroups } from "./view";

overwriteGetLocale(() => baseLocale);

const gpus = (n: number) =>
	({ gpus: Array.from({ length: n }, () => ({})) }) as unknown as GpuState;

test("the GPU row is found by its label or hint, and only where it renders", () => {
	expect(gpuRowShown(gpus(1), "")).toBe(true);
	expect(gpuRowShown(gpus(1), "gpus")).toBe(true);
	expect(gpuRowShown(gpus(1), "picks the best")).toBe(true);
	expect(gpuRowShown(gpus(1), "clipboard")).toBe(false);
	expect(gpuRowShown(gpus(0), "gpus")).toBe(false);
	expect(gpuRowShown(undefined, "gpus")).toBe(false);
});

test("a search narrows the game rows to the ones the host acts on and it finds", () => {
	const keep = { game_on_session_end: "keep" } as SessionSettings;
	const always = { game_on_session_end: "always" } as SessionSettings;
	const all = () => true;
	expect(sessionGameFields(keep, all, "")).toEqual([
		"session_on_game_exit",
		"game_on_session_end",
		"game_on_new_launch",
	]);
	expect(sessionGameFields(keep, all, "launch another")).toEqual([
		"game_on_new_launch",
	]);
	expect(sessionGameFields(keep, all, "reconnect window")).toEqual([]);
	expect(sessionGameFields(always, all, "reconnect window")).toEqual([
		"disconnect_grace_seconds",
	]);
	expect(
		sessionGameFields(
			keep,
			(f) => f !== "game_on_new_launch",
			"launch another",
		),
	).toEqual([]);
	expect(sessionGameFields(undefined, all, "")).toEqual([]);
});

test("a group whose only match is another plane's row still shows", () => {
	const row = (id: string, group: SettingGroup, advanced = false) =>
		({ id, group, advanced, env: `PF_${id}`, title: id }) as SettingState;
	const settings = [
		row("zz_session", "session"),
		row("zz_video", "video"),
		row("zz_deep", "video", true),
	];
	const shown = (q: string, extra: SettingGroup[], advanced = false) =>
		settingGroups(settings, q, advanced, extra).map((g) => [
			g.group,
			g.rows.map((r) => r.id),
		]);
	expect(shown("reconnect", ["session"])).toEqual([["session", []]]);
	expect(shown("reconnect", [])).toEqual([]);
	// A search reaches the advanced row that the plain page hides.
	expect(shown("zz_deep", [])).toEqual([["video", ["zz_deep"]]]);
	expect(shown("", [])).toEqual([
		["video", ["zz_video"]],
		["session", ["zz_session"]],
	]);
});
