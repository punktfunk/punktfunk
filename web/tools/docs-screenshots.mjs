// Shoot the docs site's console pictures from the built Storybook.
//
//   bun run screenshots:docs     # builds Storybook, then writes docs-site/public/img/
//
// Every `Docs/*` story (src/stories/Docs.stories.tsx) is shot twice: `console-devices.png` in
// light and `console-devices.dark.png` in dark. The docs page names the light file and the
// docs build pairs it with the dark one (docs-site/README.md, "Screenshots").

import { resolve } from "node:path";
import { capture } from "./screenshots.mjs";

// The docs text column is at most 836 px wide. 1024 px is the narrowest window that still
// shows the sidebar's labels, so the picture's text stays readable in the column. The window
// starts tall, so a dialog lays out whole.
const WIDTH = 1024;
const TALL = 1200;
// The space a picture leaves around a dialog, and under a page's last card.
const MARGIN = 32;
const out = resolve(process.env.OUT ?? "../docs-site/public/img");

/**
 * A dialog is shot alone, on the page's own colour in place of the dimmed page behind it.
 * A page is shot as tall as its content.
 */
async function frame(page) {
	const dialogs = page.locator('[role="dialog"]');
	if (await dialogs.count()) {
		await page.evaluate(() => {
			const overlay = document.querySelector('[data-slot="dialog-overlay"]');
			overlay.style.background = getComputedStyle(
				document.body,
			).backgroundColor;
		});
		const dialog = await dialogs.first().boundingBox();
		return {
			clip: {
				x: dialog.x - MARGIN,
				y: dialog.y - MARGIN,
				width: dialog.width + 2 * MARGIN,
				height: dialog.height + 2 * MARGIN,
			},
		};
	}
	const bottom = await page.evaluate(() =>
		Math.max(
			...[...document.querySelectorAll("aside a, main > div > *")].map(
				(el) => el.getBoundingClientRect().bottom,
			),
		),
	);
	return {
		clip: { x: 0, y: 0, width: WIDTH, height: Math.ceil(bottom) + MARGIN },
	};
}

let ok = 0;
for (const theme of ["light", "dark"]) {
	ok += await capture({
		width: WIDTH,
		height: TALL,
		prefixes: ["Docs/"],
		out,
		globals: `theme:${theme}`,
		colorScheme: theme,
		frame,
		// `docs-console--devices` → `console-devices`
		fileName: (story) =>
			`${story.id.replace(/^docs-/, "").replace("--", "-")}${theme === "dark" ? ".dark" : ""}.png`,
	});
}
if (ok === 0) process.exit(1);
