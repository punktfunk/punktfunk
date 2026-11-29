// /api/** → the management API. By the time we get here the gate (middleware/auth.ts) has
// confirmed an authenticated session. We inject the management bearer token server-side
// (the browser never sees it) and drop the browser's own cookies/auth from the upstream
// request, then proxy. The management API takes the admin bearer from loopback only
// (mgmt/auth.rs), so this proxy is the LAN's path to the admin surface, and it's authenticated.
import {
	defineEventHandler,
	getRequestURL,
	type H3Event,
	setResponseHeader,
	setResponseStatus,
} from "h3";
import { CONSOLE_FRAME_RULES } from "../../../src/lib/csp";
import { mgmtFetch } from "../../util/forward";
import { relayToMgmt } from "../../util/mgmt";
import { normalizePath } from "../../util/paths";
import { PLUGIN_PAGE_SANDBOX } from "../../util/pluginPage";
import { isPluginPrivate } from "../../util/seatProxy";

/** `pathname` after `/api/v1/`, one trailing slash dropped, or "" for any other path. */
const apiRest = (pathname: string): string =>
	/^\/api\/v1\/(.*?)\/?$/i.exec(pathname)?.[1] ?? "";

/** An in-memory `localStorage` and `sessionStorage` for a page whose opaque origin refuses both. */
const MEMORY_STORAGE = `<script>(()=>{const m=()=>{const s=new Map();return{getItem:k=>s.has(k)?s.get(k):null,setItem:(k,v)=>{s.set(k,String(v))},removeItem:k=>{s.delete(k)},clear:()=>s.clear(),key:i=>[...s.keys()][i]??null,get length(){return s.size}}};for(const n of["localStorage","sessionStorage"])try{window[n]}catch{Object.defineProperty(window,n,{value:m()})}})()</script>`;

/**
 * The host's API reference page, sandboxed: its CDN script runs in an opaque origin with no cookie
 * and no same-origin reach to this API. The page reads `localStorage` as it starts, so
 * {@link MEMORY_STORAGE} goes first in its `<head>`.
 */
async function apiReference(event: H3Event, path: string) {
	setResponseHeader(
		event,
		"Content-Security-Policy",
		`${PLUGIN_PAGE_SANDBOX}; ${CONSOLE_FRAME_RULES}`,
	);
	const page = await mgmtFetch(path);
	setResponseStatus(event, page.status);
	setResponseHeader(
		event,
		"content-type",
		page.headers.get("content-type") ?? "text/plain",
	);
	return (await page.text()).replace(
		/<head\b[^>]*>/i,
		(tag) => tag + MEMORY_STORAGE,
	);
}

export default defineEventHandler((event) => {
	const { pathname, search } = getRequestURL(event);
	// A plugin UI's proxy credential (its per-boot secret) and its page relay `{id}/ui/**` are
	// reached server-side by the /plugin-ui proxy and must NEVER reach a browser: the relay returns
	// a plugin's HTML, which would run on the console's origin (plugin-ui-surface §5, D6). The
	// secret-free list at /api/v1/plugins is fine; only those two leaves are blocked.
	//
	// Matched against the NORMALIZED path as well as the raw one: `/api//v1/...`, `/api/./v1/...`
	// and percent-encoded variants all reach the same upstream route, and a denylist that only
	// knows the canonical spelling is one router-quirk away from leaking the secret.
	if (
		isPluginPrivate(apiRest(pathname)) ||
		isPluginPrivate(apiRest(normalizePath(pathname)))
	) {
		setResponseStatus(event, 403);
		return {
			error:
				"plugin UI credentials and pages are not accessible from the browser",
		};
	}
	if (normalizePath(pathname) === "/api/docs")
		return apiReference(event, `${pathname}${search}`);
	return relayToMgmt(event, `${pathname}${search}`);
});
