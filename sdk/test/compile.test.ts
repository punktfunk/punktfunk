// Plugins compiled ahead of time: which units compile, what names a compiled file, what the
// runner deletes at start, when a unit waits for its compile or falls back, and one real compile
// through the `--compile-unit` subcommand, run with `--aot-program-file`.
import { afterAll, describe, expect, test } from "bun:test";
import { Effect, Fiber } from "effect";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import {
	availableMemory,
	changeCount,
	COMPILE_PLATFORMS,
	type CompileInputs,
	CompiledPlugins,
	compileInputs,
	compileKey,
	compiledDirs,
	compiledName,
	compiles,
	copyProgram,
	entryText,
	fallsBack,
	installProgram,
	isRunnerFile,
	isStreaming,
	lacksUnit,
	lockFor,
	markerFor,
	openProgram,
	programFault,
	realPaths,
	refusedProgram,
	removeWork,
	staleCompile,
	staleEntries,
	UNCOMPILABLE_EXIT,
	unmappable,
} from "../src/compile.js";
import { runner, type Unit } from "../src/runner.js";
import { spawnUnitChild, unitArgv } from "../src/runner-linux.js";
import {
	BASE_ARGV,
	compileArgv,
	SANDBOX_EXEC,
	SEATBELT_BASE,
	sandboxEnv,
	seatbeltCompileProfile,
	seatbeltEnv,
	seatbeltProfile,
} from "../src/sandbox.js";

const ROOT = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "pf-compile-")));

// What Bun 1.5.0 for macOS arm64 printed for `--aot-program-file` when signed with
// `codesign -o runtime` and bun.entitlements, but without disable-library-validation.
const UNMAPPABLE = "error: can't run this executable's compiled code: its code could not be mapped as executable memory";
afterAll(() => fs.rmSync(ROOT, { recursive: true, force: true }));

const write = (file: string, text: string): string => {
	fs.mkdirSync(path.dirname(file), { recursive: true });
	fs.writeFileSync(file, text);
	return file;
};

/** A plugins folder with `@demo/plugin-x` installed at `version` and locked at `locked`. */
const installed = (name: string, version = "1.2.3", locked = version) => {
	const plugins = path.join(ROOT, name, "plugins");
	const packageDir = path.join(plugins, "node_modules", "@demo", "plugin-x");
	write(
		path.join(packageDir, "package.json"),
		JSON.stringify({ name: "@demo/plugin-x", version, main: "index.js", punktfunk: { schema: 1, id: "x" } }),
	);
	const file = write(path.join(packageDir, "index.js"), "export default {};");
	write(
		path.join(plugins, "bun.lock"),
		`{\n  "packages": {\n    "@demo/plugin-x": ["@demo/plugin-x@${locked}", "", {}, "sha512-abc"],\n  }\n}\n`,
	);
	const unit = { name: "@demo/plugin-x", file, packageDir, manifest: { schema: 1, id: "x" } };
	return { plugins, packageDir, unit };
};

describe("which runners compile", () => {
	test("Linux, macOS and Windows with the sandbox on, unless switched off", () => {
		for (const platform of ["linux", "darwin", "win32"]) {
			expect(compiles("on", platform, {})).toBe(true);
			expect(compiles("off", platform, {})).toBe(false);
			for (const v of ["off", "0", "false", "OFF"])
				expect(compiles("on", platform, { PUNKTFUNK_PLUGIN_COMPILE: v })).toBe(false);
		}
		expect(compiles("on", "freebsd", {})).toBe(false);
	});

	test("a Windows seat's runner never compiles", () => {
		const seat = "0123456789abcdef0123456789abcdef";
		expect(compiles("on", "win32", { PUNKTFUNK_SEAT_ID: seat })).toBe(false);
		expect(compiles("on", "win32", { PUNKTFUNK_SEAT_ID: "../x" })).toBe(true);
		expect(compiles("on", "linux", { PUNKTFUNK_SEAT_ID: seat })).toBe(true);
	});
});

describe("where compiled plugins go", () => {
	test("Linux and macOS in the plugins folder, Windows beside it, with a work folder of its own", () => {
		const own = path.join("c", "plugins", ".compiled");
		for (const platform of ["linux", "darwin"])
			expect(compiledDirs(path.join("c", "plugins"), "c", platform)).toEqual({ dir: own, workRoot: own });
		expect(compiledDirs(path.join("c", "plugins"), "c", "win32")).toEqual({
			dir: path.join("c", "plugin-compiled"),
			workRoot: path.join("c", "plugin-compiled", "work"),
		});
	});

	test("Windows empties the work folder at start and keeps it", () => {
		const config = path.join(ROOT, "win-layout");
		const pluginsDir = path.join(config, "plugins");
		const compiled = new CompiledPlugins(pluginsDir, write(path.join(config, "r.js"), "// r"), [], config, "win32");
		const old = write(path.join(compiled.dir, "x-k.aot"), "program");
		const copy = write(path.join(compiled.dir, ".work-1a2b.aot"), "half");
		write(path.join(compiled.workRoot, ".work-1", "f"), "half");
		write(path.join(compiled.workRoot, "package.json"), '{ "type": "commonjs" }');
		compiled.clean([], () => {});
		expect([fs.existsSync(old), fs.existsSync(copy)]).toEqual([false, false]);
		expect(fs.readdirSync(compiled.workRoot)).toEqual([]);
	});

	// What a Windows compile container named in a warning: the runner bundle with `/`.
	test("a warning about the runner bundle is the runner's own in Bun's Windows spelling", () => {
		const runner = "C:\\Users\\Public\\x\\inst\\scripting\\runner-cli.js";
		expect(isRunnerFile("C:/Users/Public/x/inst/scripting/runner-cli.js", runner, path.win32)).toBe(true);
		expect(isRunnerFile("C:/Users/Public/x/cfg/plugins/node_modules/p/index.js", runner, path.win32)).toBe(false);
		expect(isRunnerFile("", runner, path.win32)).toBe(false);
	});
});

describe("compileKey", () => {
	const base: CompileInputs = {
		bun: "1.5.0",
		revision: "abc",
		runner: "r1",
		file: "/p/node_modules/@demo/plugin-x/index.js",
		name: "@demo/plugin-x",
		version: "1.2.3",
		lock: "lock-1",
	};
	test("moves with Bun, the runner bundle, the lock or the plugin, and not otherwise", () => {
		const key = compileKey(base);
		expect(compileKey({ ...base })).toBe(key);
		for (const change of [
			{ bun: "1.5.1" },
			{ revision: "abd" },
			{ runner: "r2" },
			{ lock: "lock-2" },
			{ file: "/p/node_modules/@demo/plugin-x/dist/index.js" },
			{ name: "@demo/plugin-y" },
			{ version: "1.2.4" },
		])
			expect(compileKey({ ...base, ...change })).not.toBe(key);
	});

	test("names a file per unit and key", () => {
		expect(compiledName("@demo/plugin-x", "k1")).toBe("_demo_plugin-x-k1.aot");
	});
});

describe("compileInputs", () => {
	test("an installed package the lock pins compiles", () => {
		const { plugins, unit } = installed("pinned");
		expect(compileInputs(unit, plugins, "r")).toMatchObject({ name: "@demo/plugin-x", version: "1.2.3" });
	});

	test("a loose script, a package without a manifest, or a TypeScript entry runs as before", () => {
		const { plugins, unit } = installed("kinds");
		expect(compileInputs({ name: "s", file: unit.file }, plugins, "r")).toBeUndefined();
		expect(compileInputs({ ...unit, manifest: undefined }, plugins, "r")).toBeUndefined();
		expect(compileInputs({ ...unit, file: unit.file.replace(".js", ".ts") }, plugins, "r")).toBeUndefined();
	});

	test("a version the lock doesn't pin runs as before", () => {
		const { plugins, unit } = installed("unpinned", "1.2.4", "1.2.3");
		expect(compileInputs(unit, plugins, "r")).toBeUndefined();
	});

	test("a linked package runs as before", () => {
		const { plugins, packageDir, unit } = installed("linked");
		const source = path.join(ROOT, "linked", "source");
		fs.renameSync(packageDir, source);
		fs.symlinkSync(source, packageDir);
		expect(compileInputs(unit, plugins, "r")).toBeUndefined();
	});
});

describe("the lock part of the key", () => {
	const plugins = ["@demo/plugin-x", "@demo/plugin-b", "@demo/plugin-c"];
	const X = '"@demo/plugin-x": ["@demo/plugin-x@1.2.3", "", { "dependencies": { "@punktfunk/host": "^0.6.0" } }, "sha512-x"]';
	const SDK = '"@punktfunk/host": ["@punktfunk/host@0.6.0", "", {}, "sha512-h"]';
	const B = '"@demo/plugin-b": ["@demo/plugin-b@0.1.0", "", {}, "sha512-b"]';
	const B_OWN = '"@demo/plugin-b/effect": ["effect@4.0.0", "", {}, "sha512-e"]';
	const C = '"@demo/plugin-c": ["@demo/plugin-c@2.0.0", "", {}, "sha512-c"]';
	/** A `bun.lock` as bun writes it, with `deps` in its workspace and `entries` as its packages. */
	const lock = (deps: string[], entries: string[]) =>
		`{\n  "lockfileVersion": 1,\n  "workspaces": {\n    "": {\n      "dependencies": {\n${deps
			.map((d) => `        "${d}": "1",\n`)
			.join("")}      },\n    },\n  },\n  "packages": {\n${entries.map((e) => `    ${e},\n\n`).join("")}  }\n}\n`;

	test("another plugin's install, update or removal keeps the file name", () => {
		const { plugins: dir, unit } = installed("narrow");
		const target = () => new CompiledPlugins(dir, write(path.join(dir, "..", "r.js"), "// r"), plugins).target(unit);
		const at = (text: string) => {
			write(path.join(dir, "bun.lock"), text);
			return target();
		};
		const name = at(lock(["@demo/plugin-x", "@demo/plugin-b"], [X, SDK, B, B_OWN]));
		expect(name).toBeDefined();
		// B updated, C installed, B removed, and the entries in another order.
		expect(at(lock(["@demo/plugin-x", "@demo/plugin-b"], [X, SDK, B.replaceAll("0.1.0", "0.2.0"), B_OWN]))).toBe(name);
		expect(at(lock(["@demo/plugin-x", "@demo/plugin-b", "@demo/plugin-c"], [X, SDK, B, B_OWN, C]))).toBe(name);
		expect(at(lock(["@demo/plugin-x"], [SDK, X]))).toBe(name);
		// The shared SDK, or the plugin's own bytes, move it.
		expect(at(lock(["@demo/plugin-x"], [X, SDK.replaceAll("0.6.0", "0.6.1")]))).not.toBe(name);
		expect(at(lock(["@demo/plugin-x"], [X.replace("sha512-x", "sha512-y"), SDK]))).not.toBe(name);
	});

	test("a lock it can't read counts whole", () => {
		expect(lockFor("not a lock", "x", [])).toBe("not a lock");
		expect(lockFor('{\n  "packages": {\n    "x": [\n  }\n}\n', "x", [])).toContain('"x": [');
	});
});

describe("the compile's sources", () => {
	test("the entry sets the loader before it imports the runner", () => {
		expect(entryText("/p/a.js", "/r/runner-cli.js")).toBe(
			'globalThis.__punktfunkUnit = { file: "/p/a.js", load: () => import("/p/a.js") };\n' +
				'await import("/r/runner-cli.js");\n',
		);
	});

	test("every import.meta path becomes the file's real one", () => {
		const file = "/p/node_modules/x/lib/inner.js";
		const source = [
			'new URL("./ui/", import.meta.url)',
			"import.meta.dir + import.meta.dirname",
			"import.meta.path + import.meta.filename",
			"import.meta.resolve('y'); import.meta.directory; import.meta.url_x",
		].join("\n");
		expect(realPaths(source, file).split("\n")).toEqual([
			'new URL("./ui/", "file:///p/node_modules/x/lib/inner.js")',
			'"/p/node_modules/x/lib" + "/p/node_modules/x/lib"',
			'"/p/node_modules/x/lib/inner.js" + "/p/node_modules/x/lib/inner.js"',
			"import.meta.resolve('y'); import.meta.directory; import.meta.url_x",
		]);
	});

	test("a $ in the path stays as it is", () => {
		expect(realPaths("import.meta.dir + import.meta.path", "/p/a$&b$'c/x.js")).toBe(
			`"/p/a$&b$'c" + "/p/a$&b$'c/x.js"`,
		);
	});
});

describe("cleanup at start", () => {
	test("deletes every program file no current key names, and every work folder", () => {
		const keep = new Set(["a-k1.aot", "c-k1.skip"]);
		expect(
			staleEntries(["a-k1.aot", "a-k0.aot", "b-k9.aot", ".work-x1", "notes", "c-k1.skip", "c-k0.skip"], keep),
		).toEqual(["a-k0.aot", "b-k9.aot", ".work-x1", "c-k0.skip"]);
	});

	test("the runner keeps the current file and drops the rest", () => {
		const { plugins, unit } = installed("clean");
		const runner = write(path.join(ROOT, "clean", "runner-cli.js"), "// runner");
		const compiled = new CompiledPlugins(plugins, runner);
		const current = compiled.target(unit) as string;
		write(current, "program");
		const old = write(path.join(compiled.dir, compiledName(unit.name, "0".repeat(32))), "old");
		const work = path.join(compiled.dir, ".work-abc");
		write(path.join(work, "unit.aot"), "half");
		compiled.clean([unit], () => {});
		expect(fs.readdirSync(compiled.dir)).toEqual([path.basename(current)]);
		expect(fs.existsSync(old)).toBe(false);
		expect(compiled.fileFor(unit)).toBe(current);
		compiled.refuse(unit, current);
		expect(compiled.fileFor(unit)).toBeUndefined();
		expect(fs.existsSync(current)).toBe(false);
	});

	test("a work folder a compile left read-only goes, and a link in it is not followed", () => {
		const { plugins, unit } = installed("readonly");
		const compiled = new CompiledPlugins(plugins, write(path.join(ROOT, "readonly", "r.js"), "// r"));
		const outside = write(path.join(ROOT, "readonly", "outside", "keep.txt"), "keep");
		const work = path.join(compiled.dir, ".work-ro");
		write(path.join(work, "x", "y", "f"), "f");
		fs.symlinkSync(path.dirname(outside), path.join(work, "x", "link"));
		fs.chmodSync(path.join(work, "x", "y"), 0o500);
		fs.chmodSync(path.join(work, "x"), 0o500);
		// Root ignores a folder's mode, so the plain delete fails only for another user.
		if (process.getuid?.() !== 0) expect(() => fs.rmSync(work, { recursive: true, force: true })).toThrow();
		compiled.clean([unit], () => {});
		expect(fs.existsSync(work)).toBe(false);
		expect(fs.readFileSync(outside, "utf8")).toBe("keep");
		expect(removeWork(path.join(compiled.dir, "none"))).toBe(true);
	});

	test("a current marker keeps its plugin from compiling, a stale one goes at start", () => {
		const { plugins, unit } = installed("marker");
		const compiled = new CompiledPlugins(plugins, write(path.join(ROOT, "marker", "r.js"), "// r"));
		const target = compiled.target(unit) as string;
		expect(compiled.waits(unit)).toBe(true);
		fs.mkdirSync(compiled.dir, { recursive: true });
		expect(compiled.markUncompilable(target, "x.js:2: TS100064")).toContain("TS100064");
		expect(fs.readFileSync(markerFor(target), "utf8")).toBe("x.js:2: TS100064\n");
		expect(compiled.waits(unit)).toBe(false);
		expect(compiled.fileFor(unit)).toBeUndefined();
		const stale = write(path.join(compiled.dir, compiledName(unit.name, "0".repeat(32)).replace(".aot", ".skip")), "old");
		compiled.clean([unit], () => {});
		expect(fs.existsSync(stale)).toBe(false);
		expect(fs.existsSync(markerFor(target))).toBe(true);
	});

	test("a new runner bundle names a new file", () => {
		const { plugins, unit } = installed("rebundle");
		const runner = write(path.join(ROOT, "rebundle", "runner-cli.js"), "// one");
		const before = new CompiledPlugins(plugins, runner).target(unit);
		write(runner, "// two");
		expect(new CompiledPlugins(plugins, runner).target(unit)).not.toBe(before);
	});
});

describe("the compile output check", () => {
	const setup = (name: string) => {
		const dir = path.join(ROOT, name);
		const compiled = new CompiledPlugins(path.join(dir, "plugins"), write(path.join(dir, "r.js"), "// r"));
		const secret = write(path.join(dir, "secret.txt"), "secret");
		fs.chmodSync(secret, 0o600);
		return { dir, compiled, secret, target: path.join(dir, "x.aot") };
	};

	test("refuses a link, an empty file and no file, and leaves a link's target as it was", () => {
		const { dir, compiled, secret, target } = setup("outputs");
		fs.symlinkSync(secret, path.join(dir, "link.aot"));
		write(path.join(dir, "empty.aot"), "");
		expect(installProgram(path.join(dir, "link.aot"), target, compiled)).toBe("its output is not a plain file");
		expect(fs.statSync(secret).mode & 0o7777).toBe(0o600);
		expect(installProgram(path.join(dir, "empty.aot"), target, compiled)).toBe("its output is empty");
		expect(installProgram(path.join(dir, "none.aot"), target, compiled)).toBe("it wrote no program");
		expect(fs.existsSync(target)).toBe(false);
	});

	test("refuses a hard link, a folder and a FIFO, without waiting on the FIFO", () => {
		const { dir, compiled, target } = setup("outputs-kinds");
		const one = write(path.join(dir, "one.aot"), "program");
		fs.linkSync(one, path.join(dir, "two.aot"));
		fs.mkdirSync(path.join(dir, "folder.aot"));
		expect(Bun.spawnSync(["mkfifo", path.join(dir, "fifo.aot")]).exitCode).toBe(0);
		for (const name of ["one.aot", "folder.aot", "fifo.aot"])
			expect(installProgram(path.join(dir, name), target, compiled)).toBe("its output is not a plain file");
	});

	// The work folder's rule names a capability no other folder grants; the installed copy
	// inherits the program folder's rules alone.
	test.skipIf(process.platform !== "win32")("the installed file carries no rule of the work folder", () => {
		const sid = "S-1-15-3-1024-1-2-3-4-5-6-7-8";
		const dir = path.join(ROOT, "acl");
		const work = path.join(dir, "work");
		fs.mkdirSync(work, { recursive: true });
		expect(Bun.spawnSync(["icacls", work, "/grant", `*${sid}:(OI)(CI)(M)`]).exitCode).toBe(0);
		const out = write(path.join(work, "unit.aot"), "program");
		const rules = (file: string) => Bun.spawnSync(["icacls", file]).stdout.toString();
		expect(rules(out)).toContain(sid);
		const compiled = new CompiledPlugins(path.join(dir, "plugins"), write(path.join(dir, "r.js"), "// r"));
		const target = path.join(dir, "x.aot");
		expect(installProgram(out, target, compiled)).toBeUndefined();
		expect(rules(target)).not.toContain(sid);
	});

	test("installs a new 0644 file and leaves the compile's own file as it was", () => {
		const { dir, compiled, target } = setup("mode");
		const out = write(path.join(dir, "unit.aot"), "program");
		fs.chmodSync(out, 0o4777);
		expect(installProgram(out, target, compiled)).toBeUndefined();
		const st = fs.statSync(target);
		expect(st.mode & 0o7777).toBe(0o644);
		expect(st.ino).not.toBe(fs.statSync(out).ino);
		expect(fs.statSync(out).mode & 0o7777).toBe(0o4777);
		expect(fs.readFileSync(target, "utf8")).toBe("program");
	});

	test("a link swapped in after the open installs the bytes that were opened, never the link's target", () => {
		const { dir, secret, target } = setup("swap");
		const out = write(path.join(dir, "unit.aot"), "program");
		const fd = openProgram(out);
		if (typeof fd === "string") throw new Error(fd);
		const opened = fs.fstatSync(fd).ino;
		fs.rmSync(out);
		fs.symlinkSync(secret, out);
		try {
			expect(copyProgram(fd, target)).toBeUndefined();
		} finally {
			fs.closeSync(fd);
		}
		expect(fs.readFileSync(target, "utf8")).toBe("program");
		expect(fs.statSync(target).ino).not.toBe(opened);
		expect(fs.statSync(secret).mode & 0o7777).toBe(0o600);
		expect(fs.readdirSync(dir).filter((n) => n.startsWith(".work-"))).toEqual([]);
	});

	test("copies no more than the cap, and leaves nothing half installed", () => {
		const { dir, target } = setup("cap");
		const fd = openProgram(write(path.join(dir, "unit.aot"), "program"));
		if (typeof fd === "string") throw new Error(fd);
		try {
			expect(copyProgram(fd, target, 4)).toBe("its output is over 4 bytes");
		} finally {
			fs.closeSync(fd);
		}
		expect(fs.existsSync(target)).toBe(false);
		expect(fs.readdirSync(dir).filter((n) => n.startsWith(".work-"))).toEqual([]);
	});
});

describe("decisions", () => {
	test("a compiled start falls back only on a non-zero exit within 5 s", () => {
		expect(fallsBack(1, 100)).toBe(true);
		expect(fallsBack(null, 100)).toBe(true);
		expect(fallsBack(0, 100)).toBe(false);
		expect(fallsBack(1, 5000)).toBe(false);
	});

	test("a file Bun refuses goes, a plugin's own failure keeps it", () => {
		expect(refusedProgram('error: "/p/x.aot" was compiled by another build of Bun')).toBe(true);
		expect(refusedProgram('error: "/p/x.aot" is not a program file, or a part of it is missing')).toBe(true);
		expect(refusedProgram("[x] failed: boom")).toBe(false);
		expect(unmappable(UNMAPPABLE)).toBe(true);
		expect(refusedProgram(UNMAPPABLE)).toBe(false);
		expect(unmappable('error: "/p/x.aot" is not a program file, or a part of it is missing')).toBe(false);
	});

	test("a program without its own plugin goes, one that misses another file stays", () => {
		const own = "C:\\plugins\\node_modules\\@punktfunk\\plugin-x\\dist\\index.js";
		const missing = (file: string) =>
			`[x] failed: Cannot load '${file}': it isn't in this executable, which only runs code that was compiled into it.`;
		expect(lacksUnit(missing(own), own)).toBe(true);
		expect(lacksUnit(`[x] starting\n${missing(own)}\n`, own)).toBe(true);
		expect(lacksUnit(missing("C:\\plugins\\other.js"), own)).toBe(false);
		expect(lacksUnit(`[x] failed: Cannot find module '${own}'`, own)).toBe(false);
	});

	test("a Bun that can't map a program leaves a marker, a cut-short file compiles again", () => {
		const { plugins, unit } = installed("fallback");
		const compiled = new CompiledPlugins(plugins, write(path.join(ROOT, "fallback", "r.js"), "// r"));
		const file = compiled.target(unit) as string;
		const start = (stderr: string, code: number | null = 1, ranMs = 100) => {
			compiled.refused.clear();
			write(file, "program");
			return compiled.fallBack(unit, file, code, ranMs, stderr);
		};
		// Late or clean exits are the plugin's own.
		expect(start("boom", 1, 5000)).toBe(false);
		expect(start("", 0)).toBe(false);
		expect(compiled.fileFor(unit)).toBe(file);
		// The plugin's own failure keeps the file for the next runner start.
		expect(start("[x] failed: boom")).toBe(true);
		expect(compiled.fileFor(unit)).toBeUndefined();
		expect(fs.existsSync(file)).toBe(true);
		// A cut-short file goes, and the next runner start compiles it again.
		expect(start('error: "x.aot" is not a program file')).toBe(true);
		expect(fs.existsSync(file)).toBe(false);
		expect(compiled.waits(unit)).toBe(true);
		// A program without the plugin in it goes too.
		expect(start(`[x] failed: Cannot load '${unit.file}': it isn't in this executable`)).toBe(true);
		expect(fs.existsSync(file)).toBe(false);
		expect(compiled.waits(unit)).toBe(true);
		// A Bun that maps no program: the file goes, the marker stays, no compile again.
		expect(start(UNMAPPABLE)).toBe(true);
		expect(fs.existsSync(file)).toBe(false);
		expect(fs.readFileSync(markerFor(file), "utf8")).toContain("executable memory");
		expect(compiled.waits(unit)).toBe(false);
	});

	test("a compiled start this runner stopped never falls back", () => {
		const { plugins, unit } = installed("stopped");
		const compiled = new CompiledPlugins(plugins, write(path.join(ROOT, "stopped", "r.js"), "// r"));
		const file = write(compiled.target(unit) as string, "program");
		const stopped = compiled.launch(unit);
		expect(stopped?.file).toBe(file);
		stopped?.stop();
		expect(stopped?.fallsBack(1, UNMAPPABLE)).toBe(false);
		expect(compiled.fileFor(unit)).toBe(file);
		expect(fs.existsSync(markerFor(file))).toBe(false);
		// An exit it didn't cause, at once: as before for the rest of this run.
		expect(compiled.launch(unit)?.fallsBack(1, "[x] failed: boom")).toBe(true);
		expect(compiled.launch(unit)).toBeUndefined();
	});

	test("the change counter: missing is 0, a number with or without its newline, else unreadable", () => {
		const dir = path.join(ROOT, "changes");
		fs.mkdirSync(dir, { recursive: true });
		expect(changeCount(dir)).toBe(0);
		for (const [text, count] of [["4\n", 4], ["7", 7], ["", undefined], ["x\n", undefined], ["-2\n", undefined]] as const) {
			write(path.join(dir, ".changes"), text);
			expect(changeCount(dir)).toBe(count);
		}
	});

	test("a plugins folder that is changing, or unreadable, compiles nothing this run", async () => {
		const { plugins } = installed("changing");
		const compiled = new CompiledPlugins(plugins, write(path.join(ROOT, "changing", "r.js"), "// r"));
		const refusal = () => Effect.runPromise(compiled.refusal({ url: "http://127.0.0.1:9", token: "t" }));
		for (const text of ["3\n", "x\n"]) {
			write(path.join(plugins, ".changes"), text);
			expect(await refusal()).toBe("the plugins folder is changing");
		}
		write(path.join(plugins, ".changes"), "4\n");
		expect(await refusal()).not.toBe("the plugins folder is changing");
	}, 10_000);

	test("a compile the plugins folder changed under, or whose file name moved, is not installed", () => {
		const { plugins, unit } = installed("moved");
		const compiled = new CompiledPlugins(plugins, write(path.join(ROOT, "moved", "r.js"), "// r"));
		const target = compiled.target(unit) as string;
		const changes = path.join(plugins, ".changes");
		expect(staleCompile(compiled, unit, target, 0)).toBeUndefined();
		write(changes, "1\n");
		expect(staleCompile(compiled, unit, target, 0)).toBe("the plugins folder changed during the compile");
		write(changes, "2\n");
		expect(staleCompile(compiled, unit, target, 0)).toBe("the plugins folder changed during the compile");
		expect(staleCompile(compiled, unit, target, 2)).toBeUndefined();
		write(path.join(plugins, "bun.lock"), fs.readFileSync(path.join(plugins, "bun.lock"), "utf8").replace("sha512-abc", "sha512-abd"));
		expect(staleCompile(compiled, unit, target, 2)).toBe("its inputs changed during the compile");
	});

	test("a live session or video stream is streaming", () => {
		expect(isStreaming({ active_sessions: 1, video_streaming: false })).toBe(true);
		expect(isStreaming({ active_sessions: 0, video_streaming: true })).toBe(true);
		expect(isStreaming({ active_sessions: 0, video_streaming: false })).toBe(false);
		expect(isStreaming({ ok: true })).toBe(false);
	});

	test("available memory comes from MemAvailable on Linux", () => {
		expect(availableMemory("linux", () => "MemTotal: 8000 kB\nMemAvailable:    2048 kB\n")).toBe(2048 * 1024);
		expect(availableMemory("linux", () => "")).toBe(0);
	});

	test("available memory on macOS is the OS's free share, and none under memory pressure", () => {
		const gib = 2 ** 30;
		expect(availableMemory("darwin", () => `1\n25\n${16 * gib}\n`)).toBe(4 * gib);
		for (const pressure of ["2", "4"]) expect(availableMemory("darwin", () => `${pressure}\n90\n${16 * gib}\n`)).toBe(0);
		expect(availableMemory("darwin", () => "")).toBe(0);
		expect(availableMemory("darwin", () => `1\n101\n${16 * gib}\n`)).toBe(0);
		expect(availableMemory("darwin", () => { throw new Error("no sysctl"); })).toBe(0);
	});

	test.skipIf(process.platform !== "darwin")("this Mac reports its memory", () => {
		expect(availableMemory()).toBeGreaterThan(0);
	});

	test("available memory on Windows is the OS's own count", () => {
		expect(availableMemory("win32", () => "")).toBeGreaterThan(0);
	});

	test("a launcher takes the run its fallback returns in place of a compiled start's failed exit", async () => {
		const { plugins, unit } = installed("launcher");
		const compiled = new CompiledPlugins(plugins, write(path.join(ROOT, "launcher", "r.js"), "// r"));
		write(compiled.target(unit) as string, "program");
		const exit = (code: number, start = compiled.launch(unit)) =>
			Effect.runPromise(
				spawnUnitChild(
					process.execPath,
					["-e", `process.exit(${code})`],
					process.env,
					"plugin",
					start && { start, again: () => Effect.succeed("plugin" as const) },
				).pipe(Effect.exit),
			);
		expect((await exit(3))._tag).toBe("Success");
		expect(compiled.fileFor(unit)).toBeUndefined();
		expect((await exit(3, undefined))._tag).toBe("Failure");
	});
});

describe("argv", () => {
	test("a compiled unit runs its program in place of the runner bundle", () => {
		const unit = { name: "x", file: "/p/x/index.js" };
		expect(unitArgv(unit, "/p/.compiled/x-k.aot")).toEqual([
			"--aot-program-file",
			"/p/.compiled/x-k.aot",
			"--run-unit",
			"/p/x/index.js",
			"--unit-name",
			"x",
		]);
	});

	test("the compile sandbox writes only its work folder and reaches no host", () => {
		const work = "/p/.compiled/.work-1";
		const argv = compileArgv({ pluginsDir: "/p", bun: "/b/bun", runner: "/r/runner-cli.js", work });
		expect(argv.slice(0, BASE_ARGV.length)).toEqual([...BASE_ARGV]);
		expect(BASE_ARGV).toContain("--unshare-all");
		expect(argv.slice(BASE_ARGV.length)).toEqual([
			"--add-seccomp-fd", "3",
			"--setenv", "HOME", work,
			"--setenv", "PATH", sandboxEnv(work).PATH,
			"--ro-bind", "/p", "/p",
			"--ro-bind", "/b/bun", "/b/bun",
			"--ro-bind", "/r/runner-cli.js", "/r/runner-cli.js",
			"--bind", work, work,
			"--chdir", work,
		]);
	});

	test("the macOS compile sandbox writes only its work folder and has no socket", () => {
		const d = path.join(ROOT, "seatbelt-compile");
		const work = path.join(d, "plugins", ".compiled", ".work-1");
		const profile = seatbeltCompileProfile({ pluginsDir: path.join(d, "plugins"), bun: path.join(d, "bin", "bun"), runner: path.join(d, "scripting", "runner-cli.js"), work });
		const up: string[] = [];
		for (let p = d; p !== "/"; p = path.dirname(p)) up.push(p);
		const lit = (ps: string[]) => ps.map((p) => `(literal "${p}")`).join(" ");
		expect(profile).toBe(
			[
				SEATBELT_BASE.trimEnd(),
				`(allow file-read* process-exec (subpath "${d}/plugins") (literal "${d}/bin/bun") (literal "${d}/scripting/runner-cli.js") (literal "${d}/scripting"))`,
				`(allow file-read* file-write* (subpath "${work}"))`,
				`(allow file-read-metadata ${lit([...up, `${d}/bin`, `${d}/scripting`, `${d}/plugins/.compiled`, `${d}/plugins`])})`,
				"(deny process-fork)",
				"",
			].join("\n"),
		);
		expect(profile).not.toMatch(/network|socket|mach-lookup/);
		expect(profile.endsWith("(deny process-fork)\n")).toBe(true);
		expect(() => seatbeltCompileProfile({ pluginsDir: d, bun: "/b", runner: "/r.js", work: `${d}/"` })).toThrow();
	});

	test.skipIf(process.platform !== "darwin")(
		"inside the macOS compile sandbox only the work folder takes a write, and no socket or fork works",
		() => {
			const d = path.join(ROOT, "seatbelt-probe");
			const plugins = path.join(d, "plugins");
			const work = path.join(plugins, ".compiled", ".work-1");
			fs.mkdirSync(work, { recursive: true });
			const runner = write(path.join(d, "scripting", "runner-cli.js"), "// r");
			const outside = path.join(plugins, "outside.txt");
			const probe = `const fs = require("fs"); const out = {};
				const code = (f) => { try { f(); return "ok"; } catch (e) { return e.code ?? String(e); } };
				out.outside = code(() => fs.writeFileSync(process.argv[1], "x"));
				out.inside = code(() => fs.writeFileSync("inside", "x"));
				out.fork = code(() => Bun.spawnSync(["/usr/bin/true"]));
				const s = require("net").createConnection({ host: "127.0.0.1", port: Number(process.argv[2]) });
				const end = (r) => { out.socket = r; console.log(JSON.stringify(out)); s.destroy(); };
				s.on("error", (e) => end(e.code));
				s.on("connect", () => end("connected"));`;
			const profile = seatbeltCompileProfile({ pluginsDir: plugins, bun: process.execPath, runner, work });
			// Something listens, so only the sandbox can refuse the connection.
			using server = Bun.listen({ hostname: "127.0.0.1", port: 0, socket: { data() {} } });
			const r = Bun.spawnSync([SANDBOX_EXEC, "-p", profile, process.execPath, "-e", probe, outside, String(server.port)], {
				cwd: work,
				env: { PATH: sandboxEnv(work).PATH, HOME: work },
			});
			expect(JSON.parse(r.stdout.toString()), r.stderr.toString()).toEqual({
				outside: "EPERM",
				inside: "ok",
				fork: "EPERM",
				// Bun 1.4 reports the sandbox's EPERM as ECONNREFUSED.
				socket: expect.stringMatching(/^(EPERM|ECONNREFUSED)$/),
			});
			expect(fs.existsSync(outside)).toBe(false);
		},
	);
});

/** The runner bundle built from this tree into `dir/scripting`. */
const buildRunner = async (dir: string): Promise<string> => {
	const built = await Bun.build({
		entrypoints: [path.join(import.meta.dir, "..", "src", "runner-cli.ts")],
		target: "bun",
		outdir: path.join(dir, "scripting"),
	});
	if (!built.success) throw new Error(String(built.logs));
	return path.join(dir, "scripting", "runner-cli.js");
};

const BUN_AOT = Bun.semver.order(Bun.version, "1.5.0") >= 0;

// The compiled program carries the plugin, loads it through the loader, and reads its files from
// disk where they lie. A plugin Bun warns about is refused, and runs as before.
test.skipIf(!BUN_AOT)(
	"a plugin compiled through --compile-unit runs with --aot-program-file, one Bun warns about doesn't compile",
	async () => {
		const dir = path.join(ROOT, "real");
		const runner = await buildRunner(dir);
		const env = { ...process.env, PUNKTFUNK_MGMT_URL: "http://127.0.0.1:9" };
		const plugin = (name: string, index: string) =>
			write(path.join(dir, "plugins", "node_modules", name, "index.js"), index);
		const compile = async (name: string, file: string) => {
			const work = path.join(dir, "plugins", ".compiled", `.work-${name}`);
			const entry = write(path.join(work, "entry.js"), entryText(file, runner));
			const out = path.join(work, "unit.aot");
			const child = Bun.spawn([process.execPath, runner, "--compile-unit", entry, "--out", out], { stderr: "pipe" });
			return { code: await child.exited, stderr: await new Response(child.stderr).text(), out };
		};
		const run = async (unit: { name: string; file: string }, aot?: string) => {
			// Uncompiled, through the bundle built here: in a test, the runner's own entry is the test.
			const argv = aot ? unitArgv(unit, aot) : [runner, "--run-unit", unit.file, "--unit-name", unit.name];
			const child = Bun.spawn([process.execPath, ...argv], { stdout: "pipe", stderr: "pipe", env });
			const code = await child.exited;
			const text = await new Response(child.stdout).text();
			expect(code, `${text}\n${await new Response(child.stderr).text()}`).toBe(0);
			return text;
		};

		const pkg = path.join(dir, "plugins", "node_modules", "punktfunk-plugin-demo");
		const file = plugin(
			"punktfunk-plugin-demo",
			`import { readFileSync } from "node:fs";
			import { nested } from "./lib/nested.js";
			console.log("own=" + readFileSync(new URL("./own.txt", import.meta.url), "utf8").trim());
			console.log("nested=" + nested());`,
		);
		write(
			path.join(pkg, "lib", "nested.js"),
			`import { readFileSync } from "node:fs";
			export const nested = () => readFileSync(import.meta.dirname + "/side.txt", "utf8").trim();`,
		);
		write(path.join(pkg, "own.txt"), "before");
		write(path.join(pkg, "lib", "side.txt"), "side");
		const clean = await compile("demo", file);
		expect(clean.code, clean.stderr).toBe(0);
		expect(programFault(fs.statSync(clean.out))).toBeUndefined();
		// Read at run time, not compiled in.
		write(path.join(pkg, "own.txt"), "after");
		const text = await run({ name: "demo", file }, clean.out);
		expect(text).toContain("own=after");
		expect(text).toContain("nested=side");
		expect(text).toContain("[demo] script completed");

		const dyn = plugin(
			"punktfunk-plugin-dyn",
			`const name = ["dyn", "js"].join(".");
			console.log("dyn=" + (await import(new URL("./" + name, import.meta.url).href)).value);`,
		);
		write(path.join(path.dirname(dyn), "dyn.js"), 'export const value = "disk";');
		const refused = await compile("dyn", dyn);
		expect(refused.code).toBe(UNCOMPILABLE_EXIT);
		expect(refused.stderr).toContain(`${dyn}:2: TS100064`);
		expect(fs.existsSync(refused.out)).toBe(false);
		expect(await run({ name: "dyn", file: dyn })).toContain("dyn=disk");
	},
	120_000,
);

// The runner's own compile, in the macOS compile sandbox, then a start inside the plugin's own
// Seatbelt profile from the program in `.compiled`.
test.skipIf(!BUN_AOT || process.platform !== "darwin")(
	"on macOS a plugin compiles in its sandbox and starts from its program inside its profile",
	async () => {
		const { plugins, unit } = installed("seatbelt-real");
		const dir = path.dirname(plugins);
		write(unit.file, 'console.log("compiled=" + (globalThis.__punktfunkUnit !== undefined));');
		const runner = await buildRunner(dir);
		const compiled = new CompiledPlugins(plugins, runner, [unit.name]);
		expect(await Effect.runPromise(compiled.compile(unit))).toBeUndefined();
		const file = compiled.fileFor(unit) as string;
		expect(fs.readdirSync(compiled.dir)).toEqual([path.basename(file)]);

		const home = path.join(dir, "home");
		const view = path.join(dir, "view");
		const stateDir = path.join(dir, "config", "plugin-state", "x");
		for (const d of [home, path.join(view, "tmp"), stateDir]) fs.mkdirSync(d, { recursive: true });
		const profile = seatbeltProfile(unit.manifest, {
			stateDir,
			view,
			pluginsDir: plugins,
			bun: process.execPath,
			runner,
			home,
			configDir: path.join(dir, "config"),
			ui: false,
		});
		const child = Bun.spawn([SANDBOX_EXEC, "-p", profile, process.execPath, ...unitArgv(unit, file)], {
			stdout: "pipe",
			stderr: "pipe",
			cwd: stateDir,
			env: seatbeltEnv(home, view),
		});
		const code = await child.exited;
		const text = await new Response(child.stdout).text();
		expect(code, `${text}\n${await new Response(child.stderr).text()}`).toBe(0);
		expect(text).toContain("compiled=true");
	},
	120_000,
);

/**
 * A `CompiledPlugins` with no Bun behind it. A unit listed in `plan.compiles` compiles after its
 * delay, or fails; one in `plan.current` already has its current file.
 */
class FakeCompiled extends CompiledPlugins {
	override readonly budgetMs: number;
	readonly compiled: string[] = [];

	constructor(
		dir: string,
		readonly plan: {
			compiles?: Record<string, number | "fail">;
			current?: string[];
			/** Units with a current marker. */
			marked?: string[];
			refusal?: string;
			budgetMs?: number;
		},
	) {
		super(dir, path.join(dir, "runner-cli.js"));
		this.budgetMs = plan.budgetMs ?? 5000;
		for (const name of plan.current ?? []) write(path.join(this.dir, `${name}.aot`), "program");
		for (const name of plan.marked ?? []) write(path.join(this.dir, `${name}.skip`), "TS100064");
	}

	override target(unit: Unit): string | undefined {
		const id = unit.manifest?.id ?? "";
		return id in (this.plan.compiles ?? {}) || this.plan.current?.includes(id) || this.plan.marked?.includes(id)
			? path.join(this.dir, `${id}.aot`)
			: undefined;
	}

	override refusal(): Effect.Effect<string | undefined> {
		return Effect.succeed(this.plan.refusal);
	}

	override compile(unit: Unit): Effect.Effect<string | undefined> {
		const id = unit.manifest?.id ?? "";
		const how = this.plan.compiles?.[id] ?? 0;
		return Effect.sleep(how === "fail" ? 10 : how).pipe(
			Effect.map(() => {
				this.compiled.push(id);
				if (how === "fail") return "boom";
				write(this.target(unit) as string, "program");
				return undefined;
			}),
		);
	}
}

const waitFor = async (predicate: () => boolean, ms = 5000) => {
	const deadline = Date.now() + ms;
	while (!predicate()) {
		if (Date.now() > deadline) throw new Error("condition never became true");
		await new Promise((r) => setTimeout(r, 10));
	}
};

/**
 * A runner over sandboxed plugins `ids`, each of which records `<id>:compiled` or `<id>:plain` as
 * it starts. `crashOnce` fails that plugin's first start.
 */
const runPlugins = (name: string, ids: string[], plan: FakeCompiled["plan"], crashOnce?: string) => {
	const dir = path.join(ROOT, "flow", name);
	const pluginsDir = path.join(dir, "plugins");
	for (const id of ids) {
		const pkg = path.join(pluginsDir, "node_modules", `punktfunk-plugin-${id}`);
		write(path.join(pkg, "package.json"), JSON.stringify({ name: `punktfunk-plugin-${id}`, main: "index.js", punktfunk: { schema: 1, id } }));
		write(path.join(pkg, "index.js"), "export default {};");
	}
	write(
		path.join(pluginsDir, "package.json"),
		JSON.stringify({ dependencies: Object.fromEntries(ids.map((id) => [`punktfunk-plugin-${id}`, "1.0.0"])) }),
	);
	const grants = path.join(dir, "plugin-run", "plugin-grants.json");
	write(grants, "{}");
	const compiled = new FakeCompiled(pluginsDir, plan);
	const starts: string[] = [];
	const logs: string[] = [];
	const fiber = Effect.runFork(
		runner({
			scriptsDir: path.join(dir, "scripts"),
			pluginsDir,
			configDir: dir,
			sandbox: "on",
			compiled,
			restartBase: "10 millis",
			grantPollInterval: "20 millis",
			log: (line) => logs.push(line),
			sandboxProbe: () => ({ ok: true }),
			sandboxRun: (unit, manifest, options) =>
				Effect.suspend(() => {
					const id = manifest.id as string;
					starts.push(`${id}:${options.compiled?.fileFor(unit) ? "compiled" : "plain"}`);
					return id === crashOnce && starts.filter((s) => s.startsWith(`${id}:`)).length === 1
						? Effect.fail(new Error("crash"))
						: Effect.never;
				}).pipe(Effect.as("plugin" as const)),
		}),
	);
	return { compiled, starts, logs, grants, stop: () => Effect.runPromise(Fiber.interrupt(fiber)) };
};

const pause = (ms: number) => new Promise((r) => setTimeout(r, ms));

describe("compile before the first start", () => {
	test("a plugin with no current file starts once, compiled, and the rest don't wait", async () => {
		const run = runPlugins("once", ["cur", "plain", "wait"], { current: ["cur"], compiles: { wait: 400 } });
		try {
			await waitFor(() => run.starts.length === 2);
			expect(run.starts.sort()).toEqual(["cur:compiled", "plain:plain"]);
			// Its access changes while it waits: the watcher must not start it as well.
			write(run.grants, JSON.stringify({ wait: { grants: [{ path: "/mnt/wait", write: false }] } }));
			await waitFor(() => run.starts.includes("wait:compiled"));
			await pause(150);
			expect(run.starts.sort()).toEqual(["cur:compiled", "plain:plain", "wait:compiled"]);
			expect(run.compiled.compiled).toEqual(["wait"]);
			expect(run.logs.some((l) => l.includes("access changed"))).toBe(false);
		} finally {
			await run.stop();
		}
	});

	test("a unit still waiting when the budget is spent starts uncompiled at once", async () => {
		const run = runPlugins("budget", ["a", "b", "c"], { compiles: { a: 300, b: 300, c: 300 }, budgetMs: 450 });
		try {
			await waitFor(() => run.starts.length === 3);
			// c at the budget, while b's compile still runs; b once it ends.
			expect(run.starts).toEqual(["a:compiled", "c:plain", "b:compiled"]);
			expect(run.compiled.compiled).toEqual(["a", "b"]);
			expect(run.logs.some((l) => l.includes("compile time is up — punktfunk-plugin-c start uncompiled"))).toBe(true);
		} finally {
			await run.stop();
		}
	});

	test("a run that may not compile starts every plugin uncompiled, once", async () => {
		const run = runPlugins("refused", ["a", "b"], { compiles: { a: 50, b: 50 }, refusal: "a client streams" });
		try {
			await waitFor(() => run.starts.length === 2);
			await pause(150);
			expect(run.starts).toEqual(["a:plain", "b:plain"]);
			expect(run.compiled.compiled).toEqual([]);
			expect(run.logs.some((l) => l.includes("no plugin compiles this run — a client streams"))).toBe(true);
		} finally {
			await run.stop();
		}
	});

	test("a plugin with a current marker starts at once, uncompiled, and never compiles", async () => {
		const run = runPlugins("marked", ["a", "b"], { marked: ["a"], compiles: { b: 300 } });
		try {
			await waitFor(() => run.starts.length === 1);
			expect(run.starts).toEqual(["a:plain"]);
			await waitFor(() => run.starts.length === 2);
			await pause(100);
			expect(run.starts).toEqual(["a:plain", "b:compiled"]);
			expect(run.compiled.compiled).toEqual(["b"]);
		} finally {
			await run.stop();
		}
	});

	test("a failed compile starts its plugin uncompiled, and a restart never compiles", async () => {
		const run = runPlugins("failed", ["a"], { compiles: { a: "fail" } }, "a");
		try {
			await waitFor(() => run.starts.length === 2);
			await pause(150);
			expect(run.starts).toEqual(["a:plain", "a:plain"]);
			expect(run.compiled.compiled).toEqual(["a"]);
		} finally {
			await run.stop();
		}
	});
});

test.skipIf(!COMPILE_PLATFORMS.includes(process.platform))("with compiling off, the runner deletes every compiled file", async () => {
	const dir = path.join(ROOT, "off");
	const pluginsDir = path.join(dir, "plugins");
	const compiledDir = compiledDirs(pluginsDir, dir).dir;
	const old = write(path.join(compiledDir, "x-k.aot"), "program");
	write(path.join(compiledDir, ".work-1", "f"), "half");
	const fiber = Effect.runFork(
		runner({ scriptsDir: path.join(dir, "scripts"), pluginsDir, configDir: dir, sandbox: "off", log: () => {} }),
	);
	try {
		await waitFor(() => !fs.existsSync(old) && !fs.existsSync(path.join(compiledDir, ".work-1")));
	} finally {
		await Effect.runPromise(Fiber.interrupt(fiber));
	}
});
