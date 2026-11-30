// The console origin's Content-Security-Policy. The server's gate (server/middleware/auth.ts) sends
// it without a nonce, and a rendered page (routes/__root.tsx) sends it with the nonce its inline
// scripts carry.

/** Nothing frames the console but itself, embeds an object, or moves its base URL. */
export const CONSOLE_FRAME_RULES =
	"frame-ancestors 'self'; object-src 'none'; base-uri 'self'";

/** The console's own script files, plus inline scripts stamped with `nonce`. */
export const consoleCsp = (nonce?: string): string =>
	`script-src 'self'${nonce ? ` 'nonce-${nonce}'` : ""}; ${CONSOLE_FRAME_RULES}`;
