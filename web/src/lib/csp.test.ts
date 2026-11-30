import { expect, test } from "bun:test";
import { consoleCsp } from "./csp";

test("a page's nonce joins the console's own scripts and keeps every other rule", () => {
	for (const csp of [consoleCsp(), consoleCsp("bm9uY2U=")]) {
		expect(csp).toStartWith("script-src 'self'");
		expect(csp).not.toContain("unsafe-inline");
		for (const rule of [
			"frame-ancestors 'self'",
			"object-src 'none'",
			"base-uri 'self'",
		])
			expect(csp).toContain(rule);
	}
	expect(consoleCsp("bm9uY2U=")).toContain(
		"script-src 'self' 'nonce-bm9uY2U=';",
	);
	expect(consoleCsp()).not.toContain("nonce");
});
