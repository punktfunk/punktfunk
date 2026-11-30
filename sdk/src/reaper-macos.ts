// Ending what a macOS plugin left running. A fork can leave the runner's process group (setsid), so
// a plugin's processes are found by their sandbox: a process of this account that Seatbelt confines,
// and that may write the plugin's state dir but not the folder holding it, is that plugin's. Only
// its own profile names that one dir. `sandbox_check` is libsystem_sandbox's private call.
import { dlopen, FFIType } from "bun:ffi";
import * as fs from "node:fs";
import * as path from "node:path";
import type { LogSink } from "./runner-log.js";

/** libproc's `PROC_UID_ONLY`, and sandbox.h's `SANDBOX_FILTER_PATH` and `SANDBOX_CHECK_NO_REPORT`. */
const UID_ONLY = 4;
const FILTER_PATH = 1;
const NO_REPORT = 0x40000000;

interface Sandboxes {
	/** This account's processes, but this one. */
	pids(): number[];
	/** 0 when `pid`'s sandbox allows `op` on `file`; with no `op`, 1 when `pid` is sandboxed. */
	check(pid: number, op?: string, file?: string): number;
}

let loaded: Sandboxes | Error | undefined;
let warned = false;

const cstr = (s: string): Buffer => Buffer.from(`${s}\0`);

const load = (): Sandboxes | Error => {
	if (loaded !== undefined) return loaded;
	try {
		const { i32, u32, u64, ptr } = FFIType;
		// The path is a variadic argument. Apple's arm64 ABI passes those on the stack, past the
		// eight argument registers, so five unused ones fill the registers up first.
		const arm = process.arch === "arm64";
		const lib = dlopen("/usr/lib/libSystem.B.dylib", {
			proc_listpids: { args: [u32, u32, ptr, i32], returns: i32 },
			sandbox_check: {
				args: arm ? [i32, ptr, i32, u64, u64, u64, u64, u64, ptr] : [i32, ptr, i32, ptr],
				returns: i32,
			},
		}).symbols;
		const uid = process.getuid?.() ?? 0;
		loaded = {
			pids: () => {
				const want = lib.proc_listpids(UID_ONLY, uid, null, 0);
				if (want <= 0) return [];
				// Room for processes started since the count.
				const buf = new Int32Array(Math.ceil(want / 4) + 64);
				const got = lib.proc_listpids(UID_ONLY, uid, buf, buf.byteLength);
				return [...buf.subarray(0, Math.max(got, 0) / 4)].filter(
					(pid) => pid > 1 && pid !== process.pid,
				);
			},
			check: (pid, op, file) => {
				const o = op === undefined ? null : cstr(op);
				const type = op === undefined ? 0 : FILTER_PATH | NO_REPORT;
				const f = file === undefined ? null : cstr(file);
				return arm
					? lib.sandbox_check(pid, o, type, 0, 0, 0, 0, 0, f)
					: lib.sandbox_check(pid, o, type, f);
			},
		};
	} catch (e) {
		loaded = e instanceof Error ? e : new Error(String(e));
	}
	return loaded;
};

/**
 * SIGKILL every process a sandbox that writes `stateDir` left running. Each is stopped first, pass
 * after pass until a listing finds none new: a stopped process forks no more, and one forked
 * between a listing and its stop shows up in the next. Where the private call doesn't load, says
 * so once and ends nothing.
 */
export const reapSandbox = (stateDir: string, log: LogSink): void => {
	const sb = load();
	if (sb instanceof Error) {
		if (!warned) log(`[runner] a stopped plugin's leftover processes stay running — ${sb.message}`, "warn");
		warned = true;
		return;
	}
	const parent = path.dirname(stateDir);
	const ours = (pid: number) =>
		sb.check(pid) === 1 &&
		sb.check(pid, "file-write-data", stateDir) === 0 &&
		sb.check(pid, "file-write-data", parent) !== 0;
	const held = new Set<number>();
	// One second bounds a fork race; the next start or stop of this plugin reaps again.
	for (const until = Date.now() + 1000; Date.now() < until; ) {
		const left = sb.pids().filter((pid) => !held.has(pid) && ours(pid));
		if (left.length === 0) break;
		for (const pid of left) {
			held.add(pid);
			signal(pid, "SIGSTOP");
		}
	}
	// Judged again: a process can exit before its stop and its pid pass to another process,
	// which is resumed.
	for (const pid of held) signal(pid, ours(pid) ? "SIGKILL" : "SIGCONT");
};

const signal = (pid: number, sig: NodeJS.Signals): void => {
	try {
		process.kill(pid, sig);
	} catch {
		// Already gone.
	}
};

/** {@link reapSandbox} for every plugin's state dir under `config`: what an earlier runner left. */
export const reapAll = (config: string, log: LogSink): void => {
	const states = path.join(config, "plugin-state");
	let dirs: fs.Dirent[];
	try {
		dirs = fs.readdirSync(states, { withFileTypes: true });
	} catch {
		return;
	}
	for (const d of dirs) if (d.isDirectory()) reapSandbox(path.join(states, d.name), log);
};
