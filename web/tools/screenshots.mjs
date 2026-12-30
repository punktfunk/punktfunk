// Capture marketing/console screenshots from the built Storybook.
//
// Mirrors the iOS harness (clients/apple/tools/screenshots.sh): one "scene" per
// story, a mock-populated REAL view, captured by the platform's own renderer —
// here headless Chromium over `storybook-static`. No display, GPU, login, or live
// mgmt backend: the page stories render entirely from fixtures (src/stories/lib).
//
//   bun run build-storybook            # produce ./storybook-static
//   node tools/screenshots.mjs         # → ./screenshots/<story-id>.png
//
// Env knobs: OUT (output dir), STORYBOOK_STATIC (input dir), SETTLE (ms after the
// page looks ready, default 600), WIDTH/HEIGHT/SCALE (viewport, default 1440x900@2x),
// ONLY (comma-separated story-id substring filter), GLOBALS (Storybook globals,
// `theme:light`; also suffixes the file name), FULL=1 (the whole page, not the viewport).
//
// `capture()` is the same run with its knobs as arguments: tools/docs-screenshots.mjs calls it.

import { existsSync } from "node:fs";
import { mkdir, readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, join, normalize, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { chromium } from "playwright";

const ROOT = resolve(process.env.STORYBOOK_STATIC ?? "storybook-static");
const OUT = resolve(process.env.OUT ?? "screenshots");
const SETTLE = Number(process.env.SETTLE ?? 600);
const WIDTH = Number(process.env.WIDTH ?? 1440);
const HEIGHT = Number(process.env.HEIGHT ?? 900);
const SCALE = Number(process.env.SCALE ?? 2);
const GLOBALS = process.env.GLOBALS ?? "";
const FULL = process.env.FULL === "1";
const ONLY = (process.env.ONLY ?? "")
	.split(",")
	.map((s) => s.trim())
	.filter(Boolean);

// Only the page-level + shell stories make sense as console screenshots — skip the
// component-library stories (Button, Badge, …).
const TITLE_PREFIXES = ["Pages/", "Shell/"];

const MIME = {
	".html": "text/html",
	".js": "text/javascript",
	".mjs": "text/javascript",
	".css": "text/css",
	".json": "application/json",
	".svg": "image/svg+xml",
	".png": "image/png",
	".jpg": "image/jpeg",
	".woff": "font/woff",
	".woff2": "font/woff2",
	".ttf": "font/ttf",
	".map": "application/json",
	".ico": "image/x-icon",
};

function staticServer(rootDir) {
	return createServer(async (req, res) => {
		try {
			const url = new URL(req.url, "http://localhost");
			let path = decodeURIComponent(url.pathname);
			if (path.endsWith("/")) path += "index.html";
			// Contain the path to rootDir (no traversal).
			const filePath = normalize(join(rootDir, path));
			if (!filePath.startsWith(rootDir)) {
				res.writeHead(403).end();
				return;
			}
			const body = await readFile(filePath);
			res.writeHead(200, {
				"content-type": MIME[extname(filePath)] ?? "application/octet-stream",
			});
			res.end(body);
		} catch {
			res.writeHead(404).end();
		}
	});
}

async function listStories(rootDir, prefixes, only) {
	const indexPath = join(rootDir, "index.json");
	if (!existsSync(indexPath)) {
		throw new Error(
			`${indexPath} not found — run \`bun run build-storybook\` first`,
		);
	}
	const index = JSON.parse(await readFile(indexPath, "utf8"));
	const entries = Object.values(index.entries ?? index.stories ?? {});
	return entries
		.filter((e) => e.type === "story" || e.type === undefined)
		.filter((e) => prefixes.some((p) => (e.title ?? "").startsWith(p)))
		.filter((e) => only.length === 0 || only.some((f) => e.id.includes(f)))
		.sort((a, b) => a.id.localeCompare(b.id));
}

/** Shoots every story under `prefixes` into `out`; `fileName(story)` names each PNG. */
export async function capture({
	prefixes = TITLE_PREFIXES,
	only = ONLY,
	out = OUT,
	width = WIDTH,
	height = HEIGHT,
	globals = GLOBALS,
	colorScheme = "dark",
	// Given the settled page, returns extra `page.screenshot` options: a clip, say.
	frame = async () => ({}),
	fileName = (story) =>
		`${story.id}${globals ? `--${globals.replace(/[^a-z0-9]+/gi, "-")}` : ""}.png`,
} = {}) {
	if (!existsSync(ROOT)) {
		throw new Error(
			`${ROOT} not found — run \`bun run build-storybook\` first`,
		);
	}
	const stories = await listStories(ROOT, prefixes, only);
	if (stories.length === 0)
		throw new Error(`no ${prefixes.join(" or ")} stories found`);
	await mkdir(out, { recursive: true });

	const server = staticServer(ROOT);
	await new Promise((r) => server.listen(0, "127.0.0.1", r));
	const port = server.address().port;

	const browser = await chromium.launch({
		args: ["--force-color-profile=srgb"],
	});
	const context = await browser.newContext({
		viewport: { width, height },
		deviceScaleFactor: SCALE,
		colorScheme,
	});

	let ok = 0;
	for (const story of stories) {
		const page = await context.newPage();
		const url = `http://127.0.0.1:${port}/iframe.html?id=${encodeURIComponent(
			story.id,
		)}&viewMode=story${globals ? `&globals=${encodeURIComponent(globals)}` : ""}`;
		try {
			await page.goto(url, { waitUntil: "networkidle", timeout: 30_000 });
			// Story root mounted with real content.
			await page.waitForSelector("#storybook-root > *", { timeout: 20_000 });
			// The story's play function has run to its end: a menu it opens has settled. A story
			// with none rests in `completing`.
			await page
				.waitForFunction(
					() =>
						[
							"played",
							"completing",
							"completed",
							"finished",
							"errored",
							"aborted",
						].includes(window.__STORYBOOK_PREVIEW__?.currentRender?.phase),
					null,
					{ timeout: 10_000 },
				)
				.catch(() => {});
			// Web fonts settled (else text reflows / falls back in the shot).
			await page.evaluate(() => document.fonts.ready);
			// A chart draws its SVG once its container is measured. Most pages have none.
			if (await page.locator(".recharts-responsive-container").count())
				await page
					.locator(".recharts-surface")
					.first()
					.waitFor({ timeout: 4_000 });
			await page.waitForTimeout(SETTLE);
			const file = join(out, fileName(story));
			// A full-page shot resizes the window, which closes an open menu mid-shot: a story
			// that opened one is shot at the window's size.
			const menu = await page.evaluate(
				() => !!document.querySelector('[role="listbox"], [role="menu"]'),
			);
			await page.screenshot({
				path: file,
				fullPage: FULL && !menu,
				...(await frame(page)),
			});
			console.log(`✓ ${story.id} → ${file}`);
			ok++;
		} catch (e) {
			console.warn(`✗ ${story.id}: ${e.message}`);
			process.exitCode = 1;
		} finally {
			await page.close();
		}
	}

	await browser.close();
	await new Promise((r) => server.close(r));
	console.log(`\n${ok}/${stories.length} stories captured → ${out}`);
	return ok;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
	capture()
		.then((ok) => process.exit(ok === 0 ? 1 : process.exitCode))
		.catch((e) => {
			console.error(e);
			process.exit(1);
		});
}
