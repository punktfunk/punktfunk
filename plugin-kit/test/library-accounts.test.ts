import { expect, test } from "bun:test";
import * as fs from "node:fs";
import type { Punktfunk } from "@punktfunk/host";
import { Duration, Effect, Schema } from "effect";
import { defineLibraryPlugin } from "../src/library/define.js";

/** Runs a plugin with two accounts until its first sync, and returns the PUTs it sent. */
const firstSync = async (accountsRoute: boolean) => {
	const previous = process.env.PUNKTFUNK_CONFIG_DIR;
	const config = `${import.meta.dir}/.accounts-${process.pid}-${accountsRoute}`;
	process.env.PUNKTFUNK_CONFIG_DIR = config;
	const puts: Array<[string, unknown]> = [];
	const plugin = defineLibraryPlugin({
		name: "accounts-test",
		configSchema: Schema.Struct({}),
		detect: () => Effect.succeed(true),
		accounts: () =>
			Effect.succeed([
				{ id: "1", name: "Ann" },
				{ id: "2", name: "Ben" },
			]),
		scan: () =>
			Effect.succeed([
				{ external_id: "a", title: "Ann's", accounts: ["1"] },
				{ external_id: "b", title: "Put away", hidden_by: ["2"] },
			]),
		pollInterval: Duration.minutes(5),
	});
	const pf = {
		request: async (method: string, path: string, body?: unknown) => {
			if (method === "PUT" && path.startsWith("/library/provider/")) {
				puts.push([path, body]);
				if (path.endsWith("/accounts") && !accountsRoute)
					throw Object.assign(new Error("not found"), { status: 404 });
			}
			if (method === "GET" && path === "/plugins")
				return [{ id: "accounts-test", category: "library" }];
			return [];
		},
	} as unknown as Punktfunk;
	const running = (plugin.def.main as (pf: Punktfunk) => Promise<void>)(pf);
	try {
		const deadline = Date.now() + 5000;
		while (puts.length < 2 && Date.now() < deadline)
			await new Promise((resolve) => setTimeout(resolve, 10));
		return puts;
	} finally {
		process.emit("SIGTERM", "SIGTERM");
		await running;
		if (previous === undefined) delete process.env.PUNKTFUNK_CONFIG_DIR;
		else process.env.PUNKTFUNK_CONFIG_DIR = previous;
		fs.rmSync(config, { recursive: true, force: true });
	}
};

const titles = (body: unknown) =>
	(body as Array<{ title: string }>).map((e) => e.title);

test("accounts reach the host before the titles that name them", async () => {
	const [accounts, entries] = await firstSync(true);
	expect(accounts).toEqual([
		"/library/provider/accounts-test/accounts",
		{
			accounts: [
				{ id: "1", name: "Ann" },
				{ id: "2", name: "Ben" },
			],
		},
	]);
	expect(entries?.[0]).toBe(
		"/library/provider/accounts-test?store=accounts-test",
	);
	expect(titles(entries?.[1])).toEqual(["Ann's", "Put away"]);
});

test("a host without accounts never gets a title an account hides", async () => {
	const [, entries] = await firstSync(false);
	expect(titles(entries?.[1])).toEqual(["Ann's"]);
});
