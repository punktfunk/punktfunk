// The runner's contract: discovery (scripts + plugin packages + the sshd refusal), both plugin
// shapes running against a mock host, crash → supervised restart, one-shot scripts, and the
// M5 heart — structured interruption running scoped finalizers on shutdown.
import { afterAll, describe, expect, spyOn, test } from "bun:test";
import { Effect, Fiber } from "effect";
import * as fs from "node:fs";
import * as path from "node:path";
import { discoverUnits } from "../src/discover.js";
import * as fileTrust from "../src/file-trust.js";
import {
	filesAreSafe,
	parseAclBatch,
	readAcls,
	spawnAgainIfKilled,
	windowsSddlUnsafeReason,
} from "../src/file-trust.js";
import {
	describeFailure,
	inProcessConnect,
	runner,
	runnerExitStatus,
	SANDBOX_REFUSED_EXIT,
	superviseUnit,
} from "../src/runner.js";
import { adoptNestedState, writePluginToken } from "../src/runner-linux.js";
import {
	containerEnv,
	isRunning,
	ownProcessEnv,
	pipeName,
	stopWithLauncher,
} from "../src/runner-windows.js";

const TOKEN = "runner-token";
// Fixtures live under sdk/ so the generated plugin files can resolve "effect" and the SDK.
const ROOT = path.join(import.meta.dir, "..", `.runner-fixtures-${process.pid}`);
fs.mkdirSync(ROOT, { recursive: true });
afterAll(() => fs.rmSync(ROOT, { recursive: true, force: true }));

const mkdirs = (name: string) => {
	const dir = path.join(ROOT, name);
	fs.mkdirSync(path.join(dir, "scripts"), { recursive: true });
	fs.mkdirSync(path.join(dir, "plugins", "node_modules"), { recursive: true });
	return {
		scriptsDir: path.join(dir, "scripts"),
		pluginsDir: path.join(dir, "plugins"),
		dir,
	};
};

const write = (file: string, content: string) => {
	fs.mkdirSync(path.dirname(file), { recursive: true });
	fs.writeFileSync(file, content);
	fs.chmodSync(file, 0o644);
};

const mockHost = () =>
	Bun.serve({
		port: 0,
		fetch(req) {
			if (req.headers.get("authorization") !== `Bearer ${TOKEN}`)
				return Response.json({ error: "no" }, { status: 401 });
			const p = new URL(req.url).pathname;
			if (p === "/api/v1/host") return Response.json({ hostname: "mock" });
			if (p === "/api/v1/status") return Response.json({ ok: true });
			return Response.json({ error: "nf" }, { status: 404 });
		},
	});

const waitFor = async (predicate: () => boolean, ms = 5000) => {
	const deadline = Date.now() + ms;
	while (!predicate()) {
		if (Date.now() > deadline) throw new Error("condition never became true");
		await new Promise((r) => setTimeout(r, 25));
	}
};

describe("discovery", () => {
	test("finds scripts + plugin packages, refuses world-writable files", () => {
		const d = mkdirs("discover");
		write(path.join(d.scriptsDir, "b-script.ts"), "export {};");
		write(path.join(d.scriptsDir, "a-script.ts"), "export {};");
		write(path.join(d.scriptsDir, "notes.txt"), "not code");
		const evil = path.join(d.scriptsDir, "evil.ts");
		write(evil, "export {};");
		fs.chmodSync(evil, 0o777);
		write(
			path.join(d.pluginsDir, "node_modules", "punktfunk-plugin-x", "package.json"),
			JSON.stringify({ name: "punktfunk-plugin-x", main: "index.js" }),
		);
		write(
			path.join(d.pluginsDir, "node_modules", "punktfunk-plugin-x", "index.js"),
			"export default { name: 'x', main: async () => {} };",
		);
		write(
			path.join(d.pluginsDir, "node_modules", "unrelated-pkg", "package.json"),
			JSON.stringify({ name: "unrelated-pkg" }),
		);

		const logs: string[] = [];
		const units = discoverUnits(d, (l) => logs.push(l));
		expect(units.map((u) => u.name)).toEqual([
			"a-script",
			"b-script",
			"punktfunk-plugin-x",
		]);
		expect(logs.join("\n")).toContain("REFUSING");
		expect(logs.join("\n")).toContain("evil.ts");
	});

	test("checks every unit file in one filesAreSafe call", () => {
		const d = mkdirs("discover-batch");
		write(path.join(d.scriptsDir, "a.ts"), "export {};");
		write(path.join(d.scriptsDir, "b.ts"), "export {};");
		write(
			path.join(d.pluginsDir, "node_modules", "punktfunk-plugin-q", "package.json"),
			JSON.stringify({ name: "punktfunk-plugin-q", main: "index.js" }),
		);
		write(path.join(d.pluginsDir, "node_modules", "punktfunk-plugin-q", "index.js"), "");
		const spy = spyOn(fileTrust, "filesAreSafe");
		try {
			expect(discoverUnits(d).map((u) => u.name)).toEqual(["a", "b", "punktfunk-plugin-q"]);
			expect(spy).toHaveBeenCalledTimes(1);
			expect(spy.mock.calls[0]?.[0].map((f) => path.basename(f))).toEqual([
				"a.ts",
				"b.ts",
				"index.js",
			]);
		} finally {
			spy.mockRestore();
		}
	});

	test("discovers scoped @punktfunk/plugin-* packages (not other scoped pkgs)", () => {
		const d = mkdirs("discover-scoped");
		write(
			path.join(d.pluginsDir, "node_modules", "@punktfunk", "plugin-y", "package.json"),
			JSON.stringify({ name: "@punktfunk/plugin-y", module: "dist/index.js" }),
		);
		write(
			path.join(d.pluginsDir, "node_modules", "@punktfunk", "plugin-y", "dist", "index.js"),
			"export default { name: 'y', main: async () => {} };",
		);
		// A non-plugin scoped package (e.g. the SDK itself) is ignored.
		write(
			path.join(d.pluginsDir, "node_modules", "@punktfunk", "host", "package.json"),
			JSON.stringify({ name: "@punktfunk/host" }),
		);
		const units = discoverUnits(d);
		expect(units.map((u) => u.name)).toEqual(["@punktfunk/plugin-y"]);
	});

	test("discovers plugins in ANY scope, not just @punktfunk", () => {
		// Plugin-store catalog entries must be scoped so the scope can map to that entry's
		// registry, so a third-party plugin necessarily arrives under its own scope. Discovery
		// limited to @punktfunk would let it install and then never run.
		const d = mkdirs("discover-foreign-scope");
		write(
			path.join(d.pluginsDir, "node_modules", "@retro-hub", "plugin-z", "package.json"),
			JSON.stringify({ name: "@retro-hub/plugin-z", main: "index.js" }),
		);
		write(
			path.join(d.pluginsDir, "node_modules", "@retro-hub", "plugin-z", "index.js"),
			"export default { name: 'z', main: async () => {} };",
		);
		expect(discoverUnits(d).map((u) => u.name)).toEqual(["@retro-hub/plugin-z"]);
	});

	test("a plugin's LIBRARY is not a unit — top-level dependencies win", () => {
		// `@punktfunk/plugin-kit` is the framework kit-built plugins depend on. It matches the
		// `plugin-*` convention exactly and lands in node_modules transitively, so a
		// convention-only scan would import and run the framework as if it were a plugin.
		const d = mkdirs("discover-toplevel");
		for (const name of ["plugin-real", "plugin-kit"]) {
			write(
				path.join(d.pluginsDir, "node_modules", "@punktfunk", name, "package.json"),
				JSON.stringify({ name: `@punktfunk/${name}`, main: "index.js" }),
			);
			write(
				path.join(d.pluginsDir, "node_modules", "@punktfunk", name, "index.js"),
				"export default { name: 'p', main: async () => {} };",
			);
		}
		write(
			path.join(d.pluginsDir, "package.json"),
			JSON.stringify({ dependencies: { "@punktfunk/plugin-real": "^1.0.0" } }),
		);
		expect(discoverUnits(d).map((u) => u.name)).toEqual(["@punktfunk/plugin-real"]);
	});

	test("no package.json at all falls back to the naming convention", () => {
		// Hand-assembled or older trees must still run, not silently discover nothing.
		const d = mkdirs("discover-nodeps");
		write(
			path.join(d.pluginsDir, "node_modules", "punktfunk-plugin-legacy", "package.json"),
			JSON.stringify({ name: "punktfunk-plugin-legacy", main: "index.js" }),
		);
		write(
			path.join(d.pluginsDir, "node_modules", "punktfunk-plugin-legacy", "index.js"),
			"export default { name: 'l', main: async () => {} };",
		);
		expect(discoverUnits(d).map((u) => u.name)).toEqual(["punktfunk-plugin-legacy"]);
	});

	test("an emptied dependency list means nothing to run", () => {
		// `bun remove` drops the `dependencies` key when the last plugin goes, while orphaned
		// transitive packages linger in node_modules. Falling back to the naming convention there
		// would start running a plugin's LIBRARY right after the operator removed the only real
		// plugin.
		const d = mkdirs("discover-emptied");
		write(
			path.join(d.pluginsDir, "node_modules", "@punktfunk", "plugin-kit", "package.json"),
			JSON.stringify({ name: "@punktfunk/plugin-kit", main: "index.js" }),
		);
		write(
			path.join(d.pluginsDir, "node_modules", "@punktfunk", "plugin-kit", "index.js"),
			"export default {};",
		);
		write(path.join(d.pluginsDir, "package.json"), JSON.stringify({ name: "plugins" }));
		expect(discoverUnits(d)).toEqual([]);

		write(
			path.join(d.pluginsDir, "package.json"),
			JSON.stringify({ name: "plugins", dependencies: {} }),
		);
		expect(discoverUnits(d)).toEqual([]);
	});

	test("a person's own account runs only what their lane installed, and no script", () => {
		const d = mkdirs("discover-person");
		write(path.join(d.scriptsDir, "mine.ts"), "export {};");
		for (const name of ["plugin-theirs", "plugin-planted"]) {
			write(
				path.join(d.pluginsDir, "node_modules", "@punktfunk", name, "package.json"),
				JSON.stringify({ name: `@punktfunk/${name}`, main: "index.js" }),
			);
			write(path.join(d.pluginsDir, "node_modules", "@punktfunk", name, "index.js"), "");
		}
		write(
			path.join(d.pluginsDir, "package.json"),
			JSON.stringify({
				dependencies: { "@punktfunk/plugin-theirs": "1", "@punktfunk/plugin-planted": "1" },
			}),
		);
		const person = { ...d, configDir: d.dir, personOnly: true };
		const logs: string[] = [];
		expect(discoverUnits(person, (l) => logs.push(l))).toEqual([]);
		expect(logs.join("\n")).toContain("plugin-planted: its person didn't install it");
		write(
			path.join(d.dir, "plugin-run", "person-plugins.json"),
			JSON.stringify(["@punktfunk/plugin-theirs"]),
		);
		expect(discoverUnits(person).map((u) => u.name)).toEqual(["@punktfunk/plugin-theirs"]);
		expect(discoverUnits(d).map((u) => u.name)).toEqual([
			"mine",
			"@punktfunk/plugin-planted",
			"@punktfunk/plugin-theirs",
		]);
	});
});

describe("describeFailure", () => {
	test("names the rejection a tryPromise wrapped, not the wrapper", async () => {
		const exit = await Effect.runPromiseExit(
			Effect.tryPromise(() => Promise.reject(new Error("connect refused\n\nat host.sock"))),
		);
		if (exit._tag !== "Failure") throw new Error("expected a failure");
		expect(describeFailure(exit.cause)).toBe("connect refused | at host.sock");
	});
});

describe("adoptNestedState (0.39 wrote sandboxed state one level down)", () => {
	const write = (p: string, s: string) => {
		fs.mkdirSync(path.dirname(p), { recursive: true });
		fs.writeFileSync(p, s);
	};
	const quiet = () => {};

	test("moves nested files up; the nested copy wins a clash and the old one is kept", () => {
		const state = path.join(ROOT, "adopt", "rom-manager");
		write(path.join(state, "config.json"), "old");
		write(path.join(state, "libretro-db", "a.dat"), "db");
		write(path.join(state, "rom-manager", "config.json"), "new");
		write(path.join(state, "rom-manager", "cache.json"), "cache");
		adoptNestedState(state, "rom-manager", quiet);
		expect(fs.readFileSync(path.join(state, "config.json"), "utf8")).toBe("new");
		expect(fs.readFileSync(path.join(state, "config.json.pre-sandbox"), "utf8")).toBe("old");
		expect(fs.readFileSync(path.join(state, "cache.json"), "utf8")).toBe("cache");
		expect(fs.existsSync(path.join(state, "libretro-db", "a.dat"))).toBe(true);
		expect(fs.existsSync(path.join(state, "rom-manager"))).toBe(false);
	});

	test("leaves a state dir with nothing nested alone", () => {
		const state = path.join(ROOT, "adopt", "steam");
		write(path.join(state, "config.json"), "cfg");
		adoptNestedState(state, "steam", quiet);
		expect(fs.readdirSync(state)).toEqual(["config.json"]);
	});
});

describe("inProcessConnect (Windows, or the sandbox off)", () => {
	const config = path.join(ROOT, "tokens");
	fs.mkdirSync(path.join(config, "plugin-run"), { recursive: true });
	fs.writeFileSync(
		path.join(config, "plugin-run", "plugin-tokens.json"),
		JSON.stringify({ "rom-manager": "own-token" }),
	);
	const shared = { url: "https://127.0.0.1:1", token: TOKEN };
	const options = { configDir: config, connect: shared };

	test("a plugin with a manifest speaks with its own token", () => {
		const unit = { name: "r", file: "/x", manifest: { id: "rom-manager" } };
		expect(inProcessConnect(unit, options)).toEqual({ ...shared, token: "own-token" });
	});

	test("a loose script, or a plugin with no minted token, keeps the runner's", () => {
		expect(inProcessConnect({ name: "s", file: "/x" }, options)).toBe(shared);
		const unknown = { name: "n", file: "/x", manifest: { id: "nope" } };
		expect(inProcessConnect(unknown, options)).toBe(shared);
	});
});

describe("writePluginToken", () => {
	test("a link the plugin left in its state dir is replaced, not followed", () => {
		const config = path.join(ROOT, "token-link");
		fs.mkdirSync(path.join(config, "plugin-run"), { recursive: true });
		fs.writeFileSync(
			path.join(config, "plugin-run", "plugin-tokens.json"),
			JSON.stringify({ demo: "demo-token" }),
		);
		const victim = path.join(config, "other-plugin.json");
		fs.writeFileSync(victim, "untouched");
		const state = path.join(config, "plugin-state", "demo");
		fs.mkdirSync(state, { recursive: true });
		fs.symlinkSync(victim, path.join(state, ".plugin-token"));

		const file = writePluginToken(config, state, "demo");
		expect(file).toBe(path.join(state, ".plugin-token"));
		expect(fs.lstatSync(file as string).isSymbolicLink()).toBe(false);
		expect(fs.readFileSync(file as string, "utf8")).toBe("PUNKTFUNK_PLUGIN_TOKEN=demo-token\n");
		expect(fs.readFileSync(victim, "utf8")).toBe("untouched");
	});
});

describe("spawnAgainIfKilled (the ACL read's guard against a misfired timeout)", () => {
	const scripted = (...statuses: (number | null)[]) => {
		const seen: (number | null)[] = [];
		const last = spawnAgainIfKilled(() => {
			const status = statuses[seen.length] ?? null;
			seen.push(status);
			return { status };
		});
		return { status: last.status, spawns: seen.length };
	};

	test("a killed spawn runs once more; an exit of any code is final", () => {
		// `status: null` is the kill. A non-zero exit is PowerShell's own answer and stays.
		expect(scripted(null, 0)).toEqual({ status: 0, spawns: 2 });
		expect(scripted(1)).toEqual({ status: 1, spawns: 1 });
		// A real hang is killed twice and the unit is still refused: bounded, fail-closed.
		expect(scripted(null, null, 0)).toEqual({ status: null, spawns: 2 });
	});
});

describe("filesAreSafe", () => {
	test("an empty list answers empty", () => {
		expect(filesAreSafe([], () => {})).toEqual([]);
	});
});

describe("readAcls (Windows: one PowerShell for every file)", () => {
	test.skipIf(process.platform !== "win32")("a file answers with its SDDL, a missing one with none", () => {
		const dir = fs.mkdtempSync(path.join(process.env.TEMP ?? ".", "pf-acl-"));
		const file = path.join(dir, "unit \u00fc.js");
		fs.writeFileSync(file, "");
		const said: string[] = [];
		const { sid, sddls } = readAcls([file, path.join(dir, "missing.js")], (line) => said.push(line));
		fs.rmSync(dir, { recursive: true });
		expect(sid).toMatch(/^S-1-/);
		expect(sddls[0]).toMatch(/^O:.*D:/);
		expect(sddls[1]).toBe("");
		expect(said).toEqual([]);
	});
});

describe("parseAclBatch (one PowerShell's answer for every file)", () => {
	const SID = "S-1-5-21-1-2-3-1001";
	const paths = ["C:\\a.js", "C:\\b.js", "C:\\c.js"];

	test("the SID, then one SDDL per path in order", () => {
		const out = `${SID}\nO:BAG:SYD:(A;;FA;;;BA)\nO:SYG:SYD:(A;;FA;;;SY)\nO:BAG:SYD:(A;;FR;;;BU)\n`;
		expect(parseAclBatch(out, paths)).toEqual({
			sid: SID,
			sddls: ["O:BAG:SYD:(A;;FA;;;BA)", "O:SYG:SYD:(A;;FA;;;SY)", "O:BAG:SYD:(A;;FR;;;BU)"],
		});
	});

	test("a blank line empties only that file", () => {
		const out = `${SID}\nO:BAG:SYD:(A;;FA;;;BA)\n\nO:SYG:SYD:(A;;FA;;;SY)\n`;
		expect(parseAclBatch(out, paths).sddls).toEqual([
			"O:BAG:SYD:(A;;FA;;;BA)",
			"",
			"O:SYG:SYD:(A;;FA;;;SY)",
		]);
	});

	test("a blank last line is still a valid count", () => {
		const out = `${SID}\nO:BAG:SYD:(A;;FA;;;BA)\nO:SYG:SYD:(A;;FA;;;SY)\n\n`;
		expect(parseAclBatch(out, paths).sddls).toEqual([
			"O:BAG:SYD:(A;;FA;;;BA)",
			"O:SYG:SYD:(A;;FA;;;SY)",
			"",
		]);
		// the final line break is optional
		expect(parseAclBatch(`${SID}\nO:BAG:SYD:(A;;FA;;;BA)\n\n`, paths.slice(0, 2)).sddls).toEqual([
			"O:BAG:SYD:(A;;FA;;;BA)",
			"",
		]);
	});

	test("a missing line refuses every file", () => {
		const out = `${SID}\nO:BAG:SYD:(A;;FA;;;BA)\nO:SYG:SYD:(A;;FA;;;SY)\n`;
		expect(parseAclBatch(out, paths)).toEqual({ sid: undefined, sddls: ["", "", ""] });
	});

	test("a stray line anywhere refuses every file", () => {
		const a = "O:BAG:SYD:(A;;FA;;;BA)";
		const none = { sid: undefined, sddls: ["", "", ""] };
		// before the SID, between the SID and the answers, between answers, after the last
		expect(parseAclBatch(`stray\n${SID}\n${a}\n${a}\n${a}\n`, paths)).toEqual(none);
		expect(parseAclBatch(`${SID}\nstray\n${a}\n${a}\n${a}\n`, paths)).toEqual(none);
		expect(parseAclBatch(`${SID}\n${a}\n\n${a}\n${a}\n`, paths)).toEqual(none);
		expect(parseAclBatch(`${SID}\n${a}\n${a}\n${a}\n\n`, paths)).toEqual(none);
		expect(parseAclBatch(`${SID}\n${a}\n${a}\n${a}\nstray\n`, paths)).toEqual(none);
		// a warning in the middle
		expect(parseAclBatch(`${SID}\n${a}\nWARNING: slow\n${a}\n${a}\n`, paths)).toEqual(none);
		// the right count with a line that is no SDDL
		expect(parseAclBatch(`${SID}\n${a}\nWARNING: slow\n${a}\n`, paths)).toEqual(none);
	});

	test("CRLF line endings parse the same", () => {
		const out = `${SID}\r\nO:BAG:SYD:(A;;FA;;;BA)\r\n\r\nO:SYG:SYD:(A;;FA;;;SY)\r\n`;
		expect(parseAclBatch(out, paths)).toEqual({
			sid: SID,
			sddls: ["O:BAG:SYD:(A;;FA;;;BA)", "", "O:SYG:SYD:(A;;FA;;;SY)"],
		});
	});
});

describe("windowsSddlUnsafeReason (the sshd rule's Windows half, pure)", () => {
	// What a file under the host's ACL'd %ProgramData%\punktfunk actually looks like: owned by
	// Administrators, protected DACL, admin/SYSTEM/OWNER-RIGHTS full + Users read-execute.
	const LOCKED =
		"O:BAG:SYD:PAI(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;OW)(A;;0x1200a9;;;BU)";

	test("accepts the host's locked-down layout", () => {
		expect(windowsSddlUnsafeReason(LOCKED)).toBeNull();
	});

	test("accepts inherited allow ACEs spelled with token runs", () => {
		expect(
			windowsSddlUnsafeReason("O:SYG:SYD:(A;ID;FA;;;SY)(A;ID;FA;;;BA)(A;ID;FR;;;BU)"),
		).toBeNull();
	});

	test("refuses an untrusted owner", () => {
		expect(
			windowsSddlUnsafeReason("O:BUG:SYD:(A;;FA;;;SY)(A;;FA;;;BA)"),
		).toContain("owner");
		expect(
			windowsSddlUnsafeReason(
				"O:S-1-5-21-1111111111-2222222222-3333333333-1001G:SYD:(A;;FA;;;SY)",
			),
		).toContain("owner");
	});

	test("accepts the running account as owner and writer (the Unix 'your own file' rule)", () => {
		const me = "S-1-5-21-1111111111-2222222222-3333333333-1001";
		const sddl = `O:${me}G:SYD:(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;${me})`;
		expect(windowsSddlUnsafeReason(sddl)).toContain("owner");
		expect(windowsSddlUnsafeReason(sddl, me)).toBeNull();
	});

	test("refuses write-capable ACEs for non-admin principals, by token and by hex", () => {
		// BUILTIN\Users with modify (hex, as Windows renders 0x1301bf)
		expect(
			windowsSddlUnsafeReason(`${LOCKED}(A;;0x1301bf;;;BU)`),
		).toContain("BU");
		// Everyone with generic write
		expect(windowsSddlUnsafeReason(`${LOCKED}(A;;GW;;;WD)`)).toContain("WD");
		// Authenticated Users with file-write
		expect(windowsSddlUnsafeReason(`${LOCKED}(A;;FW;;;AU)`)).toContain("AU");
		// DELETE alone is enough (delete + recreate)
		expect(windowsSddlUnsafeReason(`${LOCKED}(A;;SD;;;BU)`)).toContain("BU");
		// WRITE_DAC alone is enough (rewrite the protection)
		expect(windowsSddlUnsafeReason(`${LOCKED}(A;;WD;;;BU)`)).toContain("BU");
		// an explicit user SID
		expect(
			windowsSddlUnsafeReason(
				`${LOCKED}(A;;FA;;;S-1-5-21-1111111111-2222222222-3333333333-1001)`,
			),
		).toContain("S-1-5-21");
	});

	test("accepts the runner principal's RX+WA grant, refuses real writes for it", () => {
		// `plugins enable` grants LocalService (RX,WA) on the unit dirs — bun's module loader
		// opens files requesting FILE_WRITE_ATTRIBUTES on top of read+execute (0x1201a9).
		// WA can't alter content, so it must not read as tamper-capable…
		expect(
			windowsSddlUnsafeReason(`${LOCKED}(A;OICIID;0x1201a9;;;LS)`),
		).toBeNull();
		// …but actual write-data for the service principal is still refused.
		expect(windowsSddlUnsafeReason(`${LOCKED}(A;;FW;;;LS)`)).toContain("LS");
	});

	test("inherit-only ACEs and deny ACEs don't trip it; unknown shapes fail closed", () => {
		// inherit-only: a template for children, grants nothing on this file
		expect(
			windowsSddlUnsafeReason(`${LOCKED}(A;OICIIO;FA;;;BU)`),
		).toBeNull();
		// deny ACEs only tighten
		expect(windowsSddlUnsafeReason(`${LOCKED}(D;;FA;;;BU)`)).toBeNull();
		// unknown rights token → treated as write-capable
		expect(windowsSddlUnsafeReason(`${LOCKED}(A;;ZZ;;;BU)`)).toContain("BU");
		// no DACL at all → refused
		expect(windowsSddlUnsafeReason("O:BAG:SY")).toContain("DACL");
	});
});

describe("supervision", () => {
	test("async-fn plugin runs with a facade client; clean return completes", async () => {
		const server = mockHost();
		const d = mkdirs("fn-plugin");
		const out = path.join(d.dir, "out.txt");
		write(
			path.join(d.scriptsDir, "fn.ts"),
			`export default { name: "fn", main: async (pf) => {
				const host = await pf.request("GET", "/host");
				require("node:fs").writeFileSync(${JSON.stringify(out)}, host.hostname);
			}};`,
		);
		const logs: string[] = [];
		try {
			const fiber = Effect.runFork(
				runner({
					...d,
					connect: { url: `http://127.0.0.1:${server.port}`, token: TOKEN },
					log: (l) => logs.push(l),
				}),
			);
			await waitFor(() => fs.existsSync(out));
			expect(fs.readFileSync(out, "utf8")).toBe("mock");
			await waitFor(() => logs.some((l) => l.includes("[fn] plugin completed")));
			await Effect.runPromise(Fiber.interrupt(fiber));
		} finally {
			server.stop(true);
		}
	});

	test("a crashing plugin is restarted with backoff", async () => {
		const server = mockHost();
		const d = mkdirs("crashy");
		const counter = path.join(d.dir, "count.txt");
		write(
			path.join(d.scriptsDir, "crashy.ts"),
			`import * as fs from "node:fs";
			export default { name: "crashy", main: async () => {
				const n = fs.existsSync(${JSON.stringify(counter)}) ? Number(fs.readFileSync(${JSON.stringify(counter)}, "utf8")) : 0;
				fs.writeFileSync(${JSON.stringify(counter)}, String(n + 1));
				throw new Error("boom " + n);
			}};`,
		);
		const logs: string[] = [];
		try {
			const fiber = Effect.runFork(
				runner({
					...d,
					connect: { url: `http://127.0.0.1:${server.port}`, token: TOKEN },
					restartBase: "20 millis",
					log: (l) => logs.push(l),
				}),
			);
			await waitFor(() => {
				try {
					return Number(fs.readFileSync(counter, "utf8")) >= 3;
				} catch {
					return false;
				}
			});
			expect(logs.some((l) => l.includes("[crashy] failed: "))).toBe(true);
			expect(logs.some((l) => l.includes("restarting (attempt 2)"))).toBe(true);
			await Effect.runPromise(Fiber.interrupt(fiber));
		} finally {
			server.stop(true);
		}
	});

	test("a plugin with a manifest gets a process of its own when asked (the Windows shape)", async () => {
		const d = mkdirs("own-process");
		const pkg = path.join(d.pluginsDir, "node_modules", "punktfunk-plugin-lonely");
		const counter = path.join(d.dir, "count.txt");
		write(
			path.join(pkg, "package.json"),
			JSON.stringify({
				name: "punktfunk-plugin-lonely",
				main: "index.ts",
				punktfunk: { schema: 1, id: "lonely" },
			}),
		);
		// Each run is a fresh process: a module-level counter would start at zero every time.
		write(
			path.join(pkg, "index.ts"),
			`import * as fs from "node:fs";
			const n = fs.existsSync(${JSON.stringify(counter)}) ? Number(fs.readFileSync(${JSON.stringify(counter)}, "utf8")) : 0;
			fs.writeFileSync(${JSON.stringify(counter)}, String(n + 1));
			console.error("lonely run " + n + " pid " + process.pid);
			process.exit(3);`,
		);
		const logs: string[] = [];
		// The child re-execs the runner bundle; here that is the CLI source, which bun runs as is.
		const entry = process.env.PUNKTFUNK_RUNNER_ENTRY;
		process.env.PUNKTFUNK_RUNNER_ENTRY = path.join(import.meta.dir, "..", "src", "runner-cli.ts");
		try {
			const fiber = Effect.runFork(
				runner({
					...d,
					configDir: d.dir,
					// The Windows shape: no sandbox, a process each. Linux would default to bwrap.
					sandbox: "off",
					ownProcess: true,
					restartBase: "20 millis",
					log: (l) => logs.push(l),
				}),
			);
			try {
				await waitFor(() => {
					try {
						return Number(fs.readFileSync(counter, "utf8")) >= 2;
					} catch {
						return false;
					}
				}, 20000);
			} catch (e) {
				// The supervisor's own lines say why the child never ran.
				throw new Error(`${e}\nrunner said:\n${logs.join("\n")}`);
			}
			await Effect.runPromise(Fiber.interrupt(fiber));
		} finally {
			if (entry === undefined) delete process.env.PUNKTFUNK_RUNNER_ENTRY;
			else process.env.PUNKTFUNK_RUNNER_ENTRY = entry;
		}
		const failed = logs.find((l) => l.includes("[punktfunk-plugin-lonely] failed: "));
		expect(failed).toContain("plugin process exited with 3");
		expect(failed).toContain("lonely run 0 pid");
		expect(logs.some((l) => l.includes("restarting (attempt 2)"))).toBe(true);
		// Two cold re-execs of the CLI source on a loaded runner outrun the 5 s default.
	}, 30000);

	test("a grants change restarts only the affected sandboxed plugin", async () => {
		const d = mkdirs("grant-restart");
		const packages = ["one", "two"];
		for (const id of packages) {
			const pkg = path.join(d.pluginsDir, "node_modules", `punktfunk-plugin-${id}`);
			write(
				path.join(pkg, "package.json"),
				JSON.stringify({
					name: `punktfunk-plugin-${id}`,
					main: "index.js",
					punktfunk: { schema: 1, id },
				}),
			);
			write(path.join(pkg, "index.js"), "export default {};");
		}
		write(
			path.join(d.pluginsDir, "package.json"),
			JSON.stringify({
				dependencies: Object.fromEntries(packages.map((id) => [`punktfunk-plugin-${id}`, "1.0.0"])),
			}),
		);
		const grants = (one: unknown[] = []) =>
			JSON.stringify({ one: { grants: one }, two: { grants: [] } });
		const grantsFile = path.join(d.dir, "plugin-run", "plugin-grants.json");
		fs.mkdirSync(path.dirname(grantsFile), { recursive: true });
		fs.writeFileSync(grantsFile, grants());

		const starts: Record<string, number> = { one: 0, two: 0 };
		const active: Record<string, number> = { one: 0, two: 0 };
		const logs: string[] = [];
		const fiber = Effect.runFork(
			runner({
				...d,
				sandbox: "on",
				configDir: d.dir,
				grantPollInterval: "20 millis",
				log: (line) => logs.push(line),
				sandboxProbe: () => ({ ok: true }),
				sandboxRun: (_unit, manifest) => {
					const id = manifest.id as "one" | "two";
					return Effect.scoped(
						Effect.acquireRelease(
							Effect.sync(() => {
								starts[id] += 1;
								active[id] += 1;
							}),
							() => Effect.sync(() => void (active[id] -= 1)),
						).pipe(Effect.andThen(Effect.never)),
					).pipe(Effect.as("plugin" as const));
				},
			}),
		);
		try {
			await waitFor(() => starts.one === 1 && starts.two === 1);
			const changed = grants([{ path: "/mnt/one", write: false }]);
			fs.writeFileSync(grantsFile, changed);
			await waitFor(() => starts.one === 2);
			expect(starts.two).toBe(1);
			expect(active).toEqual({ one: 1, two: 1 });
			const restartLines = () =>
				logs.filter((line) => line.includes("[runner] one: access changed — restarting"));
			expect(restartLines()).toHaveLength(1);
			expect(logs.some((line) => line.includes("[one] restarting (attempt 2)"))).toBe(false);
			fs.writeFileSync(grantsFile, changed);
			await new Promise((resolve) => setTimeout(resolve, 100));
			expect(starts).toEqual({ one: 2, two: 1 });
			expect(restartLines()).toHaveLength(1);
		} finally {
			await Effect.runPromise(Fiber.interrupt(fiber));
		}
		expect(active).toEqual({ one: 0, two: 0 });
	});

	test("a declared folder that appears or goes restarts only its plugin", async () => {
		const d = mkdirs("late-folder");
		const late = path.join("/tmp", `pf-late-folder-${process.pid}-${Date.now()}`);
		const reads: Record<string, string[]> = { one: [late], two: [] };
		for (const id of ["one", "two"]) {
			const pkg = path.join(d.pluginsDir, "node_modules", `punktfunk-plugin-${id}`);
			write(
				path.join(pkg, "package.json"),
				JSON.stringify({
					name: `punktfunk-plugin-${id}`,
					main: "index.js",
					punktfunk: { schema: 1, id, reads: reads[id] },
				}),
			);
			write(path.join(pkg, "index.js"), "export default {};");
		}
		write(
			path.join(d.pluginsDir, "package.json"),
			JSON.stringify({
				dependencies: { "punktfunk-plugin-one": "1.0.0", "punktfunk-plugin-two": "1.0.0" },
			}),
		);
		const starts: Record<string, number> = { one: 0, two: 0 };
		const fiber = Effect.runFork(
			runner({
				...d,
				sandbox: "on",
				configDir: d.dir,
				grantPollInterval: "20 millis",
				log: () => {},
				sandboxProbe: () => ({ ok: true }),
				sandboxRun: (_unit, manifest) =>
					Effect.sync(() => {
						starts[manifest.id as "one" | "two"] += 1;
					}).pipe(Effect.andThen(Effect.never), Effect.as("plugin" as const)),
			}),
		);
		try {
			await waitFor(() => starts.one === 1 && starts.two === 1);
			fs.mkdirSync(late);
			await waitFor(() => starts.one === 2);
			fs.rmdirSync(late);
			await waitFor(() => starts.one === 3);
			await new Promise((resolve) => setTimeout(resolve, 100));
			expect(starts).toEqual({ one: 3, two: 1 });
		} finally {
			fs.rmSync(late, { recursive: true, force: true });
			await Effect.runPromise(Fiber.interrupt(fiber));
		}
	});

	test("shutdown stops every sandboxed plugin at once", async () => {
		const d = mkdirs("stop-together");
		const packages = ["one", "two"];
		for (const id of packages) {
			const pkg = path.join(d.pluginsDir, "node_modules", `punktfunk-plugin-${id}`);
			write(
				path.join(pkg, "package.json"),
				JSON.stringify({ name: `punktfunk-plugin-${id}`, main: "index.js", punktfunk: { schema: 1, id } }),
			);
			write(path.join(pkg, "index.js"), "export default {};");
		}
		write(
			path.join(d.pluginsDir, "package.json"),
			JSON.stringify({
				dependencies: Object.fromEntries(packages.map((id) => [`punktfunk-plugin-${id}`, "1.0.0"])),
			}),
		);
		let running = 0;
		let stopping = 0;
		let most = 0;
		const fiber = Effect.runFork(
			runner({
				...d,
				sandbox: "on",
				configDir: d.dir,
				log: () => {},
				sandboxProbe: () => ({ ok: true }),
				// A sandbox whose plugin takes a while to stop.
				sandboxRun: () =>
					Effect.callback<"plugin">(() => {
						running += 1;
						return Effect.sync(() => {
							stopping += 1;
							most = Math.max(most, stopping);
						}).pipe(
							Effect.andThen(Effect.sleep("100 millis")),
							Effect.andThen(Effect.sync(() => void (stopping -= 1))),
						);
					}),
			}),
		);
		await waitFor(() => running === 2);
		await Effect.runPromise(Fiber.interrupt(fiber));
		expect(most).toBe(2);
	});

	test("a bare script is one-shot: runs on import, never restarts", async () => {
		const d = mkdirs("bare");
		const counter = path.join(d.dir, "ran.txt");
		write(
			path.join(d.scriptsDir, "once.ts"),
			`import * as fs from "node:fs";
			const n = fs.existsSync(${JSON.stringify(counter)}) ? Number(fs.readFileSync(${JSON.stringify(counter)}, "utf8")) : 0;
			fs.writeFileSync(${JSON.stringify(counter)}, String(n + 1));`,
		);
		const logs: string[] = [];
		const fiber = Effect.runFork(
			runner({ ...d, restartBase: "20 millis", log: (l) => logs.push(l) }),
		);
		await waitFor(() => logs.some((l) => l.includes("[once] script completed")));
		await new Promise((r) => setTimeout(r, 200)); // would have restarted by now
		expect(fs.readFileSync(counter, "utf8")).toBe("1");
		await Effect.runPromise(Fiber.interrupt(fiber));
	});

	test("a plugin package without a manifest does not run while sandboxing is on", async () => {
		const d = mkdirs("no-manifest");
		const ran = path.join(d.dir, "ran.txt");
		const pkg = path.join(d.pluginsDir, "node_modules", "punktfunk-plugin-bare");
		write(
			path.join(pkg, "package.json"),
			JSON.stringify({ name: "punktfunk-plugin-bare", main: "index.js" }),
		);
		write(
			path.join(pkg, "index.js"),
			`import * as fs from "node:fs"; fs.writeFileSync(${JSON.stringify(ran)}, "1");`,
		);
		const logs: string[] = [];
		const fiber = Effect.runFork(
			runner({ ...d, configDir: d.dir, sandbox: "on", log: (l) => logs.push(l) }),
		);
		await waitFor(() => logs.some((l) => l.includes("not starting punktfunk-plugin-bare")));
		await new Promise((r) => setTimeout(r, 200)); // would have imported by now
		await Effect.runPromise(Fiber.interrupt(fiber));
		expect(logs.some((l) => l.includes("starting punktfunk-plugin-bare ("))).toBe(false);
		expect(fs.existsSync(ran)).toBe(false);
	});

	const noSandbox = { ok: false as const, reason: "no user namespaces" };

	test("a box that builds no sandbox ends the runner before a plugin or a script starts", async () => {
		const d = mkdirs("no-sandbox");
		const pkg = path.join(d.pluginsDir, "node_modules", "punktfunk-plugin-demo");
		write(
			path.join(pkg, "package.json"),
			JSON.stringify({
				name: "punktfunk-plugin-demo",
				main: "index.js",
				punktfunk: { schema: 1, id: "demo" },
			}),
		);
		write(path.join(pkg, "index.js"), "export default {};");
		const ran = path.join(d.dir, "ran.txt");
		write(
			path.join(d.scriptsDir, "once.ts"),
			`import * as fs from "node:fs"; fs.writeFileSync(${JSON.stringify(ran)}, "1");`,
		);
		let attempts = 0;
		const logs: string[] = [];
		const options = {
			...d,
			configDir: d.dir,
			sandbox: "on" as const,
			log: (l: string) => logs.push(l),
			sandboxRun: () =>
				Effect.sync(() => {
					attempts += 1;
				}).pipe(Effect.andThen(Effect.never), Effect.as("plugin" as const)),
		};
		const ended = await Effect.runPromiseExit(
			runner({ ...options, sandboxProbe: () => noSandbox }),
		);
		expect(runnerExitStatus(ended)).toBe(SANDBOX_REFUSED_EXIT);
		expect(attempts).toBe(0);
		expect(fs.existsSync(ran)).toBe(false);
		const about = (text: string) => logs.filter((l) => l.includes(text));
		expect(about("can't be sandboxed here: no user namespaces")).toHaveLength(1);
		expect(about("stopping instead of running punktfunk-plugin-demo")).toHaveLength(1);
		expect(about("] starting ")).toEqual([]);
		// What the host's health check reads, until a start gets past the probe.
		const refusal = path.join(d.dir, "plugin-state", "runner.refused");
		expect(fs.readFileSync(refusal, "utf8")).toBe("no user namespaces\n");
		const fiber = Effect.runFork(runner({ ...options, sandboxProbe: () => ({ ok: true }) }));
		await waitFor(() => attempts === 1);
		await Effect.runPromise(Fiber.interrupt(fiber));
		expect(fs.existsSync(refusal)).toBe(false);
	});

	test("with no plugin installed, a box that builds no sandbox still runs its scripts", async () => {
		const d = mkdirs("no-sandbox-scripts");
		write(path.join(d.scriptsDir, "once.ts"), "export {};");
		const logs: string[] = [];
		const fiber = Effect.runFork(
			runner({
				...d,
				configDir: d.dir,
				sandbox: "on",
				log: (l) => logs.push(l),
				sandboxProbe: () => noSandbox,
			}),
		);
		await waitFor(() => logs.some((l) => l.includes("[once] script completed")));
		// Still up: what ends it is the interrupt, which is not a refusal.
		await Effect.runPromise(Fiber.interrupt(fiber));
		expect(runnerExitStatus(await Effect.runPromise(Fiber.await(fiber)))).toBe(0);
		expect(logs.some((l) => l.includes("none would start, so scripts still run"))).toBe(true);
		expect(fs.existsSync(path.join(d.dir, "plugin-state", "runner.refused"))).toBe(false);
	});

	test("every supervisor leaves the runner stopped on the refusal status", () => {
		const repo = path.join(import.meta.dir, "..", "..");
		const read = (rel: string) => fs.readFileSync(path.join(repo, rel), "utf8");
		for (const unit of ["punktfunk-scripting.service", "punktfunk-scripting-seat@.service"]) {
			expect(read(`scripts/${unit}`)).toContain(
				`\nRestartPreventExitStatus=${SANDBOX_REFUSED_EXIT}\n`,
			);
		}
		// NixOS runs that same unit: the scripting package installs it, and the module's drop-in
		// leaves the status alone.
		expect(read("packaging/nix/packages.nix")).toContain(
			"install -Dm0644 scripts/punktfunk-scripting.service",
		);
		expect(read("packaging/nix/nixos-module.nix")).not.toContain("RestartPreventExitStatus");
		expect(read("scripts/windows/scripting-run.cmd")).toContain(
			`if %ERRORLEVEL% EQU ${SANDBOX_REFUSED_EXIT} exit /b 0`,
		);
	});

	test("shutdown interrupts an Effect plugin STRUCTURALLY — its finalizer runs", async () => {
		const server = mockHost();
		const d = mkdirs("finalizer");
		const acquired = path.join(d.dir, "acquired.txt");
		const released = path.join(d.dir, "released.txt");
		write(
			path.join(d.scriptsDir, "holder.ts"),
			`import { Effect } from "effect";
			import * as fs from "node:fs";
			export default { name: "holder", main: Effect.scoped(Effect.gen(function* () {
				yield* Effect.acquireRelease(
					Effect.sync(() => fs.writeFileSync(${JSON.stringify(acquired)}, "1")),
					() => Effect.sync(() => fs.writeFileSync(${JSON.stringify(released)}, "1")),
				);
				yield* Effect.never; // hold the resource for the plugin's lifetime
			})) };`,
		);
		try {
			const fiber = Effect.runFork(
				runner({
					...d,
					connect: { url: `http://127.0.0.1:${server.port}`, token: TOKEN },
					log: () => {},
				}),
			);
			await waitFor(() => fs.existsSync(acquired));
			expect(fs.existsSync(released)).toBe(false);
			await Effect.runPromise(Fiber.interrupt(fiber)); // the SIGTERM path
			await waitFor(() => fs.existsSync(released));
		} finally {
			server.stop(true);
		}
	});

	const leaseHost = (id: string, calls: string[]) =>
		Bun.serve({
			port: 0,
			fetch(req) {
				if (new URL(req.url).pathname !== `/api/v1/plugins/${id}`)
					return Response.json({ hostname: "mock" });
				calls.push(req.method);
				return new Response(null, { status: 204 });
			},
		});

	test("a package holds a lease while it runs and gives it back", async () => {
		const calls: string[] = [];
		const server = leaseHost("quiet", calls);
		const d = mkdirs("lease");
		const file = path.join(d.pluginsDir, "index.ts");
		write(file, `export default { name: "quiet", main: () => new Promise(() => {}) };`);
		const fiber = Effect.runFork(
			superviseUnit(
				{ name: "quiet", file, packageDir: d.pluginsDir },
				{
					connect: { url: `http://127.0.0.1:${server.port}`, token: TOKEN },
					log: () => {},
					leaseSettle: "1 millis",
					ownProcess: false,
				},
			),
		);
		try {
			await waitFor(() => calls.includes("PUT"));
			await Effect.runPromise(Fiber.interrupt(fiber));
			expect(calls).toEqual(["PUT", "DELETE"]);
		} finally {
			server.stop(true);
		}
	});

	test("a plugin in a child process holds its lease from the supervisor", async () => {
		const calls: string[] = [];
		const server = leaseHost("boxed", calls);
		const d = mkdirs("lease-child");
		const fiber = Effect.runFork(
			superviseUnit(
				{
					name: "@punktfunk/plugin-boxed",
					file: path.join(d.pluginsDir, "index.js"),
					packageDir: d.pluginsDir,
					manifest: { schema: 1, id: "boxed" },
				},
				{
					connect: { url: `http://127.0.0.1:${server.port}`, token: TOKEN },
					configDir: d.dir,
					log: () => {},
					leaseSettle: "1 millis",
					sandbox: "on",
					sandboxRun: () => Effect.never,
				},
			),
		);
		try {
			await waitFor(() => calls.includes("PUT"));
			await Effect.runPromise(Fiber.interrupt(fiber));
			expect(calls).toEqual(["PUT", "DELETE"]);
		} finally {
			server.stop(true);
		}
	});

	test("a plugin that dies at start never takes a lease", async () => {
		const calls: string[] = [];
		const logs: string[] = [];
		const server = leaseHost("doomed", calls);
		const d = mkdirs("lease-doomed");
		const file = path.join(d.pluginsDir, "index.ts");
		write(file, `export default { name: "doomed", main: async () => { throw new Error("no"); } };`);
		const fiber = Effect.runFork(
			superviseUnit(
				{ name: "doomed", file, packageDir: d.pluginsDir },
				{
					connect: { url: `http://127.0.0.1:${server.port}`, token: TOKEN },
					log: (l) => logs.push(l),
					leaseSettle: "1 hour",
					ownProcess: false,
					restartBase: "1 millis",
				},
			),
		);
		try {
			await waitFor(() => logs.some((l) => l.includes("restarting")));
			await Effect.runPromise(Fiber.interrupt(fiber));
			expect(calls).toEqual([]);
		} finally {
			server.stop(true);
		}
	});

	test("supervised unit ends cleanly when its plugin completes (no spin)", async () => {
		const server = mockHost();
		const d = mkdirs("done");
		write(
			path.join(d.scriptsDir, "done.ts"),
			`export default { name: "done", main: async () => {} };`,
		);
		const logs: string[] = [];
		try {
			await Effect.runPromise(
				superviseUnit(
					{ name: "done", file: path.join(d.scriptsDir, "done.ts") },
					{
						connect: { url: `http://127.0.0.1:${server.port}`, token: TOKEN },
						log: (l) => logs.push(l),
						restartBase: "10 millis",
					},
				),
			);
			expect(logs.filter((l) => l.includes("restarting")).length).toBe(0);
		} finally {
			server.stop(true);
		}
	});
});

test("a seat's runner dials its seat's pipe, never the box's", () => {
	const seat = "0123456789abcdef0123456789abcdef";
	expect(pipeName("steam", seat)).toBe(`\\\\.\\pipe\\punktfunk-seat-${seat}-plugin-steam`);
	expect(pipeName("steam", undefined)).toBe("\\\\.\\pipe\\punktfunk-plugin-steam");
	expect(pipeName("steam", "../x")).toBe("\\\\.\\pipe\\punktfunk-plugin-steam");
});

describe("a Windows plugin child's way to the host", () => {
	const unit = {
		name: "steam",
		file: "/p/index.js",
		manifest: { id: "steam" },
	};

	// It sends a bearer, and a pipe's server is whoever holds the name first.
	test("a process of its own never gets a pipe", () => {
		const saved = process.env.PUNKTFUNK_MGMT_UNIX;
		process.env.PUNKTFUNK_MGMT_UNIX = pipeName("steam", undefined);
		try {
			const env = ownProcessEnv({ configDir: "/cfg" });
			expect(env.PUNKTFUNK_MGMT_UNIX).toBeUndefined();
			expect(env.PUNKTFUNK_CONFIG_DIR).toBe("/cfg");
		} finally {
			if (saved === undefined) delete process.env.PUNKTFUNK_MGMT_UNIX;
			else process.env.PUNKTFUNK_MGMT_UNIX = saved;
		}
	});

	test("a container keeps its pipe, and its page goes over it", () => {
		const env = containerEnv(unit, {}, () => true);
		expect(env.PUNKTFUNK_MGMT_UNIX).toBe(pipeName("steam", process.env.PUNKTFUNK_SEAT_ID));
		expect(env.PUNKTFUNK_MGMT_URL).toBe("http://punktfunk.host");
		expect(env.PUNKTFUNK_UI_CHANNEL).toBe("steam");
		expect(containerEnv(unit, {}, () => false).PUNKTFUNK_MGMT_UNIX).toBeUndefined();
	});
});

describe("a Windows runner whose launcher is gone", () => {
	test("this process runs, a pid nobody has does not", () => {
		expect(isRunning(process.pid)).toBe(true);
		expect(isRunning(0x7ffffffe)).toBe(false);
	});

	test("it stops once, at the first look that finds no launcher", async () => {
		const looks: number[] = [];
		let up = 2;
		let stops = 0;
		const running = (pid: number) => {
			looks.push(pid);
			return up-- > 0;
		};
		stopWithLauncher(4242, () => stops++, running, 5);
		await new Promise((resolve) => setTimeout(resolve, 80));
		expect(stops).toBe(1);
		expect(looks).toEqual([4242, 4242, 4242]);
	});
});
