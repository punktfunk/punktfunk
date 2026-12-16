//! One package family per implementation, behind `PkgBackend`.
//!
//! A winget backend produces the same `Step`s and every UI renders them unchanged
//! (`design/installer-v2.md` D3). Nothing above this module knows apt or pacman.
//!
//! Install commands are generated from the embedded `packaging/platforms.json`, so the D6
//! "verbatim" promise holds by construction. What can still drift is the split — which
//! entry is the repo block and which is the install — so `shape` tests pin every family.

pub mod windows;

use std::sync::OnceLock;

use crate::choices::Choices;
use crate::facts::{Channel, Facts, Family, FLATPAK_APP, LEGACY_FLATPAK_APP};
use crate::plan::{switch_pkgs, Level, Step, StepAction};
use crate::seam::{BasePaths, CommandRunner};

/// The single source for every install line (`design/installer-v2.md` D6).
const PLATFORMS_JSON: &str = include_str!("../../../../../packaging/platforms.json");

/// Removes the stable section, the canary section, or both.
const PACMAN_RM_REPO: &str =
    r"sudo sed -i '/^\[punktfunk\(-canary\)\{0,1\}\]$/,/^Server = /d' /etc/pacman.conf";

fn platforms() -> &'static serde_json::Value {
    static PARSED: OnceLock<serde_json::Value> = OnceLock::new();
    PARSED.get_or_init(|| {
        serde_json::from_str(PLATFORMS_JSON).expect("packaging/platforms.json is not valid JSON")
    })
}

pub fn install_lines(id: &str) -> Vec<String> {
    platforms()["platforms"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["id"] == id)
        .and_then(|p| p["install"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|l| l.as_str().map(str::to_string))
        .collect()
}

/// The platform's one-line floor, worded as the download page shows it. Empty for an
/// unknown id.
pub fn floor(id: &str) -> String {
    platforms()["platforms"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["id"] == id)
        .and_then(|p| p["floor"].as_str())
        .unwrap_or_default()
        .to_string()
}

/// Lines before `marker` are the repo block; the rest is the install.
fn split_at(id: &str, marker: &str) -> (Vec<String>, Vec<String>) {
    let lines = install_lines(id);
    let at = lines
        .iter()
        .position(|l| l.starts_with(marker))
        .unwrap_or_else(|| panic!("platforms.json '{id}' has no line starting with '{marker}'"));
    (lines[..at].to_vec(), lines[at..].to_vec())
}

pub trait PkgBackend {
    /// dnf's host package is `punktfunk`, not `punktfunk-host`.
    fn base_pkgs(&self) -> Vec<&'static str>;
    fn write_repo(&self, facts: &Facts, choices: &Choices) -> Vec<Step>;
    fn install(&self, facts: &Facts, choices: &Choices) -> Vec<Step>;
    fn switch(&self, facts: &Facts, choices: &Choices) -> Vec<Step>;
    fn uninstall(&self, facts: &Facts) -> Vec<Step>;
    fn current_channel(&self, paths: &BasePaths, run: &dyn CommandRunner) -> Option<Channel>;
    fn installed_pf(&self, run: &dyn CommandRunner) -> Vec<String>;
}

pub fn backend(family: Family) -> &'static dyn PkgBackend {
    match family {
        Family::Apt => &Apt,
        Family::Dnf => &Dnf,
        Family::Zypper => &Zypper,
        Family::Pacman => &Pacman,
        Family::Sysext => &Sysext,
        Family::Steamos => &Steamos,
        Family::Flatpak => &Flatpak,
    }
}

/// Keep the platforms.json line verbatim; append or swap in `punktfunk-client` when it is asked
/// for and installs here.
fn compose_install(base_line: &str, facts: &Facts, choices: &Choices) -> String {
    let client = choices.components.client && facts.has_native_client();
    match (choices.components.host, client) {
        (true, true) => format!("{base_line} punktfunk-client"),
        (false, true) => client_only(base_line),
        _ => base_line.to_string(),
    }
}

/// Reuse the family's flags: a bare `pacman -S` without the line's `-Syu` fails "target not
/// found" against a never-fetched repo.
fn client_only(base_line: &str) -> String {
    let head: Vec<&str> = base_line
        .split_whitespace()
        .take_while(|word| !word.starts_with("punktfunk"))
        .collect();
    format!("{} punktfunk-client", head.join(" "))
}

struct Apt;

impl PkgBackend for Apt {
    fn base_pkgs(&self) -> Vec<&'static str> {
        vec!["punktfunk-host", "punktfunk-web", "punktfunk-scripting"]
    }

    fn write_repo(&self, _facts: &Facts, choices: &Choices) -> Vec<Step> {
        let (repo, _) = split_at("debian", "sudo apt install");
        repo.into_iter()
            .map(|line| {
                Step::run(if choices.channel == Channel::Canary {
                    line.replace(" stable main", " canary main")
                } else {
                    line
                })
            })
            .collect()
    }

    fn install(&self, facts: &Facts, choices: &Choices) -> Vec<Step> {
        let (_, install) = split_at("debian", "sudo apt install");
        let mut steps = self.write_repo(facts, choices);
        steps.push(Step::run(compose_install(&install[0], facts, choices)));
        steps
    }

    fn switch(&self, facts: &Facts, choices: &Choices) -> Vec<Step> {
        let mut steps = self.write_repo(facts, choices);
        steps.push(Step {
            action: StepAction::AptSwitch {
                pkgs: switch_pkgs(&self.base_pkgs(), &facts.installed_pf, choices.components),
            },
            ends_run: false,
        });
        steps
    }

    fn uninstall(&self, facts: &Facts) -> Vec<Step> {
        let mut steps = vec![Step::run(UNIT_TEARDOWN)];
        if !facts.installed_pf.is_empty() {
            steps.push(Step::run(format!(
                "sudo apt purge {}",
                facts.installed_pf.join(" ")
            )));
        }
        steps.push(Step::run(
            "sudo rm -f /etc/apt/sources.list.d/punktfunk.list /etc/apt/keyrings/punktfunk.asc",
        ));
        steps.push(Step::run("sudo apt update"));
        steps
    }

    fn current_channel(&self, paths: &BasePaths, _run: &dyn CommandRunner) -> Option<Channel> {
        let text = paths.read(&paths.etc("apt/sources.list.d/punktfunk.list"))?;
        Some(if text.contains(" canary main") {
            Channel::Canary
        } else {
            Channel::Stable
        })
    }

    fn installed_pf(&self, run: &dyn CommandRunner) -> Vec<String> {
        run.probe(
            "dpkg-query",
            &["-W", "-f=${Package} ${db:Status-Status}\n", "punktfunk*"],
        )
        .map(|o| {
            o.stdout
                .lines()
                .filter_map(|l| {
                    let mut it = l.split_whitespace();
                    let name = it.next()?;
                    (it.next() == Some("installed")).then(|| name.to_string())
                })
                .collect()
        })
        .unwrap_or_default()
    }
}

struct Dnf;

impl PkgBackend for Dnf {
    fn base_pkgs(&self) -> Vec<&'static str> {
        vec!["punktfunk", "punktfunk-web", "punktfunk-scripting"]
    }

    /// The repo block is one heredoc, so its lines rejoin into a single command.
    fn write_repo(&self, facts: &Facts, choices: &Choices) -> Vec<Step> {
        let (repo, _) = split_at("fedora", "sudo dnf install");
        let mut steps = vec![Step::run(repo.join("\n"))];
        let group = match (facts.rpm_group.as_deref(), choices.channel) {
            (Some(g), Channel::Canary) => format!("{g}-canary"),
            (Some(g), Channel::Stable) => g.to_string(),
            (None, _) => return steps,
        };
        if group != "fedora-44" {
            steps.push(Step::run(format!(
                "sudo sed -i 's|/rpm/fedora-44|/rpm/{group}|' /etc/yum.repos.d/punktfunk.repo"
            )));
        }
        steps
    }

    fn install(&self, facts: &Facts, choices: &Choices) -> Vec<Step> {
        let (_, install) = split_at("fedora", "sudo dnf install");
        let mut steps = self.write_repo(facts, choices);
        steps.push(Step::run(compose_install(&install[0], facts, choices)));
        steps
    }

    /// `install` covers up and missing; `distro-sync` is what walks a version back down.
    fn switch(&self, facts: &Facts, choices: &Choices) -> Vec<Step> {
        let (_, install) = split_at("fedora", "sudo dnf install");
        let mut steps = self.write_repo(facts, choices);
        steps.push(Step::run(compose_install(&install[0], facts, choices)));
        steps.push(Step::run(format!(
            "sudo dnf distro-sync {}",
            switch_pkgs(&self.base_pkgs(), &facts.installed_pf, choices.components).join(" ")
        )));
        steps
    }

    fn uninstall(&self, facts: &Facts) -> Vec<Step> {
        let mut steps = vec![Step::run(UNIT_TEARDOWN)];
        if !facts.installed_pf.is_empty() {
            steps.push(Step::run(format!(
                "sudo dnf remove {}",
                facts.installed_pf.join(" ")
            )));
        }
        steps.push(Step::run("sudo rm -f /etc/yum.repos.d/punktfunk.repo"));
        steps
    }

    fn current_channel(&self, paths: &BasePaths, _run: &dyn CommandRunner) -> Option<Channel> {
        rpm_repo_channel(paths, "yum.repos.d/punktfunk.repo")
    }

    fn installed_pf(&self, run: &dyn CommandRunner) -> Vec<String> {
        rpm_installed(run)
    }
}

/// The channel an rpm repo file under `/etc` points at: a `-canary` group in its `baseurl`.
fn rpm_repo_channel(paths: &BasePaths, repo_file: &str) -> Option<Channel> {
    let text = paths.read(&paths.etc(repo_file))?;
    let canary = text
        .lines()
        .any(|l| l.starts_with("baseurl=") && l.contains("-canary"));
    Some(if canary {
        Channel::Canary
    } else {
        Channel::Stable
    })
}

fn rpm_installed(run: &dyn CommandRunner) -> Vec<String> {
    run.probe("rpm", &["-qa", "--qf", "%{NAME} ", "punktfunk*"])
        .map(|o| o.stdout.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

struct Zypper;

impl PkgBackend for Zypper {
    fn base_pkgs(&self) -> Vec<&'static str> {
        vec!["punktfunk", "punktfunk-web", "punktfunk-scripting"]
    }

    /// The key import, the repo heredoc rejoined into one command, then the refresh that
    /// trusts the repo's own key. Canary is the same file on the `-canary` group.
    fn write_repo(&self, _facts: &Facts, choices: &Choices) -> Vec<Step> {
        let (repo, _) = split_at("opensuse", "sudo zypper install");
        let open = repo
            .iter()
            .position(|l| l.ends_with("<<'REPO'"))
            .expect("the opensuse entry opens a repo heredoc");
        let close = repo
            .iter()
            .position(|l| l == "REPO")
            .expect("the opensuse entry closes its heredoc");
        let mut file = repo[open..=close].join("\n");
        if choices.channel == Channel::Canary {
            file = file.replace(
                "/rpm/opensuse-tumbleweed",
                "/rpm/opensuse-tumbleweed-canary",
            );
        }
        let mut steps: Vec<Step> = repo[..open].iter().map(Step::run).collect();
        steps.push(Step::run(file));
        steps.extend(repo[close + 1..].iter().map(Step::run));
        steps
    }

    fn install(&self, facts: &Facts, choices: &Choices) -> Vec<Step> {
        let (_, install) = split_at("opensuse", "sudo zypper install");
        let mut steps = self.write_repo(facts, choices);
        steps.push(Step::run(compose_install(&install[0], facts, choices)));
        steps
    }

    /// `install` covers up and missing; `dist-upgrade --from` is what walks a version back down.
    fn switch(&self, facts: &Facts, choices: &Choices) -> Vec<Step> {
        let mut steps = self.install(facts, choices);
        steps.push(Step::run("sudo zypper dist-upgrade --from punktfunk"));
        steps
    }

    fn uninstall(&self, facts: &Facts) -> Vec<Step> {
        let mut steps = vec![Step::run(UNIT_TEARDOWN)];
        if !facts.installed_pf.is_empty() {
            steps.push(Step::run(format!(
                "sudo zypper remove {}",
                facts.installed_pf.join(" ")
            )));
        }
        steps.push(Step::run("sudo rm -f /etc/zypp/repos.d/punktfunk.repo"));
        steps
    }

    fn current_channel(&self, paths: &BasePaths, _run: &dyn CommandRunner) -> Option<Channel> {
        rpm_repo_channel(paths, "zypp/repos.d/punktfunk.repo")
    }

    fn installed_pf(&self, run: &dyn CommandRunner) -> Vec<String> {
        rpm_installed(run)
    }
}

struct Pacman;

impl Pacman {
    /// Same repo and packages; Omarchy's transaction shape is a different platforms.json entry.
    fn entry(facts: &Facts) -> &'static str {
        if facts.omarchy {
            "omarchy"
        } else {
            "arch"
        }
    }
}

impl PkgBackend for Pacman {
    fn base_pkgs(&self) -> Vec<&'static str> {
        vec!["punktfunk-host", "punktfunk-web", "punktfunk-scripting"]
    }

    fn write_repo(&self, facts: &Facts, choices: &Choices) -> Vec<Step> {
        let (repo, _) = split_at(Self::entry(facts), "sudo pacman -S");
        repo.into_iter()
            .map(|line| {
                Step::run(if choices.channel == Channel::Canary {
                    // Both the grep guard (escaped brackets) and the printf body name the repo.
                    line.replace(r"punktfunk\]", r"punktfunk-canary\]")
                        .replace("[punktfunk]", "[punktfunk-canary]")
                } else {
                    line
                })
            })
            .collect()
    }

    /// Omarchy's libalpm hook aborts `-S` with `-u`, so `-Sy` then `-S`. The trailing
    /// hand-off line belongs to the Omarchy phase, not this one.
    fn install(&self, facts: &Facts, choices: &Choices) -> Vec<Step> {
        let (_, install) = split_at(Self::entry(facts), "sudo pacman -S");
        let mut steps = self.write_repo(facts, choices);
        let pkg_lines: Vec<&String> = install
            .iter()
            .filter(|l| l.starts_with("sudo pacman"))
            .collect();
        let (last, rest) = pkg_lines
            .split_last()
            .expect("pacman entry has an install line");
        steps.extend(rest.iter().map(|l| Step::run(l.to_string())));
        steps.push(Step::run(compose_install(last, facts, choices)));
        steps
    }

    /// Drop the old section first or both repos stay enabled. Then `-Sy` and `-S`, never
    /// `-Syu`: a lower version on the way home is a no-op.
    fn switch(&self, facts: &Facts, choices: &Choices) -> Vec<Step> {
        let mut steps = vec![Step::run(PACMAN_RM_REPO)];
        steps.extend(self.write_repo(facts, choices));
        steps.push(Step::run("sudo pacman -Sy"));
        steps.push(Step {
            action: StepAction::PacmanSwitch {
                pkgs: switch_pkgs(&self.base_pkgs(), &facts.installed_pf, choices.components),
            },
            ends_run: false,
        });
        steps
    }

    /// `punktfunk-omarchy remove` ships in the host package, so it must run before pacman
    /// takes the binary away.
    fn uninstall(&self, facts: &Facts) -> Vec<Step> {
        let mut steps = vec![Step::run(UNIT_TEARDOWN)];
        if facts.omarchy {
            // Idempotent, and silent if setup never ran. Skip only when the binary is gone,
            // not planned away.
            steps.push(Step {
                action: StepAction::RunIfPresent {
                    program: "punktfunk-omarchy".into(),
                    cmd: "punktfunk-omarchy remove".into(),
                    warn_if_missing: None,
                },
                ends_run: false,
            });
        }
        if !facts.installed_pf.is_empty() {
            steps.push(Step::run(format!(
                "sudo pacman -Rns {}",
                facts.installed_pf.join(" ")
            )));
        }
        steps.push(Step::run(PACMAN_RM_REPO));
        steps
    }

    fn current_channel(&self, paths: &BasePaths, _run: &dyn CommandRunner) -> Option<Channel> {
        let text = paths.read(&paths.etc("pacman.conf"))?;
        if text.lines().any(|l| l.trim_end() == "[punktfunk-canary]") {
            Some(Channel::Canary)
        } else if text.lines().any(|l| l.trim_end() == "[punktfunk]") {
            Some(Channel::Stable)
        } else {
            None
        }
    }

    fn installed_pf(&self, run: &dyn CommandRunner) -> Vec<String> {
        run.probe("pacman", &["-Qq"])
            .map(|o| {
                o.stdout
                    .lines()
                    .map(str::trim)
                    .filter(|l| l.starts_with("punktfunk"))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }
}

struct Sysext;

impl PkgBackend for Sysext {
    fn base_pkgs(&self) -> Vec<&'static str> {
        vec![]
    }

    /// No repo file; punktfunk-sysext records the channel in its own conf.
    fn write_repo(&self, _facts: &Facts, _choices: &Choices) -> Vec<Step> {
        vec![]
    }

    fn install(&self, _facts: &Facts, choices: &Choices) -> Vec<Step> {
        let lines = install_lines("bazzite");
        let (install, fetch) = lines
            .split_last()
            .expect("bazzite entry has an install line");
        let mut steps: Vec<Step> = fetch.iter().map(Step::run).collect();
        steps.push(Step::run(if choices.channel == Channel::Canary {
            format!("{install} --channel canary")
        } else {
            install.clone()
        }));
        steps
    }

    /// The sysext script keeps its own per-feed rollback floor, so it moves both ways.
    fn switch(&self, _facts: &Facts, choices: &Choices) -> Vec<Step> {
        let lines = install_lines("bazzite");
        let (install, fetch) = lines
            .split_last()
            .expect("bazzite entry has an install line");
        let mut steps: Vec<Step> = fetch.iter().map(Step::run).collect();
        steps.push(Step::run(format!(
            "{install} --channel {}",
            choices.channel.as_str()
        )));
        steps
    }

    fn uninstall(&self, _facts: &Facts) -> Vec<Step> {
        vec![
            Step::run(UNIT_TEARDOWN),
            Step::run("sudo punktfunk-sysext remove"),
        ]
    }

    /// Conf is written only with `--channel`, so absence cannot tell untouched from stable.
    /// The installed binary breaks the tie.
    fn current_channel(&self, paths: &BasePaths, run: &dyn CommandRunner) -> Option<Channel> {
        if !run.which("punktfunk-host") {
            return None;
        }
        let text = paths
            .read(&paths.etc("punktfunk-sysext.conf"))
            .unwrap_or_default();
        let found = text.lines().find_map(|l| l.strip_prefix("CHANNEL="));
        Some(match found.map(str::trim) {
            Some("canary") => Channel::Canary,
            _ => Channel::Stable,
        })
    }

    fn installed_pf(&self, _run: &dyn CommandRunner) -> Vec<String> {
        vec![]
    }
}

/// SteamOS ships no package: `/usr` is read-only, so the host is compiled on the device inside
/// a Debian trixie distrobox and the binary runs natively. `scripts/steamdeck/install.sh` is
/// that build, and it also does the groups, linger, tuning and unit start every other family
/// gets from the phases below — so this is a hand-off like Omarchy's, and it ends the run.
struct Steamos;

impl PkgBackend for Steamos {
    fn base_pkgs(&self) -> Vec<&'static str> {
        vec![]
    }

    fn write_repo(&self, _facts: &Facts, _choices: &Choices) -> Vec<Step> {
        vec![]
    }

    fn install(&self, _facts: &Facts, choices: &Choices) -> Vec<Step> {
        let lines = install_lines("steamos");
        let (build, clone) = lines
            .split_last()
            .expect("steamos entry has an install line");
        // `git clone` into an existing ~/punktfunk fails, and a re-run is documented as safe.
        // Whatever tree is there is the one to build; `update.sh --pull` is what moves it.
        let branch = format!("--branch {}", steamos_branch(choices.channel));
        let mut steps: Vec<Step> = clone
            .iter()
            .map(|line| {
                let line = line.replace("--branch stable", &branch);
                Step::run(format!("[ -d ~/punktfunk/.git ] || {line}"))
            })
            .collect();
        steps.extend(steamos_build(build, choices));
        steps
    }

    /// Move the checkout to the channel's branch, then rebuild through the same hand-off.
    /// `checkout` creates the local branch from `origin/` the first time.
    fn switch(&self, _facts: &Facts, choices: &Choices) -> Vec<Step> {
        let lines = install_lines("steamos");
        let build = lines.last().expect("steamos entry has an install line");
        let branch = steamos_branch(choices.channel);
        let mut steps = vec![
            Step::run("git -C ~/punktfunk fetch origin"),
            Step::run(format!("git -C ~/punktfunk checkout {branch}")),
            Step::run(format!(
                "git -C ~/punktfunk merge --ff-only origin/{branch}"
            )),
        ];
        steps.extend(steamos_build(build, choices));
        steps
    }

    /// Nothing here is a package. The checkout's `uninstall.sh` removes what the build put in
    /// the home folder, `/opt` and `/etc`. Without a checkout only the units come off.
    fn uninstall(&self, _facts: &Facts) -> Vec<Step> {
        vec![
            Step::run(UNIT_TEARDOWN),
            Step::run("systemctl --user disable --now punktfunk-rebuild-check 2>/dev/null || true"),
            Step::run(
                "[ ! -f ~/punktfunk/scripts/steamdeck/uninstall.sh ] || \
                 bash ~/punktfunk/scripts/steamdeck/uninstall.sh",
            ),
        ]
    }

    /// The branch `~/punktfunk` follows. `stable` is releases; any other tree pulls `main` or
    /// nothing, so it is canary. No checkout, no channel.
    fn current_channel(&self, paths: &BasePaths, _run: &dyn CommandRunner) -> Option<Channel> {
        let head = paths.read(&paths.home.join("punktfunk/.git/HEAD"))?;
        Some(if head.trim() == "ref: refs/heads/stable" {
            Channel::Stable
        } else {
            Channel::Canary
        })
    }

    fn installed_pf(&self, _run: &dyn CommandRunner) -> Vec<String> {
        vec![]
    }
}

/// The branch a Deck checkout follows per channel. The host reads it back from `.git/HEAD`
/// (`pf_update_check::detect::source_channel`), and `announce.yml` moves `stable`.
fn steamos_branch(channel: Channel) -> &'static str {
    match channel {
        Channel::Stable => "stable",
        Channel::Canary => "main",
    }
}

/// The on-device build and what must follow it. The last step ends the run.
fn steamos_build(build: &str, choices: &Choices) -> Vec<Step> {
    // The progress view captures the step's output, so without this line the build looks
    // frozen for its whole run.
    let mut steps = vec![Step::note(
        Level::Warn,
        pf_l10n::tools::setup_steamos_build_slow(),
    )];
    let mut line = build.to_string();
    if choices.gamestream {
        line.push_str(" --gamestream");
    }
    // The console here reads web.env, which the script writes; host.env's line would go
    // unread. The script keeps an existing web.env line. An address is shell-safe as it is.
    if choices.web_bind.parse::<std::net::IpAddr>().is_ok() {
        line.push_str(&format!(" --web-bind={}", choices.web_bind));
    }
    steps.push(Step::run(line));
    // After the build, never before: that script writes host.env defaults only when the
    // file is absent, and one of them (RADV_PERFTEST=video_encode) turns Vulkan encode on
    // for Van Gogh. The port move below still lands in host.env.
    if choices.clipboard {
        steps.push(Step::set_setting("clipboard", "files"));
    }
    // This step ends the run, so the conflict phase never gets to move the port.
    if choices.move_mgmt_port {
        steps.push(Step::set_env(
            "PUNKTFUNK_MGMT_BIND",
            format!("0.0.0.0:{}", choices.mgmt_port),
        ));
    }
    if let Some(last) = steps.last_mut() {
        last.ends_run = true;
    }
    steps
}

/// User-scope client for families with no native package. An unsupported distro is not
/// a dead end for the client.
struct Flatpak;

impl PkgBackend for Flatpak {
    fn base_pkgs(&self) -> Vec<&'static str> {
        vec![]
    }

    fn write_repo(&self, _facts: &Facts, _choices: &Choices) -> Vec<Step> {
        vec![]
    }

    /// One feed, no channel: `--channel` is a no-op and the line is platforms.json verbatim.
    fn install(&self, _facts: &Facts, _choices: &Choices) -> Vec<Step> {
        install_lines("linux-client")
            .into_iter()
            .map(Step::run)
            .collect()
    }

    fn switch(&self, facts: &Facts, choices: &Choices) -> Vec<Step> {
        self.install(facts, choices)
    }

    /// The client under whichever id the box has. A box with neither still names
    /// [`FLATPAK_APP`], so the leg is never empty.
    fn uninstall(&self, facts: &Facts) -> Vec<Step> {
        let current = facts.has_flatpak_client || !facts.legacy_flatpak_client;
        [
            (current, FLATPAK_APP),
            (facts.legacy_flatpak_client, LEGACY_FLATPAK_APP),
        ]
        .into_iter()
        .filter(|(present, _)| *present)
        .map(|(_, id)| Step::run(format!("flatpak uninstall --user {id}")))
        .collect()
    }

    fn current_channel(&self, _paths: &BasePaths, _run: &dyn CommandRunner) -> Option<Channel> {
        None
    }

    fn installed_pf(&self, _run: &dyn CommandRunner) -> Vec<String> {
        vec![]
    }
}

/// User units go off first: package removal cannot see the enable symlinks in `$HOME`.
const UNIT_TEARDOWN: &str =
    "systemctl --user disable --now punktfunk-host punktfunk-web punktfunk-scripting 2>/dev/null || true";

/// Deletes every seat but the owner's through the seat supervisor, before the packages take
/// the supervisor away. Its `delete` removes an account it made and only lets go of a person's.
/// A seat's line of `list` carries ` native=`; a controller's line does not.
pub const SEATS_TEARDOWN: &str = "if command -v punktfunk-seats >/dev/null 2>&1; then \
    sudo punktfunk-seats list | awk '/ native=/ && / owner=false /{print $1}' | \
    while read -r id; do sudo punktfunk-seats delete \"$id\" </dev/null || true; done; fi";

/// Where a SteamOS build keeps `/var/lib/punktfunk` and `/var/lib/punktfunk-seats`
/// (`scripts/steamdeck/door.sh`): its `/var` is 256 MB.
const STEAMOS_OFFLOAD: &str = "/home/.steamos/offload/var/lib";

/// The shell that deletes what a reinstall would pick up. In the home: Punktfunk's config,
/// data, state and cache folders, a flatpak client's data, the unit drop-ins and the tray's
/// autostart entry. Under `/var/lib`, as root: the folders of the seat supervisor, of the door
/// and of the updater, which package removal leaves. A SteamOS build keeps the first two on
/// `/home` ([`STEAMOS_OFFLOAD`]).
///
/// Each path is the default one. `PUNKTFUNK_CONFIG_DIR` is not read: a folder someone pointed
/// it at is theirs. A folder with a mount at or under it stays, because deleting through a
/// mount empties the drive behind it.
pub fn data_teardown() -> String {
    teardown_script("/var/lib", "/proc/self/mounts")
}

/// [`data_teardown`] with the system folders under `var_lib` and the mount table at `mounts`.
fn teardown_script(var_lib: &str, mounts: &str) -> String {
    format!(
        "c=\"${{XDG_CONFIG_HOME:-$HOME/.config}}\"; v=\"{var_lib}\"; for p in \
         \"$c/punktfunk\" \"$c\"/systemd/user/punktfunk-*.service.d \
         \"$c/autostart/io.unom.punktfunk.tray.desktop\" \
         \"${{XDG_DATA_HOME:-$HOME/.local/share}}/punktfunk\" \
         \"${{XDG_STATE_HOME:-$HOME/.local/state}}/punktfunk\" \
         \"${{XDG_CACHE_HOME:-$HOME/.cache}}/punktfunk\" \
         \"$HOME/.var/app/{FLATPAK_APP}\" \"$HOME/.var/app/{LEGACY_FLATPAK_APP}\" \
         \"$v/punktfunk\" \"$v/punktfunk-seats\" \"$v/punktfunk-update\" \
         \"{STEAMOS_OFFLOAD}/punktfunk\" \"{STEAMOS_OFFLOAD}/punktfunk-seats\"; do \
         [ -e \"$p\" ] || continue; \
         if grep -qsF -e \" $p \" -e \" $p/\" \"{mounts}\"; then \
         echo \"kept $p: a mount is inside it\"; \
         else case \"$p\" in \"$v\"/*|/home/.steamos/*) sudo rm -rf \"$p\";; *) rm -rf \"$p\";; esac; fi; done"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `script` under `sh` with `bin` first on the path, `home` as its home and no other
    /// variable, so no path of the box running the test is named.
    #[cfg(unix)]
    #[allow(clippy::disallowed_methods)]
    fn sh(script: &str, home: &std::path::Path, bin: &std::path::Path) {
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let status = std::process::Command::new("sh")
            .args(["-c", script])
            .env_clear()
            .env("HOME", home)
            .env("PATH", path)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[cfg(unix)]
    fn stub(bin: &std::path::Path, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The owner's seat and a controller's line are not seats to delete.
    #[cfg(unix)]
    #[test]
    fn the_seat_teardown_deletes_every_seat_but_the_owners() {
        let tmp = tempfile::tempdir().unwrap();
        stub(tmp.path(), "sudo", "exec \"$@\"");
        stub(
            tmp.path(),
            "punktfunk-seats",
            r#"case "$1" in
list)
  echo 'kid Stopped pf-seat-1 native=9779 mgmt=9783 owner=false "Kid" '
  echo 'me Running enrico native=9780 mgmt=9784 owner=true "Me" '
  echo 'guest Failed anna native=9781 mgmt=9785 owner=false "Guest" no session'
  echo 'usb-1-2 owner=false Controller' ;;
delete) echo "$2" >> "$HOME/deleted" ;;
esac"#,
        );
        sh(SEATS_TEARDOWN, tmp.path(), tmp.path());
        let deleted = std::fs::read_to_string(tmp.path().join("deleted")).unwrap();
        assert_eq!(deleted, "kid\nguest\n");
    }

    /// Only folders named for Punktfunk go, root deletes only the system ones, and a folder
    /// with a mount inside stays.
    #[cfg(unix)]
    #[test]
    fn the_data_teardown_deletes_only_punktfunk_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let gone = [
            ".config/punktfunk/identity",
            ".config/systemd/user/punktfunk-host.service.d/override.conf",
            ".config/autostart/io.unom.punktfunk.tray.desktop",
            ".local/share/punktfunk/steam",
            ".cache/punktfunk/library",
            &format!(".var/app/{FLATPAK_APP}/config"),
            &format!(".var/app/{LEGACY_FLATPAK_APP}/config"),
            "varlib/punktfunk/identity",
            "varlib/punktfunk-seats/ledger",
            "varlib/punktfunk-update/result.json",
        ];
        let kept = [
            ".config/other/file",
            ".config/systemd/user/other.service.d/override.conf",
            ".config/autostart/other.desktop",
            ".local/share/other/file",
            ".local/state/punktfunk/drive/file",
            "varlib/other/file",
        ];
        for file in gone.iter().chain(&kept) {
            let path = home.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let mounts = home.join("mounts");
        let drive = home.join(".local/state/punktfunk/drive");
        std::fs::write(
            &mounts,
            format!("/dev/sdb1 {} ext4 rw 0 0\n", drive.display()),
        )
        .unwrap();
        stub(
            home,
            "sudo",
            "echo \"$*\" >> \"$HOME/sudo.log\"\nexec \"$@\"",
        );
        let var_lib = home.join("varlib");
        let script = teardown_script(var_lib.to_str().unwrap(), mounts.to_str().unwrap());
        sh(&script, home, home);
        for file in gone {
            assert!(!home.join(file).exists(), "{file} stayed");
        }
        for file in kept {
            assert!(home.join(file).exists(), "{file} went");
        }
        let as_root = std::fs::read_to_string(home.join("sudo.log")).unwrap();
        assert_eq!(as_root.lines().count(), 3);
        assert!(as_root
            .lines()
            .all(|line| line.contains("varlib/punktfunk")));
    }

    // Fail the build here, not at install time on a box.
    #[test]
    fn every_host_platform_parses_and_carries_install_lines() {
        for id in ["debian", "arch", "omarchy", "fedora", "bazzite", "steamos"] {
            assert!(!install_lines(id).is_empty(), "{id} has no install lines");
        }
    }

    // The Windows refusal quotes platforms.json's floor line; the check itself uses the
    // build number. Both must name the same build.
    #[test]
    fn the_windows_floor_names_the_build_the_check_uses() {
        assert!(floor("windows").contains(&windows::plan::MIN_HOST_BUILD.to_string()));
    }

    // The split is the one assumption. A reordered line here fails instead of on a box.
    #[test]
    fn shape_of_every_family_split() {
        let (repo, install) = split_at("debian", "sudo apt install");
        assert_eq!(repo.len(), 4, "keyring dir, key, sources line, update");
        assert_eq!(
            install,
            ["sudo apt install punktfunk-host punktfunk-web punktfunk-scripting"]
        );

        let (repo, install) = split_at("arch", "sudo pacman -S");
        assert_eq!(repo.len(), 3, "key add, lsign, pacman.conf section");
        assert_eq!(
            install,
            ["sudo pacman -Syu punktfunk-host punktfunk-web punktfunk-scripting"]
        );

        let (repo, install) = split_at("omarchy", "sudo pacman -S");
        assert_eq!(repo.len(), 3);
        assert_eq!(install[0], "sudo pacman -Sy");
        assert!(install[1].starts_with("sudo pacman -S punktfunk-host"));
        assert_eq!(
            install[2], "punktfunk-omarchy setup",
            "the hand-off is its own phase"
        );

        let (repo, install) = split_at("fedora", "sudo dnf install");
        assert_eq!(
            repo.len(),
            11,
            "the whole heredoc, rejoined into one command"
        );
        assert_eq!(
            repo[0],
            "sudo tee /etc/yum.repos.d/punktfunk.repo >/dev/null <<'REPO'"
        );
        assert_eq!(repo[10], "REPO");
        assert_eq!(
            install,
            ["sudo dnf install punktfunk punktfunk-web punktfunk-scripting"]
        );

        let (repo, install) = split_at("opensuse", "sudo zypper install");
        assert_eq!(repo.len(), 13, "key import, the heredoc, the refresh");
        assert!(repo[0].starts_with("sudo rpm --import "), "{:?}", repo[0]);
        assert_eq!(
            repo[1],
            "sudo tee /etc/zypp/repos.d/punktfunk.repo >/dev/null <<'REPO'"
        );
        assert_eq!(repo[11], "REPO");
        assert_eq!(
            repo[12],
            "sudo zypper --gpg-auto-import-keys refresh punktfunk"
        );
        assert_eq!(
            install,
            ["sudo zypper install punktfunk punktfunk-web punktfunk-scripting"]
        );

        assert_eq!(
            install_lines("bazzite").len(),
            2,
            "fetch the script, run it"
        );

        let lines = install_lines("steamos");
        assert_eq!(lines.len(), 2, "clone the source, run the on-device build");
        assert!(lines[0].starts_with("git clone"), "{:?}", lines[0]);
        assert!(
            lines[0].contains("--branch stable"),
            "canary swaps this for main: {:?}",
            lines[0]
        );
        assert!(
            lines[1].ends_with("scripts/steamdeck/install.sh"),
            "the gamestream flag is appended to this line: {:?}",
            lines[1]
        );
    }

    #[test]
    fn a_deck_checkout_reports_the_branch_it_follows() {
        let root = tempfile::tempdir().unwrap();
        let paths = BasePaths::rooted(root.path());
        let run = crate::seam::FakeRunner::new();
        assert_eq!(
            Steamos.current_channel(&paths, &run),
            None,
            "no checkout yet"
        );
        let git = paths.home.join("punktfunk/.git");
        std::fs::create_dir_all(&git).unwrap();
        for (head, channel) in [
            ("ref: refs/heads/stable\n", Channel::Stable),
            ("ref: refs/heads/main\n", Channel::Canary),
            (
                "169730fe73000f4e71411af65e24c82324af8ccb\n",
                Channel::Canary,
            ),
        ] {
            std::fs::write(git.join("HEAD"), head).unwrap();
            assert_eq!(
                Steamos.current_channel(&paths, &run),
                Some(channel),
                "{head}"
            );
        }
    }
}
