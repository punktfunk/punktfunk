// Plugins compiled ahead of time. Bun compiles one plugin together with the runner bundle into a
// program file, which the same Bun runs with `--aot-program-file`. At runner start, a plugin with
// no current file compiles in a sandbox of its own before its first start. Linux, macOS and
// Windows, with the sandbox on; `PUNKTFUNK_PLUGIN_COMPILE=off` turns it off. Pin: compile.test.ts.
import { Effect, Schedule } from "effect";
import { type ChildProcess, execFileSync, spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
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
import {
	compileArgv,
	homeLink,
	hostExe,
	netlinkFilter,
	onPath,
	SANDBOX_EXEC,
	sandboxEnv,
	seatbeltCompileProfile,
} from "./sandbox.js";

/** The platforms a plugin runs compiled on. Another platform joins here. */
export const COMPILE_PLATFORMS: readonly string[] = ["linux", "darwin", "win32"];

/** The seat id a Windows seat's host hands its runner, or `undefined` on the box's runner. */
export const windowsSeat = (env: NodeJS.ProcessEnv = process.env): string | undefined => {
	const seat = env.PUNKTFUNK_SEAT_ID;
	return seat && /^[0-9a-f]{32}$/.test(seat) ? seat : undefined;
};

/**
 * Whether this runner compiles plugins: the sandbox on, a listed platform, the switch not off.
 * A Windows seat's runner runs as the seat's account, which the host gives no compiled-plugin
 * folder, so it never compiles.
 */
export const compiles = (
	sandbox: "on" | "off",
	platform: string = process.platform,
	env: NodeJS.ProcessEnv = process.env,
): boolean =>
	sandbox === "on" &&
	COMPILE_PLATFORMS.includes(platform) &&
	!(platform === "win32" && windowsSeat(env)) &&
	!/^(0|off|false)$/i.test(env.PUNKTFUNK_PLUGIN_COMPILE ?? "");

/**
 * Where program files and compile work folders go. Linux and macOS: `<plugins>/.compiled`, work
 * folders in it. Windows: `<config>\plugin-compiled` and its `work`, which the host makes with
 * their access rules, since the runner's account can't write the plugins folder there.
 */
export const compiledDirs = (
	pluginsDir: string,
	config: string,
	platform: string = process.platform,
): { dir: string; workRoot: string } => {
	if (platform !== "win32") {
		const dir = path.join(pluginsDir, ".compiled");
		return { dir, workRoot: dir };
	}
	const dir = path.join(config, "plugin-compiled");
	return { dir, workRoot: path.join(dir, "work") };
};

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

/**
 * `file`'s real path, else its plain absolute one in `p`'s spelling. A Windows compile container
 * can't resolve a path through folders it may not open, and Bun names a warning's file with `/`
 * where argv has `\`.
 */
const realOr = (file: string, p: Pick<typeof path, "resolve">): string => {
	try {
		return fs.realpathSync(file);
	} catch {
		return p.resolve(file);
	}
};

/** Whether Bun's name `warned` for a warning's file is the runner bundle `runner`. */
export const isRunnerFile = (warned: string, runner: string, p: Pick<typeof path, "resolve"> = path): boolean =>
	realOr(warned, p) === realOr(runner, p);

/**
 * `--compile-unit`, inside the compile sandbox: compile `entry` into the program file `out`.
 * Throws {@link Uncompilable}, and leaves no program, on a build error or on a warning about a
 * line outside the runner bundle `runner`, such as an `import()` of a computed path.
 */
export const compileUnit = async (entry: string, out: string, runner: string): Promise<void> => {
	const result = await Bun.build({
		entrypoints: [entry],
		// The plugin and the runner bundle lie in different trees, so `/` keeps every path whole.
		// A Windows compile container can't open a drive root: there the root is the entry's
		// folder, and Bun names the modules outside it with `_.._` steps.
		root: process.platform === "win32" ? path.dirname(entry) : "/",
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
	// The runner bundle's warnings are its own code, which the real compile test runs compiled.
	// Bun 1.5 reports a warning's level as "warn", where its types say "warning".
	const verdict = result.logs.find(
		(log) =>
			log.level === "error" ||
			(String(log.level).startsWith("warn") && !isRunnerFile(log.position?.file ?? "", runner)),
	);
	if (verdict || !result.success) {
		fs.rmSync(out, { force: true });
		const at = verdict?.position ? `${verdict.position.file}:${verdict.position.line}: ` : "";
		throw new Uncompilable(`${at}${(verdict?.message ?? "the build failed").split("\n")[0]}`);
	}
};

/**
 * Each program folder entry that goes at runner start: a program file or marker not in `keep`, a
 * work folder or a program file half installed (`.work-<random>.aot`).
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

/**
 * Delete each entry of the program folder `dir` that {@link staleEntries} names, or every entry
 * with no `keep`.
 */
export const removeStale = (dir: string, keep: ReadonlySet<string> | undefined, log: LogSink): void => {
	let names: string[];
	try {
		names = fs.readdirSync(dir);
	} catch {
		return;
	}
	for (const name of keep ? staleEntries(names, keep) : names)
		if (!removeWork(path.join(dir, name))) log(`[runner] compiled plugin ${name} stays`, "warn");
};

/** Far above any plugin's program; a bigger file is a broken compile. */
export const MAX_PROGRAM_BYTES = 512 * 2 ** 20;

/**
 * Why the compile's output, with stats `st` of its open handle, is not taken, or `undefined`: it
 * must be a regular file with one link, not empty and not oversized.
 */
export const programFault = (st: fs.Stats): string | undefined => {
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

/**
 * Whether the program's last words say `file`, its unit's own file, is not compiled into it: the
 * compile could not read the plugin. Such a program never runs the plugin, so it goes and the next
 * runner start compiles it again. Another file missing from it is the plugin's own failure.
 */
export const lacksUnit = (stderr: string, file: string): boolean =>
	stderr.split("\n").some((line) => line.includes("isn't in this executable") && line.includes(file));

/**
 * Whether Bun's last words say it can't map any program as executable memory: a hardened Bun
 * without `com.apple.security.cs.disable-library-validation`. Compiling again never helps.
 */
export const unmappable = (stderr: string): boolean =>
	/could not be mapped as executable memory/.test(stderr);

/** Whether `GET /status` says a client streams. */
export const isStreaming = (status: unknown): boolean => {
	const s = (status ?? {}) as { active_sessions?: unknown; video_streaming?: unknown };
	return (typeof s.active_sessions === "number" && s.active_sessions > 0) || s.video_streaming === true;
};

/**
 * The box's available memory in bytes; 0 when unreadable. Linux: procfs's `MemAvailable`. macOS:
 * the share of `hw.memsize` that `memory_pressure` calls free (`kern.memorystatus_level`, the
 * pages neither wired nor compressed), and 0 while the OS reports memory pressure. Windows: its
 * available physical memory.
 */
export const availableMemory = (
	platform: string = process.platform,
	read: () => string = platform === "darwin"
		? () =>
				execFileSync(
					"/usr/sbin/sysctl",
					["-n", "kern.memorystatus_vm_pressure_level", "kern.memorystatus_level", "hw.memsize"],
					{ encoding: "utf8" },
				)
		: () => fs.readFileSync("/proc/meminfo", "utf8"),
): number => {
	try {
		if (platform === "win32") return os.freemem();
		if (platform === "darwin") {
			const [pressure, percent, total] = read().trim().split("\n").map(Number);
			// 1 is kVMPressureNormal; 2 and 4 are warning and critical.
			if (pressure !== 1 || !(percent >= 0 && percent <= 100) || !(total > 0)) return 0;
			return Math.floor((total * percent) / 100);
		}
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

/** One start of a plugin from its program file ({@link CompiledPlugins.launch}). */
export interface CompiledStart {
	file: string;
	stop(): void;
	fallsBack(code: number | null, stderr: string): boolean;
}

/**
 * One runner run's compiled plugins: the program folder ({@link compiledDirs}), and the units this
 * run no longer starts compiled. The host's install job writes the plugins folder and its
 * `.changes`; only the runner writes program files, and every plugin reads them. `plugins` names
 * every plugin package the runner found ({@link lockFor}).
 */
export class CompiledPlugins {
	readonly dir: string;
	readonly workRoot: string;
	readonly runnerHash: string | undefined;
	/** Units that run as before for the rest of this run. */
	readonly refused = new Set<string>();
	readonly budgetMs: number = COMPILE_BUDGET_MS;

	constructor(
		readonly pluginsDir: string,
		readonly runner: string,
		readonly plugins: readonly string[] = [],
		config: string = path.dirname(pluginsDir),
		platform: string = process.platform,
	) {
		({ dir: this.dir, workRoot: this.workRoot } = compiledDirs(pluginsDir, config, platform));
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

	/**
	 * Whether a start of `unit` from its program `file`, which exited with `code` after `ranMs`
	 * and last wrote `stderr`, runs it as before at once ({@link fallsBack}). The file is not used
	 * again in this run. It goes when Bun refuses it ({@link refusedProgram}) or when it holds no
	 * plugin ({@link lacksUnit}). When this Bun can't map a program ({@link unmappable}), it goes
	 * and a marker keeps the plugin from compiling again.
	 */
	fallBack(unit: Unit, file: string, code: number | null, ranMs: number, stderr: string): boolean {
		if (!fallsBack(code, ranMs)) return false;
		const cannotMap = unmappable(stderr);
		if (cannotMap) this.markUncompilable(file, "this Bun can't map a program as executable memory");
		const useless = cannotMap || refusedProgram(stderr) || lacksUnit(stderr, unit.file);
		this.refuse(unit, useless ? file : undefined);
		return true;
	}

	/**
	 * One start of `unit` from its current program, or `undefined` when it starts as before. After
	 * `stop`, the runner's own stop of it, `fallsBack` is always `false`; before, it is
	 * {@link CompiledPlugins.fallBack} with the time since this call.
	 */
	launch(unit: Unit): CompiledStart | undefined {
		const file = this.fileFor(unit);
		if (!file) return undefined;
		const started = Date.now();
		let stopping = false;
		return {
			file,
			stop: () => {
				stopping = true;
			},
			fallsBack: (code, stderr) => !stopping && this.fallBack(unit, file, code, Date.now() - started, stderr),
		};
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
		// Every entry of a work folder of its own: a file a compile left there sits above every
		// later compile's entry file.
		if (this.workRoot !== this.dir) removeStale(this.workRoot, undefined, log);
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
 * Start `command` in this platform's compile sandbox at the lowest CPU priority, `work` its only
 * writable path and its working folder; or say why none starts. Its stderr is a pipe.
 */
type SpawnCompile = (compiled: CompiledPlugins, work: string, command: string[]) => ChildProcess | string;

/** Linux: `bwrap` ({@link compileArgv}) with the syscall filter on fd 3. */
const spawnBwrap: SpawnCompile = (compiled, work, command) => {
	const filter = netlinkFilter();
	if (!filter) return `no sandbox syscall filter for ${process.arch}`;
	const argv = compileArgv({ pluginsDir: compiled.pluginsDir, bun: process.execPath, runner: compiled.runner, work, homeLink: homeLink() });
	const bwrap = ["bwrap", ...argv, ...command];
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
	// A bwrap that dies before reading surfaces through `exit`, not an EPIPE here.
	(child.stdio[3] as Writable).on("error", () => {}).end(filter);
	return child;
};

/**
 * macOS: `sandbox-exec` with {@link seatbeltCompileProfile}, in the runner's process group. Both
 * `nice` and `sandbox-exec` exec, so Bun's parent is the runner, whose death it watches for
 * (`--compile-unit` in runner-cli.ts).
 */
const spawnSeatbelt: SpawnCompile = (compiled, work, command) => {
	const profile = seatbeltCompileProfile({ pluginsDir: compiled.pluginsDir, bun: process.execPath, runner: compiled.runner, work });
	return spawn("/usr/bin/nice", ["-n", "19", SANDBOX_EXEC, "-p", profile, ...command], {
		cwd: work,
		env: { PATH: sandboxEnv(work).PATH, HOME: work },
		stdio: ["ignore", "ignore", "pipe"],
	});
};

/**
 * What a Windows compile keeps of the runner's environment. The host finds its config dir by it,
 * and an AppContainer does not start without `LOCALAPPDATA`: Windows puts the container's TEMP in
 * its profile there, which the host deletes before and after each compile.
 */
const CONTAINER_ENV = ["SystemRoot", "SystemDrive", "windir", "ProgramData", "LOCALAPPDATA", "PATH", "PATHEXT", "PUNKTFUNK_CONFIG_DIR"];

/**
 * Windows: the host's compile container (`punktfunk-host plugins spawn --compile`), at idle
 * priority, with no network. The host passes the exit status and stderr through and ends the
 * compile with itself.
 */
const spawnContainer: SpawnCompile = (_compiled, work, command) => {
	const env: NodeJS.ProcessEnv = {};
	for (const key of CONTAINER_ENV) if (process.env[key] !== undefined) env[key] = process.env[key];
	return spawn(hostExe(), ["plugins", "spawn", "--compile", work, "--", ...command], {
		env,
		stdio: ["ignore", "ignore", "pipe"],
		windowsHide: true,
	});
};

/**
 * Compile `unit` into `target` in this platform's sandbox ({@link SpawnCompile}): `undefined` once
 * the file is in place, else why not. Its output is checked outside the sandbox before the rename
 * ({@link staleCompile}, {@link installProgram}), and the work folder is deleted either way.
 */
const compileOne = (
	compiled: CompiledPlugins,
	unit: Unit,
	target: string,
): Effect.Effect<string | undefined> =>
	Effect.callback<string | undefined>((resume) => {
		const count = changeCount(compiled.pluginsDir);
		if (!idle(count)) {
			resume(Effect.succeed("the plugins folder is changing"));
			return;
		}
		let work: string;
		try {
			// On Windows the host makes the program folder and its work folder, each with its rules.
			if (process.platform !== "win32") fs.mkdirSync(compiled.dir, { recursive: true });
			work = fs.mkdtempSync(path.join(compiled.workRoot, ".work-"));
			fs.writeFileSync(path.join(work, "entry.js"), entryText(unit.file, compiled.runner));
		} catch (e) {
			resume(Effect.succeed(`prepare its work folder: ${e}`));
			return;
		}
		const out = path.join(work, "unit.aot");
		const spawnCompile = { darwin: spawnSeatbelt, win32: spawnContainer }[process.platform as string] ?? spawnBwrap;
		let started: ChildProcess | string;
		try {
			started = spawnCompile(compiled, work, [process.execPath, compiled.runner, "--compile-unit", path.join(work, "entry.js"), "--out", out]);
		} catch (e) {
			started = String(e);
		}
		if (typeof started === "string") {
			removeWork(work);
			resume(Effect.succeed(started));
			return;
		}
		const child = started;
		let tail = "";
		child.stderr?.on("data", (chunk: Buffer) => {
			tail = (tail + chunk.toString()).slice(-2000);
		});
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
 * The compile's output `out`, opened for reading without following a link, or why it is not
 * taken ({@link programFault}). Non-blocking, so a FIFO there never stalls the runner. Windows
 * has neither flag and a link is refused by name first: the host's job ends every process of the
 * compile container when the compile exits, so none can swap a link in after the check.
 */
export const openProgram = (out: string): number | string => {
	let fd: number;
	try {
		if (process.platform === "win32" && fs.lstatSync(out).isSymbolicLink()) return "its output is not a plain file";
		fd = fs.openSync(out, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW | fs.constants.O_NONBLOCK);
	} catch (e) {
		const code = (e as NodeJS.ErrnoException).code;
		if (code === "ENOENT") return "it wrote no program";
		return code === "ELOOP" ? "its output is not a plain file" : `open its output: ${code ?? e}`;
	}
	try {
		const fault = programFault(fs.fstatSync(fd));
		if (!fault) return fd;
		fs.closeSync(fd);
		return fault;
	} catch (e) {
		fs.closeSync(fd);
		return `read its output: ${e}`;
	}
};

/**
 * Copy the open program `fd` into a new `0644` file beside `target`, then rename it to `target`:
 * `undefined` once it is in place, else why not. At most `max` bytes are copied. The new file
 * shares no inode with what the compile sandbox wrote, so nothing there reaches it.
 */
export const copyProgram = (fd: number, target: string, max = MAX_PROGRAM_BYTES): string | undefined => {
	const temp = path.join(path.dirname(target), `.work-${randomBytes(6).toString("hex")}.aot`);
	let into: number | undefined;
	let fault: string | undefined;
	try {
		into = fs.openSync(temp, fs.constants.O_WRONLY | fs.constants.O_CREAT | fs.constants.O_EXCL, 0o644);
		// The umask may narrow the mode it was created with.
		fs.fchmodSync(into, 0o644);
		const buf = Buffer.allocUnsafe(2 ** 20);
		let total = 0;
		for (let n = fs.readSync(fd, buf, 0, buf.length, 0); n > 0; n = fs.readSync(fd, buf, 0, buf.length, total)) {
			total += n;
			if (total > max) {
				fault = `its output is over ${max} bytes`;
				break;
			}
			for (let off = 0; off < n; ) off += fs.writeSync(into, buf, off, n - off);
		}
		if (!fault && total === 0) fault = "its output is empty";
		fs.closeSync(into);
		into = undefined;
		if (!fault) fs.renameSync(temp, target);
	} catch (e) {
		fault = `install ${target}: ${e}`;
	}
	try {
		if (into !== undefined) fs.closeSync(into);
		if (fault) fs.rmSync(temp, { force: true });
	} catch {
		// A half-installed file goes at the next runner start (staleEntries).
	}
	return fault;
};

/**
 * Install a finished compile's output `out` as `target`: open it ({@link openProgram}) and copy
 * what was opened ({@link copyProgram}). Nothing here follows, changes or renames `out` by path:
 * the compile sandbox could swap a link in for it.
 */
export const installProgram = (
	out: string,
	target: string,
	compiled: CompiledPlugins,
): string | undefined => {
	const fd = openProgram(out);
	if (typeof fd === "string") return fd;
	try {
		// The key names the bundle that runs; one replaced on disk since would compile other code.
		if (hashFile(compiled.runner) !== compiled.runnerHash) return "the runner bundle changed on disk";
		return copyProgram(fd, target);
	} finally {
		fs.closeSync(fd);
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
