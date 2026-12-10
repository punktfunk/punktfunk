// The console's echo of a request's own socket, which `ctl console-url` compares with the socket
// it opened before it signs a ticket. The Bun entry stamps both headers and drops a client's copy.
import { expect, test } from "bun:test";
import { asDoor, console_, local } from "./person.harness";

asDoor();
const handle = await console_();

const echo = async (port?: string) => {
	const headers = port === undefined ? {} : { "x-pf-peer-port": port };
	const res = await handle(local("/_auth/peer", { headers }));
	expect(res.status).toBe(200);
	return res.json();
};

test("the peer route echoes the stamped address and port, without a session", async () => {
	expect(await echo("40123")).toEqual({ address: "127.0.0.1", port: 40123 });
});

test("no stamped port, or one that is not a port, answers null", async () => {
	for (const port of [undefined, "", "0", "-1", "12.5", "x"])
		expect((await echo(port)).port, String(port)).toBeNull();
});
