import { afterAll, describe, expect, test } from "bun:test";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import type { Punktfunk } from "@punktfunk/host";
import { Effect, Layer } from "effect";
import {
	FolderConflict,
	FolderDenied,
	type FolderFs,
	FolderMissing,
	FolderUnreachable,
	folderFor,
	localFolder,
	networkFolder,
} from "../src/folders.js";
import { HostClient } from "../src/host-client.js";

const run = <A, E>(effect: Effect.Effect<A, E>) => Effect.runPromise(effect);
const failure = <A, E>(effect: Effect.Effect<A, E>) =>
	Effect.runPromise(Effect.flip(effect));
const text = (bytes: Uint8Array) => Buffer.from(bytes).toString("utf8");
const readAll = async (stream: Readable) => {
	const parts: Buffer[] = [];
	for await (const part of stream) parts.push(Buffer.from(part));
	return Buffer.concat(parts).toString("utf8");
};
const pieces = (...parts: string[]) =>
	Readable.from(parts.map((p) => Buffer.from(p)));

describe("a local folder", () => {
	const root = fs.mkdtempSync(path.join(os.tmpdir(), "pf-folders-"));
	afterAll(() => fs.rmSync(root, { recursive: true, force: true }));
	const folder = localFolder();
	const at = (rel: string) => path.join(root, rel);

	test("tree lists as deep as asked; a linked file counts, a linked folder doesn't", async () => {
		fs.mkdirSync(at("tree/a/b"), { recursive: true });
		fs.writeFileSync(at("tree/top.sfc"), "12345");
		fs.writeFileSync(at("tree/a/b/deep.cue"), "x");
		fs.symlinkSync(at("tree/a"), at("tree/link"));
		fs.symlinkSync(at("tree/top.sfc"), at("tree/same.sfc"));
		fs.symlinkSync(at("tree/gone.sfc"), at("tree/dangling.sfc"));
		const names = async (depth?: number) =>
			(await run(folder.tree(at("tree"), depth))).entries
				.map((e) => `${e.path}${e.dir ? "/" : ""}`)
				.sort();
		expect(await names(0)).toEqual([]);
		expect(await names()).toEqual(["a/", "same.sfc", "top.sfc"]);
		expect(await names(3)).toEqual([
			"a/",
			"a/b/",
			"a/b/deep.cue",
			"same.sfc",
			"top.sfc",
		]);
		const sizes = (await run(folder.tree(at("tree")))).entries
			.filter((e) => !e.dir)
			.map((e) => e.size);
		expect(sizes).toEqual([5, 5]);
	});

	test("stat answers undefined for nothing, and free bytes for a folder", async () => {
		expect(await run(folder.stat(at("nothing")))).toBeUndefined();
		fs.writeFileSync(at("one.bin"), "abc");
		expect(await run(folder.stat(at("one.bin")))).toMatchObject({
			kind: "file",
			size: 3,
		});
		expect(await run(folder.free(root))).toBeGreaterThan(0);
	});

	test("files go in and out whole, as text up to a limit", async () => {
		await run(folder.writeFile(at("w.txt"), "hello world"));
		expect(text(await run(folder.readFile(at("w.txt"))))).toBe("hello world");
		expect(await run(folder.readText(at("w.txt"), 5))).toBe("hello");
		expect(await run(folder.readText(at("w.txt")))).toBe("hello world");
	});

	test("streams write, append and read back", async () => {
		await pipeline(pieces("ab", "cd"), folder.createWriteStream(at("s.bin")));
		await pipeline(
			pieces("ef"),
			folder.createWriteStream(at("s.bin"), { append: true }),
		);
		expect(await readAll(folder.createReadStream(at("s.bin")))).toBe("abcdef");
		await pipeline(pieces("new"), folder.createWriteStream(at("s.bin")));
		expect(await readAll(folder.createReadStream(at("s.bin")))).toBe("new");
	});

	test("mkdir makes parents, rename moves, rm takes a whole folder", async () => {
		await run(folder.mkdir(at("m/n/o")));
		await run(folder.writeFile(at("m/n/o/f.part"), "x"));
		await run(folder.rename(at("m/n/o/f.part"), at("m/n/o/f")));
		expect(fs.readFileSync(at("m/n/o/f"), "utf8")).toBe("x");
		await run(folder.rm(at("m")));
		expect(fs.existsSync(at("m"))).toBe(false);
		await run(folder.rm(at("m")));
	});

	test("a missing file and a refused folder are typed errors", async () => {
		expect(await failure(folder.readFile(at("nothing")))).toBeInstanceOf(
			FolderMissing,
		);
		if (process.getuid?.() === 0) return;
		fs.mkdirSync(at("closed"));
		fs.chmodSync(at("closed"), 0o000);
		try {
			expect(await failure(folder.tree(at("closed")))).toBeInstanceOf(
				FolderDenied,
			);
		} finally {
			fs.chmodSync(at("closed"), 0o700);
		}
	});
});

const GRANT = "//nas/games/roms";

/** The host's network-folder routes over an in-memory share that holds `GRANT`. */
const fakeHost = (chunkBytes: number) => {
	const files = new Map<string, Uint8Array>();
	const dirs = new Set<string>([GRANT]);
	const offline = new Map<string, "signed_out" | "offline">();
	const log: string[] = [];
	const hooks: { beforePut?: () => void } = {};
	let inFlight = 0;
	let mostInFlight = 0;
	const under = (p: string, root: string) =>
		p === root || p.startsWith(`${root}/`);
	const parent = (p: string) => p.slice(0, p.lastIndexOf("/"));
	const reply = (status: number, body: unknown) =>
		Response.json(body, { status });
	const missing = () => reply(404, { error: "missing", code: "net_missing" });

	const fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
		const req = new Request(input, init);
		expect(req.headers.get("authorization")).toBe("Bearer t");
		const url = new URL(req.url);
		const route = url.pathname.replace("/api/v1/plugin-access/net/", "");
		const q = (k: string) => Number(url.searchParams.get(k));
		const change =
			req.method === "POST"
				? ((await req.json()) as { op: string; path: string; to?: string })
				: undefined;
		const p = url.searchParams.get("path") ?? change?.path ?? "";
		const down = [...offline].find(([root]) => under(p, root));
		if (down)
			return reply(503, {
				error: "unreachable",
				code: "net_unreachable",
				params: { reason: down[1] },
			});
		if (!under(p, GRANT) || (change?.to && !under(change.to, GRANT)))
			return reply(403, { error: "not granted", code: "net_not_granted" });

		if (route === "tree") {
			const depth = q("depth");
			const file = files.get(p);
			if (file)
				return reply(200, {
					root: { kind: "file", size: file.length, mtime_ms: 7 },
					entries: [],
					truncated: false,
				});
			if (!dirs.has(p)) return missing();
			const all: [string, boolean][] = [
				...[...dirs].map((d): [string, boolean] => [d, true]),
				...[...files.keys()].map((f): [string, boolean] => [f, false]),
			];
			const entries = all
				.filter(([x]) => x.startsWith(`${p}/`))
				.map(([x, dir]) => ({
					path: x.slice(p.length + 1),
					dir,
					size: dir ? 0 : files.get(x)!.length,
					mtime_ms: 7,
				}))
				.filter((e) => e.path.split("/").length <= depth);
			return reply(200, {
				root: { kind: "dir", size: 0, mtime_ms: 7, free_bytes: 1234 },
				entries,
				truncated: false,
			});
		}
		if (route === "file" && req.method === "GET") {
			const offset = q("offset");
			const length = q("length");
			log.push(`get ${offset}+${length}`);
			if (length > chunkBytes) return reply(400, { error: "chunk too large" });
			const data = files.get(p);
			if (!data) return missing();
			return new Response(data.slice(offset, offset + length), {
				headers: { "x-pf-size": String(data.length) },
			});
		}
		if (route === "file" && req.method === "PUT") {
			inFlight += 1;
			mostInFlight = Math.max(mostInFlight, inFlight);
			await new Promise((resolve) => setTimeout(resolve, 2));
			inFlight -= 1;
			hooks.beforePut?.();
			const offset = q("offset");
			const body = new Uint8Array(await req.arrayBuffer());
			log.push(`put ${offset}+${body.length}`);
			if (body.length > chunkBytes)
				return reply(400, { error: "chunk too large" });
			if (!dirs.has(parent(p))) return missing();
			const have = files.get(p) ?? new Uint8Array();
			if (offset > 0 && offset !== have.length)
				return reply(409, { error: "offset", code: "net_offset" });
			const next = offset === 0 ? body : Buffer.concat([have, body]);
			files.set(p, next);
			return reply(200, { size: next.length });
		}
		if (route === "change" && change) {
			log.push(change.op);
			const moved = [...dirs, ...files.keys()].filter((x) => under(x, p));
			if (change.op === "mkdir")
				for (let d = p; under(d, GRANT); d = parent(d)) dirs.add(d);
			if (change.op === "remove")
				for (const x of moved) dirs.delete(x) || files.delete(x);
			if (change.op === "rename") {
				if (moved.length === 0) return missing();
				for (const x of moved) {
					const to = `${change.to}${x.slice(p.length)}`;
					if (dirs.delete(x)) dirs.add(to);
					else {
						files.set(to, files.get(x)!);
						files.delete(x);
					}
				}
			}
			return new Response(null, { status: 204 });
		}
		return reply(404, { error: "no such route" });
	};

	const pf = {
		config: {
			url: "http://host.test",
			token: "t",
			fetch,
			credential: {
				kind: "bearer",
				header: async () => "Bearer t",
				invalidate: () => {},
			},
		},
	} as unknown as Pick<Punktfunk, "config">;
	return {
		files,
		dirs,
		offline,
		log,
		hooks,
		mostInFlight: () => mostInFlight,
		folder: networkFolder(pf, { chunkBytes }),
	};
};

describe("a network folder", () => {
	const bytes = (s: string) => new TextEncoder().encode(s);

	test("tree lists as deep as asked", async () => {
		const host = fakeHost(4);
		host.dirs.add(`${GRANT}/snes`);
		host.dirs.add(`${GRANT}/snes/hacks`);
		host.files.set(`${GRANT}/snes/a.sfc`, bytes("12345"));
		host.files.set(`${GRANT}/snes/hacks/b.sfc`, bytes("1"));
		const names = async (depth?: number) =>
			(await run(host.folder.tree(GRANT, depth))).entries
				.map((e) => `${e.path}${e.dir ? "/" : ""}`)
				.sort();
		expect(host.folder.network).toBe(true);
		expect(await names(0)).toEqual([]);
		expect(await names()).toEqual(["snes/"]);
		expect(await names(3)).toEqual([
			"snes/",
			"snes/a.sfc",
			"snes/hacks/",
			"snes/hacks/b.sfc",
		]);
		const tree = await run(host.folder.tree(`${GRANT}/snes`));
		expect(tree.entries.find((e) => e.path === "a.sfc")).toEqual({
			path: "a.sfc",
			dir: false,
			size: 5,
			mtimeMs: 7,
		});
		expect(tree.truncated).toBe(false);
	});

	test("stat answers undefined for nothing, and free bytes come from the root", async () => {
		const host = fakeHost(4);
		host.files.set(`${GRANT}/a.sfc`, bytes("abc"));
		expect(await run(host.folder.stat(`${GRANT}/nothing`))).toBeUndefined();
		expect(await run(host.folder.stat(`${GRANT}/a.sfc`))).toEqual({
			kind: "file",
			size: 3,
			mtimeMs: 7,
		});
		expect(await run(host.folder.free(GRANT))).toBe(1234);
		expect(await run(host.folder.free(`${GRANT}/nothing`))).toBeUndefined();
	});

	test("a file larger than one chunk reads in order, whole or as text", async () => {
		const host = fakeHost(4);
		host.files.set(`${GRANT}/big.bin`, bytes("0123456789"));
		expect(text(await run(host.folder.readFile(`${GRANT}/big.bin`)))).toBe(
			"0123456789",
		);
		expect(host.log).toEqual(["get 0+4", "get 4+4", "get 8+2"]);
		host.log.length = 0;
		expect(await run(host.folder.readText(`${GRANT}/big.bin`, 6))).toBe(
			"012345",
		);
		expect(host.log).toEqual(["get 0+4", "get 4+2"]);
		expect(
			await readAll(host.folder.createReadStream(`${GRANT}/big.bin`)),
		).toBe("0123456789");
	});

	test("a file larger than one chunk writes in order, one chunk at a time", async () => {
		const host = fakeHost(4);
		await run(host.folder.writeFile(`${GRANT}/w.bin`, "0123456789"));
		expect(host.log).toEqual(["put 0+4", "put 4+4", "put 8+2"]);
		expect(text(host.files.get(`${GRANT}/w.bin`)!)).toBe("0123456789");

		host.log.length = 0;
		await pipeline(
			pieces("ab", "cdefg", "h", "ijk"),
			host.folder.createWriteStream(`${GRANT}/s.bin`),
		);
		expect(host.log).toEqual(["put 0+4", "put 4+4", "put 8+3"]);
		expect(text(host.files.get(`${GRANT}/s.bin`)!)).toBe("abcdefghijk");
		expect(host.mostInFlight()).toBe(1);

		await pipeline(pieces(), host.folder.createWriteStream(`${GRANT}/s.bin`));
		expect(host.files.get(`${GRANT}/s.bin`)!.length).toBe(0);
	});

	test("append continues from the file's size, and a changed file is a conflict", async () => {
		const host = fakeHost(4);
		host.files.set(`${GRANT}/d.part`, bytes("abc"));
		await pipeline(
			pieces("defgh"),
			host.folder.createWriteStream(`${GRANT}/d.part`, { append: true }),
		);
		expect(text(host.files.get(`${GRANT}/d.part`)!)).toBe("abcdefgh");
		await pipeline(
			pieces("xy"),
			host.folder.createWriteStream(`${GRANT}/new.part`, { append: true }),
		);
		expect(text(host.files.get(`${GRANT}/new.part`)!)).toBe("xy");

		host.hooks.beforePut = () =>
			host.files.set(`${GRANT}/d.part`, bytes("someone else"));
		const conflict = await pipeline(
			pieces("z"),
			host.folder.createWriteStream(`${GRANT}/d.part`, { append: true }),
		).catch((e: unknown) => e);
		expect(conflict).toBeInstanceOf(FolderConflict);
	});

	test("mkdir makes parents, rename moves, rm takes a whole folder", async () => {
		const host = fakeHost(4);
		await run(host.folder.mkdir(`${GRANT}/m/n`));
		expect(host.dirs.has(`${GRANT}/m`)).toBe(true);
		await run(host.folder.writeFile(`${GRANT}/m/n/f.part`, "x"));
		await run(host.folder.rename(`${GRANT}/m/n/f.part`, `${GRANT}/m/n/f`));
		expect(text(host.files.get(`${GRANT}/m/n/f`)!)).toBe("x");
		await run(host.folder.rm(`${GRANT}/m`));
		expect([...host.dirs, ...host.files.keys()]).toEqual([GRANT]);
		await run(host.folder.rm(`${GRANT}/m`));
	});

	test("each refusal is its own error", async () => {
		const host = fakeHost(4);
		expect(
			await failure(host.folder.readFile(`${GRANT}/nothing`)),
		).toBeInstanceOf(FolderMissing);
		expect(await failure(host.folder.tree("//nas/other"))).toBeInstanceOf(
			FolderDenied,
		);
		host.offline.set(GRANT, "signed_out");
		const signedOut = await failure(host.folder.tree(GRANT));
		expect(signedOut).toBeInstanceOf(FolderUnreachable);
		expect((signedOut as FolderUnreachable).reason).toBe("signed_out");
		host.offline.set(GRANT, "offline");
		expect(await failure(host.folder.stat(`${GRANT}/a`))).toMatchObject({
			_tag: "FolderUnreachable",
			reason: "offline",
		});
		const stream = await readAll(
			host.folder.createReadStream(`${GRANT}/a`),
		).catch((e: unknown) => e);
		expect(stream).toBeInstanceOf(FolderUnreachable);
	});
});

describe("folderFor", () => {
	const strictHost = Layer.succeed(HostClient)({
		request: () => Effect.die("the host was called"),
		facade: {
			get config(): never {
				throw new Error("the host was called");
			},
		} as unknown as Punktfunk,
	});
	const pick = (outcome?: { network?: boolean }) =>
		run(folderFor(outcome).pipe(Effect.provide(strictHost)));

	test("a local folder never touches the host", async () => {
		const folders: FolderFs[] = [
			await pick(),
			await pick({}),
			await pick({ network: false }),
		];
		for (const folder of folders) expect(folder.network).toBe(false);
	});

	test("a network outcome goes through the host", async () => {
		const host = Layer.succeed(HostClient)({
			request: () => Effect.die("unused"),
			facade: { config: {} } as unknown as Punktfunk,
		});
		const folder = await run(
			folderFor({ network: true }).pipe(Effect.provide(host)),
		);
		expect(folder.network).toBe(true);
	});
});
