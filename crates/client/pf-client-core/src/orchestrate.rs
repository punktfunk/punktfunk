//! Connect plans and the orchestrator that runs them
//! (`design/client-architecture-split.md`).
//!
//! A [`ConnectPlan`] is built from a card click, a CLI verb, or a URL. Front-ends
//! render; they do not decide when to prompt, how long to wait for a sleeping host,
//! or what counts as a refusal. A session exit reaches them as a [`ConnectOutcome`].
//!
//! This module holds what needs the desktop half: the plans, the session spawn and its
//! stdout contract, and the blocking wake wait. The decisions they run on are
//! [`crate::connect`], portable and re-exported here, the wake cadence
//! ([`WAKE_TIMEOUT_SECS`] / [`WAKE_RESEND_SECS`]) among them.

use crate::deeplink::{DeepLink, HostResolution, Route};
use crate::library::GameOverrides;
use crate::presets::{PresetsFile, Resolution, StreamPreset};
use crate::session::{Dial, Probes, SessionParams};
use crate::settings::GamepadUi;
use crate::trust::{HostInvite, KnownHost, KnownHosts, Settings};
use punktfunk_core::client::Joined;
use punktfunk_core::error::InviteError;
use punktfunk_core::quic::v2::msg::{ProfileUnlock, Zeroizing};
use serde::{Deserialize, Serialize};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

pub use crate::connect::{
    exit_route, persist_on_ready, trust_route, wake_asks, wake_parked_line, woken_at, CardKey,
    Connect, ConnectOutcome, ConnectRequest, DialSpec, ExitRoute, Gate, HostTarget, SessionError,
    TrustRoute, WakeOutcome, WakeTick, WakeWait, WhoPlays, Woken, WAKE_RESEND_SECS,
    WAKE_TIMEOUT_SECS,
};

/// One session, every policy question already answered. Front-ends do not re-decide.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnectPlan {
    pub host: HostTarget,
    pub launch: Option<String>,
    /// The profile id the session names. From the saved pick; a shell that ran the picker
    /// or took a link's `as=` sets the answer here.
    pub profile: Option<String>,
    pub preset: Option<StreamPreset>,
    /// One-off override handed to the session: `Some(id)` picks that preset,
    /// `Some("")` forces the defaults, `None` lets the session resolve the host binding.
    /// Both paths use the same resolver, so they cannot disagree.
    pub preset_override: Option<String>,
    pub settings: Settings,
    /// What the host set for the launched game, from its cached library. The spec bakes the
    /// HDR and pad into `settings`; the session fits the mode to the panel.
    pub overrides: Option<GameOverrides>,
    /// Magic packet first; wake-and-wait if the dial fails. Off with no MAC, and when
    /// auto-wake is off — VPN hosts look offline when they aren't. Off for a host with an invite.
    pub wake: bool,
    /// Handshake budget override. Request-access passes one that outlasts the host's approval
    /// wait (`trust::REQUEST_ACCESS_TIMEOUT`): the host PARKS until an operator approves.
    pub connect_timeout_secs: Option<u64>,
    /// Pin came from an advert, not the store. Persist only after `ready` — that proves
    /// the host holds this identity.
    pub tofu: bool,
    /// Per-host trust decision, not a preset setting. Resolved here so the renderer
    /// does not look it up again.
    pub clipboard: bool,
    /// This shell asks for a profile's password and spawns again with it after a
    /// `profile-locked` refusal ([`PROMPTS_UNLOCK_ARG`]).
    pub prompts_unlock: bool,
    /// A pad session: the session opens no window and asks for no picture ([`CONTROLLER_ARG`]).
    pub controller: bool,
}

/// Handshake budget when the plan and `--connect-timeout` both omit one.
pub const DEFAULT_CONNECT_TIMEOUT_SECS: u64 = 15;

impl ConnectPlan {
    /// Card-click plan. `one_off_preset`: `Some("")` forces the global defaults on a
    /// bound host; `None` honors the binding. Loads the catalog, settings and the host's
    /// cached library; use [`ConnectPlan::resolve`] when the caller already holds them. The
    /// binding is `host`'s own: its address may also name the other OS of a dual-boot box.
    pub fn for_host(
        host: &KnownHost,
        launch: Option<&str>,
        one_off_preset: Option<&str>,
    ) -> ConnectPlan {
        let mut plan = Self::resolve(
            host,
            launch,
            one_off_preset,
            &PresetsFile::load(),
            &Settings::load(),
        );
        plan.overrides = plan.cached_overrides();
        plan
    }

    /// The launched game's overrides from the pinned host's library as cached for the profile
    /// this plan plays as.
    fn cached_overrides(&self) -> Option<GameOverrides> {
        crate::library_cache::overrides(
            self.host.pin()?,
            self.profile.as_deref(),
            self.launch.as_deref()?,
        )
    }

    /// Play as `profile` instead of the saved pick, with the overrides cached for it.
    pub fn play_as(&mut self, profile: Option<String>) {
        self.profile = profile;
        self.overrides = self.cached_overrides();
    }

    /// Plan for a host the front-end already holds as values, not a stored [`KnownHost`].
    /// Resolves settings, preset, and clipboard through the same helpers as
    /// [`ConnectPlan::for_host`]. Hand-building the struct is a trap: [`spawn_session`]
    /// writes `settings` into `--resolved-spec`, and a spec-mode session reads no stores,
    /// so `..Settings::default()` silently streams at every default.
    pub fn for_target(
        host: HostTarget,
        launch: Option<String>,
        one_off_preset: Option<String>,
    ) -> ConnectPlan {
        let known = KnownHosts::load();
        // First connect off an advert: no record. Default = no binding, no clipboard. A
        // pin names only its own record, never the other OS saved at this address.
        let fallback = KnownHost::default();
        let stored = known
            .resolve(host.asked(), &host.addr, host.port)
            .unwrap_or(&fallback);
        let mut plan = ConnectPlan::resolve(
            stored,
            launch.as_deref(),
            one_off_preset.as_deref(),
            &PresetsFile::load(),
            &Settings::load(),
        );
        // Caller's target wins: its fingerprint may be TOFU (not yet stored), and `wake`
        // must follow this MAC, not the record's. A typed address of a host with an invite
        // still joins it.
        let mut host = host;
        host.invite = host.invite.or_else(|| stored.invite.clone());
        plan.wake = plan.settings.auto_wake && !host.mac.is_empty() && host.invite.is_none();
        plan.host = host;
        plan.overrides = plan.cached_overrides();
        plan
    }

    /// The plan one dial of a [`Connect`] runs, pinned to its pin:
    /// [`ConnectPlan::for_target`] with the request's title and one-off preset, and the dial's
    /// answer for who plays in place of the saved pick. A shell runs the wake around its dial
    /// and prompts for a locked profile's password itself, so the plan's own wake is off.
    ///
    /// `None` for this device's own host ([`crate::trust::local::is_this_device`], by the pin
    /// dialed): it is played on, never streamed.
    pub fn for_dial(dial: &DialSpec) -> Option<ConnectPlan> {
        Self::for_dial_unless(dial, crate::trust::local::is_this_device)
    }

    /// [`ConnectPlan::for_dial`], with `here` saying whether a pin is this device's own host.
    fn for_dial_unless(dial: &DialSpec, here: impl Fn(&str) -> bool) -> Option<ConnectPlan> {
        let (req, host) = (&dial.req, dial.req.host.dialing(&dial.fp_hex));
        if host.pin().is_some_and(here) {
            return None;
        }
        let mut plan = Self::for_target(host, req.launch.clone(), req.preset.clone());
        plan.wake = false;
        plan.tofu = dial.tofu;
        plan.prompts_unlock = true;
        plan.controller = req.controller;
        if let Some(profile) = &dial.who.profile {
            plan.play_as(profile.clone());
        }
        Some(plan)
    }

    /// Same plan from stores the caller already holds — no disk, no clock, no
    /// environment, so no game overrides: the callers that read disk add those. Precedence
    /// is `trust::resolve_preset`'s, called rather than restated: this path and
    /// [`crate::settings::effective_settings`] must not be able to disagree about which preset a
    /// launch gets.
    pub fn resolve(
        host: &KnownHost,
        launch: Option<&str>,
        one_off_preset: Option<&str>,
        catalog: &PresetsFile,
        base: &Settings,
    ) -> ConnectPlan {
        let preset = crate::trust::resolve_preset(
            catalog,
            host.preset_id.as_deref(),
            launch.and_then(|game| host.preset_for_game(game)),
            one_off_preset,
        );
        let settings = match &preset {
            Some(p) => p.overrides.apply(base),
            None => base.clone(),
        };
        ConnectPlan {
            host: HostTarget::from(host),
            launch: launch.map(str::to_string),
            profile: host.profile.as_ref().map(|p| p.id.clone()),
            preset,
            preset_override: one_off_preset.map(str::to_string),
            wake: settings.auto_wake && !host.mac.is_empty() && host.invite.is_none(),
            settings,
            overrides: None,
            connect_timeout_secs: None,
            tofu: false,
            clipboard: host.clipboard_sync,
            prompts_unlock: false,
            controller: false,
        }
    }

    /// Spec for a first-party spawner so the session performs no store reads.
    pub fn spec(&self, clipboard: bool) -> ResolvedSpec {
        ResolvedSpec::new(
            self.settings.clone(),
            clipboard,
            self.preset.as_ref().map(|p| p.name.clone()),
            self.preset.as_ref().map(|p| p.id.clone()),
            self.overrides.clone(),
        )
    }

    /// Session argv for this plan, assembled once so shells cannot spawn different sessions.
    /// Every value rides in its flag's element (`--flag=value`), so no value reads as a flag.
    /// A host with an invite is named by its pin and its label: the session reads the invite
    /// from its stdin ([`Secrets`]) or from the saved host, and any process can read an argv.
    pub fn session_args(&self) -> Vec<String> {
        let mut args = vec![match self.host.invite {
            Some(_) => format!("--host-label={}", self.host.name),
            None => format!(
                "--connect={}",
                punktfunk_core::client::join_host_port(&self.host.addr, self.host.port)
            ),
        }];
        if let Some(fp) = self.host.pin() {
            args.push(format!("--fp={fp}"));
        }
        // Read only for a host with no record, as one trusted on first use has none yet.
        if let Some(pq) = &self.host.pq {
            args.push(format!("--pq={}", crate::trust::hex(pq)));
        }
        if let Some(launch) = &self.launch {
            args.push(format!("--launch={launch}"));
        }
        if let Some(profile) = &self.profile {
            args.push(format!("--as={profile}"));
        }
        // Only a one-off rides the flag. Without it the session resolves the host binding
        // through the same helper this plan used.
        if let Some(preset) = &self.preset_override {
            args.push(format!("--preset={preset}"));
        }
        if let Some(secs) = self.connect_timeout_secs {
            args.push(format!("--connect-timeout={secs}"));
        }
        if self.settings.fullscreen_on_stream || self.settings.fullscreen_always() {
            args.push("--fullscreen".into());
        }
        if self.prompts_unlock {
            args.push(PROMPTS_UNLOCK_ARG.into());
        }
        if self.controller {
            args.push(CONTROLLER_ARG.into());
        }
        // No `--window-pos`: Wayland compositors own placement, so the flag is a silent
        // no-op from GTK/CLI. Windows appends its own. An X11-only special case is drift.
        args
    }

    /// Pump parameters for this plan. Device probes stay off it: the plan is
    /// what a shell serialises, and it must not carry a device handle.
    ///
    /// The pin is the parsed form of [`HostTarget::pin`]. An unset
    /// [`Self::connect_timeout_secs`] is [`DEFAULT_CONNECT_TIMEOUT_SECS`].
    pub fn session_params(&self, pin: [u8; 32], probes: Probes) -> SessionParams {
        self.spec(self.clipboard).session_params(
            Dial {
                host: self.host.addr.clone(),
                port: self.host.port,
                pin,
                advert_pq: self.host.pq,
                launch: self.launch.clone(),
                profile: self.profile.clone(),
                connect_timeout: Duration::from_secs(
                    self.connect_timeout_secs
                        .unwrap_or(DEFAULT_CONNECT_TIMEOUT_SECS),
                ),
            },
            probes,
        )
    }
}

/// What a URL turned into. Unknown host = prompt, never connect; unimplemented
/// route = notice, never a silent no-op.
#[derive(Clone, Debug, PartialEq)]
pub enum PlanOutcome {
    Connect(Box<ConnectPlan>),
    /// Same plan, but the link named the host by a guessable label, address, or `host=`.
    /// `x-scheme-handler/punktfunk` lets any page emit that, so the front-end asks first.
    /// Not [`PlanOutcome::ConfirmUnknown`]: this host is saved and pinned; pairing would
    /// drop the pin.
    ConfirmConnect(Box<ConnectPlan>),
    /// No local record. Front-end shows the confirmation sheet; pairing/TOFU proceeds
    /// under the user.
    ConfirmUnknown(Box<UnknownHost>),
    Unsupported(Route),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownHost {
    pub addr: String,
    pub port: u16,
    /// Label the link claimed. Shown as claimed, never trusted.
    pub name: Option<String>,
    /// Fingerprint the link expects. Pre-fills the sheet so the first connect is
    /// verified, not blind TOFU.
    pub fp: Option<String>,
    /// The ML-DSA-87 fingerprint the link expects. A request for access holds the host to it.
    pub pq: Option<String>,
    pub launch: Option<String>,
    pub preset: Option<String>,
    /// The link's `as=`, as typed. It rides the pairing detour into the connect.
    pub profile: Option<String>,
}

/// Why a link cannot become a plan. Each is a notice, never a degraded connect
/// (`design/client-deep-links.md`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    AmbiguousHost(String),
    UnresolvableHost(String),
    PinConflict {
        host: String,
    },
    UnknownPreset(String),
    AmbiguousPreset(String),
    /// A browse link names no saved host: a shelf is only a saved host's.
    HostNotSaved,
}

impl PlanError {
    /// Notice text. Names the reference that failed — "it didn't work" on a
    /// shortcut is unactionable.
    pub fn message(&self) -> String {
        match self {
            PlanError::AmbiguousHost(r) => pf_l10n::client::link_ambiguous_host(r),
            PlanError::UnresolvableHost(r) => pf_l10n::client::link_unknown_host(r),
            PlanError::PinConflict { host } => pf_l10n::client::link_pin_conflict(host),
            PlanError::UnknownPreset(p) => pf_l10n::client::link_unknown_preset(p),
            PlanError::AmbiguousPreset(p) => pf_l10n::client::link_ambiguous_preset(p),
            PlanError::HostNotSaved => pf_l10n::client::link_host_not_saved().into(),
        }
    }
}

/// Plan from a `punktfunk://` link against this device's stores. Shared URL-router
/// half (`design/client-architecture-split.md`): no pairing, no silent trust, no
/// dial on a guessable reference — only the stable record id yields
/// [`PlanOutcome::Connect`]; a name or address yields [`PlanOutcome::ConfirmConnect`].
///
/// Preempting a live session stays with the caller: only the front-end knows
/// whether a session is running, and "focus it" / "end that one first" is UI.
pub fn plan_from_link(
    link: &DeepLink,
    known: &KnownHosts,
    catalog: &PresetsFile,
    base: &Settings,
) -> Result<PlanOutcome, PlanError> {
    if link.route != Route::Connect {
        return Ok(PlanOutcome::Unsupported(link.route));
    }
    // Preset first: a link that cannot honor its preset must refuse rather than
    // stream with the wrong settings.
    if let Some(reference) = &link.preset {
        match catalog.resolve(reference) {
            (Some(_), _) => {}
            (_, Resolution::Ambiguous) => {
                return Err(PlanError::AmbiguousPreset(reference.clone()))
            }
            _ => return Err(PlanError::UnknownPreset(reference.clone())),
        }
    }
    let resolution = crate::deeplink::resolve_host(link, known);
    let confirm = matches!(resolution, HostResolution::Confirm(_));
    match resolution {
        HostResolution::Known(i) | HostResolution::Confirm(i) => {
            let host = &known.hosts[i];
            if link.pin_conflict(host) {
                return Err(PlanError::PinConflict {
                    host: host.name.clone(),
                });
            }
            let mut plan = ConnectPlan::resolve(
                host,
                link.launch.as_deref(),
                link.preset.as_deref(),
                catalog,
                base,
            );
            plan.overrides = plan.cached_overrides();
            // Known but never pinned: the session refuses without a pin. Hand back as
            // ConfirmUnknown so the front-end runs its trust flow.
            if plan.host.pin().is_none() {
                return Ok(PlanOutcome::ConfirmUnknown(Box::new(UnknownHost {
                    addr: plan.host.addr,
                    port: plan.host.port,
                    name: Some(plan.host.name),
                    fp: link.fp.clone(),
                    pq: link.pq.clone(),
                    launch: link.launch.clone(),
                    preset: link.preset.clone(),
                    profile: link.as_profile.clone(),
                })));
            }
            if plan.host.name.is_empty() {
                // Address-only record has no label. The link's claimed name is fine for
                // a window title; it names nothing that is trusted.
                plan.host.name = link.name.clone().unwrap_or_else(|| plan.host.addr.clone());
            }
            // As typed: an id or a name. The front-end resolves a name against the box's list.
            if let Some(profile) = &link.as_profile {
                plan.play_as(Some(profile.clone()));
            }
            Ok(if confirm {
                PlanOutcome::ConfirmConnect(Box::new(plan))
            } else {
                PlanOutcome::Connect(Box::new(plan))
            })
        }
        HostResolution::Unknown {
            addr,
            port,
            name,
            fp,
        } => Ok(PlanOutcome::ConfirmUnknown(Box::new(UnknownHost {
            addr,
            port,
            name,
            fp,
            pq: link.pq.clone(),
            launch: link.launch.clone(),
            preset: link.preset.clone(),
            profile: link.as_profile.clone(),
        }))),
        HostResolution::Ambiguous => Err(PlanError::AmbiguousHost(link.host_ref.clone())),
        HostResolution::Unresolvable => Err(PlanError::UnresolvableHost(link.host_ref.clone())),
    }
}

/// What a link opens in a shell. A link never pairs and never trusts on its own, and only a
/// pinned host named by its record id dials without a person's yes. Whether a session already
/// holds the host stays the shell's to say.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkStep {
    /// Start `req`'s connect with its host read as asleep on `wake`. `confirm` holds the body
    /// of the prompt a person answers first: the link named the host by something guessable.
    Connect {
        req: ConnectRequest,
        wake: bool,
        confirm: Option<String>,
    },
    /// An unknown or unpinned host: the PIN ceremony under the player's eyes, then `req`.
    Pair(ConnectRequest),
    /// This saved host's shelf. A shelf dials nothing, so a guessable name needs no prompt.
    Browse(HostTarget),
    /// An invite, for a host that need not be saved: the join screen names the host and the
    /// invite's server, and `req` connects once the person agrees.
    Join(ConnectRequest),
    Unsupported(Route),
}

/// The step a shell takes for `link`: [`plan_from_link`] as a request, and the invite and browse
/// routes. A link's `preset=` is a one-off: it shapes this connect and rebinds nothing. A host
/// joined through an invite has no shelf to browse.
pub fn link_step(
    link: &DeepLink,
    known: &KnownHosts,
    catalog: &PresetsFile,
    base: &Settings,
) -> Result<LinkStep, PlanError> {
    if let Some(host) = HostTarget::invited(link, known) {
        return Ok(LinkStep::Join(ConnectRequest {
            host,
            from_link: true,
            ..ConnectRequest::default()
        }));
    }
    if link.route == Route::Browse {
        return match crate::deeplink::resolve_host(link, known) {
            HostResolution::Known(i) | HostResolution::Confirm(i)
                if known.hosts[i].invite.is_some() =>
            {
                Ok(LinkStep::Unsupported(Route::Browse))
            }
            HostResolution::Known(i) | HostResolution::Confirm(i) => {
                Ok(LinkStep::Browse(HostTarget::from(&known.hosts[i])))
            }
            _ => Err(PlanError::HostNotSaved),
        };
    }
    let connect = |plan: ConnectPlan, confirm: bool| LinkStep::Connect {
        confirm: confirm.then(|| link_prompt(&plan)),
        wake: plan.wake,
        req: ConnectRequest {
            host: plan.host,
            launch: plan.launch,
            preset: plan.preset_override,
            profile: link.as_profile.clone(),
            // A pairing on its way, as after a refused fingerprint, continues into the connect.
            from_link: true,
            ..ConnectRequest::default()
        },
    };
    Ok(match plan_from_link(link, known, catalog, base)? {
        PlanOutcome::Connect(plan) => connect(*plan, false),
        PlanOutcome::ConfirmConnect(plan) => connect(*plan, true),
        PlanOutcome::ConfirmUnknown(u) => LinkStep::Pair(ConnectRequest {
            host: HostTarget::claimed(&u),
            launch: u.launch,
            preset: u.preset,
            profile: u.profile,
            from_link: true,
            ..ConnectRequest::default()
        }),
        PlanOutcome::Unsupported(route) => LinkStep::Unsupported(route),
    })
}

/// The body of the prompt for a link that names a pinned host by its label or address. It
/// names the host and the title, which tells a player's own shortcut from a link a web page
/// handed them, and what the host set for that title.
fn link_prompt(plan: &ConnectPlan) -> String {
    let mut s = pf_l10n::client::link_confirm_asks(&plan.host.name, &plan.host.addr);
    if let Some(id) = &plan.launch {
        s.push_str("\n\n");
        s.push_str(&pf_l10n::client::link_confirm_launch(id));
    }
    if let Some(line) = plan.overrides.as_ref().and_then(crate::library::host_line) {
        s.push_str("\n\n");
        s.push_str(&line);
    }
    s.push_str("\n\n");
    s.push_str(pf_l10n::client::link_confirm_guessable());
    s
}

/// Where a link's or a bare launch's connect goes once its host is settled.
#[derive(Clone, Debug, PartialEq)]
pub enum Opens {
    /// This device's own host is played on, never streamed: its shelf, which plays the
    /// request's title. A shelf of this device pins no preset.
    Shelf(ConnectRequest),
    Connect(ConnectRequest),
}

/// Whether `req` opens this device's own shelf or dials. Blocks for the loopback look, so a
/// shell calls it off its UI thread.
pub fn opens(req: ConnectRequest) -> Opens {
    opens_where(req, |port, fp| {
        crate::trust::local::look_once(port, fp);
        crate::trust::local::is_this_device(fp)
    })
}

/// [`opens`], with `here` saying whether a pin at a port is this device's own host. A host
/// with no pin is never asked.
fn opens_where(req: ConnectRequest, here: impl FnOnce(u16, &str) -> bool) -> Opens {
    match req.host.pin().is_some_and(|fp| here(req.host.port, fp)) {
        true => Opens::Shelf(ConnectRequest {
            preset: None,
            ..req
        }),
        false => Opens::Connect(req),
    }
}

/// Wake `host` and wait for it on this thread ([`wake_and_wait_with`]), with this client's own
/// browse for its adverts and the host's saved record, each probe as long as a presence sweep's.
/// `each` sees every tick before its packet goes out and returns `false` to stop.
///
/// [`wake_and_wait_with`]: crate::connect::wake_and_wait_with
pub fn wake_and_wait(host: &HostTarget, each: impl FnMut(&WakeTick) -> bool) -> Woken {
    use crate::{connect::wake_and_wait_with, trust::PROBE_TIMEOUT};
    let mut adverts = crate::discovery::AdvertWatch::start();
    let advert = || adverts.poll(host.pin(), &host.addr, host.port);
    wake_and_wait_with(host, host.record().as_ref(), PROBE_TIMEOUT, advert, each)
}

/// Everything a session needs, resolved by the caller — what `--resolved-spec`
/// carries (`design/client-architecture-split.md`).
///
/// The session is a renderer: given this, it performs no store reads. A hand-run
/// `punktfunk-session --connect` with no spec still resolves through the same
/// helper (`effective_settings`), so the two modes cannot drift.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResolvedSpec {
    pub settings: Settings,
    /// Per-host trust decision, resolved by the spawner — not re-looked-up here.
    pub clipboard: bool,
    /// Preset name for the stats overlay. `None` = the global defaults.
    #[serde(default, alias = "profile", skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// The preset's stable id, which the dial names to the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_id: Option<String>,
    /// What the host set for the launched game. Its HDR and pad are already in `settings`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<GameOverrides>,
}

impl ResolvedSpec {
    /// A spec over resolved `settings`. The host's HDR and pad replace the device's here,
    /// before any probe in the session reads them; an older session that ignores
    /// `overrides` still streams them.
    pub fn new(
        mut settings: Settings,
        clipboard: bool,
        preset: Option<String>,
        preset_id: Option<String>,
        overrides: Option<GameOverrides>,
    ) -> ResolvedSpec {
        if let Some(o) = &overrides {
            settings.apply_game_overrides(o);
        }
        ResolvedSpec {
            settings,
            clipboard,
            preset,
            preset_id,
            overrides,
        }
    }

    /// Write the spec somewhere the child can read, returning the path. A file, not
    /// a pipe: the session already takes a path, and a crashed spawner leaves
    /// something inspectable.
    ///
    /// CSPRNG name, `create_new` + 0600. On Linux this is `$XDG_RUNTIME_DIR`
    /// (per-user 0700), not shared `/tmp` — a predictable `punktfunk-spec-<pid>-<n>`
    /// name lets another local user pre-create the path as a symlink or swap the
    /// spec before the child reads it. A collision fails the exclusive create;
    /// the caller already falls back to letting the child resolve for itself.
    pub fn write_temp(&self) -> std::io::Result<std::path::PathBuf> {
        let json = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        #[cfg(target_os = "linux")]
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        // Windows %TEMP% and macOS $TMPDIR are already per-user private directories.
        #[cfg(not(target_os = "linux"))]
        let dir = std::env::temp_dir();
        let path = dir.join(format!(
            "punktfunk-spec-{:032x}.json",
            u128::from_le_bytes(rand::random::<[u8; 16]>())
        ));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        use std::io::Write as _;
        opts.open(&path)?.write_all(&json)?;
        Ok(path)
    }

    pub fn read(path: &std::path::Path) -> std::io::Result<ResolvedSpec> {
        let text = std::fs::read_to_string(path)?;
        serde_json::from_str(&text)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    /// Pump parameters for a direct connect. Same fill as
    /// [`ConnectPlan::session_params`]. Host, pin, launch, and timeout come from
    /// the command line; this spec already holds settings, clipboard, preset and overrides.
    pub fn session_params(&self, dial: Dial, probes: Probes) -> SessionParams {
        SessionParams::from_plan(
            &self.settings,
            self.clipboard,
            self.preset.clone(),
            self.preset_id.clone(),
            self.overrides.as_ref(),
            dial,
            probes,
        )
    }
}

/// One event from the session child's stdout contract ([`SessionLine`]), then EOF and an
/// exit code. Parsed once so shells cannot disagree about what "ready" or "trust rejected"
/// means.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionEvent {
    /// First frame presented — the stream is up.
    Ready,
    /// `{"awaiting_approval":{"code":…}}`: the host parked the dial for its operator, who sees
    /// this code beside the request. Empty from a session that names none.
    AwaitingApproval(String),
    /// `{"start":{"stage":…,"percent":…}}`: what the host waits on before the first picture
    /// ([`crate::connect::start_line`]).
    Start(punktfunk_core::quic::StartStatus),
    /// One `stats` window, once a second.
    Stats(Box<punktfunk_core::hud::StatsSnapshot>),
    /// `{"state":{"mute":…}}`: whether the host's sound is off on this device. A pad session
    /// sends it only toward a host that can send its sound, so a shell shows its switch on one.
    Muted(bool),
    Error(SessionError),
    Ended(String),
    /// The host's invite let this device in: the token for the next join, and the host's name.
    /// The SPAWNER saves the host, as it saves the window.
    Joined(Joined),
    /// Session window logical size under match-window. The SPAWNER persists it:
    /// a renderer that load-modify-saves settings would be a concurrent writer for a
    /// value only the parent needs.
    Window {
        w: u32,
        h: u32,
    },
    /// EOF: the child is gone. `-1` = killed by a signal.
    Exited(i32),
}

/// Parse one stdout line of the session contract: `{"name":{…}}`, whose one key names the
/// event. `None` for a name this build does not read, a body without what its event needs,
/// and stray output.
pub fn parse_session_line(line: &str) -> Option<SessionEvent> {
    fn text<'a>(body: &'a serde_json::Value, key: &str) -> Option<&'a str> {
        body.get(key).and_then(|v| v.as_str())
    }
    fn number(body: &serde_json::Value, key: &str) -> Option<u64> {
        body.get(key).and_then(|v| v.as_u64())
    }
    let serde_json::Value::Object(message) = serde_json::from_str(line).ok()? else {
        return None;
    };
    if message.len() != 1 {
        return None;
    }
    let (name, body) = message.into_iter().next()?;
    match name.as_str() {
        "ready" => Some(SessionEvent::Ready),
        "awaiting_approval" => {
            let code = text(&body, "code").unwrap_or_default();
            Some(SessionEvent::AwaitingApproval(code.to_string()))
        }
        "start" => {
            use punktfunk_core::quic::{StartStage, StartStatus};
            let stage = number(&body, "stage").and_then(|s| u8::try_from(s).ok());
            Some(SessionEvent::Start(StartStatus {
                stage: StartStage::from_u8(stage?),
                percent: number(&body, "percent")
                    .and_then(|p| u8::try_from(p).ok())
                    .filter(|p| *p <= 100),
            }))
        }
        "stats" => serde_json::from_value(body)
            .ok()
            .map(|s| SessionEvent::Stats(Box::new(s))),
        "state" => Some(SessionEvent::Muted(body.get("mute")?.as_bool()?)),
        "error" => Some(SessionEvent::Error(SessionError {
            msg: text(&body, "message")?.to_string(),
            trust_rejected: body.get("trust_rejected").and_then(|t| t.as_bool()) == Some(true),
            refused: text(&body, "refused")
                .and_then(punktfunk_core::reject::RejectReason::from_token),
            invite: text(&body, "invite").and_then(InviteError::from_token),
        })),
        "joined" => Some(SessionEvent::Joined(Joined {
            rejoin: serde_json::from_value(body.get("rejoin")?.clone()).ok()?,
            host_name: text(&body, "host_name")?.to_string(),
        })),
        "ended" => Some(SessionEvent::Ended(text(&body, "message")?.to_string())),
        // Half a size is no event: persisting it is worse than ignoring it.
        "window" => {
            let dim = |key| number(&body, key).map(|n| n as u32);
            Some(SessionEvent::Window {
                w: dim("w")?,
                h: dim("h")?,
            })
        }
        _ => None,
    }
}

/// The session's exit codes, beside its stdout lines. 0 is a clean end.
pub mod exit {
    pub const CONNECT_FAILED: u8 = 2;
    /// No pin, the pin no longer matches, or pairing is required.
    pub const TRUST_REJECTED: u8 = 3;
    /// The stream window or the console did not start.
    pub const RENDERER_FAILED: u8 = 4;
}

/// Session flag: read one profile unlock from stdin before dialing ([`read_unlock`]).
pub const UNLOCK_STDIN_ARG: &str = "--unlock-stdin";
/// Session flag: read the host's invite from stdin before dialing, ahead of an unlock.
pub const INVITE_STDIN_ARG: &str = "--invite-stdin";
/// Session flag: the spawning shell asks for a profile's password, so the dial offers it.
pub const PROMPTS_UNLOCK_ARG: &str = "--prompts-unlock";
/// Session flag: the display name of the profile `--as` names, for the window title.
pub const PROFILE_NAME_ARG: &str = "--as-name";
/// Session flag: a pad session, with no window and no picture.
pub const CONTROLLER_ARG: &str = "--controller";
/// Longest unlock frame on the session's stdin.
pub const UNLOCK_STDIN_MAX: usize = 4096;
/// Longest invite on the session's stdin. Its server name is the one part without a fixed size.
const INVITE_STDIN_MAX: usize = 2048;

/// What a session reads from its stdin before it dials. Neither secret ever goes on its command
/// line or in its environment, which other processes can read.
#[derive(Default)]
pub struct Secrets {
    unlock: Option<ProfileUnlock>,
    /// The host the session joins, with its invite.
    join: Option<HostTarget>,
    /// The pipe stays open behind the secrets for the lines of [`crate::session_control`].
    control: bool,
}

impl Secrets {
    /// `plan`'s invite, if its host has one, and the dial's unlock. A pad session has no window
    /// to close, so its pipe stays open for control lines, and closing the pipe ends it.
    pub fn of(plan: &ConnectPlan, unlock: Option<ProfileUnlock>) -> Secrets {
        let join = plan.host.invite.is_some().then(|| plan.host.clone());
        Secrets {
            unlock,
            join,
            control: plan.controller,
        }
    }

    /// The console's: no secret, and a pipe that stays open for `yield` and `quit`.
    pub fn console() -> Secrets {
        Secrets {
            control: true,
            ..Secrets::default()
        }
    }

    /// The flags that tell the session what to read, empty when its stdin holds nothing.
    fn args(&self) -> impl Iterator<Item = &'static str> {
        let invite = self.join.as_ref().map(|_| INVITE_STDIN_ARG);
        let unlock = self.unlock.as_ref().map(|_| UNLOCK_STDIN_ARG);
        let control = self.control.then_some(crate::session_control::STDIN_ARG);
        [invite, unlock, control].into_iter().flatten()
    }

    /// Write the secrets in the order [`read_secrets`] takes them.
    fn write(self, to: &mut impl std::io::Write) -> std::io::Result<()> {
        if let Some(invite) = self.join.and_then(|h| h.invite) {
            let json = serde_json::to_vec(&invite)?;
            to.write_all(&(json.len() as u32).to_le_bytes())?;
            to.write_all(&json)?;
        }
        match self.unlock {
            Some(unlock) => write_unlock(to, unlock),
            None => to.flush(),
        }
    }
}

/// The secrets [`Secrets`] sent, as the flags name them, then EOF. With `control` the pipe goes
/// on behind them, and what follows stays unread: each secret is read by its length. Anything
/// else is an error, which carries no byte of either.
pub fn read_secrets(
    mut from: impl std::io::Read,
    invite: bool,
    unlock: bool,
    control: bool,
) -> std::io::Result<(Option<HostInvite>, Option<ProfileUnlock>)> {
    let bad = |what| std::io::Error::new(std::io::ErrorKind::InvalidData, what);
    let invite = match invite {
        false => None,
        true => {
            let mut len = [0u8; 4];
            from.read_exact(&mut len)?;
            let len = u32::from_le_bytes(len) as usize;
            if len > INVITE_STDIN_MAX {
                return Err(bad("invite over its bound"));
            }
            let mut json = Zeroizing::new(vec![0u8; len]);
            from.read_exact(&mut json)?;
            Some(serde_json::from_slice(&json).map_err(|_| bad("bad invite"))?)
        }
    };
    let unlock = match unlock {
        true => Some(read_unlock(&mut from)?),
        false => None,
    };
    if !control && from.read(&mut [0u8; 1])? != 0 {
        return Err(bad("more on stdin than the flags name"));
    }
    Ok((invite, unlock))
}

/// [`read_secrets`] on this process's stdin, past std's buffer, which is never wiped. Reads
/// nothing when it has no secret to read. Call it before anything reads `std::io::stdin()`,
/// whose buffer would take the secrets.
pub fn read_secrets_from_stdin(
    invite: bool,
    unlock: bool,
    control: bool,
) -> std::io::Result<(Option<HostInvite>, Option<ProfileUnlock>)> {
    if !invite && !unlock {
        return Ok((None, None));
    }
    #[cfg(unix)]
    let raw = std::os::fd::AsFd::as_fd(&std::io::stdin()).try_clone_to_owned()?;
    #[cfg(windows)]
    let raw = std::os::windows::io::AsHandle::as_handle(&std::io::stdin()).try_clone_to_owned()?;
    read_secrets(std::fs::File::from(raw), invite, unlock, control)
}

/// Write `unlock` to a session's stdin as `len u32 LE ‖ ProfileUnlock frame`. Every copy made
/// here wipes.
fn write_unlock(to: &mut impl std::io::Write, unlock: ProfileUnlock) -> std::io::Result<()> {
    let frame = unlock.encode();
    drop(unlock);
    to.write_all(&(frame.len() as u32).to_le_bytes())?;
    to.write_all(&frame)?;
    to.flush()
}

/// The one unlock [`write_unlock`] sent: a length of at most [`UNLOCK_STDIN_MAX`], then one
/// whole `ProfileUnlock` frame inside the wire's bounds. Anything else is `InvalidData`, and no
/// error carries a byte of the frame.
fn read_unlock(from: &mut impl std::io::Read) -> std::io::Result<ProfileUnlock> {
    use punktfunk_core::quic::v2::{field, msg, registry};
    let bad = |what| std::io::Error::new(std::io::ErrorKind::InvalidData, what);
    let mut len = [0u8; 4];
    from.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > UNLOCK_STDIN_MAX {
        return Err(bad("unlock frame over its bound"));
    }
    let mut frame = msg::Zeroizing::new(vec![0u8; len]);
    from.read_exact(&mut frame)?;
    match field::split_frame(&frame, registry::max_body) {
        Ok(Some((ty, body, n))) if n == frame.len() => {
            msg::decode::<msg::ProfileUnlock>(ty, body).map_err(|_| bad("bad unlock frame"))
        }
        _ => Err(bad("bad unlock frame")),
    }
}

/// One line the session writes on stdout, each `{"name":{…}}`: the one key names the event
/// and its body is an object, so a body can gain fields. [`parse_session_line`] reads each
/// back. A reader skips a name or a field it does not know.
pub enum SessionLine<'a> {
    /// The first line: this build's version and the commands it reads on stdin
    /// ([`crate::session_control::COMMANDS`]), none while the channel is off.
    Hello {
        version: &'a str,
        commands: &'a [&'a str],
    },
    Ready,
    /// The code the host's operator sees beside this device's request.
    AwaitingApproval(&'a str),
    Start(punktfunk_core::quic::StartStatus),
    /// `trust_rejected: None` leaves the field out, which readers take as `false`.
    Error {
        msg: &'a str,
        trust_rejected: Option<bool>,
        refused: Option<punktfunk_core::reject::RejectReason>,
    },
    /// An [`SessionLine::Error`] of a join. `why` is its own field, for the store and a program.
    JoinFailed {
        msg: &'a str,
        why: InviteError,
    },
    Joined(&'a Joined),
    Ended(&'a str),
    Window {
        w: u32,
        h: u32,
    },
    /// One window's figures, once a second.
    Stats(&'a punktfunk_core::hud::StatsSnapshot),
    /// What the stdin commands set, as it is now.
    State(&'a crate::session_control::State),
    /// The answer to a stdin line the session did not apply.
    Rejected(&'a crate::session_control::Rejected),
}

impl SessionLine<'_> {
    fn render(&self) -> String {
        use serde_json::json;
        // A body written by its type keeps its fields in their order; `json!` sorts them.
        fn line(name: &str, body: &impl Serialize) -> String {
            let body = serde_json::to_string(body).unwrap_or_else(|_| "{}".into());
            format!(r#"{{"{name}":{body}}}"#)
        }
        #[derive(Serialize)]
        struct Hello<'a> {
            version: &'a str,
            commands: &'a [&'a str],
        }
        #[derive(Serialize)]
        struct Failure<'a> {
            message: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            trust_rejected: Option<bool>,
            #[serde(skip_serializing_if = "Option::is_none")]
            refused: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            invite: Option<&'a str>,
        }
        match *self {
            SessionLine::Hello { version, commands } => line("hello", &Hello { version, commands }),
            SessionLine::Ready => line("ready", &json!({})),
            SessionLine::AwaitingApproval(code) => {
                line("awaiting_approval", &json!({ "code": code }))
            }
            SessionLine::Start(s) => {
                let body = json!({ "stage": s.stage as u8, "percent": s.percent });
                line("start", &body)
            }
            SessionLine::Error {
                msg,
                trust_rejected,
                refused,
            } => {
                let body = Failure {
                    message: msg,
                    trust_rejected,
                    refused: refused.map(|r| r.as_str()),
                    invite: None,
                };
                line("error", &body)
            }
            SessionLine::JoinFailed { msg, why } => {
                let body = Failure {
                    message: msg,
                    trust_rejected: None,
                    refused: None,
                    invite: Some(why.as_str()),
                };
                line("error", &body)
            }
            SessionLine::Joined(j) => line(
                "joined",
                &json!({ "rejoin": j.rejoin, "host_name": j.host_name }),
            ),
            SessionLine::Ended(msg) => line("ended", &json!({ "message": msg })),
            SessionLine::Window { w, h } => format!(r#"{{"window":{{"w":{w},"h":{h}}}}}"#),
            SessionLine::Stats(snap) => line("stats", snap),
            SessionLine::State(state) => line("state", state),
            SessionLine::Rejected(rejected) => line("rejected", rejected),
        }
    }
}

/// Write one contract line to stdout. Not `println!`: it panics on EPIPE, and the shell
/// can exit mid-stream. Status nobody is left to read costs nothing to lose.
pub fn emit(line: SessionLine) {
    delivered(line);
}

/// [`emit`] for a line that must not get lost: `false` when nobody is left to read it.
pub fn delivered(line: SessionLine) -> bool {
    use std::io::Write as _;
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", line.render())
        .and_then(|()| out.flush())
        .is_ok()
}

/// Persist a window size the session reported. The spawner's job, not the
/// renderer's — and only on a real change, so a session that never resizes
/// never touches the file.
pub fn persist_window_size(w: u32, h: u32) {
    Settings::update(|s| {
        let changed = (s.last_window_w, s.last_window_h) != (w, h);
        (s.last_window_w, s.last_window_h) = (w, h);
        changed
    });
}

/// Forget the record `pick` names in the store as it is under the lock, and save. Once
/// saved, what is keyed on the record goes too: its cached game catalog and action rows,
/// and a default-host pointer that a later re-pair of another box would otherwise inherit.
/// `None`: `pick` named nothing, and nothing was written.
pub fn forget_host(
    pick: impl FnOnce(&KnownHosts) -> Option<usize>,
) -> anyhow::Result<Option<KnownHost>> {
    let gone = KnownHosts::update_if(|known| pick(known).map(|i| known.hosts.remove(i)))?;
    if let Some(gone) = &gone {
        drop_keyed(&gone.fp_hex, gone.id.as_deref());
    }
    Ok(gone)
}

/// Unpair the record `pick` names and keep it: it has to be paired again before it
/// connects. Once saved, what was keyed on its pin goes as on a forget, and so does a
/// default pointing at it: an unpaired host is no landing. Returns the record as saved;
/// `None`: `pick` named nothing, and nothing was written.
pub fn unpair_host(
    pick: impl FnOnce(&KnownHosts) -> Option<usize>,
) -> anyhow::Result<Option<KnownHost>> {
    let unpaired = KnownHosts::update_if(|known| {
        let i = pick(known)?;
        let fp = known.hosts[i].unpair();
        Some((fp, known.hosts[i].clone()))
    })?;
    Ok(unpaired.map(|(fp, host)| {
        drop_keyed(&fp, host.id.as_deref());
        host
    }))
}

/// Drop what is keyed on a pin that left the store: the cached game catalog and action
/// rows under `fp_hex`, and a default-host pointer at record `id`.
fn drop_keyed(fp_hex: &str, id: Option<&str>) {
    crate::library_cache::forget(fp_hex);
    crate::host_actions::invalidate(fp_hex);
    Settings::update(|settings| crate::start::clear_default(settings, id));
}

/// Session binary: installed next to this executable, else `$PATH` (a dev run
/// out of `target/…` lands on the sibling).
pub fn session_binary() -> std::path::PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let sibling = exe.with_file_name(SESSION_BIN);
        if sibling.exists() {
            return sibling;
        }
    }
    SESSION_BIN.into()
}

/// The session binary as a command. Inside gamescope it carries gamescope's socket name as
/// `WAYLAND_DISPLAY` ([`crate::gamescope::foreign`]), which spares the session its restart.
pub fn session_process() -> Command {
    let mut cmd = Command::new(session_binary());
    if let Some(name) = crate::gamescope::foreign() {
        cmd.env("WAYLAND_DISPLAY", name);
    }
    cmd
}

#[cfg(windows)]
const SESSION_BIN: &str = "punktfunk-session.exe";
#[cfg(not(windows))]
const SESSION_BIN: &str = "punktfunk-session";

/// Records cancellation, and ends or steers the spawned session child. Cancellation remains
/// visible when it arrives before the child is armed or after an event is queued. A pad
/// session's control pipe is the child's `stdin`, so it closes with this process too.
#[derive(Clone, Debug, Default)]
pub struct CancelHandle {
    child: Arc<Mutex<Option<Child>>>,
    cancelled: Arc<AtomicBool>,
}

impl CancelHandle {
    pub fn kill(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }

    /// End the session the way its own window does, with a quit-close of the host: SIGTERM, or
    /// on Windows, which has none, `quit` and the end of the control pipe. A child still up
    /// after `grace` is killed. Windows kills a child without a control pipe at once.
    pub fn terminate(&self, grace: std::time::Duration) {
        let again = self.cancelled.swap(true, Ordering::SeqCst);
        let mut slot = self.child.lock().unwrap();
        let Some(child) = slot.as_mut() else { return };
        #[cfg(unix)]
        let asked = {
            // SAFETY: the lock is held, and the reaper takes the child out under it before
            // `wait`, so this pid is still our unreaped child and names no other process.
            unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
            true
        };
        #[cfg(not(unix))]
        let asked = child.stdin.take().is_some_and(|mut pipe| {
            use std::io::Write as _;
            let _ = pipe.write_all(b"\"quit\"\n");
            true
        });
        drop(slot);
        match (asked, again) {
            (true, _) => {
                let me = self.clone();
                let _ = std::thread::Builder::new()
                    .name("pf-session-term".into())
                    .spawn(move || {
                        std::thread::sleep(grace);
                        me.kill();
                    });
            }
            // The pipe went with an earlier call, whose grace still runs.
            (false, true) => {}
            (false, false) => self.kill(),
        }
    }

    /// Write one line of [`crate::session_control`] to the session, as `{"mute":false}`. An
    /// error when no child runs, or it was started without a control pipe.
    pub fn control(&self, line: &str) -> std::io::Result<()> {
        use std::io::Write as _;
        let mut slot = self.child.lock().unwrap();
        let pipe = slot.as_mut().and_then(|child| child.stdin.as_mut());
        let pipe = pipe.ok_or(std::io::ErrorKind::NotConnected)?;
        pipe.write_all(format!("{line}\n").as_bytes())
    }

    /// Turn the host's sound on this device off or on in a pad session, which answers with
    /// [`SessionEvent::Muted`]. A session that is gone answers with its exit alone.
    pub fn mute(&self, muted: bool) {
        if let Err(e) = self.control(&format!(r#"{{"mute":{muted}}}"#)) {
            tracing::warn!(error = %e, muted, "sound switch did not reach the session");
        }
    }

    /// Whether `other` names the same child: a spawn that replaced it has a handle of its own.
    pub fn is(&self, other: &CancelHandle) -> bool {
        Arc::ptr_eq(&self.child, &other.child)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Whether a child is spawned and not yet reaped.
    pub fn is_running(&self) -> bool {
        self.child.lock().unwrap().is_some()
    }
}

/// The link a shell got while its console had the screen, where the link's question would
/// stand behind the console's window. The console is asked to end, and the shell runs the link
/// once it has. It prints without the URL, which holds an invite's secret.
#[derive(Default)]
pub struct HeldLink(Option<(String, std::time::Instant)>);

impl HeldLink {
    /// A console that takes longer to leave stayed for its stream, and the link is dropped.
    const LEAVES_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

    /// Ask `console` for the screen and keep `url`. `false` when no console listens.
    pub fn hold(&mut self, console: &CancelHandle, url: &str) -> bool {
        let asked = console.control(r#""yield""#).is_ok();
        if asked {
            self.0 = Some((url.to_string(), std::time::Instant::now()));
        }
        asked
    }

    /// The console is gone: the link it left for.
    pub fn release(&mut self) -> Option<String> {
        let (url, at) = self.0.take()?;
        (at.elapsed() < Self::LEAVES_WITHIN).then_some(url)
    }
}

/// The session command for `plan`, and the `--resolved-spec` temp it names. Spec mode: the
/// child reads no stores and cannot disagree about a file either of us might write. A failed
/// write is not fatal — the child's compat path resolves the same values through the same helper.
pub fn session_command(plan: &ConnectPlan) -> (Command, Option<std::path::PathBuf>) {
    let mut cmd = session_process();
    let mut args = plan.session_args();
    let spec_path = match plan.spec(plan.clipboard).write_temp() {
        Ok(path) => {
            args.push(format!("--resolved-spec={}", path.to_string_lossy()));
            Some(path)
        }
        Err(e) => {
            tracing::warn!(error = %e, "couldn't write the resolved spec; the session will resolve for itself");
            None
        }
    };
    cmd.args(args);
    (cmd, spec_path)
}

/// The console command: `--browse` with the stdout contract on, so a shell reads its ready
/// and its exit as it reads a stream's. `until_no_pads` hands the desk back once the last
/// controller is gone.
pub fn browse_command(fullscreen: bool, until_no_pads: bool) -> Command {
    let mut cmd = session_process();
    cmd.args(["--browse", "--json-status"]);
    if fullscreen {
        cmd.arg("--fullscreen");
    }
    if until_no_pads {
        cmd.arg("--until-no-controller");
    }
    cmd
}

/// Whether Controller-optimized UI opens the console on this poll: on the first controller
/// and never on a later one, so a console the player quit stays closed until every
/// controller has gone and one comes back. Always opens it once, at launch.
pub fn console_opens(ui: GamepadUi, prev: usize, now: usize) -> bool {
    ui == GamepadUi::WithController && prev == 0 && now > 0
}

/// Spawns the session for `plan` and supervises it. See [`spawn_child`].
pub fn spawn_session(
    plan: &ConnectPlan,
    cancel: Option<CancelHandle>,
    on_event: impl FnMut(SessionEvent) + Send + 'static,
) -> Result<CancelHandle, String> {
    spawn_session_with_unlock(plan, cancel, None, on_event)
}

/// [`spawn_session`] for a dial that carries `unlock` over `--unlock-stdin`.
pub fn spawn_session_with_unlock(
    plan: &ConnectPlan,
    cancel: Option<CancelHandle>,
    unlock: Option<punktfunk_core::quic::v2::msg::ProfileUnlock>,
    on_event: impl FnMut(SessionEvent) + Send + 'static,
) -> Result<CancelHandle, String> {
    let (cmd, spec_path) = session_command(plan);
    spawn_session_with_cmd(cmd, spec_path, plan, cancel, unlock, on_event)
}

fn spawn_session_with_cmd(
    cmd: Command,
    spec_path: Option<std::path::PathBuf>,
    plan: &ConnectPlan,
    cancel: Option<CancelHandle>,
    unlock: Option<punktfunk_core::quic::v2::msg::ProfileUnlock>,
    on_event: impl FnMut(SessionEvent) + Send + 'static,
) -> Result<CancelHandle, String> {
    let secrets = Secrets::of(plan, unlock);
    let stderr = std::io::stderr();
    let slot = spawn_child_with(cmd, spec_path, cancel, stderr, secrets, on_event)?;
    tracing::info!(
        host = %plan.host.addr, port = plan.host.port,
        preset = plan.preset.as_ref().map(|p| p.name.as_str()).unwrap_or("-"),
        "session binary spawned"
    );
    Ok(slot)
}

/// Spawns a session command and supervises its stdout contract on a reader thread.
/// Stderr goes to `stderr_sink` and the log ring. `spec_path` is deleted once the child
/// exits, or at once if it never starts. `cancel` accepts cancellation before or after the
/// child is armed; `None` creates a fresh handle. [`SessionEvent::Exited`] always arrives.
pub fn spawn_child(
    cmd: Command,
    spec_path: Option<std::path::PathBuf>,
    cancel: Option<CancelHandle>,
    stderr_sink: impl std::io::Write + Send + 'static,
    on_event: impl FnMut(SessionEvent) + Send + 'static,
) -> Result<CancelHandle, String> {
    let secrets = Secrets::default();
    spawn_child_with(cmd, spec_path, cancel, stderr_sink, secrets, on_event)
}

/// [`spawn_child`] for a dial that carries `secrets`: the child gets the flags that name them
/// and reads them from its stdin. They are written and the unlock wiped before this returns, and
/// stdin is closed unless the session takes control lines on it. What the session's joins leave
/// of its host is saved here, before `on_event`.
pub fn spawn_child_with(
    mut cmd: Command,
    spec_path: Option<std::path::PathBuf>,
    cancel: Option<CancelHandle>,
    stderr_sink: impl std::io::Write + Send + 'static,
    secrets: Secrets,
    on_event: impl FnMut(SessionEvent) + Send + 'static,
) -> Result<CancelHandle, String> {
    let join = secrets.join.clone();
    let piped = secrets.args().next().is_some();
    cmd.args(secrets.args()).stdin(match piped {
        true => Stdio::piped(),
        false => Stdio::null(),
    });
    cmd.stdout(Stdio::piped())
        // Piped through the ring forwarder, not inherited: a GUI-only log export
        // otherwise holds everything except the stream it was exported about.
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            if let Some(path) = &spec_path {
                let _ = std::fs::remove_file(path);
            }
            return Err(format!("couldn't start {}: {e}", SESSION_BIN));
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let control = secrets.control;
        match secrets.write(&mut stdin) {
            Ok(()) if control => child.stdin = Some(stdin),
            Ok(()) => {}
            // The pipe closes here, and a child that gets a torn frame refuses to dial.
            Err(e) => {
                tracing::warn!(error = %e, "the dial's secrets did not reach the session");
            }
        }
    }
    if let Some(stderr) = child.stderr.take() {
        crate::logring::forward_child_stderr(stderr, stderr_sink);
    }
    let stdout = child.stdout.take().expect("piped stdout");
    let slot = cancel.unwrap_or_default();
    *slot.child.lock().unwrap() = Some(child);
    if slot.is_cancelled() {
        slot.kill();
    }

    let reader_slot = slot.clone();
    let mut on_event = on_event;
    std::thread::Builder::new()
        .name("pf-session-io".into())
        .spawn(move || {
            use std::io::BufRead as _;
            for line in std::io::BufReader::new(stdout).lines() {
                let line = match line {
                    Ok(line) => line,
                    // One undecodable line must not end the contract — the child streams on,
                    // and the shell would simply stop hearing about it.
                    Err(e) if e.kind() == std::io::ErrorKind::InvalidData => continue,
                    Err(_) => break,
                };
                if let Some(ev) = parse_session_line(&line) {
                    match (&ev, &join) {
                        (SessionEvent::Window { w, h }, _) => persist_window_size(*w, *h),
                        (SessionEvent::Joined(joined), Some(host)) => {
                            crate::trust::end_join(host, Ok(joined));
                        }
                        (SessionEvent::Error(e), Some(host)) => {
                            if let Some(why) = e.invite {
                                crate::trust::end_join(host, Err(why));
                            }
                        }
                        _ => {}
                    }
                    on_event(ev);
                }
            }
            // The child has read the spec by EOF. Leftover temps accumulate.
            if let Some(path) = &spec_path {
                let _ = std::fs::remove_file(path);
            }
            // Reap. A cancel-killed child lands here too; -1 = died on a signal.
            let code = reader_slot
                .child
                .lock()
                .unwrap()
                .take()
                .and_then(|mut c| c.wait().ok())
                .and_then(|s| s.code())
                .unwrap_or(-1);
            tracing::info!(code, "session binary exited");
            on_event(SessionEvent::Exited(code));
        })
        .map_err(|e| format!("session reader thread: {e}"))?;
    Ok(slot)
}

/// Become the session process (`--exec`): gamescope-wrapper needs the streaming
/// identity — a supervising parent would break focus and lifecycle. A host with an invite
/// must be saved: the session reads the invite from the store. Never returns on success. Windows has no `exec`, so this runs the child to
/// completion and exits with its code.
pub fn exec_session(plan: &ConnectPlan) -> std::io::Error {
    let mut cmd = session_process();
    cmd.args(plan.session_args());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.exec()
    }
    #[cfg(not(unix))]
    {
        match cmd.status() {
            Ok(s) => std::process::exit(s.code().unwrap_or(1)),
            Err(e) => e,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect::tests::host;
    use crate::deeplink;
    use crate::trust::StatsVerbosity;
    use punktfunk_core::config::{GamepadPref, Mode};
    use punktfunk_core::quic::HdrMeta;

    /// An invite and an unlock cross the session's stdin whole, alone and together. A stream
    /// that is cut, longer than the flags say or over the bound is refused.
    #[test]
    fn an_invite_crosses_the_session_stdin() {
        use punktfunk_core::quic::v2::msg::{ENROLL_NONE, UNLOCK_PASSWORD};
        let invite = HostInvite {
            server: "a.example:9771".into(),
            code: [7; 20],
            pq: [8; 32],
            rejoin: Some([9; 16]),
            ended: false,
        };
        let sent = |with_unlock: bool| {
            let secret = Zeroizing::new(b"pw".to_vec());
            let unlock = ProfileUnlock::new(UNLOCK_PASSWORD, secret, true, ENROLL_NONE, vec![]);
            let mut join = HostTarget::default();
            join.invite = Some(Box::new(invite.clone()));
            let secrets = Secrets {
                unlock: with_unlock.then(|| unlock.unwrap()),
                join: Some(join),
                control: false,
            };
            let flags: Vec<_> = secrets.args().collect();
            let mut wire = Vec::new();
            secrets.write(&mut wire).unwrap();
            (wire, flags)
        };
        let (alone, flags) = sent(false);
        assert_eq!(flags, [INVITE_STDIN_ARG]);
        let (got, unlock) = read_secrets(&alone[..], true, false, false).unwrap();
        assert!(got.as_ref() == Some(&invite) && unlock.is_none());
        let (both, flags) = sent(true);
        assert_eq!(flags, [INVITE_STDIN_ARG, UNLOCK_STDIN_ARG]);
        let (got, unlock) = read_secrets(&both[..], true, true, false).unwrap();
        assert!(got == Some(invite));
        assert_eq!(unlock.unwrap().secret.as_slice(), b"pw");

        let mut long = alone.clone();
        long[..4].copy_from_slice(&(INVITE_STDIN_MAX as u32 + 1).to_le_bytes());
        for bad in [&alone[..alone.len() - 1], &both[..], &long[..], &[][..]] {
            assert!(read_secrets(bad, true, false, false).is_err());
        }

        // With control lines behind them, the secrets are read to their last byte and no further.
        let line = &b"{\"mute\":true}\n"[..];
        for (mut wire, unlock) in [(alone, false), (both, true)] {
            wire.extend_from_slice(line);
            let mut pipe = &wire[..];
            read_secrets(&mut pipe, true, unlock, true).unwrap();
            assert_eq!(pipe, line);
        }
    }

    /// The command line of a host with an invite names it by pin and label: no address, no
    /// secret, no server.
    #[test]
    fn an_invites_secret_is_no_argument() {
        let mut h = host("Desk", "10.0.0.2", "id-1", &"c".repeat(64));
        h.invite = Some(Box::new(HostInvite {
            server: "a.example".into(),
            code: pf_invite::parse_link_code("0123456789abcdefghjkmnpqrstvwxyz").unwrap(),
            pq: [8; 32],
            rejoin: Some([0xa5; 16]),
            ended: false,
        }));
        let (catalog, base) = (PresetsFile::default(), Settings::default());
        let plan = ConnectPlan::resolve(&h, None, None, &catalog, &base);
        let args = plan.session_args();
        assert_eq!(args[0], "--host-label=Desk");
        assert_eq!(args[1], format!("--fp={}", "c".repeat(64)));
        let line = format!("{} {plan:?}", args.join(" ")).to_lowercase();
        for hidden in ["0123456789abcdefghjkmnpqrstvwxyz", "165, 165", "a5a5"] {
            assert!(!line.contains(hidden), "{line}");
        }
        assert!(!args.join(" ").contains("10.0.0.2"));
    }

    /// One unlock crosses the session's stdin whole. Past its bound, torn, followed by more
    /// bytes, empty or of another type, the frame is refused.
    #[test]
    fn one_unlock_crosses_the_session_stdin() {
        use punktfunk_core::quic::v2::msg::{
            ProfileUnlock, V2Message, Zeroizing, ENROLL_NONE, UNLOCK_PASSWORD,
        };
        let secret = Zeroizing::new(b" tr0ub4dor &3 ".to_vec());
        let unlock = ProfileUnlock::new(UNLOCK_PASSWORD, secret, true, ENROLL_NONE, vec![]);
        let mut wire = Vec::new();
        write_unlock(&mut wire, unlock.unwrap()).unwrap();
        let read = |from: &[u8]| read_secrets(from, false, true, false);
        let back = read(&wire).unwrap().1.unwrap();
        assert_eq!(back.secret.as_slice(), b" tr0ub4dor &3 ");
        assert!(back.stay_signed_in);

        let mut more = wire.clone();
        more.push(0);
        let mut long = wire.clone();
        long[..4].copy_from_slice(&(UNLOCK_STDIN_MAX as u32 + 1).to_le_bytes());
        let other = punktfunk_core::quic::PairResult {
            ok: true,
            ..Default::default()
        }
        .encode_v2();
        let mut wrong = (other.len() as u32).to_le_bytes().to_vec();
        wrong.extend_from_slice(&other);
        for bad in [
            &more[..],
            &wire[..wire.len() - 1],
            &long[..],
            &wrong[..],
            &[][..],
        ] {
            assert!(read(bad).is_err());
        }
    }

    /// Control lines follow the secrets on one stdin, and each reader gets its own bytes: the
    /// child, which is this test again, reads the secrets past std's buffer and then listens on
    /// `std::io::stdin()`. The end of the pipe is its quit, well inside the grace.
    #[test]
    fn control_lines_follow_the_secrets_on_the_session_stdin() {
        use punktfunk_core::quic::v2::msg::{ENROLL_NONE, UNLOCK_PASSWORD};
        const TEST: &str = "control_lines_follow_the_secrets_on_the_session_stdin";
        const CHILD: &str = "PF_CONTROL_PIPE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            // The harness left its own words on this line.
            println!();
            let (invite, unlock) = read_secrets_from_stdin(true, true, true).unwrap();
            let secret = unlock.unwrap().secret.to_vec();
            let secret = String::from_utf8(secret).unwrap();
            emit(SessionLine::Ended(&format!(
                "{} {secret}",
                invite.unwrap().server
            )));
            let lines = crate::session_control::listen(std::io::stdin(), |r| {
                emit(SessionLine::Rejected(&r));
            });
            for r in lines.unwrap() {
                emit(SessionLine::Ended(&format!("{:?}", r.command)));
            }
            return;
        }
        let secret = Zeroizing::new(b"pw".to_vec());
        let unlock = ProfileUnlock::new(UNLOCK_PASSWORD, secret, true, ENROLL_NONE, vec![]);
        let mut join = HostTarget::default();
        join.invite = Some(Box::new(HostInvite {
            server: "a.example".into(),
            code: [7; 20],
            pq: [8; 32],
            rejoin: None,
            ended: false,
        }));
        let secrets = Secrets {
            unlock: Some(unlock.unwrap()),
            join: Some(join),
            control: true,
        };
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        // The session flags `spawn_child_with` appends are more test names behind `--`.
        let path = format!("orchestrate::tests::{TEST}");
        cmd.env(CHILD, "1")
            .args(["--exact", "--nocapture", "--", &path]);
        let (tx, rx) = std::sync::mpsc::channel();
        let heard = move |ev| drop(tx.send(ev));
        let child = spawn_child_with(cmd, None, None, std::io::sink(), secrets, heard).unwrap();
        let next = || rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
        // The line waits in the pipe before the child reads a byte.
        child.mute(false);
        assert_eq!(next(), SessionEvent::Ended("a.example pw".into()));
        assert_eq!(next(), SessionEvent::Ended("Mute(false)".into()));
        if cfg!(windows) {
            child.terminate(std::time::Duration::from_secs(60));
            // A second Disconnect leaves the first one its grace.
            child.terminate(std::time::Duration::ZERO);
        } else {
            // SIGTERM ends this child without a word, so the pipe closes by hand.
            drop(child.child.lock().unwrap().as_mut().unwrap().stdin.take());
        }
        assert!(child.control(r#"{"mute":true}"#).is_err());
        // On Windows `terminate` writes a quit line, and the end of the pipe is a second one.
        if cfg!(windows) {
            assert_eq!(next(), SessionEvent::Ended("Quit".into()));
        }
        assert_eq!(next(), SessionEvent::Ended("Quit".into()));
        assert_eq!(next(), SessionEvent::Exited(0));
    }

    /// This device's own host never builds a plan, whatever the request carried: it is played
    /// on, never streamed. `tests/dial_plan.rs` builds the plan of another host.
    #[test]
    fn a_local_host_never_builds_a_connect_plan() {
        let here = "c".repeat(64);
        let req = ConnectRequest {
            host: HostTarget::typed("Desk".into(), "192.168.1.50".into(), 9777).dialing(&here),
            launch: Some("steam:570".into()),
            preset: Some(String::new()),
            ..ConnectRequest::default()
        };
        for tofu in [false, true] {
            let mut connect = Connect::start(req.clone(), false, false);
            let dial = connect.dial(&here, tofu, WhoPlays::default());
            assert!(ConnectPlan::for_dial_unless(&dial, |fp| fp == here).is_none());
        }
    }

    /// One-off preset rides the flag; a host binding does not — the session
    /// resolves it with the same helper, so passing it would be a second source of truth.
    #[test]
    fn session_args_are_assembled_in_one_place() {
        let h = host(
            "Desk",
            "192.168.1.50",
            "11111111-2222-4333-8444-555555555555",
            &"a".repeat(64),
        );
        let mut plan = ConnectPlan {
            host: HostTarget::from(&h),
            launch: Some("steam:570".into()),
            profile: Some("9a3f1c2b7e40".into()),
            preset: None,
            preset_override: None,
            settings: Settings {
                fullscreen_on_stream: false,
                ..Default::default()
            },
            overrides: None,
            wake: true,
            connect_timeout_secs: None,
            tofu: false,
            clipboard: false,
            prompts_unlock: false,
            controller: false,
        };
        assert_eq!(
            plan.session_args(),
            vec![
                "--connect=192.168.1.50:9777".to_string(),
                format!("--fp={}", "a".repeat(64)),
                "--launch=steam:570".to_string(),
                "--as=9a3f1c2b7e40".to_string(),
            ]
        );

        // The fingerprint of an advert goes with the pin, for a host the session has no record of.
        plan.host.pq = Some([0xcd; 32]);
        let pq = format!("--pq={}", "cd".repeat(32));
        assert_eq!(plan.session_args()[2], pq);

        // A host's id led by `--` stays the value of its own element.
        plan.launch = Some("--browse".into());
        let args = plan.session_args();
        assert!(args.contains(&"--launch=--browse".to_string()));
        assert!(!args.contains(&"--browse".to_string()));
        plan.launch = Some("steam:570".into());

        plan.preset_override = Some("aaaaaaaaaaaa".into());
        plan.connect_timeout_secs = Some(185);
        plan.settings.fullscreen_on_stream = true;
        plan.prompts_unlock = true;
        let args = plan.session_args();
        assert!(args.contains(&"--preset=aaaaaaaaaaaa".to_string()));
        assert!(args.contains(&"--connect-timeout=185".to_string()));
        assert!(args.contains(&"--fullscreen".to_string()));
        assert!(args.contains(&PROMPTS_UNLOCK_ARG.to_string()));
        assert!(!args.contains(&CONTROLLER_ARG.to_string()));
        assert_eq!(Secrets::of(&plan, None).args().count(), 0);
        plan.controller = true;
        assert!(plan.session_args().contains(&CONTROLLER_ARG.to_string()));
        let flags: Vec<_> = Secrets::of(&plan, None).args().collect();
        assert_eq!(flags, [crate::session_control::STDIN_ARG]);
        // Fullscreen Always outranks a preset that turned streams fullscreen off.
        plan.settings.fullscreen_on_stream = false;
        plan.settings.set_fullscreen_always(true);
        assert!(plan.session_args().contains(&"--fullscreen".to_string()));

        // "Connect with ▸ Default settings" on a bound host is an empty override, not
        // the same as no override — it has to survive as a flag.
        plan.preset_override = Some(String::new());
        assert!(plan.session_args().contains(&"--preset=".to_string()));

        // An IPv6 address keeps its port: the session splits `--connect` on the last colon.
        plan.host.addr = "fd00::5".into();
        plan.host.port = 9800;
        assert_eq!(plan.session_args()[0], "--connect=[fd00::5]:9800");

        // An address shaped like another flag stays inside `--connect`.
        plan.host.addr = "--resolved-spec=/x".into();
        let args = plan.session_args();
        assert_eq!(args[0], "--connect=--resolved-spec=/x:9800");
        assert!(!args.iter().any(|a| a.starts_with("--resolved-spec")));

        // A card saved without a pin asks as `Some("")`, never a typed address, and dials no pin.
        plan.host = HostTarget::from(&host("Typed", "10.0.0.3", "2", ""));
        assert_eq!(plan.host.asked(), Some(""));
        assert_eq!(plan.host.pin(), None);
        assert!(!plan.session_args().iter().any(|a| a.starts_with("--fp")));
    }

    /// Unknown host is a prompt, a contradicted pin is a refusal, an unhonorable
    /// preset is a refusal, and an ambiguous reference is never guessed at.
    #[test]
    fn link_plans_refuse_rather_than_degrade() {
        let fp = "a".repeat(64);
        let known = KnownHosts {
            hosts: vec![
                host(
                    "Desk",
                    "192.168.1.50",
                    "11111111-2222-4333-8444-555555555555",
                    &fp,
                ),
                host(
                    "Couch",
                    "192.168.1.60",
                    "22222222-3333-4444-8555-666666666666",
                    "",
                ),
                host(
                    "Couch",
                    "192.168.1.61",
                    "33333333-4444-4555-8666-777777777777",
                    "",
                ),
            ],
        };
        // Pure inputs — the test never touches the config directory.
        let catalog = PresetsFile::default();
        let base = Settings::default();
        let pq = "cd".repeat(32);
        let plan =
            |url: &str| plan_from_link(&deeplink::parse(url).unwrap(), &known, &catalog, &base);

        let out = plan("punktfunk://connect/11111111-2222-4333-8444-555555555555").unwrap();
        match out {
            PlanOutcome::Connect(p) => {
                assert_eq!(p.host.addr, "192.168.1.50");
                assert_eq!(p.preset_override, None);
                assert!(p.host.pin().is_some());
            }
            other => panic!("expected a connect, got {other:?}"),
        }

        // Same host named by its label: any page can guess that, so the shell must ask.
        // Not ConfirmUnknown — that would re-run pairing on an already-pinned host.
        match plan("punktfunk://connect/Desk").unwrap() {
            PlanOutcome::ConfirmConnect(p) => {
                assert_eq!(p.host.addr, "192.168.1.50");
                assert!(p.host.pin().is_some());
            }
            other => panic!("expected a confirm-connect, got {other:?}"),
        }
        match plan("punktfunk://connect/192.168.1.50?launch=steam:570").unwrap() {
            PlanOutcome::ConfirmConnect(p) => assert_eq!(p.launch.as_deref(), Some("steam:570")),
            other => panic!("expected a confirm-connect, got {other:?}"),
        }

        assert_eq!(
            plan(&format!("punktfunk://connect/Desk?fp={}", "b".repeat(64))),
            Err(PlanError::PinConflict {
                host: "Desk".into()
            })
        );
        assert_eq!(
            plan("punktfunk://connect/Couch"),
            Err(PlanError::AmbiguousHost("Couch".into()))
        );
        assert_eq!(
            plan("punktfunk://connect/00000000-0000-4000-8000-000000000000"),
            Err(PlanError::UnresolvableHost(
                "00000000-0000-4000-8000-000000000000".into()
            ))
        );
        assert_eq!(
            plan("punktfunk://connect/Desk?profile=NoSuchProfile"),
            Err(PlanError::UnknownPreset("NoSuchProfile".into()))
        );
        // Unknown address: confirmation sheet, never auto-connect. Carries the claimed
        // name and expected pin so the first connect is verified, not TOFU.
        match plan(&format!(
            "punktfunk://connect/10.0.0.9:7000?name=Studio&fp={fp}&pq={pq}"
        ))
        .unwrap()
        {
            PlanOutcome::ConfirmUnknown(u) => assert_eq!(
                *u,
                UnknownHost {
                    addr: "10.0.0.9".into(),
                    port: 7000,
                    name: Some("Studio".into()),
                    fp: Some(fp.clone()),
                    pq: Some(pq.clone()),
                    launch: None,
                    preset: None,
                    profile: None,
                }
            ),
            other => panic!("expected a confirmation, got {other:?}"),
        }
        // Saved but never pinned: known ≠ trusted.
        match plan("punktfunk://connect/192.168.1.60").unwrap() {
            PlanOutcome::ConfirmUnknown(u) => {
                assert_eq!(u.addr, "192.168.1.60");
                assert_eq!(u.name.as_deref(), Some("Couch"));
            }
            other => panic!("expected a confirmation, got {other:?}"),
        }
        assert!(matches!(
            plan("punktfunk://wake/Desk").unwrap(),
            PlanOutcome::Unsupported(Route::Wake)
        ));
    }

    /// A link's `as=` survives the PIN detour: the shell resumes the connect from
    /// `ConfirmUnknown`, and a profile dropped there plays as the wrong person.
    #[test]
    fn confirm_unknown_carries_the_links_profile() {
        let known = KnownHosts {
            hosts: vec![host(
                "Couch",
                "192.168.1.60",
                "22222222-3333-4444-8555-666666666666",
                "",
            )],
        };
        let (catalog, base) = (PresetsFile::default(), Settings::default());
        for url in [
            "punktfunk://connect/10.0.0.9:7000?as=Kid",
            "punktfunk://connect/192.168.1.60?as=Kid",
        ] {
            let link = deeplink::parse(url).unwrap();
            match plan_from_link(&link, &known, &catalog, &base).unwrap() {
                PlanOutcome::ConfirmUnknown(u) => {
                    assert_eq!(u.profile.as_deref(), Some("Kid"), "{url}")
                }
                other => panic!("{url}: expected a confirmation, got {other:?}"),
            }
        }
    }

    /// An invite link joins a host this device never saved. The link a saved
    /// host came with carries its rejoin token, under the link's own name. A host with an invite wakes for no link and has
    /// no shelf.
    #[test]
    fn an_invite_link_joins_its_host() {
        let (fp, pq) = ("c".repeat(64), "b1".repeat(32));
        let url = format!("punktfunk://invite/0123456789abcdefghjkmnpqrstvwxyz?server=a.example&pq={pq}&name=Desk");
        let step = |url: &str, known: &KnownHosts| {
            let base = Settings {
                auto_wake: true,
                ..Settings::default()
            };
            let link = deeplink::parse(url).unwrap();
            link_step(&link, known, &PresetsFile::default(), &base)
        };
        let Ok(LinkStep::Join(req)) = step(&url, &KnownHosts::default()) else {
            panic!("an invite needs no saved host");
        };
        assert_eq!(
            (req.host.name.as_str(), req.host.addr.as_str()),
            ("Desk", "")
        );
        let connect = Connect::start(req.clone(), true, true);
        assert!(!connect.wakes_first());
        let gate = connect.gate(&KnownHosts::default());
        assert_eq!(
            gate,
            Gate::Dial {
                fp_hex: format!("pq:{pq}")
            }
        );

        let mut saved = host("Couch PC", "10.0.0.2", "id-1", &fp);
        saved.pq_pin = pq.clone();
        saved.invite = req.host.invite.map(|mut i| {
            i.rejoin = Some([3; 16]);
            i
        });
        let known = KnownHosts { hosts: vec![saved] };
        let Ok(LinkStep::Join(again)) = step(&url, &known) else {
            panic!("a saved host joins too");
        };
        assert_eq!(again.host.name, "Desk");
        let mut saved = HostTarget::from(&known.hosts[0]);
        saved.name = again.host.name.clone();
        assert_eq!(again.host, saved);
        let shelf = step("punktfunk://browse/id-1", &known);
        assert_eq!(shelf, Ok(LinkStep::Unsupported(Route::Browse)));
        let Ok(LinkStep::Connect { req, wake, .. }) = step("punktfunk://connect/id-1", &known)
        else {
            panic!("its card's link connects");
        };
        assert!(!wake && req.host.invite.is_some());
    }

    /// Where a link leads: a row per outcome of `plan_from_link` and per route, then the own-host
    /// look a link's or a bare launch's dial begins with. Where the shells take a step apart, a
    /// row holds each shell's answer: GTK, then WinUI.
    #[test]
    fn link_step_table() {
        use crate::presets::StreamPreset;
        let (pin, other) = ("a".repeat(64), "b".repeat(64));
        let desk_id = "11111111-2222-4333-8444-555555555555";
        let desk = host("Desk", "192.168.1.50", desk_id, &pin);
        let couch = host(
            "Couch",
            "192.168.1.60",
            "22222222-3333-4444-8555-666666666666",
            "",
        );
        let den = KnownHost {
            mac: vec![],
            ..host(
                "Den",
                "192.168.1.70",
                "44444444-5555-4666-8777-888888888888",
                &other,
            )
        };
        let twin = |addr: &str, id: &str| host("Twin", addr, id, "");
        let known = KnownHosts {
            hosts: vec![
                desk.clone(),
                couch.clone(),
                den.clone(),
                twin("192.168.1.61", "33333333-4444-4555-8666-777777777777"),
                twin("192.168.1.62", "55555555-6666-4777-8888-999999999999"),
            ],
        };
        let preset = |id: &str, name: &str| StreamPreset {
            id: id.into(),
            name: name.into(),
            ..StreamPreset::new("")
        };
        let catalog = PresetsFile {
            version: 1,
            presets: vec![
                preset("aaaaaaaaaaaa", "Night"),
                preset("bbbbbbbbbbbb", "Dup"),
                preset("cccccccccccc", "Dup"),
            ],
        };
        let base = Settings {
            auto_wake: true,
            ..Settings::default()
        };
        let step = |url: &str| link_step(&deeplink::parse(url).unwrap(), &known, &catalog, &base);
        let to = |h: &KnownHost, launch: Option<&str>| ConnectRequest {
            host: HostTarget::from(h),
            launch: launch.map(str::to_string),
            from_link: true,
            ..ConnectRequest::default()
        };
        let connect = |req, wake, confirm: Option<&str>| -> Result<LinkStep, PlanError> {
            let confirm = confirm.map(str::to_string);
            Ok(LinkStep::Connect { req, wake, confirm })
        };
        let guess = "It names the host by its name or address, so any app or website could have \
                     made it. Shortcuts made in Punktfunk connect without asking.";
        let asks = format!("A link asks to connect to Desk (192.168.1.50).\n\n{guess}");
        let asks_title = format!(
            "A link asks to connect to Desk (192.168.1.50).\n\nIt also asks the host to launch \
             \u{201c}steam:570\u{201d}.\n\n{guess}"
        );
        let paired = |host, profile: Option<&str>| -> Result<LinkStep, PlanError> {
            Ok(LinkStep::Pair(ConnectRequest {
                host,
                profile: profile.map(str::to_string),
                from_link: true,
                ..ConnectRequest::default()
            }))
        };
        let titled = ConnectRequest {
            preset: Some("Night".into()),
            profile: Some("Kid".into()),
            ..to(&desk, Some("steam:570"))
        };
        let studio = HostTarget::typed("Studio".into(), "10.0.0.9".into(), 7000).dialing(&other);
        let couch_claimed = HostTarget::typed("Couch".into(), "192.168.1.60".into(), 9777);
        for (case, url, want) in [
            (
                "a record id dials",
                format!("punktfunk://connect/{desk_id}?launch=steam:570&preset=Night&as=Kid"),
                connect(titled, true, None),
            ),
            (
                "a host with no MAC dials without a wake",
                "punktfunk://connect/44444444-5555-4666-8777-888888888888".into(),
                connect(to(&den, None), false, None),
            ),
            (
                "a label asks first",
                "punktfunk://connect/Desk?launch=steam:570".into(),
                connect(to(&desk, Some("steam:570")), true, Some(&asks_title)),
            ),
            (
                "an address asks first",
                "punktfunk://connect/192.168.1.50".into(),
                connect(to(&desk, None), true, Some(&asks)),
            ),
            (
                "a saved host with no pin pairs",
                "punktfunk://connect/192.168.1.60?as=Kid".into(),
                paired(couch_claimed, Some("Kid")),
            ),
            (
                "an unknown host pairs, expecting the link's pin",
                format!("punktfunk://connect/10.0.0.9:7000?name=Studio&fp={other}"),
                paired(studio, None),
            ),
            (
                "a wake link opens nothing",
                "punktfunk://wake/Desk".into(),
                Ok(LinkStep::Unsupported(Route::Wake)),
            ),
            (
                "browse by record id",
                format!("punktfunk://browse/{desk_id}"),
                Ok(LinkStep::Browse(HostTarget::from(&desk))),
            ),
            (
                "browse by label, with no prompt",
                "punktfunk://browse/Desk".into(),
                Ok(LinkStep::Browse(HostTarget::from(&desk))),
            ),
            (
                "browse a saved host with no pin",
                "punktfunk://browse/Couch".into(),
                Ok(LinkStep::Browse(HostTarget::from(&couch))),
            ),
            (
                "browse an unsaved host",
                "punktfunk://browse/10.0.0.9".into(),
                Err(PlanError::HostNotSaved),
            ),
            (
                "browse an ambiguous label",
                "punktfunk://browse/Twin".into(),
                Err(PlanError::HostNotSaved),
            ),
            (
                "a contradicted pin",
                format!("punktfunk://connect/Desk?fp={other}"),
                Err(PlanError::PinConflict {
                    host: "Desk".into(),
                }),
            ),
            (
                "an ambiguous label",
                "punktfunk://connect/Twin".into(),
                Err(PlanError::AmbiguousHost("Twin".into())),
            ),
            (
                "an id no record holds",
                "punktfunk://connect/00000000-0000-4000-8000-000000000000".into(),
                Err(PlanError::UnresolvableHost(
                    "00000000-0000-4000-8000-000000000000".into(),
                )),
            ),
            (
                "an unknown preset",
                format!("punktfunk://connect/{desk_id}?preset=Nope"),
                Err(PlanError::UnknownPreset("Nope".into())),
            ),
            (
                "an ambiguous preset",
                format!("punktfunk://connect/{desk_id}?preset=Dup"),
                Err(PlanError::AmbiguousPreset("Dup".into())),
            ),
        ] {
            assert_eq!(step(&url), want, "{case}");
        }

        // The browse route: both shells open the saved host's shelf, where an unpaired host
        // says to pair it first.
        #[derive(Debug, PartialEq)]
        enum Then {
            Shelf,
            Notice(String),
        }
        let shell = |s: Result<LinkStep, PlanError>| match s {
            Ok(LinkStep::Browse(_)) => Then::Shelf,
            Ok(other) => panic!("not a browse step: {other:?}"),
            Err(e) => Then::Notice(e.message()),
        };
        let shells: [fn(Result<LinkStep, PlanError>) -> Then; 2] = [shell, shell];
        let not_saved = || Then::Notice(pf_l10n::client::link_host_not_saved().into());
        for (url, want) in [
            ("punktfunk://browse/Desk", [Then::Shelf, Then::Shelf]),
            ("punktfunk://browse/10.0.0.9", [not_saved(), not_saved()]),
        ] {
            assert_eq!(shells.map(|s| s(step(url))), want, "{url}: GTK, WinUI");
        }

        // The prompt names what the host set for the title as the plan resolved it, cached for
        // who the plan plays as: the saved pick when the link names no `as=`.
        let mut plan = ConnectPlan::resolve(&desk, Some("steam:570"), None, &catalog, &base);
        plan.overrides = Some(GameOverrides {
            lines: Some(1080),
            ..GameOverrides::default()
        });
        assert!(link_prompt(&plan).contains("\u{201d}.\n\nHost: 1080p\n\nIt names"));

        // A dial first asks whether the host is this device's own: then its shelf opens on the
        // title, with no preset. A host with no pin is not asked.
        let here = |_: u16, fp: &str| fp == pin;
        let ask = ConnectRequest {
            preset: Some("aaaaaaaaaaaa".into()),
            ..to(&desk, Some("steam:570"))
        };
        let shelf = ConnectRequest {
            preset: None,
            ..ask.clone()
        };
        assert_eq!(opens_where(ask, here), Opens::Shelf(shelf));
        assert_eq!(
            opens_where(to(&den, None), here),
            Opens::Connect(to(&den, None))
        );
        let typed = ConnectRequest {
            host: HostTarget::typed("Desk".into(), "192.168.1.50".into(), 9777),
            ..ConnectRequest::default()
        };
        assert_eq!(
            opens_where(typed.clone(), |_, _| panic!(
                "a host with no pin is asked nothing"
            )),
            Opens::Connect(typed)
        );
    }

    /// Spec round-trips. A field lost here is a setting the stream silently doesn't get.
    #[test]
    fn resolved_spec_round_trips() {
        let spec = ResolvedSpec {
            settings: Settings {
                width: 2560,
                height: 1440,
                bitrate_kbps: 55000,
                codec: "av1".into(),
                present_priority: "smooth".into(),
                smooth_buffer: 2,
                vsync: false,
                allow_vrr: false,
                ..Default::default()
            },
            clipboard: true,
            preset: Some("Work".into()),
            preset_id: Some("3f9a0c11e2b4".into()),
            overrides: Some(GameOverrides {
                lines: Some(1080),
                gamepad: Some("dualsense".into()),
                ..Default::default()
            }),
        };
        let json = serde_json::to_string(&spec).unwrap();
        assert_eq!(serde_json::from_str::<ResolvedSpec>(&json).unwrap(), spec);

        // No preset, no overrides: the keys are absent, not null.
        let plain = ResolvedSpec {
            preset: None,
            preset_id: None,
            overrides: None,
            ..spec.clone()
        };
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("preset") && !json.contains("overrides"));
        assert_eq!(serde_json::from_str::<ResolvedSpec>(&json).unwrap(), plain);
    }

    /// Plan spec carries the resolved settings, the overlay name, and the host's
    /// clipboard decision — the renderer must not re-derive them.
    #[test]
    fn plan_spec_carries_what_the_session_may_not_re_derive() {
        let h = KnownHost {
            name: "Desk".into(),
            addr: "192.168.1.50".into(),
            fp_hex: "a".repeat(64),
            clipboard_sync: true,
            preset_id: Some("aaaaaaaaaaaa".into()),
            ..Default::default()
        };
        let catalog = PresetsFile {
            version: 1,
            presets: vec![crate::presets::StreamPreset {
                id: "aaaaaaaaaaaa".into(),
                name: "Game".into(),
                overrides: crate::presets::SettingsOverlay {
                    bitrate_kbps: Some(80000),
                    ..Default::default()
                },
                ..crate::presets::StreamPreset::new("")
            }],
        };
        let plan = ConnectPlan::resolve(&h, None, None, &catalog, &Settings::default());
        let spec = plan.spec(plan.clipboard);
        assert_eq!(spec.settings.bitrate_kbps, 80000, "the overlay is baked in");
        assert_eq!(spec.preset.as_deref(), Some("Game"));
        assert!(spec.clipboard, "the host's decision, resolved once");
    }

    /// A console that quits says nothing. One that ends badly shows its own line, or where
    /// the cause is when it had none.
    #[test]
    fn a_console_exit_shows_its_line_or_the_log() {
        use ConnectOutcome as O;
        let log = "the client log";
        for (outcome, want) in [
            (O::Ended(None), None),
            (O::Cancelled, None),
            (
                O::ConnectFailed("no display".into()),
                Some("no display".into()),
            ),
            (
                O::RendererFailed { code: 4 },
                Some("The controller interface didn't start. Check the client log.".into()),
            ),
            (
                O::RendererFailed { code: -1 },
                Some(
                    "The system closed the controller interface — this device may be low on memory"
                        .into(),
                ),
            ),
        ] {
            assert_eq!(outcome.console_banner(Some(log)), want, "{outcome:?}");
        }
        let args = |cmd: Command| -> Vec<String> {
            cmd.get_args().map(|a| a.to_string_lossy().into()).collect()
        };
        assert_eq!(
            args(browse_command(false, false)),
            ["--browse", "--json-status"]
        );
        assert_eq!(
            args(browse_command(true, true))[2..],
            ["--fullscreen", "--until-no-controller"]
        );
    }

    #[test]
    fn the_console_opens_on_the_first_controller_only() {
        assert!(console_opens(GamepadUi::WithController, 0, 1));
        assert!(!console_opens(GamepadUi::WithController, 1, 2));
        assert!(!console_opens(GamepadUi::WithController, 2, 1));
        assert!(!console_opens(GamepadUi::WithController, 1, 0));
        assert!(!console_opens(GamepadUi::Off, 0, 1));
        assert!(!console_opens(GamepadUi::Always, 0, 1));
    }

    #[test]
    fn session_contract_lines() {
        assert_eq!(
            parse_session_line(r#"{"ready":{}}"#),
            Some(SessionEvent::Ready)
        );
        assert_eq!(
            parse_session_line(r#"{"error":{"message":"no route","trust_rejected":false}}"#),
            Some(SessionEvent::Error(SessionError {
                msg: "no route".into(),
                trust_rejected: false,
                refused: None,
                invite: None,
            }))
        );
        assert_eq!(
            parse_session_line(r#"{"error":{"message":"pin","trust_rejected":true}}"#),
            Some(SessionEvent::Error(SessionError {
                msg: "pin".into(),
                trust_rejected: true,
                refused: None,
                invite: None,
            }))
        );
        // A refusal names itself; a token from a newer session is an untyped failure.
        assert_eq!(
            parse_session_line(r#"{"error":{"message":"gone","refused":"profile-unknown"}}"#),
            Some(SessionEvent::Error(SessionError {
                msg: "gone".into(),
                trust_rejected: false,
                refused: Some(punktfunk_core::reject::RejectReason::ProfileUnknown),
                invite: None,
            }))
        );
        assert!(matches!(
            parse_session_line(r#"{"error":{"message":"x","refused":"from-a-newer-session"}}"#),
            Some(SessionEvent::Error(SessionError { refused: None, .. }))
        ));
        // A locked profile reaches the shell as a refusal with the host's sentence.
        let locked = r#"{"error":{"message":"Wrong password.","refused":"profile-locked"}}"#;
        let Some(SessionEvent::Error(locked)) = parse_session_line(locked) else {
            panic!("a refusal line");
        };
        assert_eq!(
            ConnectOutcome::from_exit(2, Some(locked), None, false),
            ConnectOutcome::Refused {
                msg: "Wrong password.".into(),
                reason: punktfunk_core::reject::RejectReason::ProfileLocked,
            }
        );
        assert_eq!(
            parse_session_line(r#"{"ended":{"message":"Host ended the session"}}"#),
            Some(SessionEvent::Ended("Host ended the session".into()))
        );
        assert_eq!(
            parse_session_line(r#"{"window":{"w":1600,"h":900}}"#),
            Some(SessionEvent::Window { w: 1600, h: 900 })
        );
        assert_eq!(parse_session_line(r#"{"window":{"w":1600}}"#), None);
        match parse_session_line(r#"{"stats":{"width":1280,"received":60}}"#) {
            Some(SessionEvent::Stats(s)) => assert_eq!((s.width, s.received), (1280, 60)),
            other => panic!("stats line parsed as {other:?}"),
        }
        // A pad session's state is its mute alone.
        assert_eq!(
            parse_session_line(r#"{"state":{"mute":false}}"#),
            Some(SessionEvent::Muted(false))
        );
        assert_eq!(parse_session_line(r#"{"state":{"mute":"no"}}"#), None);
        // Stray output, an event from a newer session, and an object that names two.
        for skipped in [
            "",
            "1280×800@60 · 60 fps",
            r#"{"other":{}}"#,
            r#"{"error":{}}"#,
            r#"{"ready":{},"ended":{"message":"x"}}"#,
        ] {
            assert_eq!(parse_session_line(skipped), None, "{skipped}");
        }
    }

    /// Every line the session writes is one line, and parses back to the event it meant.
    /// The shells read no `hello` or `rejected`, and `mute` alone of a `state`: those are pinned
    /// byte for byte.
    #[test]
    fn emitted_lines_parse_back() {
        let parse = |l: SessionLine| {
            let line = l.render();
            assert!(!line.contains('\n'), "{line}");
            parse_session_line(&line)
        };
        assert_eq!(SessionLine::Ready.render(), r#"{"ready":{}}"#);
        assert_eq!(parse(SessionLine::Ready), Some(SessionEvent::Ready));
        assert_eq!(
            parse(SessionLine::AwaitingApproval("4F2A 91C3 07BE D512")),
            Some(SessionEvent::AwaitingApproval("4F2A 91C3 07BE D512".into()))
        );
        assert_eq!(
            parse_session_line(r#"{"awaiting_approval":{}}"#),
            Some(SessionEvent::AwaitingApproval(String::new()))
        );
        use punktfunk_core::quic::{StartStage, StartStatus};
        for s in [
            StartStatus {
                stage: StartStage::UpdatingSteam,
                percent: Some(37),
            },
            StartStatus {
                stage: StartStage::ClosingSteam,
                percent: None,
            },
        ] {
            assert_eq!(parse(SessionLine::Start(s)), Some(SessionEvent::Start(s)));
        }
        // A stage a newer session names reads as plain starting; a percent past 100 drops.
        assert_eq!(
            parse_session_line(r#"{"start":{"stage":99,"percent":250}}"#),
            Some(SessionEvent::Start(StartStatus::default()))
        );
        let pin = SessionLine::Error {
            msg: "pin \"x\"\n\tno",
            trust_rejected: Some(true),
            refused: None,
        };
        assert_eq!(
            parse(pin),
            Some(SessionEvent::Error(SessionError {
                msg: "pin \"x\"\n\tno".into(),
                trust_rejected: true,
                refused: None,
                invite: None,
            }))
        );
        let bare = SessionLine::Error {
            msg: "no window",
            trust_rejected: None,
            refused: None,
        };
        assert_eq!(bare.render(), r#"{"error":{"message":"no window"}}"#);
        assert_eq!(
            parse(bare),
            Some(SessionEvent::Error(SessionError {
                msg: "no window".into(),
                trust_rejected: false,
                refused: None,
                invite: None,
            }))
        );
        let refused = SessionLine::Error {
            msg: "All seats are taken.",
            trust_rejected: Some(false),
            refused: Some(punktfunk_core::reject::RejectReason::NoSeat),
        };
        assert_eq!(
            parse(refused),
            Some(SessionEvent::Error(SessionError {
                msg: "All seats are taken.".into(),
                trust_rejected: false,
                refused: Some(punktfunk_core::reject::RejectReason::NoSeat),
                invite: None,
            }))
        );
        for &(why, _) in InviteError::ALL {
            let msg = "This invite has ended.";
            assert_eq!(
                parse(SessionLine::JoinFailed { msg, why }),
                Some(SessionEvent::Error(SessionError {
                    msg: msg.into(),
                    trust_rejected: false,
                    refused: None,
                    invite: Some(why),
                }))
            );
        }
        let joined = Joined {
            rejoin: [0xa5; 16],
            host_name: "Desk \"1\"".into(),
        };
        assert_eq!(
            parse(SessionLine::Joined(&joined)),
            Some(SessionEvent::Joined(joined))
        );
        assert_eq!(
            SessionLine::Ended("Host ended").render(),
            r#"{"ended":{"message":"Host ended"}}"#
        );
        assert_eq!(
            parse(SessionLine::Ended("Host ended")),
            Some(SessionEvent::Ended("Host ended".into()))
        );
        let win = SessionLine::Window { w: 1600, h: 900 };
        assert_eq!(win.render(), r#"{"window":{"w":1600,"h":900}}"#);
        assert_eq!(parse(win), Some(SessionEvent::Window { w: 1600, h: 900 }));
        let snap = punktfunk_core::hud::StatsSnapshot {
            width: 1280,
            received: 60,
            ..Default::default()
        };
        match parse(SessionLine::Stats(&snap)) {
            Some(SessionEvent::Stats(s)) => assert_eq!((s.width, s.received), (1280, 60)),
            other => panic!("stats parsed as {other:?}"),
        }

        use crate::session_control::{ModeSpec, Reason, Rejected, State};
        let hello = SessionLine::Hello {
            version: "1.2.3",
            commands: &["quit", "mute"],
        };
        assert_eq!(
            hello.render(),
            r#"{"hello":{"version":"1.2.3","commands":["quit","mute"]}}"#
        );
        let state = State {
            mode: ModeSpec {
                w: 1920,
                h: 1080,
                mhz: 60_000,
            },
            mute: false,
            stats: StatsVerbosity::Off,
            mouse: crate::settings::MouseMode::Capture,
            fullscreen: true,
        };
        assert_eq!(
            SessionLine::State(&state).render(),
            r#"{"state":{"mode":{"w":1920,"h":1080,"hz":60},"mute":false,"stats":"off","mouse":"capture","fullscreen":true}}"#
        );
        let rejected = Rejected::new(r#"{"volume":3}"#, Reason::Unknown, "no such command");
        assert_eq!(
            SessionLine::Rejected(&rejected).render(),
            r#"{"rejected":{"line":"{\"volume\":3}","reason":"unknown","detail":"no such command"}}"#
        );
    }

    /// No GPU and no store. Host, launch, clipboard, timeout, bitrate, codec, the ring and
    /// the window's settings come from the plan. Caps are the wire bits, not whatever the
    /// helper returns.
    #[test]
    fn session_params_carry_the_plan_without_a_gpu() {
        let h = host(
            "Desk",
            "192.168.1.50",
            "11111111-2222-4333-8444-555555555555",
            &"ab".repeat(32),
        );
        let plan = ConnectPlan {
            host: HostTarget::from(&h),
            launch: Some("steam:570".into()),
            profile: Some("9a3f1c2b7e40".into()),
            preset: None,
            preset_override: None,
            settings: Settings {
                bitrate_kbps: 42_000,
                pyrowave_bpp: 1.2,
                codec: "av1".into(),
                enable_444: true,
                overlay_actions: r#"{"v":2,"ring":["stats"]}"#.into(),
                shortcuts: r#"{"v":1,"bindings":[]}"#.into(),
                vsync: false,
                invert_scroll: true,
                fullscreen_on_stream: true,
                ..Default::default()
            },
            overrides: None,
            wake: false,
            connect_timeout_secs: Some(45),
            tofu: false,
            clipboard: true,
            prompts_unlock: false,
            controller: false,
        };
        let force_software = Arc::new(AtomicBool::new(false));
        let probes = |hdr_enabled: bool, hevc_444_hardware: bool| Probes {
            mode: Mode {
                width: 2560,
                height: 1440,
                refresh_hz: 10,
                refresh_mhz: 0,
            },
            identity: ("client".into(), "desk".into()),
            vulkan: None,
            force_software: Arc::clone(&force_software),
            gamepad: GamepadPref::Xbox360,
            hdr_enabled,
            display_hdr: Some(HdrMeta::default()),
            hevc_444_hardware,
            stats_verbosity: StatsVerbosity::Detailed,
        };
        let params = plan.session_params([9; 32], probes(false, false));
        assert_eq!(params.host, plan.host.addr);
        assert_eq!(params.port, plan.host.port);
        assert_eq!(params.launch, plan.launch);
        assert_eq!(params.clipboard, plan.clipboard);
        assert_eq!(
            params.connect_timeout,
            Duration::from_secs(plan.connect_timeout_secs.unwrap())
        );
        assert_eq!(params.bitrate_kbps, plan.settings.bitrate_kbps);
        assert_ne!(plan.settings.bitrate_kbps, Settings::default().bitrate_kbps);
        assert_eq!(params.overlay_actions, plan.settings.overlay_actions);
        assert_eq!(params.shortcuts, plan.settings.shortcuts);
        assert!(!params.vsync && params.invert_scroll && params.fullscreen);
        assert_eq!(
            params.render_scale_max_dim, 8192,
            "the av1 ceiling, not H.264's"
        );
        assert_eq!(params.pyrowave_bpp_x100, 120);
        assert_eq!(
            params.preferred_codec,
            punktfunk_core::quic::CodecPreference::Known(punktfunk_core::quic::Codec::Av1)
        );
        assert_ne!(plan.settings.codec, Settings::default().codec);
        assert_eq!(params.exclude_codecs, 0);
        assert_eq!(params.want_444, plan.settings.enable_444);
        assert!(params.vulkan.is_none());
        assert!(params.display_hdr.is_none());
        assert_eq!(
            params.video_caps,
            punktfunk_core::quic::VIDEO_CAP_MULTI_SLICE
        );
        assert_eq!(
            params.mode,
            Mode {
                width: 2560,
                height: 1440,
                refresh_hz: 30,
                refresh_mhz: 0,
            }
        );
        assert_eq!(params.pin, Some([9; 32]));
        assert_eq!(params.identity, ("client".into(), "desk".into()));
        assert_eq!(params.gamepad, GamepadPref::Xbox360);
        assert_eq!(params.stats_verbosity, StatsVerbosity::Detailed);
        assert!(Arc::ptr_eq(&params.force_software, &force_software));
        // A setup refusal before any frame reads as a waking host until the window shuts.
        let setup = Some(punktfunk_core::reject::RejectReason::SetupFailed);
        assert!(params.auto_wake && params.settle_until.is_none() && params.not_ready(setup, 0));
        assert!(!params.not_ready(setup, 1), "it streamed");
        let mut settling = params.clone();
        settling.settle_until = Some(std::time::Instant::now() + Duration::from_secs(5));
        assert!(settling.not_ready(setup, 0));
        settling.settle_until = Some(std::time::Instant::now());
        assert!(!settling.not_ready(setup, 0), "the window shut");
        let mut no_wake = plan.clone();
        no_wake.settings.auto_wake = false;
        assert!(!no_wake
            .session_params([9; 32], probes(false, false))
            .not_ready(setup, 0));

        let hdr = plan.session_params([9; 32], probes(true, false));
        assert_eq!(
            hdr.video_caps,
            punktfunk_core::quic::VIDEO_CAP_MULTI_SLICE
                | punktfunk_core::quic::VIDEO_CAP_10BIT
                | punktfunk_core::quic::VIDEO_CAP_HDR
        );
        assert!(hdr.display_hdr.is_some());

        let chroma = plan.session_params([9; 32], probes(false, true));
        assert_eq!(
            chroma.video_caps,
            punktfunk_core::quic::VIDEO_CAP_MULTI_SLICE | punktfunk_core::quic::VIDEO_CAP_444
        );
        assert!(chroma.want_444);
        assert!(chroma.display_hdr.is_none());

        let mut declined = plan.clone();
        declined.settings.hdr_enabled = false;
        let off = declined.session_params([9; 32], probes(true, false));
        assert_eq!(off.video_caps, punktfunk_core::quic::VIDEO_CAP_MULTI_SLICE);
        assert!(
            off.display_hdr.is_none(),
            "the volume stays off with HDR off"
        );
    }

    /// The host's overrides fit the asked mode to this panel and codec (the shared vectors
    /// 1, 4, 5 and 8); their HDR and pad are in the spec's settings before a probe reads them.
    #[test]
    fn game_overrides_reach_the_hello() {
        let raw = include_str!("../../../../clients/shared/game-override-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).expect("vectors parse");
        let mode = |a: &serde_json::Value| {
            let n = |i: usize| a[i].as_u64().expect("number") as u32;
            Mode {
                width: n(0),
                height: n(1),
                refresh_hz: n(2),
                refresh_mhz: 0,
            }
        };
        let probes = |native: Mode, hdr_enabled: bool| Probes {
            mode: native,
            identity: ("client".into(), "desk".into()),
            vulkan: None,
            force_software: Arc::default(),
            gamepad: GamepadPref::Auto,
            hdr_enabled,
            display_hdr: None,
            hevc_444_hardware: false,
            stats_verbosity: StatsVerbosity::Normal,
        };
        let h = host(
            "Desk",
            "192.168.1.50",
            "11111111-2222-4333-8444-555555555555",
            &"ab".repeat(32),
        );
        let fit_rows = file["fit"].as_array().expect("fit rows");
        for row in [0, 3, 4, 7].map(|i| &fit_rows[i]) {
            let asked = mode(&row["mode"]);
            let settings = Settings {
                width: asked.width,
                height: asked.height,
                refresh_hz: asked.refresh_hz,
                ..Default::default()
            };
            let mut plan = ConnectPlan::resolve(
                &h,
                Some("steam:570"),
                None,
                &PresetsFile::default(),
                &settings,
            );
            plan.overrides = Some(GameOverrides {
                lines: row["lines"].as_u64().map(|v| v as u32),
                hz: row["hz"].as_u64().map(|v| v as u32),
                beyond_screen: row["beyond_screen"].as_bool().unwrap_or(false),
                ..Default::default()
            });
            let params = plan.session_params([9; 32], probes(mode(&row["native"]), false));
            assert_eq!(params.mode, mode(&row["expect"]), "{}", row["why"]);
            assert!(params.host_overrides);
        }

        let device = Settings {
            codec: "av1".into(),
            hdr_enabled: false,
            gamepad: "xboxone".into(),
            ..Default::default()
        };
        let mut plan = ConnectPlan::resolve(
            &h,
            Some("steam:570"),
            None,
            &PresetsFile::default(),
            &device,
        );
        plan.overrides = Some(GameOverrides {
            hdr: Some(true),
            gamepad: Some("dualsense".into()),
            ..Default::default()
        });
        let spec = plan.spec(false);
        assert!(
            spec.settings.hdr_enabled,
            "the session's HDR gate reads this"
        );
        assert_eq!(
            spec.settings.gamepad, "dualsense",
            "the session's pad probe reads this"
        );
        assert!(
            !plan.settings.hdr_enabled,
            "the plan keeps the device's own"
        );
        let params = plan.session_params(
            [9; 32],
            probes(mode(&serde_json::json!([1920, 1080, 60])), true),
        );
        assert_ne!(params.video_caps & punktfunk_core::quic::VIDEO_CAP_HDR, 0);
        assert_eq!(
            params.hud_preset().as_deref(),
            Some("set by the host for this game")
        );
        let named = SessionParams {
            preset: Some("Work".into()),
            ..params.clone()
        };
        assert_eq!(
            named.hud_preset().as_deref(),
            Some("Work \u{b7} set by the host for this game")
        );

        plan.overrides = None;
        let params = plan.session_params(
            [9; 32],
            probes(mode(&serde_json::json!([1920, 1080, 60])), true),
        );
        assert_eq!(
            params.video_caps & punktfunk_core::quic::VIDEO_CAP_HDR,
            0,
            "the device's off"
        );
        assert!(params.hud_preset().is_none());
    }

    /// Above 1x the connect names the chosen size as its view beside the scaled mode; 1x and
    /// below name none. An override that brings the mode down to the view drops it.
    #[test]
    fn the_connect_names_the_view_above_1x() {
        let h = host(
            "Desk",
            "192.168.1.50",
            "11111111-2222-4333-8444-555555555555",
            &"ab".repeat(32),
        );
        let params = |render_scale: f64, lines: Option<u32>| {
            let settings = Settings {
                width: 1366,
                height: 768,
                render_scale,
                ..Default::default()
            };
            let mut plan = ConnectPlan::resolve(
                &h,
                Some("steam:570"),
                None,
                &PresetsFile::default(),
                &settings,
            );
            plan.overrides = lines.map(|l| GameOverrides {
                lines: Some(l),
                ..Default::default()
            });
            let p = plan.session_params(
                [9; 32],
                Probes {
                    mode: Mode {
                        width: 1920,
                        height: 1080,
                        refresh_hz: 60,
                        refresh_mhz: 0,
                    },
                    identity: ("client".into(), "desk".into()),
                    vulkan: None,
                    force_software: Arc::default(),
                    gamepad: GamepadPref::Auto,
                    hdr_enabled: false,
                    display_hdr: None,
                    hevc_444_hardware: false,
                    stats_verbosity: StatsVerbosity::Normal,
                },
            );
            ((p.mode.width, p.mode.height), p.view)
        };
        let view = Some((1366, 768));
        assert_eq!(params(1.5, None), ((2048, 1152), view));
        assert_eq!(params(2.0, None), ((2732, 1536), view));
        assert_eq!(params(1.0, None), ((1366, 768), None));
        assert_eq!(params(0.5, None), ((682, 384), None));
        assert_eq!(params(2.0, Some(1080)), ((1920, 1080), view));
        assert_eq!(params(2.0, Some(768)), ((1366, 768), None));
        assert_eq!(params(2.0, Some(720)), ((1280, 720), None));
    }

    /// `spawn_session_with_unlock` forwards `--unlock-stdin` and the encoded unlock frame to the
    /// child when `Some(unlock)` is given, and leaves stdin empty with no flag when `None`.
    #[cfg(unix)]
    #[test]
    fn spawn_session_with_unlock_forwards_frame_over_stdin() {
        let h = host(
            "Desk",
            "192.168.1.50",
            "11111111-2222-4333-8444-555555555555",
            &"ab".repeat(32),
        );
        let plan = ConnectPlan::resolve(
            &h,
            None,
            None,
            &PresetsFile::default(),
            &Settings::default(),
        );
        let dir = tempfile::tempdir().unwrap();

        let run = |name: &str, unlock: Option<punktfunk_core::quic::v2::msg::ProfileUnlock>| {
            let args_file = dir.path().join(format!("{name}.args"));
            let stdin_file = dir.path().join(format!("{name}.stdin"));
            let mut cmd = Command::new("/bin/sh");
            cmd.args([
                "-c",
                "af=$1; sf=$2; shift 2; printf '%s\\n' \"$@\" > \"$af\"; cat > \"$sf\"",
                "_",
            ])
            .arg(&args_file)
            .arg(&stdin_file);
            let (tx, rx) = std::sync::mpsc::channel();
            spawn_session_with_cmd(cmd, None, &plan, None, unlock, move |ev| {
                let _ = tx.send(ev);
            })
            .unwrap();
            while let Ok(ev) = rx.recv() {
                if matches!(ev, SessionEvent::Exited(_)) {
                    break;
                }
            }
            (
                std::fs::read_to_string(&args_file).unwrap(),
                std::fs::read(&stdin_file).unwrap(),
            )
        };

        let unlock = crate::unlock::prompt_unlock(
            punktfunk_core::quic::v2::msg::Zeroizing::new(b"s3cr3t".to_vec()),
            false,
            None,
        )
        .unwrap();
        let (args, stdin) = run("with", Some(unlock));
        assert!(args.lines().any(|a| a == UNLOCK_STDIN_ARG), "args: {args}");
        let (_, back) = read_secrets(&stdin[..], false, true, false).unwrap();
        assert_eq!(back.unwrap().secret.as_slice(), b"s3cr3t");

        let (args, stdin) = run("without", None);
        assert!(!args.lines().any(|a| a == UNLOCK_STDIN_ARG), "args: {args}");
        assert!(stdin.is_empty());
    }
}
