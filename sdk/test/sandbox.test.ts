// What a plugin can reach is decided entirely by this argv, so it is worth pinning: an empty home,
// its own state and token, the paths it declared — and nothing that was not asked for.
import { describe, expect, setDefaultTimeout, test } from "bun:test";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import {
	belowAsWalked,
	bwrapArgv,
	DNS_FORWARD,
	expandHome,
	followTrusted,
	grantedPorts,
	grantedRoots,
	homeLink,
	netlinkFilter,
	optionalBinds,
	type PluginManifest,
	pastaArgv,
	readManifest,
	refusedRoot,
	resolverFile,
	sandboxCommand,
	sandboxEnv,
	sandboxProbe,
} from "../src/sandbox.js";

const paths = {
	stateDir: "/home/u/.config/punktfunk/plugin-state/demo",
	tokenFile: "/home/u/.config/punktfunk/plugin-state/demo/.plugin-token",
	socket: "/run/user/1000/punktfunk/plugin-demo.sock",
	pluginsDir: "/home/u/.config/punktfunk/plugins",
	bun: "/usr/lib/punktfunk-bun/bun",
	runner: "/usr/share/punktfunk-scripting/runner-cli.js",
	home: "/home/u",
	configDir: "/home/u/.config/punktfunk",
};

const manifest = (over: Partial<PluginManifest> = {}): PluginManifest => ({
	schema: 1,
	id: "demo",
	reads: ["~/.local/share/Steam"],
	...over,
});

/** `--flag a b` → the pairs for that flag. */
const binds = (argv: string[], flag: string): Array<[string, string]> => {
	const out: Array<[string, string]> = [];
	for (let i = 0; i < argv.length; i++) {
		if (argv[i] === flag) out.push([argv[i + 1] as string, argv[i + 2] as string]);
	}
	return out;
};

// The refusal tests resolve paths under `/home`, which macOS 27 automounts: each lookup is slow.
setDefaultTimeout(60_000);

describe("refusedRoot", () => {
	test("keeps the host's processes, sockets, keys and credentials out of every sandbox", () => {
		for (const p of [
			"/",
			"/home",
			"/home/u",
			"/proc",
			"/proc/1/root",
			"/sys/kernel",
			"/dev/shm",
			"/run",
			"/run/media",
			"/run/user/1000",
			"/home/u/.ssh",
			"/home/u/.gnupg/private-keys-v1.d",
			// A parent of punktfunk's config brings every plugin's token with it.
			"/home/u/.config",
			"/home/u/.config/",
			"/home/u/.config/punktfunk",
			"/home/u/.config/punktfunk/plugin-run",
			"/home/u/.config/punktfunk-extra",
			"/home/u/Games/../.ssh",
		]) {
			for (const write of [false, true]) {
				expect([p, write, refusedRoot(p, "/home/u", paths.configDir, write)]).toEqual([
					p,
					write,
					true,
				]);
			}
		}
	});

	test("keeps login and session start-up files, and their parents, out of every writable bind", () => {
		for (const p of [
			"/home/u/.config/systemd",
			"/home/u/.config/systemd/user",
			"/home/u/.local/share/systemd/user",
			"/home/u/.config/autostart",
			"/home/u/.config/autostart-scripts",
			"/home/u/.config/environment.d",
			"/home/u/.config/fish/conf.d",
			"/home/u/.config/plasma-workspace/env",
			"/home/u/.config/plasma-workspace/shutdown",
			"/home/u/.config/niri",
			"/home/u/.config/user-tmpfiles.d",
			"/home/u/.config/pipewire/pipewire.conf.d",
			"/home/u/.bashrc.d",
			"/home/u/.local/lib/python3.13/site-packages",
			"/home/u/.local/bin",
			"/home/u/.local/share/applications",
			"/home/u/.bashrc",
			"/home/u/.bash_profile",
			"/home/u/.bash_login",
			"/home/u/.bash_logout",
			"/home/u/.profile",
			"/home/u/.zshrc",
			"/home/u/.zshenv",
			"/home/u/.zprofile",
			"/home/u/.zlogin",
			"/home/u/.pam_environment",
			"/home/u/.xprofile",
			"/home/u/.xinitrc",
			"/home/u/.xsession",
			"/home/u/.config/hypr",
			"/home/u/.local/share/gnome-shell/extensions",
			"/home/u/.local/share/dbus-1/services",
			"/home/u/.local/share/kwin/scripts",
			// A parent binds its child with it.
			"/home/u/.config/plasma-workspace",
			"/home/u/.config/autostart/../systemd/user",
		]) {
			for (const config of [paths.configDir, "/var/lib/punktfunk"]) {
				// Even through the owner's grant.
				expect([p, config, refusedRoot(p, "/home/u", config, true, true)]).toEqual([
					p,
					config,
					true,
				]);
				// A launcher reads them (the desktop-entry plugin scans `~/.local/share/applications`).
				expect([p, config, refusedRoot(p, "/home/u", config, false)]).toEqual([
					p,
					config,
					false,
				]);
			}
		}
	});

	test("keeps browser profiles, keyrings and cloud credentials, and their parents, out of every bind", () => {
		for (const p of [
			"/home/u/.mozilla/firefox",
			"/home/u/.config/google-chrome/Default",
			"/home/u/.var/app/org.mozilla.firefox",
			"/home/u/snap/firefox/common",
			"/home/u/.local/share/keyrings",
			"/home/u/.aws",
			"/home/u/.config/gh",
			// A parent binds its child with it.
			"/home/u/.local",
			"/home/u/.local/share",
			"/home/u/.var/app",
			"/home/u/snap",
		]) {
			for (const write of [false, true]) {
				for (const operator of [false, true]) {
					expect([p, write, operator, refusedRoot(p, "/home/u", paths.configDir, write, operator)])
						.toEqual([p, write, operator, true]);
				}
			}
		}
	});

	test("a write binds only through the owner's grant, except under /tmp", () => {
		for (const p of [
			"/home/u/Emu",
			"/home/u/.local/share/punktfunk/emulators/ryujinx/app",
			"/mnt/games",
			"/run/media/u/SD",
			"/tmpx/games",
		]) {
			expect([p, refusedRoot(p, "/home/u", paths.configDir, true)]).toEqual([p, true]);
			expect([p, refusedRoot(p, "/home/u", paths.configDir, true, true)]).toEqual([p, false]);
			expect([p, refusedRoot(p, "/home/u", paths.configDir, false)]).toEqual([p, false]);
		}
		expect(refusedRoot("/tmp/vhclient", "/home/u", paths.configDir, true)).toBe(false);
		const declared = manifest({ writes: ["~/Emu", "/mnt/games", "/tmp/vhclient"] });
		const vh: [string, string] = ["/tmp/vhclient", "/tmp/vhclient"];
		expect(binds(bwrapArgv(declared, paths), "--bind-try")).toEqual([vh]);
		const granted = bwrapArgv(declared, paths, [
			{ path: "/home/u/Emu", write: true },
			{ path: "/mnt/games", write: true },
		]);
		expect(binds(granted, "--bind-try")).toEqual([
			vh,
			["/home/u/Emu", "/home/u/Emu"],
			["/mnt/games", "/mnt/games"],
		]);
	});

	test("binds neither /tmp nor a desktop's sockets there, but a plugin's own FIFO", () => {
		for (const p of [
			"/tmp",
			"/tmp/.X11-unix",
			"/tmp/.X11-unix/X0",
			"/tmp/.ICE-unix/1234",
			"/tmp/tmux-1000/default",
			"/tmp/ssh-abc/agent.1",
			"/tmp/.wine-1000",
			"/home/u/.Xauthority",
		]) {
			for (const [write, operator] of [
				[false, false],
				[true, false],
				[true, true],
			] as const) {
				expect([p, write, operator, refusedRoot(p, "/home/u", paths.configDir, write, operator)])
					.toEqual([p, write, operator, true]);
			}
		}
		const argv = bwrapArgv(
			manifest({
				reads: ["/tmp/.X11-unix", "/tmp/tmux-1000", "~/.Xauthority"],
				writes: ["/tmp", "/tmp/vhclient", "/tmp/vhclient_response"],
			}),
			paths,
		);
		expect(binds(argv, "--bind-try")).toEqual([
			["/tmp/vhclient", "/tmp/vhclient"],
			["/tmp/vhclient_response", "/tmp/vhclient_response"],
		]);
		const read = binds(argv, "--ro-bind-try").map(([src]) => src);
		expect(read.filter((p) => p.startsWith("/tmp") || p.startsWith("/home"))).toEqual([]);
	});

	test("binds nothing spelled with `..`, which the kernel resolves past a planted link", () => {
		const argv = bwrapArgv(
			manifest({
				reads: ["/home/u/Games/l/..", "~/Games/../Emu"],
				writes: ["/home/u/Games/l/..", "~/x/.."],
			}),
			paths,
			[
				{ path: "/mnt/games/l/..", write: true },
				{
					path: "/mnt/ssd",
					write: false,
					links: [{ path: "/home/u/Games/SteamLibrary", target: "/mnt/ssd/../../home/u/.ssh" }],
				},
			],
		);
		const placed = [
			...binds(argv, "--bind-try"),
			...binds(argv, "--ro-bind-try"),
			...binds(argv, "--symlink"),
		].flat();
		expect(placed.filter((p) => p.split("/").includes(".."))).toEqual([]);
		expect(binds(argv, "--bind-try")).toEqual([]);
		const ro = binds(argv, "--ro-bind-try").map(([src]) => src);
		expect(ro).toContain("/mnt/ssd");
		expect(ro.filter((p) => p.startsWith("/home/"))).toEqual([]);
	});

	test("lets launcher, media and temp paths through", () => {
		for (const p of [
			"/home/u/.local/share/Steam",
			"/home/u/.local/share/lutris",
			"/home/u/.local/share/systemd-extra",
			"/home/u/.local/binx",
			"/home/u/.config/heroic",
			"/home/u/.config/autostartx",
			"/home/u/.config/plasma-workspace-extra",
			"/home/u/.config/retroarch",
			"/home/u/Emu",
			"/run/media/u/SD",
			"/mnt/games1",
			"/tmp/vhclient_response",
			"/usr/share/applications",
		]) {
			for (const write of [false, true]) {
				// A write under the home binds through the owner's grant.
				expect([p, write, refusedRoot(p, "/home/u", paths.configDir, write, true)]).toEqual([
					p,
					write,
					false,
				]);
			}
		}
	});

	test("sees the home behind a link, as on Fedora Atomic", () => {
		// Not os.tmpdir(): on macOS that is under /var/folders, which no root may lie in.
		const root = fs.realpathSync(fs.mkdtempSync(path.join("/tmp", "pf-linkhome-")));
		const real = path.join(root, "var/home/u");
		fs.mkdirSync(path.join(real, ".ssh"), { recursive: true });
		fs.mkdirSync(path.join(real, "Games"), { recursive: true });
		fs.symlinkSync(path.join(root, "var/home"), path.join(root, "home"));
		const home = path.join(root, "home/u");
		try {
			const config = path.join(home, ".config", "punktfunk");
			expect(refusedRoot(real, home, config, false)).toBe(true);
			expect(refusedRoot(path.join(real, ".ssh"), home, config, false)).toBe(true);
			expect(refusedRoot(path.join(real, "Games"), home, config, false)).toBe(false);
			// A start-up file is seen through the linked home as well.
			expect(refusedRoot(path.join(real, ".bashrc"), home, config, true)).toBe(true);
			expect(refusedRoot(path.join(real, ".bashrc"), home, config, false)).toBe(false);
		} finally {
			fs.rmSync(root, { recursive: true, force: true });
		}
	});

	test("refuses what the host's bind_refusal refuses, wherever the config dir is", () => {
		const file = path.join(
			import.meta.dir,
			"../../crates/host/punktfunk-host/testdata/path-refusal-vectors.json",
		);
		const { vectors } = JSON.parse(fs.readFileSync(file, "utf8")) as {
			vectors: {
				path: string;
				home: string;
				config_dir: string;
				write: boolean;
				operator: boolean;
				refused: boolean;
			}[];
		};
		expect(vectors.some((v) => v.config_dir !== paths.configDir)).toBe(true);
		expect(vectors.some((v) => v.write)).toBe(true);
		expect(vectors.some((v) => v.operator)).toBe(true);
		for (const v of vectors) {
			const got = refusedRoot(v.path, v.home, v.config_dir, v.write, v.operator);
			expect([v.path, v.config_dir, v.write, v.operator, got]).toEqual([
				v.path,
				v.config_dir,
				v.write,
				v.operator,
				v.refused,
			]);
		}
	});

	test("a manifest or grant naming a refused root is never bound", () => {
		const argv = bwrapArgv(
			manifest({ reads: ["/proc", "~/.config/punktfunk/plugin-run", "~/Games"] }),
			paths,
			[{ path: "/run/user/1000", write: false }],
		);
		const bound = binds(argv, "--ro-bind-try").map(([src]) => src);
		expect(bound).toContain("/home/u/Games");
		expect(bound).not.toContain("/proc");
		expect(bound).not.toContain("/home/u/.config/punktfunk/plugin-run");
		expect(bound).not.toContain("/run/user/1000");
	});

	test("binds nothing through a link in /tmp, which any account may have made", () => {
		const root = fs.mkdtempSync("/tmp/pf-links-");
		try {
			fs.mkdirSync(`${root}/d`);
			fs.writeFileSync(`${root}/secret`, "x");
			fs.symlinkSync(`${root}/secret`, `${root}/l`);
			const m = manifest({ reads: [`${root}/l`, `${root}/d`] });
			const dropped: string[] = [];
			const kept = optionalBinds(m, paths, [], (p) => dropped.push(p));
			expect(kept.map((b) => [b.path, b.real])).toEqual([[`${root}/d`, `${fs.realpathSync(root)}/d`]]);
			expect(dropped).toEqual([`${root}/l`]);
			const bound = binds(bwrapArgv(m, paths), "--ro-bind-try").map(([src]) => src);
			expect(bound).toContain(`${root}/d`);
			expect(bound).not.toContain(`${root}/l`);
		} finally {
			fs.rmSync(root, { recursive: true, force: true });
		}
	});

	test("steps a link's `..` back from where the kernel stands, and counts other plugins' write grants", () => {
		// Outside /tmp, where no other rule refuses these links.
		const root = fs.mkdtempSync(path.join(import.meta.dir, "..", ".links-fixtures-"));
		const tmp = fs.mkdtempSync("/tmp/pf-links-");
		try {
			fs.writeFileSync(`${root}/secret`, "x");
			// `a` leads into /tmp, so `a/../data` is /tmp's `data`, never `${root}/data`.
			fs.mkdirSync(`${tmp}/x/y`, { recursive: true });
			fs.symlinkSync(`${root}/secret`, `${tmp}/x/data`);
			fs.mkdirSync(`${root}/data`);
			fs.symlinkSync(`${tmp}/x/y`, `${root}/a`);
			fs.symlinkSync("a/../data", `${root}/l`);
			// Another plugin writes `emu`, so the link in it is that plugin's to choose.
			const config = `${root}/cfg`;
			fs.mkdirSync(`${config}/plugin-run`, { recursive: true });
			fs.writeFileSync(
				`${config}/plugin-run/plugin-grants.json`,
				JSON.stringify({ other: { grants: [{ path: `${root}/emu`, write: true }] } }),
			);
			fs.mkdirSync(`${root}/emu`);
			fs.symlinkSync(`${root}/secret`, `${root}/emu/l`);
			const dropped: string[] = [];
			const kept = optionalBinds(
				manifest({ reads: [`${root}/l`, `${root}/emu/l`, `${root}/data`] }),
				{ ...paths, configDir: config },
				[],
				(p) => dropped.push(p),
			);
			expect(kept.map((b) => b.path)).toEqual([`${root}/data`]);
			expect(dropped).toEqual([`${root}/l`, `${root}/emu/l`]);
		} finally {
			fs.rmSync(root, { recursive: true, force: true });
			fs.rmSync(tmp, { recursive: true, force: true });
		}
	});

	test("refuses a folder a link took the place of during the walk, below a written folder", () => {
		const root = fs.mkdtempSync(path.join(import.meta.dir, "..", ".links-fixtures-"));
		try {
			fs.mkdirSync(`${root}/w/a`, { recursive: true });
			fs.mkdirSync(`${root}/t/f`, { recursive: true });
			const w = fs.statSync(`${root}/w`, { bigint: true });
			const written = new Set([`${w.dev}:${w.ino}`]);
			const real = fs.realpathSync(root);
			expect(followTrusted(`${root}/w/a/f`, written)).toEqual({
				real: `${real}/w/a/f`,
				base: `${real}/w`,
			});
			fs.mkdirSync(`${root}/w/a/f`);
			// The plugin writing `w` swaps `a` for a link right after the walk passed it.
			const swap = (p: string) => {
				const s = fs.lstatSync(p, { bigint: true });
				if (p === `${root}/w/a`) {
					fs.renameSync(p, `${root}/w/a.old`);
					fs.symlinkSync(`${root}/t`, p);
				}
				return s;
			};
			expect(followTrusted(`${root}/w/a/f`, written, swap)).toBeUndefined();
		} finally {
			fs.rmSync(root, { recursive: true, force: true });
		}
	});

	test("follows a link to `..` at the end of a path", () => {
		const root = fs.mkdtempSync(path.join(import.meta.dir, "..", ".links-fixtures-"));
		try {
			fs.mkdirSync(`${root}/d`);
			fs.symlinkSync("..", `${root}/d/up`);
			expect(followTrusted(`${root}/d/up`, new Set())).toEqual({ real: fs.realpathSync(root) });
		} finally {
			fs.rmSync(root, { recursive: true, force: true });
		}
	});

	test("compares the written folder byte for byte and the names below it in its volume's case", () => {
		expect(belowAsWalked("/x/ROMs/Snes", "/x/ROMs", ["snes"], true)).toBe(true);
		expect(belowAsWalked("/x/ROMs/Snes", "/x/ROMs", ["snes"], false)).toBe(false);
		expect(belowAsWalked("/x/roms/a", "/x/ROMs", ["a"], true)).toBe(false);
		expect(belowAsWalked("/x/ROMs", "/x/ROMs", [], false)).toBe(true);
		const root = fs.mkdtempSync(path.join(import.meta.dir, "..", ".links-fixtures-"));
		try {
			fs.mkdirSync(`${root}/ROMs/Snes`, { recursive: true });
			const w = fs.statSync(`${root}/ROMs`, { bigint: true });
			const real = fs.realpathSync(root);
			// On a volume that folds case, as macOS's default, `snes` is the folder `Snes`.
			const found = followTrusted(`${root}/ROMs/snes`, new Set([`${w.dev}:${w.ino}`]));
			if (fs.existsSync(`${root}/roms`)) {
				expect(found).toEqual({ real: `${real}/ROMs/Snes`, base: `${real}/ROMs` });
			} else {
				expect(found).toEqual({ real: `${real}/ROMs/snes`, base: `${real}/ROMs` });
			}
		} finally {
			fs.rmSync(root, { recursive: true, force: true });
		}
	});

	test("a start-up location is bound read-only and never read-write", () => {
		const argv = bwrapArgv(
			manifest({
				reads: ["~/.config/heroic", "~/.local/share/applications", "~/.local/bin"],
				writes: ["~/.config/systemd/user", "~/.config/autostart", "~/.bashrc", "~/.local", "/tmp/x"],
			}),
			paths,
			[
				{ path: "/home/u/.config/environment.d", write: true },
				{ path: "/home/u/.config/fish", write: false },
			],
		);
		const writable = binds(argv, "--bind-try").map(([src]) => src);
		expect(writable).toContain("/tmp/x");
		expect(writable.filter((p) => p.startsWith("/home/u"))).toEqual([]);
		const readable = binds(argv, "--ro-bind-try").map(([src]) => src);
		expect(readable).toEqual(
			expect.arrayContaining([
				"/home/u/.config/heroic",
				"/home/u/.local/share/applications",
				"/home/u/.local/bin",
				"/home/u/.config/fish",
			]),
		);
		expect(readable).not.toContain("/home/u/.config/environment.d");
	});
});

describe("readManifest", () => {
	test("refuses an id that is not one lowercase path component", () => {
		const dir = fs.mkdtempSync(path.join(os.tmpdir(), "pf-manifest-"));
		const write = (id: string) =>
			fs.writeFileSync(
				path.join(dir, "package.json"),
				JSON.stringify({ punktfunk: { schema: 1, id } }),
			);
		try {
			write("rom-manager");
			expect(readManifest(dir)?.id).toBe("rom-manager");
			for (const bad of ["..", "../plugins", "Steam", "a/b", ""]) {
				write(bad);
				expect([bad, readManifest(dir)]).toEqual([bad, undefined]);
			}
		} finally {
			fs.rmSync(dir, { recursive: true, force: true });
		}
	});
});

describe("bwrapArgv", () => {
	test("a Nix-built bun gets the store it links against", () => {
		const nix = { ...paths, bun: "/nix/store/abc-bun-1.3/bin/bun" };
		expect(binds(bwrapArgv(manifest(), nix), "--ro-bind")).toContainEqual([
			"/nix/store",
			"/nix/store",
		]);
		expect(bwrapArgv(manifest(), paths).join(" ")).not.toContain("/nix/store");
	});

	test("takes away the namespaces the boundary depends on", () => {
		const argv = bwrapArgv(manifest(), paths);
		// `--unshare-all` plus a fresh /proc is what stops the same uid reaching the host process
		// through /proc/<pid>/root, /proc/<pid>/environ or kill(2).
		expect(argv).toContain("--unshare-all");
		expect(argv).toContain("--disable-userns");
		// bwrap refuses `--disable-userns` unless a user namespace is DEMANDED: `--unshare-all`
		// only tries for one. Without this pair every plugin exits 1 before it starts.
		expect(argv).toContain("--unshare-user");
		expect(argv).toContain("--die-with-parent");
		expect(argv).toContain("--clearenv");
		// …which empties the child's environment, so every value must be re-stated in the argv.
		// The spawn env does not survive it: without these the plugin has no HOME and no socket.
		const joined = argv.join(" ");
		expect(joined).toContain("--setenv HOME");
		expect(joined).toContain("--setenv PUNKTFUNK_MGMT_UNIX /run/punktfunk/host.sock");
		expect(joined).toContain("--setenv PUNKTFUNK_CONFIG_DIR /run/punktfunk");
		expect(binds(argv, "--proc")).toBeDefined();
		expect(argv.join(" ")).toContain("--proc /proc");
		// The unit allows netlink and writable tunables for bwrap's setup; the plugin gets neither.
		expect(joined).toContain("--add-seccomp-fd 3");
		expect(binds(argv, "--ro-bind")).toContainEqual(["/proc/sys", "/proc/sys"]);
	});

	test("binds the plugin's own things, and the home only through what it declared", () => {
		const argv = bwrapArgv(manifest(), paths);
		// The kit's `pluginStateDir("demo")` inside the sandbox, not one level above it.
		expect(binds(argv, "--bind")).toContainEqual([
			paths.stateDir,
			"/run/punktfunk/plugin-state/demo",
		]);
		expect(binds(argv, "--ro-bind")).toContainEqual([
			paths.tokenFile,
			"/run/punktfunk/plugin-token",
		]);
		expect(binds(argv, "--bind")).toContainEqual([paths.socket, "/run/punktfunk/host.sock"]);
		expect(binds(argv, "--ro-bind-try")).toContainEqual([
			"/home/u/.local/share/Steam",
			"/home/u/.local/share/Steam",
		]);
		// The home itself is never bound, so neither is ~/.ssh or ~/.config/punktfunk.
		const all = [...binds(argv, "--bind"), ...binds(argv, "--ro-bind"), ...binds(argv, "--ro-bind-try")];
		expect(all.map(([src]) => src)).not.toContain("/home/u");
		expect(all.map(([src]) => src)).not.toContain("/home/u/.config/punktfunk");
	});

	test("no plugin shares the host's network namespace", () => {
		for (const network of [false, true]) {
			expect(bwrapArgv(manifest({ network }), paths)).not.toContain("--share-net");
		}
		const [cmd, args] = sandboxCommand(manifest(), bwrapArgv(manifest(), paths));
		expect(cmd).toBe("bwrap");
		expect(args).not.toContain("--share-net");
		// A network plugin's bwrap shares the namespace `unshare --net` made: bare, it would get
		// every loopback listener and abstract socket on the box.
		const net = manifest({ network: true });
		const [holder, wrapped] = sandboxCommand(net, bwrapArgv(net, paths), "/usr/bin/unshare");
		expect(holder).toBe("/usr/bin/unshare");
		const bwrap = wrapped.indexOf("bwrap");
		expect(wrapped.slice(0, bwrap)).toEqual(["--map-current-user", "--net", "--"]);
		expect(wrapped.lastIndexOf("--share-net")).toBeGreaterThan(wrapped.indexOf("--unshare-all"));
		// It waits on fd 5 until pasta has connected the namespace bwrap reports on fd 4.
		expect(wrapped.join(" ")).toContain("--info-fd 4 --block-fd 5");
		expect(args.join(" ")).not.toContain("--block-fd");
	});

	test("every plugin's UI gets the runner's socket dir and port", () => {
		const ui = { dir: "/run/user/1000/punktfunk/ui-demo-ab12", port: 41234 };
		for (const network of [false, true]) {
			const argv = bwrapArgv(manifest({ network }), { ...paths, ui }).join(" ");
			expect(argv).toContain(`--bind ${ui.dir} /run/punktfunk/ui`);
			expect(argv).toContain("--setenv PUNKTFUNK_UI_PORT 41234");
		}
	});

	test("a network plugin resolves through pasta's DNS forward", () => {
		const resolvConf = "/run/user/1000/punktfunk/net-demo-ab12/resolv.conf";
		const argv = bwrapArgv(manifest({ network: true }), { ...paths, resolvConf });
		// After the base's own bind of the host's file, so this one is what the plugin reads.
		const at = argv.findIndex((a, i) => a === "--ro-bind" && argv[i + 1] === resolvConf);
		expect(argv[at + 2]).toBe("/etc/resolv.conf");
		expect(at).toBeGreaterThan(argv.indexOf("/etc/resolv.conf"));
	});

	test("binds a folder below a written folder from its slot, or not at all", () => {
		const root = fs.mkdtempSync("/tmp/pf-slots-");
		try {
			fs.mkdirSync(`${root}/d`);
			const m = manifest({ reads: [`${root}/d`, `${root}/gone`, "/mnt/legacy"] });
			const byName = bwrapArgv(m, paths, [{ path: `${root}/d`, write: true }]);
			expect(binds(byName, "--bind-try")).toContainEqual([`${root}/d`, `${root}/d`]);
			const slots = new Map([[`${root}/d`, { slot: 6, write: true }]]);
			const argv = bwrapArgv(m, paths, [{ path: `${root}/d`, write: true }], slots);
			expect(binds(argv, "--bind-fd")).toEqual([["6", `${root}/d`]]);
			expect(argv.join(" ")).not.toContain(`${root}/d `);
			expect(argv.join(" ")).not.toContain(`${root}/gone`);
			expect(binds(argv, "--ro-bind-try")).toContainEqual(["/mnt/legacy", "/mnt/legacy"]);
		} finally {
			fs.rmSync(root, { recursive: true, force: true });
		}
	});

	test("binds a handle where its path's last bind stands, so a later parent bind covers it", () => {
		const root = fs.mkdtempSync(path.join(import.meta.dir, "..", ".links-fixtures-"));
		try {
			fs.mkdirSync(`${root}/w/sub`, { recursive: true });
			const grants = [
				{ path: `${root}/w/sub`, write: false },
				{ path: `${root}/w`, write: true },
			];
			const slots = new Map([[`${root}/w/sub`, { slot: 6, write: false }]]);
			const argv = bwrapArgv(manifest(), paths, grants, slots);
			const handle = argv.indexOf("--ro-bind-fd");
			const parent = argv.findIndex((a, i) => a === "--bind-try" && argv[i + 1] === `${root}/w`);
			expect(handle).toBeGreaterThan(-1);
			expect(handle).toBeLessThan(parent);
		} finally {
			fs.rmSync(root, { recursive: true, force: true });
		}
	});

	test("grants bind read-only by default and writable only when they say so", () => {
		const argv = bwrapArgv(manifest({ writes: ["/tmp/vhclient"] }), paths, [
			{ path: "/mnt/legacy", write: false },
			{ path: "/mnt/write", write: true },
			{ path: "not/absolute", write: false },
		]);
		expect(binds(argv, "--bind-try")).toContainEqual(["/tmp/vhclient", "/tmp/vhclient"]);
		expect(binds(argv, "--ro-bind-try")).toContainEqual(["/mnt/legacy", "/mnt/legacy"]);
		expect(binds(argv, "--bind-try")).toContainEqual(["/mnt/write", "/mnt/write"]);
		expect(argv.join(" ")).not.toContain("not/absolute");
	});

	test("mirrors a linked /home and binds home paths where they resolve, as on Fedora Atomic", () => {
		const homeLink = { path: "/home", target: "var/home", real: "/var/home" };
		const argv = bwrapArgv(manifest({ reads: ["~/.config/heroic"] }), { ...paths, homeLink }, [
			{ path: "/var/home/u/Games/Heroic", write: false },
			{ path: "/mnt/games", write: false },
		]);
		// The link goes in before any bind: a bind under `/home` would make it a directory.
		const link = argv.indexOf("--symlink", argv.indexOf("/sbin"));
		expect(argv.slice(link, link + 3)).toEqual(["--symlink", "var/home", "/home"]);
		expect(argv.indexOf(paths.pluginsDir)).toBeGreaterThan(link);
		// Heroic's `/home/u/Games/Heroic/<game>` then resolves through the link to the canonical grant.
		const ro = binds(argv, "--ro-bind-try");
		expect(ro).toContainEqual(["/home/u/.config/heroic", "/var/home/u/.config/heroic"]);
		expect(ro).toContainEqual(["/var/home/u/Games/Heroic", "/var/home/u/Games/Heroic"]);
		expect(ro).toContainEqual(["/mnt/games", "/mnt/games"]);
		expect(binds(argv, "--ro-bind")).toContainEqual([
			paths.pluginsDir,
			"/var/home/u/.config/punktfunk/plugins",
		]);
		const all = [...binds(argv, "--bind"), ...binds(argv, "--ro-bind"), ...ro];
		expect(all.filter(([, dest]) => dest.startsWith("/home/"))).toEqual([]);
	});

	test("recreates a link into a grant, last and never over anything placed", () => {
		const target = "/mnt/ssd/games";
		const grant = {
			path: target,
			write: false,
			links: [
				"/home/u/Games/SteamLibrary",
				// The host's own link is already inside a declared read.
				"/home/u/.local/share/Steam/lib",
				// Above a bind, on a system dir, the home itself, not normalized, under a link.
				"/home/u/.local",
				"/usr/games",
				"/home/u",
				"/home/u/x/../y",
				"/home/u/Games/SteamLibrary/steamapps",
			].map((p) => ({ path: p, target })),
		};
		const argv = bwrapArgv(manifest(), paths, [grant]);
		expect(binds(argv, "--symlink").filter(([t]) => t === target)).toEqual([
			[target, "/home/u/Games/SteamLibrary"],
		]);
		expect(argv.slice(-3)).toEqual(["--symlink", target, "/home/u/Games/SteamLibrary"]);
		const homeLink = { path: "/home", target: "var/home", real: "/var/home" };
		expect(bwrapArgv(manifest(), { ...paths, homeLink }, [grant]).slice(-3)).toEqual([
			"--symlink",
			target,
			"/var/home/u/Games/SteamLibrary",
		]);
	});
});

describe("homeLink", () => {
	test("reads a link and nothing else", () => {
		const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "pf-homelink-")));
		fs.mkdirSync(path.join(root, "var/home"), { recursive: true });
		fs.symlinkSync("var/home", path.join(root, "home"));
		try {
			expect(homeLink(path.join(root, "home"))).toEqual({
				path: path.join(root, "home"),
				target: "var/home",
				real: path.join(root, "var/home"),
			});
			expect(homeLink(path.join(root, "var/home"))).toBeUndefined();
			expect(homeLink(path.join(root, "missing"))).toBeUndefined();
		} finally {
			fs.rmSync(root, { recursive: true, force: true });
		}
	});
});

describe("grantedRoots", () => {
	test("parses v1 path arrays and v2 grant records, and nothing malformed", () => {
		const dir = fs.mkdtempSync(path.join(os.tmpdir(), "grants-"));
		try {
			fs.mkdirSync(path.join(dir, "plugin-run"));
			const write = (v: unknown) =>
				fs.writeFileSync(path.join(dir, "plugin-run", "plugin-grants.json"), JSON.stringify(v));
			write({ demo: ["/mnt/old"] });
			expect(grantedRoots(dir, "demo")).toEqual([{ path: "/mnt/old", write: false }]);
			write({
				demo: {
					grants: [
						{ path: "/mnt/read", write: false },
						{ path: "/mnt/write", write: true },
					],
					denied: [],
				},
			});
			expect(grantedRoots(dir, "demo")).toEqual([
				{ path: "/mnt/read", write: false },
				{ path: "/mnt/write", write: true },
			]);
			const grants = [
				{ path: "/mnt/read", write: false },
				{ path: "/mnt/write", write: true },
			];
			write({
				demo: {
					grants,
					links: { "/home/u/Games": "/mnt/read/games", "/x": "/mnt/readme", "/y": 5 },
				},
			});
			expect(grantedRoots(dir, "demo")).toEqual([
				{ ...grants[0], links: [{ path: "/home/u/Games", target: "/mnt/read/games" }] },
				grants[1],
			]);
			write({ demo: { grants, links: "nonsense" } });
			expect(grantedRoots(dir, "demo")).toEqual(grants);
			fs.writeFileSync(path.join(dir, "plugin-run", "plugin-grants.json"), "{not json");
			expect(grantedRoots(dir, "demo")).toEqual([]);
			write({ demo: { grants: [{ path: "/mnt/x", write: "yes" }] } });
			expect(grantedRoots(dir, "demo")).toEqual([]);
		} finally {
			fs.rmSync(dir, { recursive: true, force: true });
		}
	});
});

describe("sandboxEnv", () => {
	test("carries no inherited value, and points the SDK at the socket", () => {
		const env = sandboxEnv("/home/u");
		// The real home, so a `~/...` read the manifest declared is where os.homedir() looks.
		expect(env.HOME).toBe("/home/u");
		expect(env.PUNKTFUNK_CONFIG_DIR).toBe("/run/punktfunk");
		expect(env.PUNKTFUNK_MGMT_UNIX).toBe("/run/punktfunk/host.sock");
		expect(env.PUNKTFUNK_MGMT_TOKEN).toBeUndefined();
	});

	test("passes a moved XDG data or config home on, and nothing else of the runner's", () => {
		const env = sandboxEnv("/home/u", {}, {
			XDG_DATA_HOME: "/data/u",
			XDG_CONFIG_HOME: "rel/cfg",
			PUNKTFUNK_MGMT_TOKEN: "secret",
		});
		expect(env.XDG_DATA_HOME).toBe("/data/u");
		expect(env.XDG_CONFIG_HOME).toBeUndefined();
		expect(env.PUNKTFUNK_MGMT_TOKEN).toBeUndefined();
	});
});

describe("expandHome", () => {
	test("resolves ~ and leaves an absolute path alone", () => {
		expect(expandHome("~/.config/x", "/home/u")).toBe("/home/u/.config/x");
		expect(expandHome("/opt/x", "/home/u")).toBe("/opt/x");
	});
});

describe("sandboxProbe", () => {
	test("says which of the two ways it is unavailable", () => {
		expect(sandboxProbe(() => ({ status: 0 }), "freebsd").ok).toBe(false);
		expect(sandboxProbe(() => ({ status: 0 }), "linux")).toEqual({ ok: true });
		// The probe must ask for what bwrapArgv asks for, or it calls a box capable that then
		// refuses every plugin.
		let probed: string[] = [];
		sandboxProbe((_cmd, args) => {
			probed = args;
			return { status: 0 };
		}, "linux");
		expect(probed).toContain("--unshare-user");
		expect(probed).toContain("--disable-userns");
		expect(probed).toContain("/nix");
		expect(probed).toContain("/run/current-system");
		expect(probed.at(-1)).toMatch(/true$/);
		// The store binds are probe plumbing; a plugin's sandbox keeps them out.
		expect(bwrapArgv({ schema: 1, id: "x" }, paths)).not.toContain("/nix");
		const missing = sandboxProbe(() => ({ status: null }), "linux");
		expect(missing.ok).toBe(false);
		expect(!missing.ok && missing.reason).toContain("bubblewrap");
		const killed = sandboxProbe(
			() => ({ status: null, signal: "SIGKILL" }),
			"linux",
		);
		expect(!killed.ok && killed.reason).toContain("SIGKILL");
		const denied = sandboxProbe(() => ({ status: 1 }), "linux");
		expect(!denied.ok && denied.reason).toContain("user namespaces");
		const execFail = sandboxProbe(
			() => ({
				status: 1,
				stderr: "bwrap: execvp /bin/true: No such file or directory\n",
			}),
			"linux",
		);
		expect(!execFail.ok && execFail.reason).toContain("execvp");
	});
});

describe("pastaArgv", () => {
	test("forwards no port and maps no address to the host's loopback", () => {
		const argv = pastaArgv(4242, "/run/user/1000/punktfunk/net-demo-ab12/pasta.pid");
		expect(argv).toContain("--no-map-gw");
		for (const flag of ["-t", "-u", "-T", "-U"]) {
			expect(argv[argv.indexOf(flag) + 1]).toBe("none");
		}
		expect(argv.join(" ")).toContain(`--dns-forward ${DNS_FORWARD}`);
		expect(argv.at(-1)).toBe("4242");
	});

	test("forwards only the granted ports to this computer's loopback", () => {
		const forwarded = (ports?: number[]) => {
			const argv = pastaArgv(4242, "/run/user/1000/punktfunk/net-demo-ab12/pasta.pid", ports);
			return argv[argv.indexOf("-T") + 1];
		};
		expect(forwarded()).toBe("none");
		expect(forwarded([])).toBe("none");
		expect(forwarded([8080, 5000])).toBe("8080,5000");
	});
});

describe("grantedPorts", () => {
	test("reads the granted ports, and never one of Punktfunk's own", () => {
		const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ports-"));
		try {
			fs.mkdirSync(path.join(dir, "plugin-run"));
			const write = (v: unknown) =>
				fs.writeFileSync(path.join(dir, "plugin-run", "plugin-grants.json"), JSON.stringify(v));
			expect(grantedPorts(dir, "demo")).toEqual([]);
			write({ demo: { grants: [], ports: [8080, 47990, 47992, 0, 70000, "22", 1.5, 5000] } });
			expect(grantedPorts(dir, "demo")).toEqual([8080, 5000]);
			expect(grantedPorts(dir, "other")).toEqual([]);
			write({ demo: ["/mnt/old"] });
			expect(grantedPorts(dir, "demo")).toEqual([]);
			write({ demo: { ports: "8080" } });
			expect(grantedPorts(dir, "demo")).toEqual([]);
		} finally {
			fs.rmSync(dir, { recursive: true, force: true });
		}
	});
});

describe("resolverFile", () => {
	test("keeps the host's search domains and names only the forward", () => {
		const host = "# resolved\nnameserver 127.0.0.53\noptions edns0 trust-ad\nsearch lan tail1.ts.net\n";
		expect(resolverFile(host)).toBe(
			`options edns0 trust-ad\nsearch lan tail1.ts.net\nnameserver ${DNS_FORWARD}\n`,
		);
		expect(resolverFile("")).toBe(`nameserver ${DNS_FORWARD}\n`);
	});
});

describe("netlinkFilter", () => {
	/** Run the program over one `seccomp_data`: arch, syscall number, first argument. */
	const verdict = (prog: Buffer, arch: number, nr: number, arg0: number): number => {
		const data = Buffer.alloc(64);
		data.writeUInt32LE(nr, 0);
		data.writeUInt32LE(arch, 4);
		data.writeUInt32LE(arg0, 16);
		let acc = 0;
		for (let pc = 0; pc * 8 < prog.length; pc++) {
			const [code, jt, jf, k] = [
				prog.readUInt16LE(pc * 8),
				prog.readUInt8(pc * 8 + 2),
				prog.readUInt8(pc * 8 + 3),
				prog.readUInt32LE(pc * 8 + 4),
			];
			if (code === 0x06) return k;
			if (code === 0x20) acc = data.readUInt32LE(k);
			else if (code === 0x15) pc += acc === k ? jt : jf;
			else if (code === 0x35) pc += acc >= k ? jt : jf;
			else throw new Error(`opcode ${code}`);
		}
		throw new Error("fell off the end");
	};
	const ALLOW = 0x7fff0000;
	const DENY = 0x00050000 | 97;

	test("refuses a netlink socket and nothing else a plugin needs", () => {
		for (const [arch, audit, socket] of [
			["x64", 0xc000003e, 41],
			["arm64", 0xc00000b7, 198],
		] as const) {
			const prog = netlinkFilter(arch) as Buffer;
			expect(verdict(prog, audit, socket, 16)).toBe(DENY); // AF_NETLINK
			expect(verdict(prog, audit, socket, 2)).toBe(ALLOW); // AF_INET
			expect(verdict(prog, audit, socket, 1)).toBe(ALLOW); // AF_UNIX
			expect(verdict(prog, audit, 0, 16)).toBe(ALLOW); // another syscall, same argument
			expect(verdict(prog, audit, 0x40000000 + socket, 16)).toBe(DENY); // x32
			expect(verdict(prog, 0x40000003, 102, 16)).toBe(DENY); // i386 socketcall
		}
		expect(netlinkFilter("riscv64")).toBeUndefined();
	});
});
