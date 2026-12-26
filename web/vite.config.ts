import * as nodeHttp from "node:http";
import * as nodeHttps from "node:https";
import { fileURLToPath } from "node:url";
import { paraglideVitePlugin } from "@inlang/paraglide-js";
import tailwindcss from "@tailwindcss/vite";
import { nitroV2Plugin } from "@tanstack/nitro-v2-vite-plugin";
import { tanstackStart } from "@tanstack/react-start/plugin/vite";
import viteReact from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";
import viteTsConfigPaths from "vite-tsconfig-paths";

// Absolute path to our Nitro server source (middleware + routes). Passed as a scanDir
// because the TanStack Nitro plugin doesn't auto-scan a server/ dir.
const serverDir = fileURLToPath(new URL("./server", import.meta.url));

// The management API the console drives. The browser always talks same-origin (/api/...):
// in `vite dev` the dev server proxies it (below); in the built Bun/Nitro server the scanned
// server/routes/api/[...].ts does. Override the upstream with PUNKTFUNK_MGMT_URL.
const MGMT_URL = process.env.PUNKTFUNK_MGMT_URL ?? "https://127.0.0.1:47990";

// Dev-only `/plugin-ui/<id>-<exp>-<mac>/**` proxy: the route (server/routes/plugin-ui/[...].ts)
// needs Bun's `tls` fetch option. Same page-path check, sandbox, CORS, secret, cookie strip and
// 127.0.0.1-only dial, but it skips `callPlugin`: no host relay for a port-0 (viaHost) plugin and
// no 401 retry. Needs PUNKTFUNK_MGMT_TOKEN in the dev environment.
function pluginUiDevProxy(): Plugin {
	const fetchCred = (
		id: string,
		token: string,
	): Promise<{ port: number; secret: string } | null> =>
		new Promise((resolve) => {
			const u = new URL(`${MGMT_URL}/api/v1/plugins/${id}/ui-credential`);
			const mod = u.protocol === "https:" ? nodeHttps : nodeHttp;
			const r = mod.request(
				u,
				{
					method: "GET",
					headers: { authorization: `Bearer ${token}` },
					rejectUnauthorized: false, // host's self-signed loopback cert
				} as nodeHttps.RequestOptions,
				(resp) => {
					let data = "";
					resp.on("data", (c) => {
						data += c;
					});
					resp.on("end", () => {
						if (resp.statusCode === 200) {
							try {
								resolve(JSON.parse(data));
							} catch {
								resolve(null);
							}
						} else resolve(null);
					});
				},
			);
			r.on("error", () => resolve(null));
			r.end();
		});

	return {
		name: "punktfunk-plugin-ui-dev-proxy",
		configureServer(server) {
			server.middlewares.use("/plugin-ui", async (req, res) => {
				// Through Vite rather than a config import: server code imports without extensions.
				const {
					PLUGIN_PAGE_CORS,
					PLUGIN_PAGE_SANDBOX,
					pluginPage,
					pluginPagePreflight,
				} = (await server.ssrLoadModule(
					"/server/util/pluginPage.ts",
				)) as typeof import("./server/util/pluginPage");
				const raw = req.url ?? "/"; // connect strips the /plugin-ui mount prefix
				const q = raw.indexOf("?");
				const page = pluginPage(`/plugin-ui${q < 0 ? raw : raw.slice(0, q)}`);
				if (!page) {
					res.statusCode = 401;
					res.end("unauthorized");
					return;
				}
				const { id, prefix, rest } = page;
				const search = q < 0 ? "" : raw.slice(q);
				// Set after the plugin's own headers too, so a plugin can't replace them.
				const ours = () => {
					res.setHeader("content-security-policy", PLUGIN_PAGE_SANDBOX);
					for (const [k, v] of Object.entries(PLUGIN_PAGE_CORS))
						res.setHeader(k, v);
				};
				if (
					req.method === "OPTIONS" &&
					req.headers["access-control-request-method"]
				) {
					ours();
					const asked = req.headers["access-control-request-headers"];
					for (const [k, v] of Object.entries(
						pluginPagePreflight(typeof asked === "string" ? asked : undefined),
					))
						res.setHeader(k, v);
					res.statusCode = 204;
					res.end();
					return;
				}
				const token = process.env.PUNKTFUNK_MGMT_TOKEN;
				if (!token) {
					res.statusCode = 503;
					res.end("dev plugin-ui proxy: set PUNKTFUNK_MGMT_TOKEN");
					return;
				}
				const cred = await fetchCred(id, token);
				if (!cred) {
					res.statusCode = 502;
					res.end(`plugin "${id}" is not running`);
					return;
				}
				const headers = { ...req.headers } as Record<string, string | string[]>;
				delete headers.host;
				delete headers.cookie;
				delete headers.authorization;
				headers["x-forwarded-prefix"] = prefix;
				const proxyReq = nodeHttp.request(
					{
						host: "127.0.0.1",
						port: cred.port,
						method: req.method,
						path: rest + search,
						headers: { ...headers, authorization: `Bearer ${cred.secret}` },
					},
					(pr) => {
						res.statusCode = pr.statusCode ?? 502;
						for (const [k, v] of Object.entries(pr.headers)) {
							if (v !== undefined) res.setHeader(k, v);
						}
						ours();
						pr.pipe(res); // stream (SSE included)
					},
				);
				proxyReq.on("error", () => {
					res.statusCode = 502;
					res.end("plugin unreachable");
				});
				req.pipe(proxyReq);
			});
			// First in the stack: Vite's own CORS would answer a page's preflight without `null`.
			const mine = server.middlewares.stack.pop();
			if (mine) server.middlewares.stack.unshift(mine);
		},
	};
}

/**
 * Drop @unom/ui's game-UI sound sprites from the build.
 *
 * `@unom/ui/button` pulls in `sound/defaults.js`, which resolves two sprite sheets with
 * `new URL(…, import.meta.url)` at module scope — a 4.8 MB .wav and a 2.2 MB .mp3. Vite therefore
 * emits both into `.output/public/assets/`, ~7 MB that ride along into the Windows installer and
 * the .deb.
 *
 * The console never mounts `UnomProviders`, so no sound player is bundled and not one byte of that
 * can ever be played. Stub the two files to an empty URL instead of shipping them.
 *
 * If the console ever DOES want click sounds, delete this plugin — that is the whole revert.
 */
function dropUnomSoundSprites(): Plugin {
	// The module that names them, and the `new URL(<sprite>, import.meta.url).href` expressions
	// inside it. Rewriting the EXPRESSION is what works: Vite emits these assets from its own
	// `new URL(…, import.meta.url)` transform, so intercepting the .wav/.mp3 module id never fires.
	const DEFAULTS = /@unom[\\/]ui[\\/].*sound[\\/]defaults\.(?:js|mjs)$/;
	const SPRITE_URL =
		/new URL\(\s*(["'])[^"']*\.(?:wav|mp3)\1\s*,\s*import\.meta\.url\s*\)\.href/g;
	return {
		name: "punktfunk-drop-unom-sound-sprites",
		enforce: "pre",
		transform(code, id) {
			if (!DEFAULTS.test(id)) return null;
			const out = code.replace(SPRITE_URL, '""');
			return out === code ? null : { code: out, map: null };
		},
	};
}

export default defineConfig({
	server: {
		proxy: {
			// `secure: false`: the host serves its own self-signed identity cert on loopback.
			"/api": {
				target: MGMT_URL,
				changeOrigin: true,
				secure: false,
				// Inject the management bearer, exactly as the deployed BFF does
				// (server/routes/api/[...].ts). The host requires a token on every route, so
				// without this `bun run dev` 401s on every call and `apiFetch` bounces the developer
				// to /login — where logging in doesn't help, because dev has no login gate at all.
				configure(proxy) {
					const token = process.env.PUNKTFUNK_MGMT_TOKEN;
					if (!token) return;
					proxy.on("proxyReq", (proxyReq, req) => {
						// A person's console never carries the admin bearer, in dev either.
						if (/(?:^|;\s*)pf_person=/.test(req.headers.cookie ?? "")) return;
						proxyReq.setHeader("authorization", `Bearer ${token}`);
					});
				},
			},
		},
	},
	plugins: [
		// First, so it intercepts /plugin-ui before the SSR catch-all in dev.
		pluginUiDevProxy(),
		dropUnomSoundSprites(),
		viteTsConfigPaths({ projects: ["./tsconfig.json"] }),
		tailwindcss(),
		paraglideVitePlugin({
			project: "./project.inlang",
			outdir: "./src/paraglide",
			// Message files on disk: tools/check-i18n.mjs, the tests and tsc read them.
			outputStructure: "message-modules",
			strategy: ["localStorage", "preferredLanguage", "baseLocale"],
		}),
		// Full SSR on the TanStack Start runtime. The console's data queries run in the browser
		// after hydration, so the server renders a shell with no host data. The root route's
		// loader is the one exception: it reads the desktop's theme for the first paint.
		tanstackStart(),
		// Nitro v2 is the deployment target: the `bun` preset bundles a Bun-runnable server to
		// .output/ (`bun run .output/server/index.mjs`). Auth + the /api proxy live in the
		// scanned `server/` dir (middleware/auth.ts gates every request; routes/api/[...].ts
		// proxies to the management host injecting the bearer token server-side) — NOT a static
		// routeRule, so the proxy runs behind the login gate and reads env at runtime.
		nitroV2Plugin({
			// bun + a CUSTOM entry: Nitro's `bun` preset bundles the handler, and `entry` swaps the
			// stock self-listening entry for ours (`nitro-entry/bun-https.mjs`), which calls
			// `Bun.serve({ tls })` so the console is served over HTTPS (HTTP/1.1 over TLS) with the
			// host's own identity cert. (No HTTP/2 — Bun.serve has no h2 server — and no HTTP/3, which a
			// browser won't speak against a self-signed host cert.) Bun is the runtime
			// everywhere — the Windows installer bundles it, and the punktfunk-web .deb
			// vendors it (it can't be `node`: `Bun.serve` is a bun API). (dev `vite dev` is unaffected.)
			preset: "bun",
			entry: fileURLToPath(
				new URL("./nitro-entry/bun-https.mjs", import.meta.url),
			),
			// BUNDLE every dependency into the server output (no externalized node_modules): the
			// `.output` is tree-shaken and self-contained, and the bundled `bun` runs it directly
			// (the Windows installer ships bun + that `.output`, no node_modules).
			// No bare external import (`srvx`, `seroval`…) is left for bun to resolve at runtime.
			noExternals: true,
			// A `.br` and a `.gz` beside each text asset in `.output/public`. Nitro's static handler
			// picks one by `Accept-Encoding`; nothing else here compresses a response, and the
			// bundle crosses the LAN or a VPN uncompressed otherwise.
			compressPublicAssets: true,
			compatibilityDate: "2026-06-10",
			// Scan server/{middleware,routes} for the auth gate + the /api proxy.
			scanDirs: [serverDir],
			// Silence rollup's MODULE_LEVEL_DIRECTIVE noise. Because `noExternals` re-bundles the
			// whole dep tree into the server output, every React package that ships a `"use client"`
			// banner — @tanstack/react-router, radix-ui, framer-motion under @unom/ui — earns a
			// "directive was ignored" line per bannered module, which buries the warnings worth
			// reading. Ignoring is the CORRECT outcome here and not a papered-over bug: this bundle is
			// the Bun/Nitro server, not an RSC module graph, and Start splits client/server with its
			// own transform, so nothing downstream ever consults the banner.
			//
			// Supplying `onwarn` REPLACES nitro's own (it defu-merges ours over its default), so
			// nitro's three filters are restated here — drop this and CIRCULAR_DEPENDENCY comes back.
			rollupConfig: {
				onwarn(warning, defaultHandler) {
					if (
						["CIRCULAR_DEPENDENCY", "EVAL", "MODULE_LEVEL_DIRECTIVE"].includes(
							warning.code ?? "",
						) ||
						warning.message.includes("Unsupported source map comment")
					) {
						return;
					}
					defaultHandler(warning);
				},
			},
		}),
		// Must come AFTER tanstackStart — provides the React JSX transform + Refresh runtime
		// that Start's dev mode requires (omitting it leaves the client JS unable to load).
		viteReact(),
	],
});
