import { expect, test } from "bun:test";
import { reportUrl } from "./report";

const host = (url: string) => new URL(url).searchParams.get("host");

test("the report names the host's version, system, compositor and encoding GPU", () => {
	const url = reportUrl(
		{ version: "0.49.0", os_name: "Fedora Linux 43 (KDE Plasma)" },
		[
			{ label: "Hyprland", default: false },
			{ label: "KWin", default: true },
		],
		{
			active: {
				id: "0",
				name: "RTX 4080",
				backend: "nvenc",
				sessions: 1,
				vendor: "nvidia",
			},
			selected: { id: "1", name: "Arc A380", source: "auto", vendor: "intel" },
		},
	);
	expect(
		url.startsWith("https://improve.unom.io/p/punktfunk/new?kind=bug&host="),
	).toBe(true);
	expect(host(url)).toBe(
		"Punktfunk 0.49.0 · Fedora Linux 43 (KDE Plasma) · KWin · RTX 4080 (nvenc)",
	);
});

test("with no stream the report names the GPU picked for the next one", () => {
	expect(
		host(
			reportUrl({ version: "0.49.0", os_name: "Windows" }, [], {
				active: null,
				selected: {
					id: "1",
					name: "Radeon 780M",
					source: "auto",
					vendor: "amd",
				},
			}),
		),
	).toBe("Punktfunk 0.49.0 · Windows · Radeon 780M");
});

test("before anything loads the report is the empty bug form", () => {
	expect(reportUrl()).toBe("https://improve.unom.io/p/punktfunk/new?kind=bug");
});

test("an encoder with no name falls back to the picked GPU; no default compositor names none", () => {
	expect(
		host(
			reportUrl(
				{ version: "0.49.0", os_name: "Arch Linux" },
				[{ label: "Hyprland", default: false }],
				{
					active: {
						id: "",
						name: "",
						backend: "vaapi",
						sessions: 1,
						vendor: "other",
					},
					selected: {
						id: "1",
						name: "Radeon 780M",
						source: "auto",
						vendor: "amd",
					},
				},
			),
		),
	).toBe("Punktfunk 0.49.0 · Arch Linux · Radeon 780M");
});
