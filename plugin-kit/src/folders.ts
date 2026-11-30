/**
 * One way to reach a folder the operator granted, on the plugin's own disk or on a network share.
 * On a Windows host the plugin can't open a share itself: the host opens it as the person signed
 * in on the computer, and says so with `network: true` on the request outcome. Files cross that
 * hop in chunks of at most 8 MiB, the most the host takes in one request. A caller owns
 * atomicity: write `x.part`, then rename it.
 */
import * as fs from "node:fs";
import * as fsp from "node:fs/promises";
import * as nodePath from "node:path";
import { Readable, Writable } from "node:stream";
import type { Punktfunk } from "@punktfunk/host";
import { Data, Effect } from "effect";
import { HostClient } from "./host-client.js";

export interface FolderStat {
	readonly kind: "file" | "dir";
	readonly size: number;
	readonly mtimeMs: number;
}

export interface TreeEntry {
	/** Relative to the listed folder, `/`-separated. */
	readonly path: string;
	readonly dir: boolean;
	readonly size: number;
	readonly mtimeMs: number;
}

export interface FolderTree {
	readonly entries: TreeEntry[];
	/** The listing stopped at its cap: 200 000 entries, and on a network folder 32 MiB of paths. */
	readonly truncated: boolean;
}

/** The host can't reach the share now. Keep the last listing and try again later. */
export class FolderUnreachable extends Data.TaggedError("FolderUnreachable")<{
	readonly path: string;
	readonly reason: "signed_out" | "offline";
}> {
	override get message(): string {
		return this.reason === "signed_out"
			? `reach ${this.path}: nobody is signed in on the host`
			: `reach ${this.path}: the share didn't answer`;
	}
}

export class FolderMissing extends Data.TaggedError("FolderMissing")<{
	readonly path: string;
}> {
	override get message(): string {
		return `open ${this.path}: no such file or folder`;
	}
}

/** Outside the plugin's grants, a write without a write grant, or refused by the disk. */
export class FolderDenied extends Data.TaggedError("FolderDenied")<{
	readonly path: string;
}> {
	override get message(): string {
		return `open ${this.path}: access denied`;
	}
}

/** A chunk's offset no longer equals the file's size: something else wrote to it. */
export class FolderConflict extends Data.TaggedError("FolderConflict")<{
	readonly path: string;
}> {
	override get message(): string {
		return `write ${this.path}: the file changed size during the write`;
	}
}

export class FolderFailed extends Data.TaggedError("FolderFailed")<{
	readonly path: string;
	readonly cause: unknown;
}> {
	override get message(): string {
		const why =
			this.cause instanceof Error ? this.cause.message : String(this.cause);
		return `${this.path}: ${why}`;
	}
}

export type FolderError =
	| FolderUnreachable
	| FolderMissing
	| FolderDenied
	| FolderConflict
	| FolderFailed;

/**
 * Paths are absolute, in the plugin's own spelling. A stream fails with a {@link FolderError} on
 * a network folder and with Node's own error on a local one.
 */
export interface FolderFs {
	/** True when the host carries every call. */
	readonly network: boolean;
	/** Below `dir`, `depth` levels deep: 0 lists nothing, 1 (the default) the folder, at most 32. */
	readonly tree: (
		dir: string,
		depth?: number,
	) => Effect.Effect<FolderTree, FolderError>;
	/** `undefined` when nothing is there. */
	readonly stat: (
		path: string,
	) => Effect.Effect<FolderStat | undefined, FolderError>;
	/** Free bytes on the volume, when it can be told. */
	readonly free: (
		dir: string,
	) => Effect.Effect<number | undefined, FolderError>;
	readonly readFile: (path: string) => Effect.Effect<Uint8Array, FolderError>;
	/** The first `maxBytes` bytes (all of them by default), as UTF-8. */
	readonly readText: (
		path: string,
		maxBytes?: number,
	) => Effect.Effect<string, FolderError>;
	/** Creates or replaces the file. */
	readonly writeFile: (
		path: string,
		data: Uint8Array | string,
	) => Effect.Effect<void, FolderError>;
	/** Makes the parents too. */
	readonly mkdir: (dir: string) => Effect.Effect<void, FolderError>;
	/** A file, or a folder with everything in it. Nothing there is fine. */
	readonly rm: (path: string) => Effect.Effect<void, FolderError>;
	readonly rename: (
		from: string,
		to: string,
	) => Effect.Effect<void, FolderError>;
	readonly createReadStream: (path: string) => Readable;
	/** `append` continues from the file's current size; without it the file is created or truncated. */
	readonly createWriteStream: (
		path: string,
		options?: { readonly append?: boolean },
	) => Writable;
}

/** The most the host takes or gives in one request. */
const CHUNK_BYTES = 8 * 1024 * 1024;
const MAX_DEPTH = 32;
const MAX_ENTRIES = 200_000;

const depthOf = (depth: number) =>
	Math.max(0, Math.min(MAX_DEPTH, Math.floor(depth)));

const toFolderError = (path: string, e: unknown): FolderError => {
	if (
		e instanceof FolderUnreachable ||
		e instanceof FolderMissing ||
		e instanceof FolderDenied ||
		e instanceof FolderConflict ||
		e instanceof FolderFailed
	)
		return e;
	const code = (e as { code?: unknown } | null)?.code;
	if (code === "ENOENT" || code === "ENOTDIR")
		return new FolderMissing({ path });
	if (code === "EACCES" || code === "EPERM") return new FolderDenied({ path });
	return new FolderFailed({ path, cause: e });
};

const isMissing = (e: unknown) => toFolderError("", e) instanceof FolderMissing;

const run = <A>(
	path: string,
	f: (signal: AbortSignal) => Promise<A>,
): Effect.Effect<A, FolderError> =>
	Effect.tryPromise({ try: f, catch: (e) => toFolderError(path, e) });

const statOf = (s: fs.Stats): FolderStat => ({
	kind: s.isDirectory() ? "dir" : "file",
	size: s.isDirectory() ? 0 : s.size,
	mtimeMs: Math.trunc(s.mtimeMs),
});

/** A link to a file lists as that file. A link to a folder is neither listed nor followed. */
const localTree = async (dir: string, depth: number): Promise<FolderTree> => {
	const entries: TreeEntry[] = [];
	if (!(await fsp.stat(dir)).isDirectory())
		return { entries, truncated: false };
	const walk = async (
		abs: string,
		rel: string,
		left: number,
	): Promise<boolean> => {
		if (left <= 0) return false;
		let found: fs.Dirent[];
		try {
			found = await fsp.readdir(abs, { withFileTypes: true });
		} catch (e) {
			// A subfolder the plugin can't read (`lost+found`) is left out, not the whole tree.
			if (rel) return false;
			throw e;
		}
		const kept = found.filter(
			(d) => d.isFile() || d.isDirectory() || d.isSymbolicLink(),
		);
		// An entry gone before its stat (a `.part` renamed mid-scan) is left out.
		const stats = await Promise.all(
			kept.map((d) =>
				(d.isSymbolicLink() ? fsp.stat : fsp.lstat)(
					nodePath.join(abs, d.name),
				).catch(() => undefined),
			),
		);
		for (const [i, d] of kept.entries()) {
			const stat = stats[i];
			if (!stat || (d.isSymbolicLink() && !stat.isFile())) continue;
			if (entries.length >= MAX_ENTRIES) return true;
			const path = rel ? `${rel}/${d.name}` : d.name;
			const { size, mtimeMs } = statOf(stat);
			entries.push({ path, dir: d.isDirectory(), size, mtimeMs });
			if (
				d.isDirectory() &&
				(await walk(nodePath.join(abs, d.name), path, left - 1))
			)
				return true;
		}
		return false;
	};
	return { entries, truncated: await walk(dir, "", depthOf(depth)) };
};

const localReadText = async (path: string, maxBytes?: number) => {
	if (maxBytes === undefined) return fsp.readFile(path, "utf8");
	const handle = await fsp.open(path);
	try {
		const size = Math.min(Math.max(0, maxBytes), (await handle.stat()).size);
		const { buffer, bytesRead } = await handle.read(
			Buffer.alloc(size),
			0,
			size,
			0,
		);
		return buffer.toString("utf8", 0, bytesRead);
	} finally {
		await handle.close();
	}
};

const local: FolderFs = {
	network: false,
	tree: (dir, depth = 1) => run(dir, () => localTree(dir, depth)),
	stat: (path) =>
		run(path, () =>
			fsp.stat(path).then(statOf, (e) => {
				if (isMissing(e)) return undefined;
				throw e;
			}),
		),
	free: (dir) =>
		run(dir, () =>
			fsp.statfs(dir).then(
				(s) => s.bavail * s.bsize,
				(e) => {
					if (isMissing(e)) return undefined;
					throw e;
				},
			),
		),
	readFile: (path) => run(path, () => fsp.readFile(path)),
	readText: (path, maxBytes) => run(path, () => localReadText(path, maxBytes)),
	writeFile: (path, data) => run(path, () => fsp.writeFile(path, data)),
	mkdir: (dir) =>
		run(dir, () => fsp.mkdir(dir, { recursive: true })).pipe(Effect.asVoid),
	rm: (path) => run(path, () => fsp.rm(path, { recursive: true, force: true })),
	rename: (from, to) => run(from, () => fsp.rename(from, to)),
	createReadStream: (path) => fs.createReadStream(path),
	createWriteStream: (path, options) =>
		fs.createWriteStream(path, { flags: options?.append ? "a" : "w" }),
};

/** The plugin's own disk, through `node:fs`. */
export const localFolder = (): FolderFs => local;

interface WireTree {
	readonly root: {
		readonly kind: "file" | "dir";
		readonly size: number;
		readonly mtime_ms: number;
		readonly free_bytes?: number;
	};
	readonly entries: ReadonlyArray<{
		readonly path: string;
		readonly dir: boolean;
		readonly size: number;
		readonly mtime_ms: number;
	}>;
	readonly truncated: boolean;
}

/** The host's answer for a status, as the error a plugin handles. */
const refusal = async (path: string, res: Response): Promise<FolderError> => {
	const body = ((await res.json().catch(() => undefined)) ?? {}) as {
		error?: string;
		code?: string;
		params?: { reason?: string };
	};
	if (res.status === 503)
		return new FolderUnreachable({
			path,
			reason: body.params?.reason === "signed_out" ? "signed_out" : "offline",
		});
	// A 404 without the code is a host that serves no network folders.
	if (res.status === 404 && body.code === "net_missing")
		return new FolderMissing({ path });
	if (res.status === 403) return new FolderDenied({ path });
	if (res.status === 409) return new FolderConflict({ path });
	return new FolderFailed({
		path,
		cause: `the host answered ${res.status}${body.error ? `: ${body.error}` : ""}`,
	});
};

/**
 * A folder the host opens for the plugin, over the plugin's own connection (TCP or the Windows
 * pipe). `chunkBytes` makes chunks smaller than 8 MiB, for tests.
 */
export const networkFolder = (
	pf: Pick<Punktfunk, "config">,
	options: { readonly chunkBytes?: number } = {},
): FolderFs => {
	const { config } = pf;
	const chunk = Math.min(options.chunkBytes ?? CHUNK_BYTES, CHUNK_BYTES);

	const call = async (
		path: string,
		method: string,
		route: string,
		query: Record<string, string | number>,
		init: { body?: Uint8Array; json?: unknown; signal?: AbortSignal } = {},
	): Promise<Response> => {
		const headers: Record<string, string> = {};
		const auth = await config.credential.header();
		if (auth) headers.authorization = auth;
		if (init.json !== undefined) headers["content-type"] = "application/json";
		else if (init.body) headers["content-type"] = "application/octet-stream";
		const search = new URLSearchParams(
			Object.entries(query).map(([k, v]) => [k, String(v)]),
		).toString();
		const res = await config.fetch(
			`${config.url}/api/v1/plugin-access/net/${route}${search ? `?${search}` : ""}`,
			{
				method,
				headers,
				body:
					init.json !== undefined
						? JSON.stringify(init.json)
						: (init.body as BodyInit | undefined),
				signal: init.signal,
			},
		);
		if (res.ok) return res;
		throw await refusal(path, res);
	};

	const getTree = async (path: string, depth: number, signal?: AbortSignal) =>
		(await (
			await call(path, "GET", "tree", { path, depth }, { signal })
		).json()) as WireTree;

	const stat = (path: string, signal?: AbortSignal) =>
		getTree(path, 0, signal).then(
			({ root }): FolderStat => ({
				kind: root.kind,
				size: root.size,
				mtimeMs: root.mtime_ms,
			}),
			(e) => {
				if (isMissing(e)) return undefined;
				throw e;
			},
		);

	/** The file chunk by chunk, up to `limit` bytes; `x-pf-size` tells where it ends. */
	async function* chunks(
		path: string,
		limit = Number.POSITIVE_INFINITY,
		signal?: AbortSignal,
	): AsyncGenerator<Buffer> {
		let offset = 0;
		let end = limit;
		do {
			const res = await call(
				path,
				"GET",
				"file",
				{ path, offset, length: Math.min(chunk, end - offset) },
				{ signal },
			);
			const size = res.headers.get("x-pf-size");
			if (size !== null) end = Math.min(end, Number(size));
			const bytes = Buffer.from(await res.arrayBuffer());
			if (bytes.length === 0) return;
			offset += bytes.length;
			yield bytes;
		} while (offset < end);
	}

	const collect = async (from: AsyncIterable<Buffer>) => {
		const parts: Buffer[] = [];
		for await (const part of from) parts.push(part);
		return Buffer.concat(parts);
	};

	const put = async (
		path: string,
		offset: number,
		body: Uint8Array,
		signal?: AbortSignal,
	) => {
		await (
			await call(path, "PUT", "file", { path, offset }, { body, signal })
		).arrayBuffer();
	};

	const change = async (
		op: "mkdir" | "rename" | "remove",
		path: string,
		to?: string,
		signal?: AbortSignal,
	) => {
		const json = { op, path, ...(to !== undefined ? { to } : {}) };
		await (
			await call(path, "POST", "change", {}, { json, signal })
		).arrayBuffer();
	};

	/** Holds writes until a whole chunk is there; the next write waits for its upload. */
	const writeStream = (path: string, append: boolean): Writable => {
		let offset: number | undefined;
		let held: Uint8Array[] = [];
		let heldBytes = 0;
		let sent = false;
		const send = async (body: Uint8Array) => {
			offset ??= append ? ((await stat(path))?.size ?? 0) : 0;
			await put(path, offset, body);
			offset += body.length;
			sent = true;
		};
		const flush = async (all: boolean) => {
			if (heldBytes < chunk && !all) return;
			const data = Buffer.concat(held, heldBytes);
			let at = 0;
			for (; data.length - at >= chunk; at += chunk)
				await send(data.subarray(at, at + chunk));
			// The last piece; an empty one still creates the file.
			if (all && (at < data.length || (!sent && !append))) {
				await send(data.subarray(at));
				at = data.length;
			}
			held = at < data.length ? [data.subarray(at)] : [];
			heldBytes = data.length - at;
		};
		const settle = (all: boolean, done: (e?: Error | null) => void) =>
			flush(all).then(
				() => done(),
				(e) => done(toFolderError(path, e)),
			);
		return new Writable({
			write(part: Uint8Array, _encoding, done) {
				held.push(part);
				heldBytes += part.length;
				settle(false, done);
			},
			final(done) {
				settle(true, done);
			},
		});
	};

	return {
		network: true,
		tree: (dir, depth = 1) =>
			run(dir, async (signal) => {
				const t = await getTree(dir, depthOf(depth), signal);
				return {
					entries: t.entries.map((e) => ({
						path: e.path,
						dir: e.dir,
						size: e.size,
						mtimeMs: e.mtime_ms,
					})),
					truncated: t.truncated,
				};
			}),
		stat: (path) => run(path, (signal) => stat(path, signal)),
		free: (dir) =>
			run(dir, (signal) =>
				getTree(dir, 0, signal).then(
					(t) => t.root.free_bytes,
					(e) => {
						if (isMissing(e)) return undefined;
						throw e;
					},
				),
			),
		readFile: (path) =>
			run(path, (signal) => collect(chunks(path, undefined, signal))),
		readText: (path, maxBytes) =>
			run(path, async (signal) =>
				(await collect(chunks(path, maxBytes, signal))).toString("utf8"),
			),
		writeFile: (path, data) =>
			run(path, async (signal) => {
				const bytes = typeof data === "string" ? Buffer.from(data) : data;
				let offset = 0;
				do {
					const end = Math.min(offset + chunk, bytes.length);
					await put(path, offset, bytes.subarray(offset, end), signal);
					offset = end;
				} while (offset < bytes.length);
			}),
		mkdir: (dir) =>
			run(dir, (signal) => change("mkdir", dir, undefined, signal)),
		rm: (path) =>
			run(path, (signal) => change("remove", path, undefined, signal)),
		rename: (from, to) =>
			run(from, (signal) => change("rename", from, to, signal)),
		createReadStream: (path) =>
			Readable.from(
				(async function* () {
					try {
						yield* chunks(path);
					} catch (e) {
						throw toFolderError(path, e);
					}
				})(),
				{ objectMode: false },
			),
		createWriteStream: (path, options) =>
			writeStream(path, options?.append ?? false),
	};
};

/**
 * The {@link FolderFs} for a folder the host answered `outcome` about: the host's for a network
 * folder, the plugin's own disk for anything else. A local folder never calls the host.
 */
export const folderFor = (outcome?: {
	readonly network?: boolean;
}): Effect.Effect<FolderFs, never, HostClient> =>
	Effect.gen(function* () {
		if (!outcome?.network) return local;
		const host = yield* HostClient;
		return networkFolder(host.facade);
	});
