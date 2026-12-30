// One sandbox per plugin (design/host-trust-boundaries.md §3.1).
//
// The runner is a `systemd --user` unit, so it shares the operator's uid — and a mount namespace
// alone is no boundary against the same uid: `/proc/<host pid>/root` reaches the files it hides,
// and `/proc/<pid>/environ` and `kill` pass the same check. What makes this one hold is the pid
// namespace: with `--unshare-pid` and a fresh `/proc`, the host's process does not exist inside,
// so there is nothing to reach through.
//
// Each plugin gets: an empty home, its own state dir, the paths its manifest declares, its own
// token, a unix socket to the host, and a network namespace of its own that pasta connects outward
// only when it declared network (`sandboxCommand`). The host's loopback and abstract sockets are
// never in it, so its UI reaches the console through a second socket (`ui-forward.ts`). Pin:
// `sandbox.test.ts`.
//
// macOS has no namespaces: `seatbeltProfile` grants the same set as Seatbelt rules, by real path.
// Pin: `runner-macos.test.ts`.
import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import { UI_DIR } from "./ui-forward.js";

/** A plugin's `punktfunk` block — the half of it a sandbox is built from. */
export interface PluginManifest {
	schema?: number;
	id?: string;
	reads?: string[];
	/** Folders it reads the files of. A bind walks nothing, so here this is a `reads`. */
	files?: string[];
	writes?: string[];
	network?: boolean;
	/** Windows registry keys it reads (`HKLM\…`, `HKCU\…`). Nothing to bind here on Linux. */
	registry?: string[];
}

/** An id names the plugin's state dir and socket, and registers as the plugin: the host's rule. */
const PLUGIN_ID = /^[a-z][a-z0-9-]{0,63}$/;

/** Read `package.json`'s `punktfunk` block; `undefined` unless `schema` is 1 and the id is valid. */
export const readManifest = (packageDir: string): PluginManifest | undefined => {
	try {
		const pkg = JSON.parse(
			fs.readFileSync(path.join(packageDir, "package.json"), "utf8"),
		) as { punktfunk?: PluginManifest };
		const m = pkg.punktfunk;
		return m && m.schema === 1 && typeof m.id === "string" && PLUGIN_ID.test(m.id)
			? m
			: undefined;
	} catch {
		return undefined;
	}
};

/** `~/x` → `<home>/x`. A path without the prefix is already absolute or is skipped. */
export const expandHome = (p: string, home: string): string =>
	p.startsWith("~/") ? path.join(home, p.slice(2)) : p;

/** One extra root the operator granted a plugin, read-only unless `write` is set. */
export interface GrantedRoot {
	path: string;
	write: boolean;
	/** Links the plugin asked through, each with the path under this root it resolves to. */
	links?: { path: string; target: string }[];
}

/** `p` is `base` or inside it. */
const under = (p: string, base: string): boolean => p === base || p.startsWith(`${base}/`);

export interface SandboxPaths {
	/** Where this plugin's own files live, bound read-write. */
	stateDir: string;
	/** The file holding this plugin's token, bound read-only as its `plugin-token`. */
	tokenFile: string;
	/** The unix socket the supervisor proxies to the host on. */
	socket: string;
	/** The plugin install root (`<config>/plugins`), bound read-only: its code. */
	pluginsDir: string;
	/** The runtime and the runner bundle the child re-execs. */
	bun: string;
	runner: string;
	home: string;
	/** The host's config dir (`PUNKTFUNK_CONFIG_DIR`), which no plugin may bind. */
	configDir: string;
	/** The runner's dir its UI socket goes in, and the forwarded port. */
	ui?: { dir: string; port: number };
	/** A network plugin's resolver file, naming {@link DNS_FORWARD}, bound over `/etc/resolv.conf`. */
	resolvConf?: string;
	/** The host's `/home` when it is a link ({@link homeLink}), mirrored inside. */
	homeLink?: HomeLink;
}

/** A link at `path` holding `target` and resolving to `real`: Fedora Atomic's `/home` → `var/home`. */
export interface HomeLink {
	path: string;
	target: string;
	real: string;
}

/** `p` when it is a link, else `undefined`. */
export const homeLink = (p = "/home"): HomeLink | undefined => {
	try {
		if (!fs.lstatSync(p).isSymbolicLink()) return undefined;
		return { path: p, target: fs.readlinkSync(p), real: fs.realpathSync(p) };
	} catch {
		return undefined;
	}
};

/**
 * The namespaces and the minimal root every sandbox gets, shared with {@link sandboxProbe} so a
 * box is never called capable on flags the real sandbox does not use — and so a flag added here
 * is a flag the probe actually exercises.
 *
 * The `/lib` + `/lib64` symlinks are not cosmetic: with only `/usr` bound, the dynamic loader is
 * absent and every exec fails as ENOENT, which reads exactly like a refused namespace.
 */
export const BASE_ARGV: readonly string[] = [
	"--unshare-all",
	// `--unshare-all` only asks for a user namespace (`--unshare-user-try`), and
	// `--disable-userns` refuses to run without a real one. Demand it explicitly.
	"--unshare-user",
	// A plugin cannot re-enter this and build itself a wider one.
	"--disable-userns",
	"--die-with-parent",
	"--new-session",
	"--clearenv",
	// `--unshare-pid` is what makes the rest hold: a fresh /proc has no host process in it.
	"--proc",
	"/proc",
	// The unit cannot keep tunables read-only (ProtectKernelTunables refuses the mount above).
	"--ro-bind",
	"/proc/sys",
	"/proc/sys",
	"--dev",
	"/dev",
	"--tmpfs",
	"/tmp",
	"--ro-bind",
	"/usr",
	"/usr",
	"--ro-bind-try",
	"/etc/ssl",
	"/etc/ssl",
	"--ro-bind-try",
	"/etc/resolv.conf",
	"/etc/resolv.conf",
	"--symlink",
	"usr/lib",
	"/lib",
	"--symlink",
	"usr/lib64",
	"/lib64",
	"--symlink",
	"usr/bin",
	"/bin",
	"--symlink",
	"usr/sbin",
	"/sbin",
];

/**
 * The `bwrap` argv for one plugin: everything before the program it runs.
 *
 * Read-only for the system, the plugin's own code, manifest `reads`, and granted roots; read-write
 * for exactly its state dir, manifest `writes` under `/tmp`, grants marked `write: true`, and `/tmp`
 * (VirtualHere's client IPC is a FIFO pair there, which is why the unit keeps the real `/tmp`).
 * Any other manifest write binds through the grant the owner gives its request.
 *
 * The host's `/home` link is mirrored and every host path binds where it resolves, so a canonical
 * grant and a launcher's `$HOME` path both resolve, and `realpath` inside agrees with the host.
 * A link the plugin asked through into a grant (`~/Games/SteamLibrary` → `/mnt/ssd/games`) is
 * recreated the same way. A manifest path, grant or link with a `..` component is left out.
 *
 * Every network namespace is the sandbox's own. A network plugin's sandbox waits on fd 5 until
 * pasta has connected it (`sandboxCommand`), once bwrap reports on fd 4.
 *
 * With `slots`, a folder below one a plugin or another account writes ({@link optionalBinds}'s
 * `base`) binds from the descriptor its slot names (`openNestedBinds` in runner-linux.ts), or not
 * at all: never by name, which a rename there could redirect.
 */
export const bwrapArgv = (
	manifest: PluginManifest,
	paths: SandboxPaths,
	grants: readonly GrantedRoot[] = [],
	slots?: ReadonlyMap<string, { slot: number; write: boolean }>,
): string[] => {
	// The spawner hands `netlinkFilter()` over on fd 3.
	const argv = [...BASE_ARGV, "--add-seccomp-fd", "3"];
	// `--clearenv` empties the environment the child sees, so the spawn env never reaches it:
	// every value has to be re-stated here. Without this a plugin has no HOME, cannot resolve
	// its state dir, and cannot find the socket it reaches the host on.
	for (const [k, v] of Object.entries(sandboxEnv(paths.home))) {
		argv.push("--setenv", k, v);
	}
	if (manifest.network) {
		argv.push("--info-fd", "4", "--block-fd", "5");
		if (paths.resolvConf) argv.push("--ro-bind", paths.resolvConf, "/etc/resolv.conf");
	}
	// Its own code, its own state, its own token, and the way to the host.
	const at = bindCode(argv, paths);
	// Where `pluginStateDir(<id>)` resolves inside: `PUNKTFUNK_CONFIG_DIR/plugin-state/<id>`.
	argv.push(
		"--bind",
		paths.stateDir,
		path.join("/run/punktfunk/plugin-state", path.basename(paths.stateDir)),
	);
	argv.push("--ro-bind", paths.tokenFile, "/run/punktfunk/plugin-token");
	argv.push("--bind", paths.socket, "/run/punktfunk/host.sock");
	// Its loopback is its own, so its UI listens where the runner can forward to.
	if (paths.ui) {
		argv.push("--bind", paths.ui.dir, UI_DIR);
		argv.push("--setenv", "PUNKTFUNK_UI_PORT", String(paths.ui.port));
	}
	// What it said it needs, and what the operator granted; `-try` leaves a missing one out. A
	// slot binds where its path's last bind stands, so a later parent bind still covers it. A
	// slot whose path this pass no longer lists binds last: no handle reaches the plugin unused.
	const binds = optionalBinds(manifest, paths, grants);
	const lastAt = new Map(binds.map((b, i) => [b.path, i] as const));
	const fdBind = (p: string, { slot, write }: { slot: number; write: boolean }) =>
		argv.push(write ? "--bind-fd" : "--ro-bind-fd", String(slot), at(p));
	binds.forEach((bind, i) => {
		const s = slots?.get(bind.path);
		if (s) {
			if (lastAt.get(bind.path) === i) fdBind(bind.path, s);
		} else if (!(slots && bind.base)) {
			argv.push(bind.write ? "--bind-try" : "--ro-bind-try", bind.path, at(bind.path));
		}
	});
	for (const [p, s] of slots ?? []) if (!lastAt.has(p)) fdBind(p, s);
	// bwrap fails on a link it can't place, so none lands on, in or above anything placed. A
	// link is a symlink inside the sandbox, not a bind, so it is judged as a read.
	const placed = destinations(argv);
	for (const grant of grants) {
		if (!bindable(grant.path, paths, grant.write, true)) continue;
		for (const link of grant.links ?? []) {
			const dest = at(link.path);
			if (
				link.path !== path.resolve(link.path) ||
				traverses(link.target) ||
				!bindable(link.path, paths, false, true)
			)
				continue;
			if (placed.some((p) => under(p, dest) || under(dest, p))) continue;
			argv.push("--symlink", link.target, dest);
			placed.push(dest);
		}
	}
	return argv;
};

/**
 * Push the host's `/home` link and the code every sandbox runs: the plugins folder, Bun and the
 * runner bundle, read-only, each where it resolves. Returns where a host path binds inside.
 *
 * The link comes before any bind: a bind under the link's spelling would make it a directory.
 * A Nix-built bun loads its libc from the store, and NixOS tools live under the system profile.
 * Both are world-readable already.
 */
const bindCode = (argv: string[], paths: CodePaths): ((p: string) => string) => {
	const link = paths.homeLink;
	if (link) argv.push("--symlink", link.target, link.path);
	const at = (p: string): string =>
		link && (p === link.path || p.startsWith(`${link.path}/`))
			? link.real + p.slice(link.path.length)
			: p;
	argv.push("--ro-bind", paths.pluginsDir, at(paths.pluginsDir));
	argv.push("--ro-bind", paths.bun, at(paths.bun));
	argv.push("--ro-bind", paths.runner, at(paths.runner));
	if (paths.bun.startsWith("/nix/store/")) {
		argv.push("--ro-bind", "/nix/store", "/nix/store");
		argv.push("--ro-bind-try", "/run/current-system", "/run/current-system");
	}
	return at;
};

type CodePaths = Pick<SandboxPaths, "pluginsDir" | "bun" | "runner" | "homeLink">;

/**
 * The `bwrap` argv a plugin's compile runs in (compile.ts): the base every sandbox gets, the
 * code {@link bindCode} binds, and `work` as the only writable path and the working folder. No
 * network, token, host socket or plugin state: the compiler reads untrusted code, so it gets
 * nothing else.
 */
export const compileArgv = (paths: CodePaths & { work: string }): string[] => {
	const argv = [...BASE_ARGV, "--add-seccomp-fd", "3"];
	argv.push("--setenv", "HOME", paths.work, "--setenv", "PATH", sandboxEnv(paths.work).PATH);
	const at = bindCode(argv, paths);
	argv.push("--bind", paths.work, at(paths.work), "--chdir", at(paths.work));
	return argv;
};

/** Each bwrap op this file emits: how many arguments it takes, and whether the last is a path inside. */
const OPS: Record<string, [number, boolean]> = {
	"--setenv": [2, false],
	"--add-seccomp-fd": [1, false],
	"--info-fd": [1, false],
	"--block-fd": [1, false],
	"--proc": [1, true],
	"--dev": [1, true],
	"--tmpfs": [1, true],
	"--ro-bind": [2, true],
	"--ro-bind-try": [2, true],
	"--bind": [2, true],
	"--bind-try": [2, true],
	"--ro-bind-fd": [2, true],
	"--bind-fd": [2, true],
	"--symlink": [2, true],
};

/** Every path `argv` puts something at inside the sandbox. */
const destinations = (argv: readonly string[]): string[] => {
	const out: string[] = [];
	for (let i = 0; i < argv.length; i++) {
		const [n, places] = OPS[argv[i] as string] ?? [0, false];
		if (places) out.push(argv[i + n] as string);
		i += n;
	}
	return out;
};

/**
 * Under the home: what the user's login, session, desktop or compositor runs. A writable bind
 * escapes the sandbox.
 */
const STARTUP = [
	".config/systemd",
	".local/share/systemd",
	".config/autostart",
	".config/environment.d",
	".config/fish",
	".local/bin",
	".bashrc",
	".bash_profile",
	".bash_login",
	".bash_logout",
	".profile",
	".zshrc",
	".zshenv",
	".zprofile",
	".zlogin",
	".pam_environment",
	".xprofile",
	".xinitrc",
	".bashrc.d",
	".config/nushell",
	".config/plasma-workspace",
	".config/autostart-scripts",
	".config/user-tmpfiles.d",
	".config/uwsm",
	".config/pipewire",
	".config/wireplumber",
	".local/share/applications",
	".local/share/gnome-shell",
	".local/share/dbus-1",
	".local/share/kwin",
	".local/share/plasma",
	".local/share/user-tmpfiles.d",
	".local/share/wireplumber",
	".local/lib",
	".config/hypr",
	".config/sway",
	".config/i3",
	".config/labwc",
	".config/niri",
	".config/river",
	".config/mango",
	".config/aqueous",
	".config/cosmic",
	".config/xfce4",
	".config/omarchy",
	".config/waybar",
	".xsession",
	"Library/LaunchAgents",
	"Library/Preferences",
	"Library/Application Support/com.apple.backgroundtaskmanagementagent",
];

/** Under the home: browser profiles, keyrings, other apps' containers, macOS's privacy grants, cloud
 * credentials and the display's cookies. No bind holds one. */
const SECRETS = [
	".Xauthority",
	".ICEauthority",
	".mozilla",
	".config/mozilla",
	".config/google-chrome",
	".config/chromium",
	".config/BraveSoftware",
	".config/microsoft-edge",
	".config/vivaldi",
	".var/app/org.mozilla.firefox",
	".var/app/com.google.Chrome",
	".var/app/org.chromium.Chromium",
	".var/app/com.brave.Browser",
	".var/app/com.microsoft.Edge",
	".var/app/com.vivaldi.Vivaldi",
	"snap/firefox",
	"snap/chromium",
	".local/share/keyrings",
	".local/share/kwalletd",
	".password-store",
	".aws",
	".azure",
	".kube",
	".docker",
	".config/gcloud",
	".config/gh",
	"Library/Keychains",
	"Library/Cookies",
	"Library/Safari",
	"Library/Containers",
	"Library/Group Containers",
	"Library/Application Support/com.apple.TCC",
	"Library/Application Support/Google/Chrome",
	"Library/Application Support/Chromium",
	"Library/Application Support/BraveSoftware",
	"Library/Application Support/Microsoft Edge",
	"Library/Application Support/Vivaldi",
	"Library/Application Support/Firefox",
];

/**
 * Names directly under `/tmp` that hold a desktop's display, session, agent or terminal sockets,
 * an X cookie, or the macOS runner's plugin views (`punktfunk`); a trailing `*` matches any rest.
 * A read-only bind still lets `connect` through, so no bind holds one, nor `/tmp` itself. The
 * host's `TMP_SOCKETS` is the same list.
 */
const TMP_SOCKETS = [
	"punktfunk",
	".X11-unix",
	".ICE-unix",
	".XIM-unix",
	".font-unix",
	"tmux-*",
	"zellij-*",
	"screens",
	"uscreens",
	"nvim.*",
	"ssh-*",
	"dbus-*",
	"pulse-*",
	"fcitx-socket-*",
	"orbit-*",
	".wine-*",
	"emacs*",
	"xauth*",
	".Xauth*",
	"com.apple.launchd.*",
];

/** macOS's per-user temp roots, where the runner keeps each plugin's token and host socket. */
const PRIVATE_TEMP = ["/var/folders", "/private/var/folders"];

/**
 * A root no manifest or grant may bind: the host's processes, devices, the session bus and
 * runtime sockets, macOS's temp roots or a parent of one (`PRIVATE_TEMP`), `/tmp` itself and a
 * desktop's sockets there (`TMP_SOCKETS`), the home or
 * anything above it, keys, credential stores (`SECRETS`) or a parent of one, and the host's config
 * dir (`configDir`, and `~/.config/punktfunk*` wherever the config lives) or anything above it,
 * which holds every plugin's token. A read-write bind (`write`) also may not hold what the session
 * runs (`STARTUP`) or a parent of one, and one not below `/tmp` needs the owner's grant
 * (`operator`): a manifest's `writes` there waits for the owner's yes. Checked on the path and on
 * what it resolves to in the runner's view. The host's `bind_refusal` is the other half;
 * path-refusal-vectors.json pins the two.
 */
export const refusedRoot = (
	abs: string,
	home: string,
	configDir: string,
	write: boolean,
	operator = false,
): boolean => {
	const real = (p: string) => {
		try {
			return fs.realpathSync(p);
		} catch {
			return p;
		}
	};
	// `/tmp` by either spelling: where it is a link, a path there resolves outside the name.
	const tmps = ["/tmp", real("/tmp")];
	const refused = (p: string, h: string, c: string) => {
		const under = (base: string) => p === base || p.startsWith(`${base}/`);
		const above = (base: string) => `${base}/`.startsWith(`${p}/`);
		const near = (d: string) => under(path.join(h, d)) || above(path.join(h, d));
		const tmpSocket = (t: string) => {
			if (!under(t)) return false;
			const name = p.slice(t.length + 1).split("/")[0] ?? "";
			return (
				p === t ||
				TMP_SOCKETS.some((s) =>
					s.endsWith("*") ? name.startsWith(s.slice(0, -1)) : name === s,
				)
			);
		};
		return (
			p === "/" ||
			above(h) ||
			above(c) ||
			above(path.join(h, ".config", "punktfunk")) ||
			under(c) ||
			["/proc", "/sys", "/dev"].some(under) ||
			PRIVATE_TEMP.some((t) => under(t) || above(t)) ||
			(under("/run") && !p.startsWith("/run/media/")) ||
			[".ssh", ".gnupg"].some((d) => under(path.join(h, d))) ||
			SECRETS.some(near) ||
			tmps.some(tmpSocket) ||
			(write && STARTUP.some(near)) ||
			(write && !operator && !tmps.some(under)) ||
			p.startsWith(path.join(h, ".config", "punktfunk"))
		);
	};
	// Every spelling of every side: on Fedora Atomic `/home` is a link to `/var/home`.
	const p = path.resolve(abs);
	const paths = [p, real(p)];
	const homes = [home, real(home)];
	const configs = [configDir, real(configDir)];
	return paths.some((x) => homes.some((h) => configs.some((c) => refused(x, h, c))));
};

/**
 * The folders {@link bwrapArgv} and {@link seatbeltProfile} bind only when they exist at the
 * sandbox's start: manifest `reads`, `files` and `writes`, then grants, which are read-only unless
 * one opts into write. A folder made later stays outside a running sandbox, so the runner restarts
 * the plugin when one of these appears or goes.
 *
 * `real` is where `path` leads ({@link followTrusted}), judged by {@link refusedRoot} as well. A
 * path through a link that is, or sits in, a folder a plugin or another account writes is left
 * out, and `dropped` hears it: a write grant swapped for a link is one. `base` is the real path
 * of such a folder that `path` lies below.
 */
export const optionalBinds = (
	manifest: PluginManifest,
	paths: Pick<SandboxPaths, "home" | "configDir">,
	grants: readonly GrantedRoot[] = [],
	dropped?: (path: string) => void,
): { path: string; real: string; write: boolean; base?: string }[] => {
	const declared: [string, boolean, boolean][] = [
		...[...(manifest.reads ?? []), ...(manifest.files ?? [])].map(
			(p) => [p, false, false] as [string, boolean, boolean],
		),
		...(manifest.writes ?? []).map((p) => [p, true, false] as [string, boolean, boolean]),
		...grants.map((g) => [g.path, g.write, true] as [string, boolean, boolean]),
	];
	const written = writtenFolders(paths, grants);
	return declared.flatMap(([p, write, operator]) => {
		const abs = bindable(p, paths, write, operator);
		if (!abs) return [];
		const found = followTrusted(abs, written);
		if (found === undefined) dropped?.(abs);
		return found !== undefined &&
			!refusedRoot(found.real, paths.home, paths.configDir, write, operator)
			? [{ path: abs, write, ...found }]
			: [];
	});
};

/** Folders any account may write. A link in one leads wherever its maker chose. */
const SHARED = ["/tmp", "/private/tmp", "/var/tmp", "/private/var/tmp", "/Users/Shared"];

/** `p`'s `dev:ino`, or its own entry's with `follow` off; `undefined` when absent. */
const fileId = (p: string, follow = true): string | undefined => {
	try {
		const s = (follow ? fs.statSync : fs.lstatSync)(p, { bigint: true });
		return `${s.dev}:${s.ino}`;
	} catch {
		return undefined;
	}
};

/** Every plugin's grants: one plugin's write grant holds what another one's reads may pass. */
const everyGrant = (configDir: string): GrantedRoot[] => {
	try {
		return Object.values(readGrants(configDir)).flatMap(rootsOf);
	} catch {
		return [];
	}
};

/**
 * The folders a plugin or another account may have put a link in: {@link SHARED} and every
 * plugin's write grants. A manifest's own `writes` all lie in `/tmp`. A write grant counts by its
 * own entry, so one its plugin swapped for a link names that link. Device and inode name each,
 * so no other spelling of a name gets past.
 */
const writtenFolders = (
	paths: Pick<SandboxPaths, "home" | "configDir">,
	grants: readonly GrantedRoot[],
): Set<string> => {
	const granted = [...grants, ...everyGrant(paths.configDir)]
		.filter((g) => g.write)
		.map((g) => expandHome(g.path, paths.home))
		.filter((p) => path.isAbsolute(p) && !traverses(p));
	return new Set([
		...SHARED.flatMap((p) => fileId(p) ?? []),
		...granted.flatMap((p) => fileId(p, false) ?? []),
	]);
};

/** `lstat` with 64-bit inode numbers. */
const lstatBig = (p: string): fs.BigIntStats => fs.lstatSync(p, { bigint: true });

/**
 * `abs` with each link on it followed, as the file system spells the result (`real`), or
 * `undefined` when a link on the way is one of `written` or sits in or below one: whoever writes
 * there chose its target. A link's `..` steps back from the folder the link sits in, as the
 * kernel's does; a `..` below one of `written` is refused. A tail that does not exist yet stays
 * as spelled.
 *
 * Below one of `written`, the result must be that folder's real path and then the names the walk
 * passed ({@link belowAsWalked}); anything else is a link that came in during the walk. `base` is
 * that folder's real path when `abs` lies strictly below it. `lstat` is a test seam.
 */
export const followTrusted = (
	abs: string,
	written: ReadonlySet<string>,
	lstat: (p: string) => fs.BigIntStats = lstatBig,
): { real: string; base?: string } | undefined => {
	let rest = abs.split("/").filter(Boolean);
	let at = "/";
	let last: string | undefined;
	// Where the walk first stood in one of `written`, and each name it passed below that.
	let inside: { at: string; tail: string[] } | undefined;
	try {
		// Linux follows 40 links and macOS 32; past that the kernel calls it a loop.
		for (let links = 0; rest.length > 0; ) {
			const name = rest[0] as string;
			if (name === "..") {
				if (inside) return undefined;
				[at, last] = [path.dirname(at), undefined];
				rest = rest.slice(1);
				continue;
			}
			const next = path.join(at, name);
			let s: fs.BigIntStats;
			try {
				s = lstat(next);
			} catch {
				break;
			}
			if (s.isSymbolicLink()) {
				if (inside || written.has(`${s.dev}:${s.ino}`) || ++links > 40) return undefined;
				const to = fs.readlinkSync(next);
				if (path.isAbsolute(to)) [at, last] = ["/", undefined];
				rest = [...to.split("/").filter(Boolean), ...rest.slice(1)];
				continue;
			}
			last = `${s.dev}:${s.ino}`;
			if (inside) inside.tail.push(name);
			else if (written.has(last)) inside = { at: next, tail: [] };
			at = next;
			rest = rest.slice(1);
		}
		// A missing folder followed by `..` leads nowhere the kernel would go.
		if (rest.includes("..")) return undefined;
		// The same folder by its own spelling (case, normalization), or nothing if it moved meanwhile.
		const real = fs.realpathSync(at);
		const now = fs.lstatSync(real, { bigint: true });
		if (last !== undefined && `${now.dev}:${now.ino}` !== last) return undefined;
		const found = path.join(real, ...rest);
		if (!inside) return { real: found };
		const [root, tail] = [fs.realpathSync(inside.at), inside.tail];
		const same = (fold: boolean) => belowAsWalked(real, root, tail, fold);
		if (!same(false) && !(foldsCase(root) && same(true))) return undefined;
		return found === root ? { real: found } : { real: found, base: root };
	} catch {
		return undefined;
	}
};

/**
 * `real` is `root` and then `tail`: `root` byte for byte, and the names in any case when `fold`.
 * A volume that folds case finds a name spelled in another case, and realpath spells it as on disk.
 */
export const belowAsWalked = (
	real: string,
	root: string,
	tail: readonly string[],
	fold: boolean,
): boolean => {
	if (tail.length === 0) return real === root;
	if (!real.startsWith(`${root}/`)) return false;
	const [have, want] = [real.slice(root.length + 1), tail.join("/")];
	return fold ? have.toLowerCase() === want.toLowerCase() : have === want;
};

/** `dir` spelled with its ASCII case swapped is the same entry: macOS's default APFS. */
const foldsCase = (dir: string): boolean => {
	const swapped = dir.replace(/[a-z]/gi, (c) =>
		c === c.toLowerCase() ? c.toUpperCase() : c.toLowerCase(),
	);
	const id = fileId(dir, false);
	return swapped !== dir && id !== undefined && fileId(swapped, false) === id;
};

/** `p` has a `..` component, which the kernel resolves past a link the text check never saw. */
const traverses = (p: string): boolean => p.split("/").includes("..");

/** Where manifest or grant path `p` binds, or `undefined` when it may not. */
const bindable = (
	p: string,
	paths: Pick<SandboxPaths, "home" | "configDir">,
	write: boolean,
	operator: boolean,
): string | undefined => {
	const abs = expandHome(p, paths.home);
	return path.isAbsolute(abs) &&
		!traverses(p) &&
		!refusedRoot(abs, paths.home, paths.configDir, write, operator)
		? abs
		: undefined;
};

/**
 * A seccomp program refusing netlink sockets, as the bytes bwrap reads from `--add-seccomp-fd`.
 *
 * The runner's unit allows AF_NETLINK only because bwrap needs it to bring up the sandbox's
 * loopback; bwrap loads this after that setup, so the plugin never gets it. Classic BPF over
 * `seccomp_data`: a foreign architecture or any x32 call is refused outright, then `socket` with
 * a netlink domain. `undefined` on an architecture with no table entry.
 */
export const netlinkFilter = (arch: string = process.arch): Buffer | undefined => {
	// AUDIT_ARCH_* and __NR_socket.
	const native = ({ x64: [0xc000003e, 41], arm64: [0xc00000b7, 198] } as const)[
		arch as "x64" | "arm64"
	];
	if (!native) return undefined;
	const [LOAD, JEQ, JGE, RET] = [0x20, 0x15, 0x35, 0x06];
	const DENY = 0x00050000 | 97; // SECCOMP_RET_ERRNO | EAFNOSUPPORT
	const ALLOW = 0x7fff0000;
	// [code, jump-if-true, jump-if-false, k]; a jump skips that many instructions.
	const program = [
		[LOAD, 0, 0, 4], // arch
		[JEQ, 0, 5, native[0]],
		[LOAD, 0, 0, 0], // syscall number
		[JGE, 3, 0, 0x40000000], // x32
		[JEQ, 0, 3, native[1]],
		[LOAD, 0, 0, 16], // low word of the first argument: the domain
		[JEQ, 0, 1, 16], // AF_NETLINK
		[RET, 0, 0, DENY],
		[RET, 0, 0, ALLOW],
	];
	const out = Buffer.alloc(program.length * 8);
	program.forEach(([code, jt, jf, k], i) => {
		out.writeUInt16LE(code, i * 8);
		out.writeUInt8(jt, i * 8 + 2);
		out.writeUInt8(jf, i * 8 + 3);
		out.writeUInt32LE(k, i * 8 + 4);
	});
	return out;
};

/**
 * The environment inside: nothing inherited but the session's XDG data and config homes, which a
 * scanner needs to find a launcher whose folders were moved. A relative one is ignored, as XDG
 * says. They name folders only: what binds is still the manifest's and the grants'.
 */
export const sandboxEnv = (
	home: string,
	extra: Record<string, string> = {},
	from: NodeJS.ProcessEnv = process.env,
): Record<string, string> => ({
	...Object.fromEntries(
		(["XDG_DATA_HOME", "XDG_CONFIG_HOME"] as const).flatMap((k) => {
			const v = from[k];
			return v && path.isAbsolute(v) ? [[k, v]] : [];
		}),
	),
	// The REAL home, which is where a `~/...` read is bound. A plugin finds its declared paths
	// with os.homedir(); pointing this at the state dir sends every scanner somewhere empty.
	// Writable state is PUNKTFUNK_CONFIG_DIR's job, not this one's.
	HOME: home,
	// sbin: Debian ships VirtualHere's client there. The system profile is NixOS's /usr/bin.
	PATH: "/usr/bin:/bin:/usr/local/bin:/usr/sbin:/sbin:/run/current-system/sw/bin",
	PUNKTFUNK_CONFIG_DIR: "/run/punktfunk",
	// Reached through the supervisor's socket, so plain HTTP with no credential of its own.
	PUNKTFUNK_MGMT_URL: "http://punktfunk.host",
	PUNKTFUNK_MGMT_UNIX: "/run/punktfunk/host.sock",
	...extra,
});

/** The resolver a network plugin sees. pasta forwards it to the host's, a loopback stub too. */
export const DNS_FORWARD = "169.254.1.1";

/**
 * A network plugin's `/etc/resolv.conf`: the host's `search`, `domain` and `options` lines, so a
 * short name resolves as it does on the host, and {@link DNS_FORWARD} as the only nameserver.
 */
export const resolverFile = (host: string): string =>
	[
		...host.split("\n").filter((l) => /^(search|domain|options)\s/.test(l.trim())),
		`nameserver ${DNS_FORWARD}`,
		"",
	].join("\n");

/**
 * The command that runs a sandbox with `argv` from {@link bwrapArgv}. A network plugin's bwrap
 * runs in a user and network namespace `unshare` makes, and shares that one: pasta connects it
 * outward, and the host's loopback and abstract sockets are never in it.
 */
export const sandboxCommand = (
	manifest: PluginManifest,
	argv: readonly string[],
	unshare = "unshare",
): [string, string[]] =>
	manifest.network
		? [unshare, ["--map-current-user", "--net", "--", "bwrap", ...argv, "--share-net"]]
		: ["bwrap", [...argv]];

/**
 * pasta's argv to connect the network namespace `pid` holds. No port is forwarded inward and no
 * address leads to the host's loopback. Outward, only DNS to {@link DNS_FORWARD} reaches the
 * host's resolver, and each of `ports`, the TCP ports the operator granted, reaches that port
 * on the host's loopback from the namespace's own. pasta exits once the namespace is up, its
 * daemon's pid in `pidFile`. The daemon stays until that pid is signalled: SELinux's pasta
 * domain can't watch another domain's namespace.
 */
export const pastaArgv = (pid: number, pidFile: string, ports: readonly number[] = []): string[] => [
	"--config-net",
	"--quiet",
	"--no-map-gw",
	"--no-netns-quit",
	"-t",
	"none",
	"-u",
	"none",
	"-T",
	ports.length > 0 ? ports.join(",") : "none",
	"-U",
	"none",
	"--dns-forward",
	DNS_FORWARD,
	"--pid",
	pidFile,
	String(pid),
];

/**
 * `plugin-run/plugin-grants.json` parsed once, for a caller that asks about several units. A
 * missing, malformed or non-object file grants nothing: it reads as empty.
 */
export const readGrants = (configDir: string): Record<string, unknown> => {
	try {
		const map: unknown = JSON.parse(
			fs.readFileSync(path.join(configDir, "plugin-run", "plugin-grants.json"), "utf8"),
		);
		return typeof map === "object" && map !== null ? (map as Record<string, unknown>) : {};
	} catch {
		return {};
	}
};

/**
 * The TCP ports on this computer the operator granted `id`, from `plugin-run/plugin-grants.json`.
 * Anything that is no port, and every port of Punktfunk's own (47980–48010, which trust a
 * loopback caller), is dropped: the host refuses those too.
 */
export const grantedPorts = (
	configDir: string,
	id: string,
	map: Record<string, unknown> = readGrants(configDir),
): number[] => {
	try {
		const ports = (map[id] as { ports?: unknown } | null)?.ports;
		if (!Array.isArray(ports)) return [];
		return ports.filter(
			(p): p is number =>
				Number.isInteger(p) && p >= 1 && p <= 65535 && !(p >= 47980 && p <= 48010),
		);
	} catch {
		return [];
	}
};

/**
 * The operator's extra roots for `id` from `plugin-run/plugin-grants.json`. Accepts a legacy array
 * (read-only grants) and a `{ grants: [{ path, write }], links: { link: target } }` record; each
 * link joins the grant its target is in. Anything else — malformed JSON, a missing entry, grants
 * that do not parse strictly — grants nothing, and a malformed link is dropped alone.
 */
export const grantedRoots = (
	configDir: string,
	id: string,
	map: Record<string, unknown> = readGrants(configDir),
): GrantedRoot[] => rootsOf(map[id]);

/** One plugin's entry of `plugin-grants.json`, as {@link grantedRoots} reads it. */
const rootsOf = (entry: unknown): GrantedRoot[] => {
	try {
		if (Array.isArray(entry)) {
			if (!entry.every((p) => typeof p === "string")) return [];
			return entry.map((p) => ({ path: p, write: false }));
		}
		if (typeof entry !== "object" || entry === null) return [];
		const grants = (entry as { grants?: unknown }).grants;
		if (!Array.isArray(grants)) return [];
		if (
			!grants.every(
				(g) =>
					typeof g === "object" &&
					g !== null &&
					!Array.isArray(g) &&
					typeof (g as GrantedRoot).path === "string" &&
					typeof (g as GrantedRoot).write === "boolean",
			)
		)
			return [];
		const raw = (entry as { links?: unknown }).links;
		const links =
			typeof raw === "object" && raw !== null && !Array.isArray(raw)
				? Object.entries(raw).filter((l): l is [string, string] => typeof l[1] === "string")
				: [];
		return (grants as GrantedRoot[]).map((g) => {
			const into = links
				.filter(([, target]) => under(target, g.path))
				.map(([p, target]) => ({ path: p, target }));
			return into.length > 0 ? { ...g, links: into } : g;
		});
	} catch {
		return [];
	}
};

/**
 * The Seatbelt rules every macOS sandbox starts from, shared with {@link sandboxProbe}: the system
 * read-only and runnable, as bwrap's `/usr` bind gives it, and no other process. `deny default`
 * refuses every mach service, so no plugin reaches the pasteboard, the screen, TCC or WindowServer
 * under the host's privacy grants. Seatbelt matches a path once every link and firmlink resolved,
 * so a link on the way needs its own metadata rule (`/var`, `/etc`, `/tmp`). A sandboxed process
 * can't apply another sandbox, and its exec of a setuid program fails.
 */
export const SEATBELT_BASE = `(version 1)
(deny default)
(allow process-fork)
(allow signal (target same-sandbox))
(deny process-info*)
(allow process-info* (target self))
(allow sysctl-read)
(deny sysctl-read (sysctl-name-prefix "kern.proc"))
(allow file-read* process-exec (literal "/") (subpath "/usr") (subpath "/bin") (subpath "/sbin") (subpath "/System/Library") (subpath "/System/Cryptexes") (subpath "/private/var/db/dyld") (subpath "/private/var/db/timezone") (literal "/private/etc/localtime") (subpath "/private/etc/ssl") (subpath "/private/var/select"))
(allow file-read-metadata (literal "/var") (literal "/etc") (literal "/tmp") (literal "/private") (literal "/private/var") (literal "/private/etc") (literal "/private/var/db"))
(allow file-read* file-write-data (literal "/dev/null") (literal "/dev/zero"))
(allow file-read* (literal "/dev/random") (literal "/dev/urandom"))
`;

/** Seatbelt's front end: deprecated on paper, still shipped on macOS 27. */
export const SANDBOX_EXEC = "/usr/bin/sandbox-exec";

/** In a macOS sandbox's dir: its token, its way to the host, its page's socket and its temp dir. */
export const VIEW = { token: "plugin-token", socket: "host.sock", ui: "ui.sock", tmp: "tmp" } as const;

/** What a macOS sandbox is built from. */
export interface SeatbeltPaths {
	/** Where this plugin's own files live: read-write. */
	stateDir: string;
	/**
	 * The runner's dir for this attempt, which stands in for `/run/punktfunk` ({@link VIEW}):
	 * read-only, but for its temp dir and the page socket the plugin binds.
	 */
	view: string;
	/** The plugin install root: its code, read-only. */
	pluginsDir: string;
	bun: string;
	runner: string;
	home: string;
	/** The host's config dir, which no plugin may read. */
	configDir: string;
	/** Whether the runner forwards a port to the plugin's page. */
	ui: boolean;
}

/** The environment inside a macOS sandbox: {@link sandboxEnv}, with the view standing in. */
export const seatbeltEnv = (home: string, view: string, uiPort?: number): Record<string, string> =>
	sandboxEnv(home, {
		PUNKTFUNK_CONFIG_DIR: view,
		PUNKTFUNK_MGMT_UNIX: path.join(view, VIEW.socket),
		TMPDIR: path.join(view, VIEW.tmp),
		...(uiPort
			? { PUNKTFUNK_UI_PORT: String(uiPort), PUNKTFUNK_UI_SOCKET: path.join(view, VIEW.ui) }
			: {}),
	});

/**
 * `p` as spelled and as Seatbelt matches it, after every link and firmlink. A path that does not
 * exist yet resolves through its nearest parent that does.
 */
const spellings = (p: string): string[] => {
	const abs = path.resolve(p);
	for (let head = abs, tail = ""; ; ) {
		try {
			return [...new Set([abs, path.join(fs.realpathSync(head), tail)])];
		} catch {
			if (head === "/") return [abs];
			tail = path.join(path.basename(head), tail);
			head = path.dirname(head);
		}
	}
};

/**
 * The Seatbelt profile for one plugin: {@link SEATBELT_BASE}, then the set {@link bwrapArgv}
 * binds, from the same rules. Read-only and runnable: its code, manifest `reads`, granted roots.
 * Read-write: its state dir, its temp dir, manifest `writes` under `/tmp`, grants marked `write`.
 * A path whose quote, backslash or control character could end an SBPL string is left out, as is
 * anything {@link optionalBinds} leaves out. A declared path or grant is named as spelled and where
 * it leads, the one {@link refusedRoot} judged. The state dir is named by its own entry, never
 * through a link there, and its plugin can't remove or rename it.
 *
 * The plugin's only socket is the host's socket unless it declares `network`. Then it reaches the
 * internet, DNS through mDNSResponder, and of this computer's loopback the granted `ports`, as
 * pasta forwards them on Linux. The `localhost` deny is not complete: SBPL names few addresses,
 * and macOS doesn't stop every way to this computer's loopback, with or without `network`. The
 * security page says so; no rule here closes it.
 */
export const seatbeltProfile = (
	manifest: PluginManifest,
	paths: SeatbeltPaths,
	grants: readonly GrantedRoot[] = [],
	ports: readonly number[] = [],
): string => {
	const { read, meta, add } = seatbeltCode(paths);
	const write: string[] = [];
	add(read, paths.view);
	// The state dir by its own entry, so a link there leads nowhere it may write.
	const state = path.basename(paths.stateDir);
	const entry = spellings(path.dirname(paths.stateDir)).map((d) => path.join(d, state));
	const pinned = add(write, entry) ? entry : [];
	add(write, path.join(paths.view, VIEW.tmp));
	for (const bind of optionalBinds(manifest, paths, grants)) {
		add(bind.write ? write : read, [bind.path, bind.real]);
	}
	const written = writtenFolders(paths, grants);
	for (const grant of grants) {
		if (!bindable(grant.path, paths, grant.write, true)) continue;
		// The link itself is read on the way to its target, which the grant holds: the rule names
		// the link's own entry, never where it leads.
		for (const link of grant.links ?? []) {
			if (
				link.path !== path.resolve(link.path) ||
				traverses(link.target) ||
				!bindable(link.path, paths, false, true)
			)
				continue;
			const parent = followTrusted(path.dirname(link.path), written)?.real;
			if (parent !== undefined)
				add(meta, [link.path, path.join(parent, path.basename(link.path))], "literal");
		}
	}
	const socket: string[] = [];
	add(socket, path.join(paths.view, VIEW.socket), "literal");
	const rules = [SEATBELT_BASE.trimEnd()];
	const allow = (ops: string, filters: Iterable<string>) => rules.push(...allowRule(ops, filters));
	allow("file-read* process-exec", read);
	allow("file-read* file-write* process-exec", write);
	// Its state dir stays, as a bwrap mount point does: the reaper finds its processes by it.
	if (pinned.length > 0)
		rules.push(`(deny file-write-unlink ${pinned.map((s) => `(literal "${s}")`).join(" ")})`);
	allow("file-read-metadata", meta);
	rules.push("(allow system-socket (socket-domain AF_UNIX))");
	allow("network-outbound", socket);
	if (paths.ui) {
		// The runner dials this name. The plugin may only bind a socket there, and moves no socket:
		// a rename unlinks its source, so no link or other socket is moved or swapped in.
		const page = spellings(path.join(paths.view, VIEW.ui)).filter(quotable);
		const names = page.map((s) => `(literal "${s}")`).join(" ");
		if (names) rules.push(`(allow file-write-create (require-all (vnode-type SOCKET) (require-any ${names})))`);
		rules.push("(deny file-write-unlink (vnode-type SOCKET))");
		allow("network-bind", page.map((s) => `(local unix-socket (path-literal "${s}"))`));
	}
	if (manifest.network) {
		rules.push(
			"(allow system-socket (socket-domain AF_INET) (socket-domain AF_INET6))",
			// Seatbelt drops the localhost deny unless a path rule comes before the address rules.
			'(allow network-outbound (literal "/private/var/run/mDNSResponder"))',
			'(allow network-outbound (remote ip "*:*"))',
			'(deny network-outbound (remote ip "localhost:*"))',
			'(allow mach-lookup (global-name "com.apple.SystemConfiguration.DNSConfiguration"))',
		);
		const open = ports.filter((p) => Number.isInteger(p) && p >= 1 && p <= 65535);
		allow("network-outbound", open.map((p) => `(remote tcp "localhost:${p}")`));
	}
	return `${rules.join("\n")}\n`;
};

const quotable = (s: string) => !/["\\\p{Cc}]/u.test(s);

/** `(allow <ops> <filters>)`, or no rule for no filter: an allow with no filter allows everything. */
const allowRule = (ops: string, filters: Iterable<string>): string[] => {
	const list = [...filters];
	return list.length > 0 ? [`(allow ${ops} ${list.join(" ")})`] : [];
};

/**
 * The Seatbelt filters every macOS sandbox reads its code through: the plugins folder, Bun, the
 * runner bundle and the folder holding it. `add` puts every spelling of a path (or each of a
 * list) as `kind` into a list, and each parent's metadata into `meta`, which bwrap's parents
 * give. It returns `false` when a path was left out because a quote, backslash or control
 * character in it could end an SBPL string.
 */
const seatbeltCode = (paths: Pick<SeatbeltPaths, "pluginsDir" | "bun" | "runner">) => {
	const read: string[] = [];
	const meta = new Set<string>();
	const add = (into: string[] | Set<string>, p: string | string[], kind = "subpath"): boolean => {
		const all = typeof p === "string" ? spellings(p) : [...new Set(p)];
		if (!all.every(quotable)) return false;
		for (const s of all) {
			const rule = `(${kind} "${s}")`;
			if (Array.isArray(into)) into.push(rule);
			else into.add(rule);
			for (let up = path.dirname(s); up !== "/"; up = path.dirname(up)) meta.add(`(literal "${up}")`);
		}
		return true;
	};
	// The plugins folder holds `.compiled`: Bun maps a program from any file it may read.
	add(read, paths.pluginsDir);
	add(read, paths.bun, "literal");
	add(read, paths.runner, "literal");
	// bun lists the directory of the module it starts from, which bwrap leaves holding the bundle.
	add(read, path.dirname(paths.runner), "literal");
	return { read, meta, add };
};

/**
 * The Seatbelt profile a plugin's compile runs in on macOS (compile.ts): {@link SEATBELT_BASE},
 * the code {@link seatbeltCode} reads, and `work` as the only writable path. No socket, network,
 * token, host socket, grant or plugin state: the compiler reads untrusted code, so it gets
 * nothing else. No fork either, so nothing is left running once Bun exits.
 */
export const seatbeltCompileProfile = (
	paths: Pick<SeatbeltPaths, "pluginsDir" | "bun" | "runner"> & { work: string },
): string => {
	const { read, meta, add } = seatbeltCode(paths);
	const write: string[] = [];
	if (!add(write, paths.work)) throw new Error(`quote ${paths.work} for a sandbox profile`);
	return `${[
		SEATBELT_BASE.trimEnd(),
		...allowRule("file-read* process-exec", read),
		...allowRule("file-read* file-write*", write),
		...allowRule("file-read-metadata", meta),
		"(deny process-fork)",
	].join("\n")}\n`;
};

// NixOS has no FHS /bin/true and no ld-linux under /usr. A store `true` needs /nix
// for its loader, /run/current-system for the profile symlink. Probe scope only —
// plugins do not get the whole store read-only for a diagnostic.
const PROBE_BINDS: readonly string[] = [
	"--ro-bind-try",
	"/nix",
	"/nix",
	"--ro-bind-try",
	"/run/current-system",
	"/run/current-system",
];

/**
 * The host binary beside the runner bundle: `<install>\scripting\runner-cli.js` and
 * `<install>\punktfunk-host.exe`, which `plugins spawn` runs a plugin's AppContainer through.
 */
export const hostExe = (): string =>
	path.resolve(
		path.dirname(process.env.PUNKTFUNK_RUNNER_ENTRY ?? process.argv[1] ?? ""),
		"..",
		"punktfunk-host.exe",
	);

/**
 * `name` on PATH as an absolute path: a file with an exec bit, since a directory or unexecutable
 * entry would fail to exec. Not resolved: Nix `true` is a symlink onto the coreutils multicall
 * binary.
 */
export const onPath = (name: string): string | undefined => {
	for (const dir of (process.env.PATH ?? "").split(path.delimiter)) {
		if (!dir) continue;
		const candidate = path.join(dir, name);
		try {
			fs.accessSync(candidate, fs.constants.X_OK);
			if (fs.statSync(candidate).isFile()) return candidate;
		} catch {
			/* absent, dangling, or not executable */
		}
	}
	return undefined;
};

/** `true` on PATH: `/bin/true` is an FHS path NixOS does not have. */
export const trueBin = (): string => onPath("true") ?? "/bin/true";

/**
 * Exactly the namespaces a real sandbox asks for, the probe's binds, and the folder `bin` is in,
 * which a `~/bin` on FHS needs: everything before the program. Probing a weaker set reports a
 * box as capable that then refuses every plugin.
 */
export const probeArgv = (bin: string): string[] => {
	const dir = path.dirname(bin);
	return [...BASE_ARGV, ...PROBE_BINDS, ...(dir === "/" ? [] : ["--ro-bind-try", dir, dir])];
};

/** Can this box sandbox at all? The reason, when it cannot, is what the operator needs. */
export const sandboxProbe = (
	run: (
		cmd: string,
		args: string[],
	) => { status: number | null; signal?: string | null; stderr?: string } = (
		cmd,
		args,
	) => {
		const r = spawnSync(cmd, args, { encoding: "utf8" });
		return {
			status: r.error ? null : r.status,
			signal: r.signal,
			stderr: r.stderr ?? "",
		};
	},
	platform: string = process.platform,
): { ok: true } | { ok: false; reason: string } => {
	if (platform === "win32") {
		// The host binary beside the runner is the AppContainer's door; the installer puts both.
		return fs.existsSync(hostExe())
			? { ok: true }
			: { ok: false, reason: `${hostExe()} is missing — reinstall punktfunk, or set PUNKTFUNK_PLUGIN_SANDBOX=off` };
	}
	if (platform === "darwin") {
		// The base every plugin's profile starts from, and a program it lets run.
		const probe = run(SANDBOX_EXEC, ["-p", SEATBELT_BASE, "/usr/bin/true"]);
		if (probe.status === 0) return { ok: true };
		if (probe.status === null) {
			return {
				ok: false,
				reason: probe.signal
					? `sandbox-exec was killed by ${probe.signal} before it could report`
					: `${SANDBOX_EXEC} is missing — this macOS can't confine plugins; set PUNKTFUNK_PLUGIN_SANDBOX=off to run them unconfined`,
			};
		}
		const line = (probe.stderr ?? "").split("\n")[0]?.trim();
		return { ok: false, reason: line || `sandbox-exec refused the plugin profile (exit ${probe.status})` };
	}
	if (platform !== "linux") {
		return { ok: false, reason: `sandboxing is not built for ${platform}` };
	}
	const bin = trueBin();
	const probe = run("bwrap", [...probeArgv(bin), bin]);
	if (probe.status === 0) return { ok: true };
	if (probe.status === null) {
		return {
			ok: false,
			reason: probe.signal
				? `bwrap was killed by ${probe.signal} before it could report`
				: "bubblewrap (bwrap) is not installed — install it, or set PUNKTFUNK_PLUGIN_SANDBOX=off",
		};
	}
	const line = (probe.stderr ?? "").split("\n")[0]?.trim();
	return {
		ok: false,
		reason:
			line ||
			"bwrap could not create a namespace — this kernel restricts unprivileged user namespaces",
	};
};
