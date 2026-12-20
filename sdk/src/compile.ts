// Plugins compiled ahead of time. Bun compiles one plugin together with the runner bundle into a
// program file, which the same Bun runs with `--aot-program-file`. At runner start, a plugin with
// no current file compiles in a sandbox of its own before its first start. Linux only, with the
// sandbox on; `PUNKTFUNK_PLUGIN_COMPILE=off` turns it off. Pin: compile.test.ts.
import { Effect, Schedule } from "effect";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import type { Writable } from "node:stream";
import { pathToFileURL } from "node:url";
import { type ConnectOptions, resolveConfig } from "./config.js";
import { httpRequest } from "./http.js";
import { lockedEntry, lockedPackages } from "./plugins.js";
import type { Unit } from "./runner.js";
import type { LogSink } from "./runner-log.js";
import { compileArgv, homeLink, netlinkFilter, onPath } from "./sandbox.js";

/** The platforms a plugin runs compiled on. Another platform joins here. */
export const COMPILE_PLATFORMS: readonly string[] = ["linux"];

/** Whether this runner compiles plugins: the sandbox on, a listed platform, the switch not off. */
export const compiles = (
	sandbox: "on" | "off",
	platform: string = process.platform,
	env: NodeJS.ProcessEnv = process.env,
): boolean =>
	sandbox === "on" &&
	COMPILE_PLATFORMS.includes(platform) &&
	!/^(0|off|false)$/i.test(env.PUNKTFUNK_PLUGIN_COMPILE ?? "");

/** What a compiled file is built from. A change to any of them names another file. */
export interface CompileInputs {
	bun: string;
	revision: string;
	/** The content hash of the runner bundle that runs. */
	runner: string;
	file: string;
	name: string;
	version: string;
	/** What the plugins folder's `bun.lock` pins for this plugin ({@link lockFor}). */
	lock: string;
}

export const compileKey = (i: CompileInputs): string =>
	createHash("sha256")
		.update(JSON.stringify([i.bun, i.revision, i.runner, i.file, i.name, i.version, i.lock]))
		.digest("hex")
		.slice(0, 32);

const hashFile = (file: string): string | undefined => {
	try {
		return createHash("sha256").update(fs.readFileSync(file)).digest("hex");
	} catch {
		return undefined;
	}
};

/**
 * The part of `lock` that plugin `own` is built from: each `packages` entry, sorted, except those
 * of the other plugins in `plugins` and their nested copies. Installing, updating or removing
 * another plugin leaves it alone. The `workspaces` section lists every plugin, so it is left out.
 * A lock this can't read counts whole.
 */
export const lockFor = (lock: string, own: string, plugins: readonly string[]): string => {
	const entries = lockedPackages(lock);
	if (!entries) return lock;
	const others = plugins.filter((p) => p !== own);
	return entries
		.filter(([key]) => !others.some((p) => key === p || key.startsWith(`${p}/`)))
		.map(([, line]) => line)
		.sort()
		.join("\n");
};

/**
 * The inputs of `unit`'s compile, or `undefined` when it runs as it always has: a loose script, a
 * package with no manifest or with an entry that isn't `.js` or `.mjs`, a linked package, or one
 * the plugins folder's lock doesn't pin at its installed version. `plugins` names every plugin
 * package the runner found.
 */
export const compileInputs = (
	unit: Unit,
	pluginsDir: string,
	runner: string,
	plugins: readonly string[] = [],
): CompileInputs | undefined => {
	if (!unit.packageDir || !unit.manifest || !/\.m?js$/.test(unit.file)) return undefined;
	try {
		// A link anywhere on the way, the package's own or its scope's, is a development plugin.
		const installed = path.join(fs.realpathSync(pluginsDir), "node_modules", unit.name);
		if (fs.realpathSync(unit.packageDir) !== installed) return undefined;
		const { version } = JSON.parse(
			fs.readFileSync(path.join(unit.packageDir, "package.json"), "utf8"),
		) as { version?: unknown };
		const lock = fs.readFileSync(path.join(pluginsDir, "bun.lock"), "utf8");
		if (typeof version !== "string" || lockedEntry(lock, unit.name)?.[0] !== version)
			return undefined;
		return {
			bun: Bun.version,
			revision: Bun.revision,
			runner,
			file: unit.file,
			name: unit.name,
			version,
			lock: lockFor(lock, unit.name, plugins),
		};
	} catch {
		return undefined;
	}
};

/** `<safe unit name>-<key>.aot`, inside the plugins folder's `.compiled`. */
export const compiledName = (name: string, key: string): string =>
	`${name.replace(/[^A-Za-z0-9-]+/g, "_")}-${key}.aot`;

/**
 * The compile's entry: a loader whose literal import puts the plugin into the program, then the
 * runner bundle, which installs its UI redirect and log shipper before it loads the unit through
 * that loader (`importUnit` in runner.ts).
 */
export const entryText = (plugin: string, runner: string): string =>
	`globalThis.__punktfunkUnit = { file: ${JSON.stringify(plugin)}, load: () => import(${JSON.stringify(plugin)}) };\n` +
	`await import(${JSON.stringify(runner)});\n`;

/**
 * `source` with each `import.meta` path spelled as `file`'s real one. A compiled module's own
 * path is virtual, so a plugin that serves `new URL("./ui/", import.meta.url)` reads its files
 * from disk as before. The text is replaced inside strings too: inside double quotes that breaks
 * the compile, and the plugin runs as before; inside single quotes or a template it changes the
 * string.
 */
export const realPaths = (source: string, file: string): string => {
	const url = JSON.stringify(pathToFileURL(file).href);
	const dir = JSON.stringify(path.dirname(file));
	const own = JSON.stringify(file);
	// Function replacers: a `$` in a path is not a replacement pattern.
	return source
		.replace(/\bimport\.meta\.url\b/g, () => url)
		.replace(/\bimport\.meta\.(?:dirname|dir)\b/g, () => dir)
		.replace(/\bimport\.meta\.(?:filename|path)\b/g, () => own);
};

/** The `--compile-unit` exit status for {@link Uncompilable}: a verdict on that exact input. */
export const UNCOMPILABLE_EXIT = 65;

/** Bun refuses the code, or warns that a line of it may fail at run time once compiled. */
export class Uncompilable extends Error {}

const realOr = (file: string): string => {
	try {
		return fs.realpathSync(file);
	} catch {
		return file;
	}
};

/**
 * `--compile-unit`, inside the compile sandbox: compile `entry` into the program file `out`.
 * Throws {@link Uncompilable}, and leaves no program, on a build error or on a warning about a
 * line outside the runner bundle `runner`, such as an `import()` of a computed path.
 */
export const compileUnit = async (entry: string, out: string, runner: string): Promise<void> => {
	const result = await Bun.build({
		entrypoints: [entry],
		// The plugin and the runner bundle lie in different trees.
		root: "/",
		throw: false,
		compile: { outfile: out, aot: true, runtime: false },
		plugins: [
			{
				name: "real-paths",
				setup(build) {
					build.onLoad({ filter: /\.m?js$/ }, async (args) => ({
						contents: realPaths(await Bun.file(args.path).text(), args.path),
						loader: "js",
					}));
				},
			},
		],
	});
	const own = realOr(runner);
	// The runner bundle's warnings are its own code, which the real compile test runs compiled.
	// Bun 1.5 reports a warning's level as "warn", where its types say "warning".
	const verdict = result.logs.find(
		(log) =>
			log.level === "error" ||
			(String(log.level).startsWith("warn") && realOr(log.position?.file ?? "") !== own),
	);
	if (verdict || !result.success) {
		fs.rmSync(out, { force: true });
		const at = verdict?.position ? `${verdict.position.file}:${verdict.position.line}: ` : "";
		throw new Uncompilable(`${at}${(verdict?.message ?? "the build failed").split("\n")[0]}`);
	}
};

/**
 * Each `.compiled` entry that goes at runner start: a program file or marker not in `keep`, a work
 * folder.
 */
export const staleEntries = (names: readonly string[], keep: ReadonlySet<string>): string[] =>
	names.filter((n) => n.startsWith(".work-") || (/\.(aot|skip)$/.test(n) && !keep.has(n)));

/** The marker beside program file `target` that says Bun can't compile its plugin faithfully. */
export const markerFor = (target: string): string => target.replace(/\.aot$/, ".skip");

const isFile = (file: string): boolean => {
	try {
		return fs.lstatSync(file).isFile();
	} catch {
		return false;
	}
};

/**
 * Delete `file`, a folder with everything in it included; `false` when some of it stays. What ran
 * in the compile sandbox may have left a folder without write access, so each folder becomes 0700
 * first. The walk reads entry types without following a link. Never throws.
 */
export const removeWork = (file: string): boolean => {
	const open = (dir: string): void => {
		try {
			fs.chmodSync(dir, 0o700);
			for (const e of fs.readdirSync(dir, { withFileTypes: true }))
				if (e.isDirectory()) open(path.join(dir, e.name));
		} catch {
			// The removal below says whether it mattered.
		}
	};
	try {
		if (fs.lstatSync(file).isDirectory()) open(file);
		fs.rmSync(file, { recursive: true, force: true });
		return true;
	} catch (e) {
		return (e as NodeJS.ErrnoException).code === "ENOENT";
	}
};

/** Delete each entry of the `.compiled` folder `dir` that {@link staleEntries} names. */
export const removeStale = (dir: string, keep: ReadonlySet<string>, log: LogSink): void => {
	let names: string[];
	try {
		names = fs.readdirSync(dir);
	} catch {
		return;
	}
	for (const name of staleEntries(names, keep))
		if (!removeWork(path.join(dir, name))) log(`[runner] compiled plugin ${name} stays`, "warn");
};

/** Far above any plugin's program; a bigger file is a broken compile. */
export const MAX_PROGRAM_BYTES = 512 * 2 ** 20;

/**
 * Why the compile's output at `file` is not taken, or `undefined`: it must be a regular file
 * with one link, not empty and not oversized. Read with `lstat`, so a link is refused.
 */
export const programFault = (file: string): string | undefined => {
	let st: fs.Stats;
	try {
		st = fs.lstatSync(file);
	} catch {
		return "it wrote no program";
	}
	if (!st.isFile() || st.nlink !== 1) return "its output is not a plain file";
	if (st.size === 0) return "its output is empty";
	if (st.size > MAX_PROGRAM_BYTES) return `its output is ${Math.round(st.size / 2 ** 20)} MB`;
	return undefined;
};

/** A compiled start that exits non-zero within this long runs the plugin as before at once. */
export const FALLBACK_MS = 5000;

export const fallsBack = (code: number | null, ranMs: number): boolean =>
	code !== 0 && ranMs < FALLBACK_MS;

/**
 * Whether Bun's last words refuse the program file itself: another build compiled it, or it is
 * cut short. Such a file never runs, so it goes and the next runner start compiles it again.
 */
export const refusedProgram = (stderr: string): boolean =>
	/compiled by another build|is not a program file/.test(stderr);

/** Whether `GET /status` says a client streams. */
export const isStreaming = (status: unknown): boolean => {
	const s = (status ?? {}) as { active_sessions?: unknown; video_streaming?: unknown };
	return (typeof s.active_sessions === "number" && s.active_sessions > 0) || s.video_streaming === true;
};

/** The box's available memory in bytes, from procfs; 0 when unreadable. */
export const availableMemory = (
	read: () => string = () => fs.readFileSync("/proc/meminfo", "utf8"),
): number => {
	try {
		const kb = /^MemAvailable:\s+(\d+) kB/m.exec(read())?.[1];
		return kb ? Number(kb) * 1024 : 0;
	} catch {
		return 0;
	}
};

/**
 * The plugins folder's change counter, `<plugins>/.changes`, which the host's install job writes
 * by rename: odd while a job changes the folder, even when idle, 0 when the file is missing.
 * `undefined` when it is not one decimal number.
 */
export const changeCount = (pluginsDir: string): number | undefined => {
	let text: string;
	try {
		text = fs.readFileSync(path.join(pluginsDir, ".changes"), "utf8");
	} catch (e) {
		return (e as NodeJS.ErrnoException).code === "ENOENT" ? 0 : undefined;
	}
	return /^\d{1,15}\n?$/.test(text) ? Number(text) : undefined;
};

/** Whether `count` lets a compile begin or end: a number, and even. */
const idle = (count: number | undefined): count is number => count !== undefined && count % 2 === 0;

/**
 * Whether a client streams, asked until the host answers, for at most 5 s: at boot the host may
 * come up a moment after the runner. `undefined` when it never answers.
 */
const streamingAtStart = (connect?: ConnectOptions): Effect.Effect<boolean | undefined> =>
	Effect.tryPromise(async () =>
		isStreaming(await httpRequest(await resolveConfig(connect), "GET", "/status")),
	).pipe(
		Effect.retry(Schedule.spaced("250 millis")),
		Effect.timeout("5 seconds"),
		Effect.orElseSucceed(() => undefined),
	);

/** The box has room for a compile: Bun peaks at about half a gigabyte. */
export const MIN_AVAILABLE_BYTES = 2 ** 30;

/** How long units wait for their turn to compile, counted from the first compile's start. */
export const COMPILE_BUDGET_MS = 20_000;

/**
 * One runner run's compiled plugins: the plugins folder's `.compiled`, and the units this run no
 * longer starts compiled. The host's install job writes the plugins folder and its `.changes`;
 * only the runner writes `.compiled`, and every plugin reads it. `plugins` names every plugin
 * package the runner found ({@link lockFor}).
 */
export class CompiledPlugins {
	readonly dir: string;
	readonly runnerHash: string | undefined;
	/** Units that run as before for the rest of this run. */
	readonly refused = new Set<string>();
	readonly budgetMs: number = COMPILE_BUDGET_MS;

	constructor(
		readonly pluginsDir: string,
		readonly runner: string,
		readonly plugins: readonly string[] = [],
	) {
		this.dir = path.join(pluginsDir, ".compiled");
		this.runnerHash = hashFile(runner);
	}

	/** Where `unit`'s current compiled file goes, or `undefined` when it doesn't compile. */
	target(unit: Unit): string | undefined {
		const inputs =
			this.runnerHash && compileInputs(unit, this.pluginsDir, this.runnerHash, this.plugins);
		return inputs ? path.join(this.dir, compiledName(unit.name, compileKey(inputs))) : undefined;
	}

	/** The compiled file `unit` starts from, when it has a current one this run may use. */
	fileFor(unit: Unit): string | undefined {
		if (this.refused.has(unit.name)) return undefined;
		const file = this.target(unit);
		return file && isFile(file) ? file : undefined;
	}

	/** Run `unit` as before for the rest of this run, and delete `remove` when given. */
	refuse(unit: Unit, remove?: string): void {
		this.refused.add(unit.name);
		try {
			if (remove) fs.rmSync(remove, { force: true });
		} catch {
			// A file that stays falls back again at the next runner start.
		}
	}

	/**
	 * Before any unit starts: delete each program file and marker no unit's current key names, and
	 * each work folder.
	 */
	clean(units: readonly Unit[], log: LogSink): void {
		const current = units.flatMap((u) => this.target(u) ?? []);
		const keep = new Set(current.flatMap((f) => [f, markerFor(f)]).map((f) => path.basename(f)));
		removeStale(this.dir, keep, log);
	}

	/** Whether `unit` compiles before its first start: it compiles, with no current file or marker. */
	waits(unit: Unit): boolean {
		const target = this.target(unit);
		return target !== undefined && this.fileFor(unit) === undefined && !isFile(markerFor(target));
	}

	/** Leave the marker for `target` holding `message`, so no later run compiles it; the log line. */
	markUncompilable(target: string, message: string): string {
		try {
			fs.writeFileSync(markerFor(target), `${message}\n`, { mode: 0o644 });
		} catch {
			// Without its marker, the plugin compiles again at the next runner start.
		}
		return `Bun can't compile it faithfully — ${message}`;
	}

	/**
	 * Why this run compiles nothing, or `undefined` when it may: asked once, at runner start. It
	 * may with the plugins folder idle, 1 GiB of memory available and no client streaming.
	 */
	refusal(connect?: ConnectOptions): Effect.Effect<string | undefined> {
		if (!idle(changeCount(this.pluginsDir))) return Effect.succeed("the plugins folder is changing");
		if (availableMemory() < MIN_AVAILABLE_BYTES)
			return Effect.succeed("less than 1 GiB of memory is available");
		return streamingAtStart(connect).pipe(
			Effect.map((streaming) =>
				streaming === undefined ? "the host didn't answer" : streaming ? "a client streams" : undefined,
			),
		);
	}

	/** Compile `unit` into its current file: `undefined` once the file is in place, else why not. */
	compile(unit: Unit): Effect.Effect<string | undefined> {
		const target = this.target(unit);
		return target ? compileOne(this, unit, target) : Effect.succeed("it doesn't compile");
	}
}

/** The longest one compile may take. */
export const COMPILE_TIMEOUT_MS = 30_000;

/**
 * Why a finished compile's output is not current, or `undefined`: the plugins folder changed since
 * `count` was read at its start, or is changing now, or `unit`'s file name moved.
 */
export const staleCompile = (
	compiled: CompiledPlugins,
	unit: Unit,
	target: string,
	count: number,
): string | undefined => {
	const now = changeCount(compiled.pluginsDir);
	if (!idle(now) || now !== count) return "the plugins folder changed during the compile";
	if (compiled.target(unit) !== target) return "its inputs changed during the compile";
	return undefined;
};

/**
 * Compile `unit` into `target` in a sandbox ({@link compileArgv}) at the lowest CPU priority:
 * `undefined` once the file is in place, else why not. The work folder is the sandbox's only
 * writable path. Its output is checked outside it before the rename ({@link staleCompile},
 * {@link installProgram}), and the folder is deleted either way.
 */
const compileOne = (
	compiled: CompiledPlugins,
	unit: Unit,
	target: string,
): Effect.Effect<string | undefined> =>
	Effect.callback<string | undefined>((resume) => {
		const filter = netlinkFilter();
		if (!filter) {
			resume(Effect.succeed(`no sandbox syscall filter for ${process.arch}`));
			return;
		}
		const count = changeCount(compiled.pluginsDir);
		if (!idle(count)) {
			resume(Effect.succeed("the plugins folder is changing"));
			return;
		}
		let work: string;
		try {
			fs.mkdirSync(compiled.dir, { recursive: true });
			work = fs.mkdtempSync(path.join(compiled.dir, ".work-"));
			fs.writeFileSync(path.join(work, "entry.js"), entryText(unit.file, compiled.runner));
		} catch (e) {
			resume(Effect.succeed(`prepare its work folder: ${e}`));
			return;
		}
		const out = path.join(work, "unit.aot");
		const bun = process.execPath;
		const argv = compileArgv({ pluginsDir: compiled.pluginsDir, bun, runner: compiled.runner, work, homeLink: homeLink() });
		const bwrap = ["bwrap", ...argv, bun, compiled.runner, "--compile-unit", path.join(work, "entry.js"), "--out", out];
		// `nice` lowers bwrap before it runs, so every process in the sandbox inherits the priority.
		const nice = onPath("nice");
		const child = spawn(nice ?? "bwrap", nice ? ["-n", "19", ...bwrap] : bwrap.slice(1), {
			env: { PATH: process.env.PATH ?? "" },
			stdio: ["ignore", "ignore", "pipe", "pipe"],
		});
		try {
			// Without `nice`, a process bwrap forked before this call keeps the normal priority.
			if (!nice && child.pid) os.setPriority(child.pid, 19);
		} catch {
			// It compiles at normal priority.
		}
		let tail = "";
		child.stderr?.on("data", (chunk: Buffer) => {
			tail = (tail + chunk.toString()).slice(-2000);
		});
		(child.stdio[3] as Writable).on("error", () => {}).end(filter);
		let late = false;
		const timer = setTimeout(() => {
			late = true;
			child.kill("SIGKILL");
		}, COMPILE_TIMEOUT_MS);
		const done = (fault: string | undefined): void => {
			clearTimeout(timer);
			removeWork(work);
			resume(Effect.succeed(fault));
		};
		child.on("error", (e) => done(String(e)));
		child.on("exit", (code, signal) => {
			const last = tail.split("\n").filter((l) => l.trim() !== "").at(-1);
			if (late) done(`it took longer than ${COMPILE_TIMEOUT_MS / 1000} s`);
			else if (code === UNCOMPILABLE_EXIT)
				done(staleCompile(compiled, unit, target, count) ?? compiled.markUncompilable(target, last ?? "the build failed"));
			else if (code !== 0) done(`it exited ${signal ? `on ${signal}` : `with ${code}`}${last ? `: ${last}` : ""}`);
			else done(staleCompile(compiled, unit, target, count) ?? installProgram(out, target, compiled));
		});
		return Effect.sync(() => {
			clearTimeout(timer);
			child.kill("SIGKILL");
			removeWork(work);
		});
	});

/**
 * Move a checked compile output into place as `0644`, whatever mode the compile sandbox left on
 * it, a setuid bit included.
 */
export const installProgram = (
	out: string,
	target: string,
	compiled: CompiledPlugins,
): string | undefined => {
	const fault = programFault(out);
	if (fault) return fault;
	// The key names the bundle that runs; one replaced on disk since would compile other code.
	if (hashFile(compiled.runner) !== compiled.runnerHash) return "the runner bundle changed on disk";
	try {
		fs.chmodSync(out, 0o644);
		fs.renameSync(out, target);
		return undefined;
	} catch (e) {
		return `install ${target}: ${e}`;
	}
};

/**
 * Start each of `units` once, compiled first when this run may compile ({@link
 * CompiledPlugins.refusal}). The compiles run one at a time in unit order, and a unit starts as
 * soon as its own compile ends. A unit starts as before when its compile fails, or when it is
 * still waiting for its turn once `budgetMs` have passed since the first compile began.
 */
export const compileFirst = <R>(
	compiled: CompiledPlugins,
	units: readonly Unit[],
	connect: ConnectOptions | undefined,
	start: (unit: Unit) => Effect.Effect<void, never, R>,
	log: LogSink,
): Effect.Effect<void, never, R> =>
	Effect.gen(function* () {
		const waiting = [...units];
		const startWaiting = Effect.suspend(() =>
			Effect.forEach(waiting.splice(0), (unit) => start(unit), { discard: true }),
		);
		const refusal = yield* compiled.refusal(connect);
		if (refusal) {
			log(`[runner] no plugin compiles this run — ${refusal}`);
			return yield* startWaiting;
		}
		yield* Effect.forkChild(
			Effect.sleep(compiled.budgetMs).pipe(
				Effect.andThen(
					Effect.suspend(() => {
						if (waiting.length > 0)
							log(`[runner] compile time is up — ${waiting.map((u) => u.name).join(", ")} start uncompiled`);
						return startWaiting;
					}),
				),
			),
		);
		for (let unit = waiting.shift(); unit; unit = waiting.shift()) {
			const fault = yield* compiled.compile(unit);
			if (fault) log(`[runner] ${unit.name} starts uncompiled — ${fault}`, "warn");
			else log(`[runner] ${unit.name}: compiled`);
			yield* start(unit);
		}
	});
