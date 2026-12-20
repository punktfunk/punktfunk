// The managed script/plugin runner (RFC §8, M5) — what the `punktfunk-scripting` package runs:
// discover the operator's units, supervise them as Effect fibers, shut down structurally.
//
// Units:
// - **Plugins** — a file whose default export is a [`PluginDef`] (`definePlugin`), from the
//   scripts dir or an installed plugin package. Supervised: a failure restarts
//   it with capped exponential backoff; a clean return completes it. The Effect `main` shape
//   runs with the `PunktfunkHost` layer provided and is interrupted STRUCTURALLY on shutdown
//   (scoped finalizers run — release the preset, deregister cleanly); the async-fn shape gets
//   a connected facade client whose close is guaranteed by the same scope.
// - **Bare scripts** — any other `.ts`/`.js` file in the scripts dir: importing it IS the run
//   (top-level await). A clean import completes it with no restart (a bare script's background
//   work is invisible to supervision; export a plugin to be supervised). An import that throws
//   is retried like a plugin's failure.
//
// Trust model (RFC §9.4): a loose script is code the operator chose to run — no sandbox is
// pretended for it. With the sandbox on, a plugin package runs only inside its own sandbox.
// The same sshd rule as hooks applies on BOTH platforms: a unit file a non-privileged principal
// could have written is refused loudly (mode bits on Unix, owner + DACL on Windows).
import {
	Cause,
	Duration,
	Effect,
	Exit,
	Fiber,
	Schedule,
	Scope,
} from "effect";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { pathToFileURL } from "node:url";
import { PunktfunkHost } from "./client.js";
import { COMPILE_PLATFORMS, CompiledPlugins, compiledDirs, compileFirst, compiles, removeStale } from "./compile.js";
import { discoverUnits } from "./discover.js";
import { layer as hostLayer } from "./effect.js";
import { type ConnectOptions, configDir } from "./config.js";
import { connect, type PluginDef, type Punktfunk } from "./index.js";
import { pluginsDirDefault } from "./plugins.js";
import {
	grantedPorts,
	grantedRoots,
	optionalBinds,
	type PluginManifest,
	readGrants,
	sandboxProbe,
} from "./sandbox.js";
import { reapAll } from "./reaper-macos.js";
import {
	type BindByFd,
	pluginToken,
	probeBindFd,
	runnerEntry,
	runSandboxed,
} from "./runner-linux.js";
import { defaultLog, type LogSink, type RunnerLogLevel } from "./runner-log.js";
import { runSeatbelt } from "./runner-macos.js";
import { runInContainer, runInOwnProcess } from "./runner-windows.js";

export interface RunnerOptions {
	/** Where loose scripts live. Default `<config_dir>/scripts`. */
	scriptsDir?: string;
	/**
	 * Where plugin packages are installed (`<pluginsDir>/node_modules/punktfunk-plugin-*`,
	 * i.e. the operator runs `bun add punktfunk-plugin-x` there). Default `<config_dir>/plugins`.
	 */
	pluginsDir?: string;
	/** Connection overrides handed to every unit's client/layer. */
	connect?: ConnectOptions;
	/** Restart backoff base (test seam). Default 1 s, capped at 60 s, jittered. */
	restartBase?: Duration.Input;
	/**
	 * `"off"` runs plugins unsandboxed. Default: `sandboxMode()` on Linux, Windows and macOS, off
	 * elsewhere.
	 */
	sandbox?: "on" | "off";
	/**
	 * With the sandbox off, still give each plugin that declared a manifest a process of its
	 * own. Default: on Windows, so one plugin's crash cannot take the others down. A sandbox is
	 * already a process.
	 */
	ownProcess?: boolean;
	/** The pinned fetch the sandbox proxy forwards with (test seam). */
	sandboxFetch?: typeof globalThis.fetch;
	/** Config root holding plugin grants, tokens, and state. Default `configDir()`. */
	configDir?: string;
	/**
	 * A person's own account: run only the plugins their own lane installed, and no loose script.
	 * Default: `PUNKTFUNK_PERSON_PLUGINS=1`, which their seat's runner unit sets.
	 */
	personOnly?: boolean;
	/** Grants poll period. Default 2 seconds; tests shorten it. */
	grantPollInterval?: Duration.Input;
	/** How long a plugin runs before it holds a lease ([`holdLease`]). Default 5 s; tests shorten it. */
	leaseSettle?: Duration.Input;
	/** Whether this box can build a sandbox (test seam). Default `sandboxProbe`. */
	sandboxProbe?: () => { ok: true } | { ok: false; reason: string };
	/**
	 * Which Linux sandboxes bind a folder inside a plugin's write grant or `/tmp` by handle. Unset,
	 * the runner's trial at start answers ({@link probeBindFd}); with `sandboxProbe` given, as in a
	 * test, it stays unset, and those bind by name.
	 */
	bindByFd?: BindByFd;
	/**
	 * The plugins this run starts compiled (compile.ts). Unset, the runner makes it where
	 * {@link compiles} says so, unless `sandboxProbe` is given, as in a test.
	 */
	compiled?: CompiledPlugins;
	/** Run one sandbox attempt without spawning bwrap (test seam). */
	sandboxRun?: (
		unit: Unit,
		manifest: PluginManifest,
		options: RunnerOptions,
		log: LogSink,
	) => Effect.Effect<"plugin", unknown>;
	/**
	 * Line sink. Default: stamped stdout, with `warn`/`error` going to the matching console method
	 * (hence stderr, and hence the right level in the console's log page — see `log-ship.ts`).
	 *
	 * `level` is optional so an existing `(line: string) => void` sink stays assignable.
	 */
	log?: (line: string, level?: RunnerLogLevel) => void;
}

export interface Unit {
	/** Display name: the file stem, or the plugin package name. */
	name: string;
	/** Absolute path of the module to import. */
	file: string;
	/** The installed package's directory — absent for a loose script. */
	packageDir?: string;
	/** Its `punktfunk` block, when it declared one. A plugin package without it gets no host-run
	 * commands, and does not run at all while sandboxing is on. */
	manifest?: PluginManifest;
}

/**
 * Whether plugins run sandboxed at all. Off is an explicit operator choice, logged where they
 * will see it — never a silent downgrade because a box could not manage a namespace.
 */
export const sandboxMode = (): "on" | "off" =>
	/^(0|off|false)$/i.test(process.env.PUNKTFUNK_PLUGIN_SANDBOX ?? "") ||
	// The Windows host publishes `host.env`'s answer here; the runner's task never sees host.env.
	(process.platform === "win32" &&
		fs.existsSync(path.join(configDir(), "plugin-run", "sandbox-off")))
		? "off"
		: "on";

/**
 * The connection an in-process plugin gets: its own token when its manifest has one, so it is
 * scoped to its own provider and its folder requests reach the host. Anything else keeps the
 * runner's.
 */
export const inProcessConnect = (
	unit: Unit,
	options: RunnerOptions,
): ConnectOptions | undefined => {
	const id = unit.manifest?.id;
	const token = id ? pluginToken(options.configDir ?? configDir(), id) : undefined;
	return token ? { ...options.connect, token } : options.connect;
};

const isPluginDef = (v: unknown): v is PluginDef =>
	typeof v === "object" &&
	v !== null &&
	typeof (v as PluginDef).name === "string" &&
	(v as PluginDef).main !== undefined;

/** A connected client, closed with its scope. */
const client = (own: ConnectOptions | undefined) =>
	Effect.acquireRelease(
		Effect.tryPromise(() => connect(own)),
		(pf) => Effect.sync(() => pf.close()),
	);

/**
 * The lease behind the store's "running", held while a plugin runs: a plugin with no page has no
 * other, and over a page the host only extends it. The settle keeps a plugin that dies at start
 * from reading as running. The host's `LEASE_TTL` (plugin_host/registry.rs) expires a killed
 * plugin by itself. A lease that can't be held never stops the plugin.
 */
const holdLease = (
	acquire: Effect.Effect<Punktfunk, unknown, Scope.Scope>,
	id: string,
	options: RunnerOptions,
) =>
	Effect.sleep(options.leaseSettle ?? "5 seconds").pipe(
		Effect.andThen(acquire),
		Effect.flatMap((pf) => {
			const call = (method: string, body?: unknown) =>
				Effect.tryPromise(() => pf.request(method, `/plugins/${id}`, body)).pipe(Effect.ignore);
			const renew = call("PUT", { title: id });
			return Effect.acquireRelease(renew, () =>
				call("DELETE").pipe(Effect.timeoutOption("2 seconds")),
			).pipe(
				Effect.andThen(Effect.forever(Effect.sleep("30 seconds").pipe(Effect.andThen(renew)))),
			);
		}),
		Effect.scoped,
		Effect.ignore,
	);

/** A plugin in a child process, its lease held here: the child's unit has no package dir. */
const leased = <A>(unit: Unit, id: string, options: RunnerOptions, run: Effect.Effect<A, unknown>) =>
	Effect.scoped(
		Effect.forkScoped(holdLease(client(inProcessConnect(unit, options)), id, options)).pipe(
			Effect.andThen(run),
		),
	);

/**
 * `unit`'s module: the compiled program's own copy when the program was built for it
 * (`entryText` in compile.ts), else the file on disk, cache-busted per attempt.
 */
const importUnit = (unit: Unit, attempt: number): Promise<unknown> => {
	const own = (globalThis as { __punktfunkUnit?: { file: string; load: () => Promise<unknown> } })
		.__punktfunkUnit;
	return own?.file === unit.file
		? own.load()
		: import(`${pathToFileURL(unit.file).href}?attempt=${attempt}`);
};

/** One attempt at a unit: import it and run whatever it exports. */
const attemptUnit = (
	unit: Unit,
	attempt: number,
	options: RunnerOptions,
	log: LogSink,
): Effect.Effect<"plugin" | "script", unknown> =>
	Effect.gen(function* () {
		// A plugin that declared a manifest runs in its own sandbox, in its own process. With the
		// sandbox off it gets a process of its own only under `ownProcess`; a loose script is the
		// operator's own code and stays here.
		const id = unit.manifest?.id ?? unit.name;
		if (unit.manifest && options.sandbox !== "off") {
			const native =
				process.platform === "win32"
					? runInContainer
					: process.platform === "darwin"
						? runSeatbelt
						: runSandboxed;
			const run = options.sandboxRun ?? native;
			return yield* leased(unit, id, options, run(unit, unit.manifest, options, log));
		}
		if (unit.manifest && (options.ownProcess ?? process.platform === "win32")) {
			return yield* leased(unit, id, options, runInOwnProcess(unit, options));
		}
		const mod = (yield* Effect.tryPromise(() => importUnit(unit, attempt))) as {
			default?: unknown;
		};
		if (!isPluginDef(mod.default)) {
			return "script" as const; // the import WAS the run (top-level await)
		}
		const def = mod.default;
		const own = inProcessConnect(unit, options);
		// The scope guarantees the client's close on completion, failure, OR interruption
		// (shutdown), after the lease is given back.
		yield* Effect.scoped(
			Effect.gen(function* () {
				const pf = yield* client(own);
				// A loose script is in no store listing, so only a package holds a lease.
				if (unit.packageDir) {
					yield* Effect.forkScoped(
						holdLease(Effect.succeed(pf), unit.manifest?.id ?? def.name, options),
					);
				}
				if (Effect.isEffect(def.main)) {
					// The well-behaved shape: interruption reaches it structurally, its scoped
					// finalizers run on shutdown.
					yield* (def.main as Effect.Effect<unknown, unknown, PunktfunkHost>).pipe(
						Effect.provide(hostLayer(own)),
					);
				} else {
					const main = def.main as (pf: unknown) => Promise<unknown> | unknown;
					yield* Effect.tryPromise(async () => await main(pf));
				}
			}),
		);
		return "plugin" as const;
	});

/**
 * The first lines of what actually failed. `Effect.tryPromise` wraps a rejection in an
 * `UnknownError` whose own message says nothing, so the wrapper is peeled off.
 */
export const describeFailure = (cause: Cause.Cause<unknown>): string => {
	let err: unknown = Cause.squash(cause);
	while (
		typeof err === "object" &&
		err !== null &&
		(err as { _tag?: unknown })._tag === "UnknownError" &&
		"cause" in err
	)
		err = (err as { cause: unknown }).cause;
	const text = err instanceof Error ? err.message || err.name : String(err);
	return text
		.split("\n")
		.filter((line) => line.trim() !== "")
		.slice(0, 6)
		.join(" | ");
};

/**
 * A unit under supervision: a failure restarts it (capped exponential backoff, jittered); a
 * clean completion ends it, which for a bare script is its import returning. Never fails the
 * runner — every outcome is logged.
 */
export const superviseUnit = (
	unit: Unit,
	options: RunnerOptions = {},
): Effect.Effect<void> => {
	const log = options.log ?? defaultLog;
	// Exponential backoff, capped at 60 s (min-delay of the two schedules), then jittered.
	const restart = Schedule.min([
		Schedule.exponential(options.restartBase ?? "1 second"),
		Schedule.spaced("60 seconds"),
	]).pipe(Schedule.jittered);
	let attempt = 0;
	const once = Effect.suspend(() => {
		attempt += 1;
		if (attempt > 1)
			log(`[${unit.name}] restarting (attempt ${attempt})`, "warn");
		return attemptUnit(unit, attempt, options, log);
	});
	return once.pipe(
		Effect.tap((kind) =>
			Effect.sync(() =>
				log(
					kind === "script"
						? `[${unit.name}] script completed`
						: `[${unit.name}] plugin completed`,
				),
			),
		),
		Effect.tapCause((cause) =>
			Effect.sync(() => log(`[${unit.name}] failed: ${describeFailure(cause)}`, "error")),
		),
		Effect.retry(restart),
		Effect.catchCause((cause) =>
			// A retry schedule that gives up (it doesn't, but stay total) — log and end.
			Effect.sync(() =>
				log(`[${unit.name}] gave up: ${Cause.pretty(cause)}`, "error"),
			),
		),
		Effect.asVoid,
	);
};

/**
 * Run exactly one unit, here, with no sandbox and no restart: this is what the child process
 * inside a sandbox does. Restarting is the supervisor's job on the other side of the process
 * boundary, which is also what makes a crashed plugin visible as an exit code.
 */
export const runOneUnit = (
	unit: Unit,
	options: RunnerOptions = {},
): Effect.Effect<void, unknown> => {
	const log = options.log ?? defaultLog;
	log(`[${unit.name}] starting (${unit.file})`);
	return attemptUnit(unit, 1, { ...options, sandbox: "off" }, log).pipe(
		Effect.tap((kind) =>
			Effect.sync(() =>
				log(
					kind === "script"
						? `[${unit.name}] script completed`
						: `[${unit.name}] plugin completed`,
				),
			),
		),
		Effect.tapCause((cause) =>
			Effect.sync(() => log(`[${unit.name}] failed: ${describeFailure(cause)}`, "error")),
		),
		Effect.asVoid,
	);
};

/**
 * What a unit's sandbox reaches: the folders the operator granted, its ports on this computer,
 * and which of its optional folders exist ({@link optionalBinds}). `grants` is the grants file
 * read once by the caller, so every unit of a tick reads one snapshot.
 */
const grantKey = (config: string, unit: Unit, grants: Record<string, unknown>): string => {
	const id = unit.manifest?.id ?? unit.name;
	const roots = grantedRoots(config, id, grants);
	const paths = { home: os.homedir(), configDir: config };
	const present = unit.manifest
		? optionalBinds(unit.manifest, paths, roots)
				.map((bind) => bind.path)
				.filter((p) => fs.existsSync(p))
		: [];
	return JSON.stringify([roots, grantedPorts(config, id, grants), present]);
};

/**
 * Poll what each unit's sandbox reaches and replace only the supervisor whose access changed. A
 * unit still waiting for its compile has none yet; it reads the new access when it starts.
 */
const watchGrantChanges = (
	config: string,
	units: Unit[],
	fibers: Map<string, Fiber.Fiber<void, never>>,
	options: RunnerOptions & { sandbox: "on" | "off" },
	log: LogSink,
) => {
	const first = readGrants(config);
	const grantKeys = new Map(units.map((unit) => [unit.name, grantKey(config, unit, first)]));
	return Effect.forever(
		Effect.sleep(options.grantPollInterval ?? "2 seconds").pipe(
			Effect.andThen(
				Effect.gen(function* () {
					const grants = readGrants(config);
					for (const unit of units) {
						const nextKey = grantKey(config, unit, grants);
						if (grantKeys.get(unit.name) === nextKey) continue;
						const old = fibers.get(unit.name);
						if (!old) {
							grantKeys.set(unit.name, nextKey);
							continue;
						}
						const id = unit.manifest?.id ?? unit.name;
						log(`[runner] ${id}: access changed — restarting`);
						yield* Fiber.interrupt(old);
						fibers.set(
							unit.name,
							yield* Effect.forkScoped(superviseUnit(unit, options)),
						);
						grantKeys.set(unit.name, nextKey);
					}
				}),
			),
		),
	);
};

/**
 * The runner ended at start: the sandbox is on, this box builds none, and a plugin is installed.
 * Running one without its sandbox is the operator's choice (`PUNKTFUNK_PLUGIN_SANDBOX=off`),
 * never a fallback.
 */
export class SandboxRefused extends Error {}

/**
 * The exit status for `SandboxRefused`: sysexits' EX_CONFIG. Every supervisor leaves the runner
 * stopped on it (`RestartPreventExitStatus=` in the systemd units, which NixOS installs too;
 * a clean exit in `scripting-run.cmd`), because a restart would only probe the same box again.
 */
export const SANDBOX_REFUSED_EXIT = 78;

/**
 * Leave the refusal's reason in `plugin-state/runner.refused` for the host's health check, or
 * remove it once a start gets past the probe. The host can't repeat the probe: it runs outside
 * this unit's confinement. Best effort, since it is a diagnostic.
 */
const noteRefusal = (config: string, reason: string | undefined): void => {
	const file = path.join(config, "plugin-state", "runner.refused");
	try {
		if (reason === undefined) fs.rmSync(file, { force: true });
		else {
			fs.mkdirSync(path.dirname(file), { recursive: true });
			fs.writeFileSync(file, `${reason}\n`);
		}
	} catch {
		// The exit status and the log still say it.
	}
};

/**
 * This start's verdict with the sandbox on: the refusal when a plugin is installed and this box
 * builds no sandbox, else nothing. With no plugin installed there is nothing to refuse. Logs
 * either answer once and keeps `runner.refused` in step.
 */
const sandboxRefusal = (
	found: Unit[],
	config: string,
	options: RunnerOptions,
	log: LogSink,
): SandboxRefused | undefined => {
	const probe = (options.sandboxProbe ?? sandboxProbe)();
	const plugins = found.filter((unit) => unit.manifest).map((unit) => unit.name);
	if (probe.ok || plugins.length === 0) {
		noteRefusal(config, undefined);
		if (!probe.ok) {
			log(
				`[runner] plugins can't be sandboxed here: ${probe.reason} — none would start, so scripts still run`,
				"warn",
			);
		}
		return undefined;
	}
	noteRefusal(config, probe.reason);
	log(`[runner] plugins can't be sandboxed here: ${probe.reason}`, "error");
	log(
		`[runner] stopping instead of running ${plugins.join(", ")} unsandboxed — repair the sandbox and start the runner again, or set PUNKTFUNK_PLUGIN_SANDBOX=off to accept that`,
		"error",
	);
	return new SandboxRefused(probe.reason);
};

/** `Effect.scoped`, with the scope's finalizers run at once rather than one after another. */
const scopedParallel = <A, E, R>(self: Effect.Effect<A, E, R>) =>
	Effect.flatMap(Scope.make("parallel"), (scope) => Scope.use(self, scope));

/** The process exit status for how `runner` ended. */
export const runnerExitStatus = (exit: Exit.Exit<void, SandboxRefused>): number =>
	Exit.isFailure(exit) && Cause.squash(exit.cause) instanceof SandboxRefused
		? SANDBOX_REFUSED_EXIT
		: 0;

/**
 * Discover and supervise every unit until interrupted. Sandboxed units are tracked separately:
 * a grants-file poll compares their effective roots and restarts only the plugin whose roots
 * changed. Every supervisor and the poller share this scope, so shutdown interrupts all of them
 * at once and runs their finalizers: one after another, each sandbox's stop grace would add up.
 * On a Mac it first ends every process an earlier runner's sandboxes left running (`reapAll`).
 * On Linux, before the first plugin starts, it asks how a folder inside a write grant or `/tmp`
 * binds ({@link probeBindFd}). A runner that compiles then deletes stale compiled plugins. A plugin
 * that compiles but has no current file starts once its compile ends ({@link compileFirst});
 * every other unit at once.
 *
 * Fails with `SandboxRefused` before anything starts when a plugin is installed and this box
 * builds no sandbox. With no plugin installed there is nothing to refuse, and scripts run.
 */
export const runner = (
	options: RunnerOptions = {},
): Effect.Effect<void, SandboxRefused> => {
	const log = options.log ?? defaultLog;
	return scopedParallel(
		Effect.gen(function* () {
			// bwrap is the Linux sandbox, an AppContainer the Windows one, Seatbelt the macOS one.
			const confines = ["linux", "win32", "darwin"].includes(process.platform);
			const sandbox = options.sandbox ?? (confines ? sandboxMode() : "off");
			if (sandbox === "off" && confines) {
				log(
					"[runner] PUNKTFUNK_PLUGIN_SANDBOX=off — plugins run with the runner's whole access",
					"warn",
				);
			}
			const config = options.configDir ?? configDir();
			// A Mac plugin's processes can outlive its runner: an uninstalled one's too.
			if (process.platform === "darwin") reapAll(config, log);
			const found = discoverUnits(options, log);
			const refused = sandbox === "on" ? sandboxRefusal(found, config, options, log) : undefined;
			if (refused) return yield* Effect.fail(refused);
			// A package with no manifest has nothing to build its sandbox from, so it does not run.
			const units = found.filter((unit) => {
				if (sandbox === "off" || !unit.packageDir || unit.manifest) return true;
				log(
					`[runner] not starting ${unit.name}: no punktfunk manifest to sandbox it with — update the plugin`,
					"error",
				);
				return false;
			});
			if (units.length === 0) {
				log(
					"[runner] nothing to run — add scripts to the scripts dir or install punktfunk-plugin-* packages",
				);
			}

			// Before the first plugin starts, so none binds by name while the trial runs.
			const trial =
				sandbox === "on" &&
				process.platform === "linux" &&
				!options.bindByFd &&
				!options.sandboxProbe &&
				units.some((unit) => unit.manifest);
			const bindByFd = trial ? yield* Effect.promise(() => probeBindFd(log)) : options.bindByFd;
			const plugins = found.flatMap((unit) => (unit.packageDir ? [unit.name] : []));
			const pluginsDir = options.pluginsDir ?? pluginsDirDefault();
			const compiled =
				options.compiled ??
				(!options.sandboxProbe && compiles(sandbox)
					? new CompiledPlugins(pluginsDir, runnerEntry(), plugins, config)
					: undefined);
			if (compiled) compiled.clean(units, log);
			// Compiling off: no compiled file is used, so every one goes.
			else if (COMPILE_PLATFORMS.includes(process.platform) && !options.sandboxProbe)
				removeStale(compiledDirs(pluginsDir, config).dir, new Set(), log);
			const supervised = {
				...options,
				sandbox,
				...(bindByFd ? { bindByFd } : {}),
				...(compiled ? { compiled } : {}),
			};
			const fibers = new Map<string, Fiber.Fiber<void, never>>();
			const start = (unit: Unit) =>
				Effect.gen(function* () {
					log(`[runner] starting ${unit.name} (${unit.file})`);
					fibers.set(unit.name, yield* Effect.forkScoped(superviseUnit(unit, supervised)));
				});
			const sandboxed = units.filter((unit) => sandbox !== "off" && unit.manifest);
			const waiting = compiled ? sandboxed.filter((unit) => compiled.waits(unit)) : [];
			for (const unit of units) if (!waiting.includes(unit)) yield* start(unit);

			yield* Effect.forkScoped(
				watchGrantChanges(config, sandboxed, fibers, supervised, log),
			);
			if (compiled && waiting.length > 0)
				yield* Effect.forkScoped(compileFirst(compiled, waiting, options.connect, start, log));
			yield* Effect.never; // interruption collapses the scope → poller and every unit
		}),
	);
};
