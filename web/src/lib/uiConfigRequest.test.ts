// The server render's read of `/_auth/ui-config`: it speaks for the visitor who asked for the page,
// and it never holds that page up.
import { afterEach, expect, test } from "bun:test";
import { seedUiConfig } from "./uiConfigRequest";

const server = globalThis as { $fetch?: unknown };
afterEach(() => {
	delete server.$fetch;
});

test("carries the visitor's cookie and address to the gate", async () => {
	const seen: { path?: string; headers?: Headers } = {};
	server.$fetch = async (path: string, init: { headers: Headers }) => {
		Object.assign(seen, { path, headers: init.headers });
		return { theme: null };
	};
	const page = new Headers({
		cookie: "pf_person=1",
		"x-pf-peer-ip": "127.0.0.1",
	});
	expect(await seedUiConfig(page)).toEqual({ theme: null } as never);
	expect(seen.path).toBe("/_auth/ui-config");
	expect(seen.headers?.get("cookie")).toBe("pf_person=1");
	expect(seen.headers?.get("x-pf-peer-ip")).toBe("127.0.0.1");
});

test("gives up on a host that does not answer", async () => {
	server.$fetch = () => new Promise(() => {});
	await expect(seedUiConfig(new Headers())).rejects.toThrow("too long");
});
