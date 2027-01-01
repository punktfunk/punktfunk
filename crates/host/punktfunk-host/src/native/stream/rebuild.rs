//! Everything that swaps the pipeline under a running stream: a Gaming↔Desktop session switch,
//! a mirror set to another monitor, a client mode switch, a codec ask, content that turned HDR
//! or SDR, a pointer the encoder
//! can't draw, the Windows topology re-assert, capture loss, a source that changed size with no
//! client Reconfigure, and a rate the encoder cannot take in place.
//! Each site drains its ask into [`StreamState::rebuild`], the one performer: it plans the
//! rebuild ([`rebuild_plan::plan`]), prepares, builds, then commits through
//! [`StreamState::swap_pipeline`] and the plan's epilogue, or rolls back.

#[cfg(target_os = "linux")]
use super::cursor::settle_portal_cursor;
use super::pipeline::{build_pipeline, build_pipeline_with_retry, BuildRequest, Pipeline};
#[cfg(target_os = "linux")]
use super::pipeline::{display_mode_for, reattach_pipeline};
use super::rebuild_plan::{
    self, Build, DisplayChange, Rate, RebuildAsk, RebuildFacts, RebuildPlan, Screens, Tell,
};
use super::state::{announce_gap_since, announce_pipeline_gap, StreamState};
use super::swap::Next;
use super::*;
use crate::bringup::Trace;
use crate::encode_recovery::{
    count_capture_loss, follow_source_mode, is_permanent_build_error, rebuild_after_capture_loss,
    CaptureLossRebuild, EncoderWatchdog, RebuildBudget, SourceFollow,
};
use crate::native::geometry::{Geometry, Hold, Tenure};
use crate::session_plan::open_session_encoder_with;

impl CaptureLossRebuild for StreamState {
    type Built = Pipeline;

    fn plane(&self) -> crate::events::Plane {
        self.facts.conn.plane()
    }

    /// Re-attach before creating another display: on KWin a create is a new virtual output, and
    /// a burst of them wedges the compositor into placeholder screens.
    #[cfg(target_os = "linux")]
    fn reattach(&mut self, keepalive: Box<dyn Send>) -> Option<Pipeline> {
        let lease = self.live.lease.clone()?;
        let req = self.build_request(self.live.geometry.intent(), self.live.bitrate_kbps);
        match reattach_pipeline(&mut self.display.vd, lease, keepalive, &req) {
            Ok(p) => {
                tracing::info!(
                    node_id = p.node_id,
                    "capture loss: re-attached to the live output — no new display"
                );
                Some(p)
            }
            Err(e2) => {
                tracing::warn!(error = %format!("{e2:#}"),
                    "capture loss: re-attach to the live output failed — creating another");
                None
            }
        }
    }

    /// Only a Linux capturer hands back a keepalive.
    #[cfg(not(target_os = "linux"))]
    fn reattach(&mut self, _keepalive: Box<dyn Send>) -> Option<Pipeline> {
        None
    }

    /// Re-detect the live compositor unless `PUNKTFUNK_COMPOSITOR` pins it, then build once.
    fn build(&mut self, first: bool) -> Result<Pipeline> {
        if pf_host_config::config().compositor.is_none() {
            self.retarget_to_live_session();
        }
        let req = self.build_request(self.live.geometry.intent(), self.live.bitrate_kbps);
        build_pipeline_with_retry(
            &mut self.display.vd,
            &req,
            &self.facts.life.lease_quit(),
            self.facts.life.stop_flag(),
            self.live.cur_display_gen,
            // A later pass is attempt 2: the capturer's own first-frame wait, not the short one.
            if first { 1..=1 } else { 2..=2 },
            None,
        )
    }

    fn ending(&self) -> bool {
        self.facts.life.stopping()
    }

    /// The compositor this session runs on now: each attempt's re-detection can move it.
    fn budget_compositor(&self) -> Option<crate::vdisplay::Compositor> {
        Some(self.display.compositor)
    }
}

/// Isolated gamescope keeps its pinned injector and must not steal the shared backend
/// (last-write-wins). Everyone else gets the shared sender plus `set_backend_id`; a seat's
/// desktop keeps the backend its runner picked.
#[cfg(target_os = "linux")]
fn repoint_session_input(
    input_route: &super::input::InputRoute,
    shared: &crate::inject::InputSender,
    session: Option<&crate::inject::InputSender>,
    compositor: crate::vdisplay::Compositor,
    route: Option<&crate::vdisplay::GamescopeRoute>,
) {
    match session.filter(|_| crate::compositor_route::session_is_isolated(compositor, route)) {
        Some(tx) => input_route.set(tx.clone()),
        None => {
            input_route.set(shared.clone());
            crate::inject::set_backend_id(&crate::seats::session_switch::input_backend_id(
                compositor,
            ));
        }
    }
}

/// A pipeline on `vd` the way `build` says: one build, or bring-up's retry over its attempts.
/// `supersedes` is the display generation it replaces.
fn build_on(
    vd: &mut Box<dyn crate::vdisplay::VirtualDisplay>,
    req: &BuildRequest,
    life: &crate::lifecycle::Lifecycle,
    supersedes: Option<u64>,
    build: &Build,
    trace: Option<&crate::bringup::Trace>,
) -> Result<Pipeline> {
    let quit = &life.lease_quit();
    match build {
        Build::Retry(attempts) => build_pipeline_with_retry(
            vd,
            req,
            quit,
            life.stop_flag(),
            supersedes,
            attempts.clone(),
            trace,
        ),
        _ => build_pipeline(vd, req, quit, supersedes, None, trace),
    }
}

/// What a build hands the commit.
struct Built {
    next: Next,
    /// The rate the build opened at, kbps.
    rate_kbps: u32,
    /// The display a session switch opened; it replaces the live one.
    vd: Option<Box<dyn crate::vdisplay::VirtualDisplay>>,
}

impl Built {
    fn pipeline(pipe: Pipeline, vd: Option<Box<dyn crate::vdisplay::VirtualDisplay>>) -> Self {
        Built {
            rate_kbps: pipe.bitrate_kbps,
            next: Next::Pipeline(pipe),
            vd,
        }
    }
}

/// What became of an ask.
pub(super) enum Rebuilt {
    /// Nothing needed rebuilding.
    Unchanged,
    Built,
    /// The build failed; the stream runs what it ran.
    Kept(anyhow::Error),
}

/// What the session ran before a rebuild changed it: a failed build restores it, the commit
/// compares against it.
struct Before {
    plan: crate::session_plan::SessionPlan,
    bit_depth: u8,
    format_facts: super::super::handshake::FormatFacts,
    composite: (bool, bool),
    params: crate::vdisplay::SessionParams,
    compositor: crate::vdisplay::Compositor,
    tenure: Tenure,
}

/// A rebuild between prepare and commit.
struct Prepared {
    before: Before,
    /// The request the session's displays open with once this commits.
    params: Option<crate::vdisplay::SessionParams>,
    /// The live display was handed the new request's HDR and cursor.
    shown: bool,
    /// The display change was refused: nothing is built and the plan rolls back.
    refused: Option<anyhow::Error>,
    /// The session switch's launch, for the display it opens.
    launch: Option<String>,
    /// The lost capturer's keepalive, for the re-attach.
    keepalive: Option<Box<dyn Send>>,
}

/// The one rebuild performer: [`StreamState::rebuild`] and the steps it runs.
impl StreamState {
    /// What [`rebuild_plan::plan`] reads, the display's holders as the registry has them now.
    fn rebuild_facts(&self) -> RebuildFacts {
        let (tenure, generation) = (self.display.tenure, self.live.cur_display_gen);
        RebuildFacts {
            intent: self.live.geometry.intent(),
            rate_kbps: self.live.bitrate_kbps,
            plan: self.plan,
            compositor: self.display.compositor,
            mode_fixed: self.mode_fixed(),
            bitrate_auto: self.facts.terms.bitrate_auto(),
            pyrowave_max_kbps: self.facts.knobs.pyrowave_max_kbps,
            seen_reassert_gen: self.seen_reassert_gen,
            follows_session: pf_host_config::config().compositor.is_none(),
            windows: cfg!(target_os = "windows"),
            tenure,
            hold: tenure.hold(generation, crate::vdisplay::registry::shared),
            vr: self.vr.is_some(),
            video_caps: self.facts.format_facts.video_caps,
            connect_caps: self.facts.terms.hello.video_caps,
            runs_exact: crate::native::handshake::runs_exact_rate,
        }
    }

    /// Whether the live display keeps its mode: its route does ([`mode_is_fixed`]), or its
    /// gamescope is not this session's alone to move. Read before a capture is stopped for a
    /// move that would be refused.
    ///
    /// [`mode_is_fixed`]: crate::native::caps::mode_is_fixed
    fn mode_fixed(&self) -> bool {
        let d = &self.display;
        #[cfg(target_os = "linux")]
        if d.compositor.output().is_the_game()
            && self.live.lease.as_ref().is_some_and(|l| !l.moves_alone())
        {
            return true;
        }
        crate::native::caps::mode_is_fixed(Some(d.compositor), d.vd_params.route.as_ref())
    }

    /// Plan `ask` and perform it: prepare (snapshot what it changes, apply the display change),
    /// build, then commit or roll back. `Err` only where the plan ends the session on a failed
    /// build. The live mode asked again still tells the control task what is delivered (S5-6),
    /// and an HDR ask for the format that runs is answered with the codec that runs.
    /// A VR session has no display: it rebuilds its encoder for a rate or its game's range, and
    /// keeps everything else.
    pub(super) fn rebuild(&mut self, ask: RebuildAsk) -> Result<Rebuilt> {
        if self.vr.is_some() && !matches!(ask, RebuildAsk::Bitrate(_) | RebuildAsk::Content(_)) {
            return Ok(Rebuilt::Kept(anyhow::anyhow!(
                "a vr session has no display to rebuild"
            )));
        }
        let Some(plan) = rebuild_plan::plan(&ask, &self.rebuild_facts()) else {
            match ask {
                RebuildAsk::Mode(asked) => {
                    self.tell(self.live.geometry.delivered() != asked.mode())
                }
                RebuildAsk::Hdr(_) => {
                    let _ = self.ends.format_result_tx.send(Some(self.plan.codec));
                }
                _ => {}
            }
            return Ok(Rebuilt::Unchanged);
        };
        self.perform(plan, ask, Self::build)
    }

    /// [`Self::rebuild`] past its plan, with `build` the step a test scripts.
    fn perform(
        &mut self,
        plan: RebuildPlan,
        ask: RebuildAsk,
        build: impl FnOnce(&mut Self, &RebuildPlan, &mut Prepared, Option<&Trace>) -> Result<Built>,
    ) -> Result<Rebuilt> {
        let t0 = std::time::Instant::now();
        let trace = plan
            .trace
            .map(|kind| Trace::start(kind, self.shared.resize_ms.clone()));
        let mut prep = self.prepare(&plan, ask);
        let built = match prep.refused.take() {
            Some(refused) => Err(refused),
            None => build(self, &plan, &mut prep, trace.as_deref()),
        };
        match built {
            Ok(built) => {
                self.commit(&plan, built, prep, t0, trace.as_deref());
                Ok(Rebuilt::Built)
            }
            Err(e) => {
                self.roll_back(&plan, prep, t0);
                if plan.rollback.ends {
                    Err(e)
                } else {
                    Ok(Rebuilt::Kept(e))
                }
            }
        }
    }

    /// Snapshot what the plan changes, take the ask's payload — the framing of the intent the
    /// plan builds goes into the session plan — and apply its display change:
    /// a joiner that stops joining, a switch's env, route, format and cursor plan, a codec's
    /// or an HDR ask's (refused where it would relight a display another session is on), the
    /// format of content that turned HDR or SDR, or the pointer painted in. An HDR ask is refused
    /// outright on a session that does not follow its source.
    fn prepare(&mut self, plan: &RebuildPlan, ask: RebuildAsk) -> Prepared {
        let d = &self.display;
        let mut prep = Prepared {
            before: Before {
                plan: self.plan,
                bit_depth: self.bit_depth,
                format_facts: self.facts.format_facts.clone(),
                composite: (d.gamescope_composite, d.metadata_composite),
                params: d.vd_params.clone(),
                compositor: d.compositor,
                tenure: d.tenure,
            },
            params: None,
            shown: false,
            refused: None,
            launch: None,
            keepalive: None,
        };
        match ask {
            RebuildAsk::SessionSwitch(sw) => {
                tracing::info!(from = self.display.compositor.id(), to = sw.compositor.id(),
                    kind = ?sw.kind, "session switch — rebuilding backend in place");
                // Being the only writer proves nothing: `setenv` races every concurrent `getenv`.
                if let Some(env) = sw.env {
                    crate::vdisplay::apply_session_env(&crate::vdisplay::ActiveSession {
                        kind: sw.kind,
                        env,
                        compositor_pid: None,
                    });
                }
                prep.launch = sw.launch;
            }
            RebuildAsk::Monitor(to) => {
                tracing::info!(from = ?self.mirrored(), to = %to,
                    "the streamed monitor moved — rebuilding on it");
                let hdr = self.follow_monitor(&to, plan.intent.mode());
                let route = self.display.vd_params.route.clone();
                let hw_cursor = self.retarget_cursor_plan(self.display.compositor, route.as_ref());
                prep.params = Some(crate::vdisplay::SessionParams {
                    screen: Some(crate::vdisplay::policy::DisplayTarget::Monitor(to)),
                    hdr,
                    hw_cursor,
                    ..self.display.vd_params.clone()
                });
            }
            RebuildAsk::Mode(asked) => {
                let (new_mode, view) = (asked.mode(), plan.intent.view());
                tracing::info!(?new_mode, ?view, "rebuilding pipeline for mode switch");
            }
            RebuildAsk::TopologyReassert(_) => tracing::info!(
                "exclusive-topology eviction bounced the virtual display's modes — rebuilding \
                 the capture attachment in place at the current mode"
            ),
            RebuildAsk::CaptureLost(keepalive) => prep.keepalive = keepalive,
            // Taking the keepalive stops the running capture: the next one attaches alone.
            RebuildAsk::Content(_) => {
                let feed = self.live.capturer.feed();
                prep.keepalive = feed.and_then(|f| f.take_keepalive());
            }
            // The rule reads the client's abilities as the connect stated them, less HDR on an
            // SDR ask.
            RebuildAsk::Hdr(hdr) if self.facts.format_facts.follows => {
                let connect = self.facts.terms.hello.video_caps;
                self.facts.format_facts.video_caps = rebuild_plan::hdr_caps(connect, hdr);
            }
            RebuildAsk::Hdr(_) => {
                prep.refused = Some(anyhow::anyhow!(
                    "an HDR ask on a session that does not follow its source"
                ));
            }
            // Not put back by a failed build: the next display paints the pointer in, and no
            // tick asks again.
            RebuildAsk::Pointer => self.display.pointer_painted = true,
            RebuildAsk::Format(_) | RebuildAsk::SourceMode(_) | RebuildAsk::Bitrate(_) => {}
        }

        if plan.stops_joining {
            tracing::info!(
                "the display this session joined has no other holder — building its own"
            );
            self.display.tenure.stop_joining();
            self.display.vd_params.join_live = false;
            self.display.vd.set_join_live(false);
        }
        match plan.display.filter(|_| prep.refused.is_none()) {
            Some(DisplayChange::Switch(to)) => {
                let own = crate::vdisplay::OwnGamescope::Never;
                let route = crate::vdisplay::resolve_gamescope_route(to, own);
                if to.settles_env() {
                    crate::vdisplay::settle_desktop_portal(to);
                }
                let hdr = self.follow_to(to, route.as_ref(), plan.intent.mode());
                let hw_cursor = self.retarget_cursor_plan(to, route.as_ref());
                // Asked again: what is kept now is not what was kept at the connect.
                #[cfg(target_os = "linux")]
                let game_kept = {
                    let isolation = (self.display.vd_params.isolation.as_ref()).map(|i| i.key());
                    let (route, mode) = (route.as_ref(), plan.intent.mode());
                    crate::session_launch::kept_range(to, route, isolation, mode, None, || None)
                        .is_some()
                };
                prep.params = Some(crate::vdisplay::SessionParams {
                    hdr,
                    hw_cursor,
                    #[cfg(target_os = "linux")]
                    game_kept,
                    route,
                    ..self.display.vd_params.clone()
                });
            }
            Some(DisplayChange::Format(codec)) => {
                let v = self.resolve_live(codec, plan.intent.mode());
                self.show(v.display_hdr, &mut prep);
                tracing::info!(from = ?prep.before.plan.codec, to = ?codec,
                    bit_depth = v.bit_depth, hdr = v.hdr, chroma = ?v.chroma,
                    "rebuilding the pipeline for a format change");
            }
            Some(DisplayChange::FormatKept(codec)) => {
                let read = self.joiners_read(self.display.vd_params.hdr);
                let v = self.resolve_live(codec, plan.intent.mode());
                if self.joiners_read(v.display_hdr) == read {
                    self.show(v.display_hdr, &mut prep);
                    tracing::info!(from = ?prep.before.plan.codec, to = ?codec,
                        "rebuilding the pipeline for a format change on a shared display");
                } else {
                    prep.refused = Some(anyhow::anyhow!(
                        "{codec:?} needs the display lit otherwise, and another session is on it"
                    ));
                }
            }
            Some(DisplayChange::Content(hdr)) => {
                self.facts.format_facts.content_hdr = Some(hdr);
                let v = self.resolve_live(self.plan.codec, plan.intent.mode());
                if self.vr.is_none() {
                    self.show(self.display.vd_params.hdr, &mut prep);
                }
                tracing::info!(
                    content_hdr = hdr,
                    bit_depth = v.bit_depth,
                    hdr = v.hdr,
                    "the content's HDR state moved — rebuilding in its range"
                );
            }
            Some(DisplayChange::Pointer) => {
                self.show(self.display.vd_params.hdr, &mut prep);
                tracing::info!(
                    "the encoder draws no pointer — rebuilding with the compositor's in the picture"
                );
            }
            // The ask carried the monitor into the request above.
            Some(DisplayChange::Monitor) | None => {}
        }
        prep
    }

    /// Run the handshake's depth, HDR and chroma rule on the session's facts for `codec` at
    /// `mode` (S2-5), and resolve the plan for it on `compositor` and `route`, or off any display
    /// for a VR session.
    fn resolve_format(
        &mut self,
        codec: crate::encode::Codec,
        mode: punktfunk_core::Mode,
        compositor: crate::vdisplay::Compositor,
        route: Option<&crate::vdisplay::GamescopeRoute>,
    ) -> super::super::handshake::Verdict {
        let v = self
            .facts
            .format_facts
            .resolve(codec, &self.facts.terms.encoder, mode);
        let (terms, tenure) = (&self.facts.terms, &self.display.tenure);
        self.plan = match self.vr {
            Some(_) => super::pipeline::plan_off_display(terms, codec, &v, tenure, false),
            None => super::pipeline::plan_for(terms, codec, &v, tenure, compositor, route),
        };
        self.bit_depth = v.bit_depth;
        v
    }

    /// The samples the session's capture hands out as the plan stands.
    fn sample_format(&self) -> crate::vdisplay::admission::SampleFormat {
        crate::vdisplay::admission::SampleFormat {
            bit_depth: self.bit_depth,
            chroma_444: self.plan.chroma.is_444(),
            full_range: self.plan.full_range(self.plan.hdr, self.bit_depth),
            hdr: self.plan.hdr,
        }
    }

    /// What a session joined to this display took at admission and does not follow: whether
    /// the display is lit in `hdr`, and the samples of a capture it shares.
    fn joiners_read(&self, hdr: bool) -> (bool, Option<crate::vdisplay::admission::SampleFormat>) {
        let shares = crate::vdisplay::admission::shares_capture(Some(self.display.compositor));
        (hdr, shares.then(|| self.sample_format()))
    }

    /// [`Self::resolve_format`] on the display the session runs.
    fn resolve_live(
        &mut self,
        codec: crate::encode::Codec,
        mode: punktfunk_core::Mode,
    ) -> super::super::handshake::Verdict {
        let route = self.display.vd_params.route.clone();
        self.resolve_format(codec, mode, self.display.compositor, route.as_ref())
    }

    /// Hand the live display `hdr` and the plan's cursor (S5-4), and make them its request.
    fn show(&mut self, hdr: bool, prep: &mut Prepared) {
        let route = self.display.vd_params.route.clone();
        let hw_cursor = self.retarget_cursor_plan(self.display.compositor, route.as_ref());
        self.display.vd.set_hdr(hdr);
        self.display.vd.set_hw_cursor(hw_cursor);
        prep.shown = true;
        prep.params = Some(crate::vdisplay::SessionParams {
            hdr,
            hw_cursor,
            ..self.display.vd_params.clone()
        });
    }

    /// Whether the display of a session on its way to `to` is lit in HDR. A session that
    /// follows its source runs the format rule for the new one; a session on a display
    /// another is on keeps the format they share.
    fn follow_to(
        &mut self,
        to: crate::vdisplay::Compositor,
        route: Option<&crate::vdisplay::GamescopeRoute>,
        mode: punktfunk_core::Mode,
    ) -> bool {
        if !self.facts.format_facts.follows || self.rebuild_facts().hold != Hold::Alone {
            return self.display.vd_params.hdr;
        }
        self.facts.format_facts = self.facts.format_facts.moved_to(to, route);
        self.resolve_format(self.plan.codec, mode, to, route)
            .display_hdr
    }

    /// [`Self::follow_to`] for a mirror on its way to the monitor `to`: the format rule reads
    /// that monitor from here on.
    fn follow_monitor(&mut self, to: &str, mode: punktfunk_core::Mode) -> bool {
        self.facts.format_facts.mirrored = Some(to.to_owned());
        if !self.facts.format_facts.follows || self.rebuild_facts().hold != Hold::Alone {
            return self.display.vd_params.hdr;
        }
        self.resolve_live(self.plan.codec, mode).display_hdr
    }

    /// The connector of the monitor this session's display mirrors now.
    pub(super) fn mirrored(&self) -> Option<String> {
        if self.vr.is_some() || !self.display.vd.kind().mirrors() {
            return None;
        }
        let wanted = self.display.vd_params.screen.clone();
        let wanted = wanted.and_then(crate::vdisplay::policy::DisplayTarget::into_monitor);
        wanted.or_else(|| self.facts.terms.mirrored().map(str::to_owned))
    }

    /// The plan's build: in place first where it says, else its pipeline or encoder.
    fn build(
        &mut self,
        plan: &RebuildPlan,
        prep: &mut Prepared,
        trace: Option<&Trace>,
    ) -> Result<Built> {
        if let (true, Some(t)) = (plan.in_place, trace) {
            if let Some((next, rate_kbps)) = self.in_place(plan, t) {
                return Ok(Built {
                    next,
                    rate_kbps,
                    vd: None,
                });
            }
            if self.end_on_game_exit() {
                anyhow::bail!("resize a gamescope whose game exited");
            }
        }
        match (&plan.build, plan.display) {
            // A VR test's buffers are no GPU's.
            #[cfg(all(test, target_os = "linux"))]
            (Build::Encoder, _) if self.vr.is_some() => {
                self.build_encoder(plan, super::vr::open_video)
            }
            (Build::Encoder, _) => self.build_encoder(plan, crate::encode::open_video),
            (Build::CaptureLoss, _) => {
                let pipe = self.build_after_loss(prep.keepalive.take())?;
                Ok(Built::pipeline(pipe, None))
            }
            (build, Some(change @ (DisplayChange::Switch(_) | DisplayChange::Monitor))) => {
                let client = prep.params.as_ref().unwrap_or(&self.display.vd_params);
                let (who, screen) = (client.client_fp, client.screen.clone());
                let mut vd = match change {
                    DisplayChange::Switch(to) => crate::vdisplay::open_for(to, who, screen)?,
                    _ => {
                        let monitor = crate::vdisplay::policy::DisplayTarget::into_monitor;
                        let to = screen
                            .and_then(monitor)
                            .context("the ask names no monitor")?;
                        let from = self.mirrored().context("the session mirrors no monitor")?;
                        let c = self.display.compositor;
                        crate::vdisplay::open_monitor(c, who, &from, &to)?
                    }
                };
                let params = crate::vdisplay::SessionParams {
                    launch: prep.launch.take(),
                    ..prep
                        .params
                        .clone()
                        .unwrap_or_else(|| self.display.vd_params.clone())
                };
                params.apply(&mut *vd);
                let req = BuildRequest {
                    who: params.client_fp,
                    glass: params.glass(),
                    ..self.build_request(plan.intent, plan.rate_kbps)
                };
                let pipe = build_on(&mut vd, &req, &self.facts.life, None, build, trace)?;
                Ok(Built::pipeline(pipe, Some(vd)))
            }
            (build, _) => {
                let req = self.build_request(plan.intent, plan.rate_kbps);
                let live_gen = self.live.cur_display_gen;
                let vd = &mut self.display.vd;
                let pipe = build_on(vd, &req, &self.facts.life, live_gen, build, trace)?;
                Ok(Built::pipeline(pipe, None))
            }
        }
    }

    /// The rate a build for `plan` runs once its encoder took `built`: a rate the plan priced
    /// follows the picture it encodes ([`Geometry::rate_kbps`]), an asked one stands.
    fn pricing<'a>(&self, plan: &'a RebuildPlan) -> impl Fn(&Geometry) -> u32 + use<'a> {
        let (auto, cap) = (
            self.facts.terms.bitrate_auto(),
            self.facts.knobs.pyrowave_max_kbps,
        );
        let session = self.plan;
        move |built| match plan.epilogue.rate {
            Rate::Built => built.rate_kbps(plan.rate_kbps, auto, &session, cap),
            Rate::Applied => plan.rate_kbps,
        }
    }

    /// The encoder alone, on the live capture at the rate it runs, through `open_video`, at the
    /// plan's rate as [`Self::pricing`] holds it. Its geometry is the live one reframed. Where
    /// only the content's range moved, the running encoder hands over what it can: every device
    /// and process opened anew is a frozen picture. One that has sent nothing in its range hands
    /// nothing over, since what made it fail may be one of them. At a new rate a software encoder
    /// hands over the mode its content put it in.
    fn build_encoder(
        &mut self,
        plan: &RebuildPlan,
        mut open_video: impl FnMut(
            &crate::encode::Resolved,
            crate::encode::OpenParams,
        ) -> Result<Box<dyn crate::encode::Encoder>>,
    ) -> Result<Built> {
        let ed = self.enc_now();
        let wire_seq_base = self.clock.next_au();
        let (intent, live, price) = (plan.intent, self.live.geometry, self.pricing(plan));
        let ranged = matches!(plan.display, Some(DisplayChange::Content(_)))
            && self.vr.as_ref().is_none_or(|vr| !vr.opening());
        let hands_over = ranged
            || (plan.reason == super::swap::SwapReason::Bitrate && !self.plan.encoder.is_gpu());
        let running = &mut self.live.enc;
        let (enc, framing) = open_session_encoder_with(
            &self.facts.terms.encoder,
            &self.plan,
            &*self.live.capturer,
            &self.live.frame,
            intent.framing(),
            live.hz(),
            |f| ed.enc_kbps(price(&live.reframed(intent, *f))) as u64 * 1000,
            self.bit_depth,
            self.facts.terms.client_hdr(),
            wire_seq_base,
            |encoder, p| match hands_over.then(|| running.hand_over(&p)).flatten() {
                Some(enc) => Ok(enc),
                None => open_video(encoder, p),
            },
        )?;
        let geometry = live.reframed(intent, framing);
        let rate_kbps = price(&geometry);
        let next = Next::Encoder {
            enc,
            geometry,
            resized: None,
        };
        Ok(Built {
            next,
            rate_kbps,
            vd: None,
        })
    }

    /// [`rebuild_after_capture_loss`] within a fresh budget. The QUIC keepalive holds the
    /// connection meanwhile: the client stays frozen on the last frame and resumes.
    fn build_after_loss(&mut self, keepalive: Option<Box<dyn Send>>) -> Result<Pipeline> {
        let budget = RebuildBudget::start();
        if pf_host_config::config().compositor.is_some() {
            let active = crate::vdisplay::detect_active_session();
            if crate::vdisplay::compositor_for_kind(active.kind) != Some(self.display.compositor) {
                tracing::warn!(
                    pinned = self.display.compositor.id(),
                    live = ?active.kind,
                    "capture lost while PUNKTFUNK_COMPOSITOR pins the backend and the \
                     live session no longer matches it — the pin disables \
                     session-following, so this rebuild can only retry the pinned \
                     backend; remove the pin to let the stream follow session switches"
                );
            }
        }
        rebuild_after_capture_loss(self, keepalive, &budget)
    }

    /// The Windows in-place mode set ([`Self::resize`]) for `plan`, and the rate its encoder
    /// opened at, as [`Self::pricing`] holds it. `None` = the full build runs.
    #[cfg(target_os = "windows")]
    fn in_place(&mut self, plan: &RebuildPlan, trace: &Trace) -> Option<(Next, u32)> {
        let recover_ring = plan.reason == super::swap::SwapReason::TopologyReassert;
        let price = self.pricing(plan);
        let next = self.resize(plan.intent, &price, trace, recover_ring)?;
        let rate_kbps = match &next {
            Next::Encoder { geometry, .. } => price(geometry),
            _ => plan.rate_kbps,
        };
        Some((next, rate_kbps))
    }

    /// Move the gamescope this session streams to the plan's mode, then attach the capture
    /// again. The running capture stops first: gamescope's node feeds one link, and changes
    /// size here. One that refuses the mode is captured at the mode it has, which the commit
    /// tells the client. `None` = no picture came back, and the plan's build runs.
    #[cfg(target_os = "linux")]
    fn in_place(&mut self, plan: &RebuildPlan, trace: &Trace) -> Option<(Next, u32)> {
        let mut lease = self.live.lease.clone()?;
        let keepalive = self.live.capturer.feed()?.take_keepalive()?;
        let params = &self.display.vd_params;
        let vd = &mut self.display.vd;
        let mode = display_mode_for(plan.intent.mode(), vd.kind());
        let (who, glass) = (params.client_fp, params.glass());
        let moved =
            crate::vdisplay::registry::resize_live(&mut **vd, lease.pool_gen(), mode, who, glass);
        let (mut intent, mut rate_kbps) = (self.live.geometry.intent(), self.live.bitrate_kbps);
        match moved {
            Some(mhz) => {
                trace.mark("display_resized");
                lease = lease.moved_to(mode, mhz);
                (intent, rate_kbps) = (plan.intent, plan.rate_kbps);
            }
            None => tracing::warn!(?mode, "gamescope kept its mode"),
        }
        let req = self.build_request(intent, rate_kbps);
        match reattach_pipeline(&mut self.display.vd, lease, keepalive, &req) {
            Ok(pipe) => {
                let rate_kbps = pipe.bitrate_kbps;
                Some((Next::Pipeline(pipe), rate_kbps))
            }
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "no picture after the resize");
                None
            }
        }
    }

    /// Nothing is moved in place here.
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    fn in_place(&mut self, _plan: &RebuildPlan, _trace: &Trace) -> Option<(Next, u32)> {
        None
    }

    /// Swap the build in, then the plan's epilogue: the display request it commits to, what later
    /// joiners read off it (colour, format, and the compositor and route it moved to), the input
    /// route, the cursor channel, what the session may do there, the rate, the further screens,
    /// who hears the mode, the gap. The swap's tell gives later joiners the mode.
    fn commit(
        &mut self,
        plan: &RebuildPlan,
        built: Built,
        prep: Prepared,
        t0: std::time::Instant,
        trace: Option<&Trace>,
    ) {
        let e = plan.epilogue;
        // The open frame is the old encoder's until the new one takes over: a failed build keeps
        // both, and the new encoder numbered its first AU past it.
        self.close_open_frame();
        self.swap_pipeline(built.next, plan.reason);
        let reopened = built.vd.is_some();
        if let Some(vd) = built.vd {
            self.display.vd = vd;
        }
        if let Some(DisplayChange::Switch(to)) = plan.display {
            self.display.compositor = to;
        }
        let format = self.sample_format();
        // The request every later display of this session starts from.
        if let Some(params) = prep.params {
            let stop = self.facts.life.stop_flag();
            crate::vdisplay::admission::publish_hdr(stop, params.hdr);
            crate::vdisplay::admission::publish_format(stop, format);
            self.display.vd_params = params;
        }
        // A capture loss retargets in its build, with no switch in the plan: compare, not ask.
        let moved = self.display.compositor != prep.before.compositor;
        let moved_or_rerouted = moved || self.display.vd_params.route != prep.before.params.route;
        if moved_or_rerouted || reopened {
            let d = &self.display;
            let mirrors = d.vd.kind().mirrors();
            let route = d.vd_params.route.as_ref();
            crate::vdisplay::admission::publish_display(
                self.facts.life.stop_flag(),
                d.compositor,
                crate::vdisplay::GamescopeRoute::captured(route, mirrors),
                d.vd_params.hdr,
                format,
                self.mirrored(),
            );
        }
        if e.input {
            self.repoint_input();
        }
        self.settle_forwarder();
        // Past the input's repoint: the injector answers for the compositor it points at.
        if moved_or_rerouted || self.plan.cursor_forward != prep.before.plan.cursor_forward {
            self.tell_caps();
        }
        match e.rate {
            Rate::Built => self.adopt_built_bitrate(built.rate_kbps),
            Rate::Applied => self.adopt_rebuilt_rate(plan.rate_kbps),
        }
        if e.screens == Screens::Rebase || (e.screens == Screens::RebaseIfMoved && moved) {
            self.rebase_screens();
        }
        if e.portal_cursor {
            #[cfg(target_os = "linux")]
            {
                self.display.no_overlay_means_off_output =
                    settle_portal_cursor(&*self.display.vd, &mut self.display.metadata_composite);
            }
        }
        let m = plan.intent.mode();
        if e.keyframe {
            self.live.enc.request_keyframe();
        }
        // The pacing clock restarts: the stall was the rebuild's, not encode falling behind.
        self.next = std::time::Instant::now();
        match (e.tell, plan.display) {
            (Some(Tell::Mode), _) => self.tell(self.live.geometry.delivered() != m),
            (Some(Tell::Correction), _) => self.tell(true),
            (
                Some(Tell::Codec),
                Some(DisplayChange::Format(codec) | DisplayChange::FormatKept(codec)),
            ) => {
                let _ = self.ends.format_result_tx.send(Some(codec));
            }
            _ => {}
        }
        // Reconfigured clears baselines, not the straddling window or slow start.
        match trace {
            Some(t) => {
                t.finish("pipeline_rebuilt");
                let total = t.total_slot().load(Ordering::Relaxed);
                announce_pipeline_gap(&self.ends.gap_tx, total);
            }
            None => announce_gap_since(&self.ends.gap_tx, t0),
        }
        // Capture rebuilt at the mode, which is what the eviction check would do: a topology
        // bump this rebuild caused is not somebody else's.
        if e.reassert_sync {
            self.seen_reassert_gen = crate::windows::idd::topology_reassert_gen();
        }
        self.record_format();
    }

    /// Tell the control task what the session may do on the compositor it runs on. A client that
    /// follows it hears of the pen and the touchpad once the compositor said it reads them.
    fn tell_caps(&self) {
        let compositor = Some(self.display.compositor);
        let route = self.display.vd_params.route.as_ref();
        let caps = crate::native::caps::LiveCaps::on(compositor, route, self.plan.cursor_forward);
        self.ends.caps.send(caps);
        #[cfg(target_os = "linux")]
        if self.facts.terms.follows_caps {
            self.ends.caps.ask_uinput(caps);
        }
    }

    /// Input follows the stream onto the compositor it runs on, with that compositor's route.
    fn repoint_input(&self) {
        #[cfg(target_os = "linux")]
        repoint_session_input(
            &self.ends.input_route,
            &self.ends.inj_shared_tx,
            self.ends.inj_session_tx.as_ref(),
            self.display.compositor,
            self.display.vd_params.route.as_ref(),
        );
        #[cfg(not(target_os = "linux"))]
        crate::inject::set_backend_id(crate::vdisplay::input_backend_id(self.display.compositor));
    }

    /// Put back what prepare changed, a joiner's tenure among it, then announce the stall and
    /// tell what still runs, as the plan's rollback says. The kept encoder was not polled while
    /// the build ran, so its stall watch starts again; the frames it owes stay owed.
    fn roll_back(&mut self, plan: &RebuildPlan, prep: Prepared, t0: std::time::Instant) {
        let Before {
            plan: old_plan,
            bit_depth,
            format_facts,
            composite,
            params,
            tenure,
            ..
        } = prep.before;
        (self.plan, self.bit_depth) = (old_plan, bit_depth);
        self.facts.format_facts = format_facts;
        let d = &mut self.display;
        (d.gamescope_composite, d.metadata_composite) = composite;
        if prep.shown {
            d.vd.set_hdr(params.hdr);
            d.vd.set_hw_cursor(params.hw_cursor);
        }
        if plan.stops_joining {
            d.vd.set_join_live(params.join_live);
        }
        (d.vd_params, d.tenure) = (params, tenure);
        self.clock.watchdog.restart();
        if plan.rollback.gap {
            announce_gap_since(&self.ends.gap_tx, t0);
        }
        match plan.rollback.tell {
            Some(Tell::Mode) => self.tell(true),
            Some(Tell::Codec) => {
                let _ = self.ends.format_result_tx.send(None);
            }
            Some(Tell::Rate) => self.keep_rate(plan.rate_kbps),
            Some(Tell::Correction) | None => {}
        }
    }
}

/// Every rebuild site but the rate's ([`StreamState::on_bitrate_request`]): each drains its ask
/// and hands it to [`StreamState::rebuild`].
impl StreamState {
    /// Follow the monitor this mirror is set to, once [`crate::vdisplay::screen_news`] says it
    /// may have moved: rebuild on the one policy names since, or the one the stream it shares
    /// moved to. A monitor that does not open keeps the stream where it is, and the next news
    /// asks again.
    pub(super) fn on_screen_news(&mut self) {
        let news = crate::vdisplay::screen_news();
        if self
            .followed
            .as_ref()
            .is_some_and(|(seen, _)| *seen == news)
        {
            return;
        }
        let client = self.display.vd_params.client_fp;
        let may_choose = crate::session_status::may_choose_screen(self.live_session.id);
        let stop = self.facts.life.stop_flag();
        let now = crate::vdisplay::Followed::now(client, may_choose, stop);
        let Some((_, was)) = self.followed.replace((news, now.clone())) else {
            return;
        };
        let Some(mirrored) = self.mirrored() else {
            return;
        };
        let fp = crate::vdisplay::policy::fp_hex(client);
        let shares = crate::vdisplay::policy::prefs()
            .get()
            .shares_monitor(fp.as_deref());
        let Some(to) = was.moved(&now, shares, &mirrored) else {
            return;
        };
        match self.rebuild(RebuildAsk::Monitor(to.clone())) {
            Ok(Rebuilt::Built) => {
                tracing::info!(from = %mirrored, to = %to, "streamed monitor switched");
            }
            Ok(Rebuilt::Unchanged) => {}
            Ok(Rebuilt::Kept(e)) | Err(e) => {
                tracing::warn!(from = %mirrored, to = %to, error = %format!("{e:#}"),
                    "the stream stays on its monitor — the other one did not open");
                // The policy write or the open aimed absolute input at the other monitor.
                crate::vdisplay::aim_input_at(self.display.compositor, &mirrored);
                self.followed = Some((news, was));
            }
        }
    }

    /// Follow the latest session switch, the watcher's or the seat's: rebuild the backend in
    /// place, with the session's display request, the switch's launch and the cursor plan of the
    /// compositor it switches to, and keep streaming. A launched game the old session takes
    /// down with it does not end the stream. A session on its own gamescope spawn is not the
    /// box's, and stays where it is when the box switches.
    pub(super) fn on_session_switch(&mut self) {
        let Some(sw) = self.ends.session_rx.try_iter().last() else {
            return;
        };
        #[cfg(target_os = "linux")]
        if sw.env.is_some()
            && crate::vdisplay::launch_is_nested(
                self.display.compositor,
                self.display.vd_params.route.as_ref(),
            )
        {
            tracing::debug!(
                to = ?sw.kind,
                "session switch: the box switched under a session on its own gamescope — staying"
            );
            return;
        }
        // The box's sessions end on a switch, and so does a seat's Game Mode; a seat's desktop
        // runs on under its Game Mode. A switch to the compositor the stream is on moves
        // nothing: the capture-loss rebuild followed it first.
        let leaves_its_apps = sw.compositor != self.display.compositor
            && (sw.env.is_some() || self.display.compositor.session().is_game_mode());
        if let Some(g) = self.game_life.as_ref().filter(|_| leaves_its_apps) {
            g.shared().end_with_session();
        }
        match self.rebuild(RebuildAsk::SessionSwitch(sw)) {
            Ok(Rebuilt::Built) => tracing::info!(
                compositor = self.display.compositor.id(),
                "session switch — backend rebuilt, stream continues"
            ),
            Ok(Rebuilt::Kept(e)) | Err(e) => {
                let chain = format!("{e:#}");
                let kind = if is_permanent_build_error(&chain) {
                    "permanent"
                } else {
                    "transient"
                };
                tracing::warn!(error = %chain, kind,
                    "session-switch rebuild failed — staying on the current backend");
            }
            Ok(Rebuilt::Unchanged) => {}
        }
    }

    /// The client's latest accepted mode and view: in place on Windows IDD-push and gamescope,
    /// else a full rebuild; a new view alone reopens the encoder; the mode and view the session
    /// already runs rebuild nothing. A failed rebuild stays on what runs and tells the client
    /// so; `Err` is a gamescope whose capture did not come back up. PyroWave re-resolves its pin
    /// for the new picture. What the asks say of the glass goes into the session's parameters
    /// first, so the rebuild hands the display that glass.
    pub(super) fn on_mode_switch(&mut self) -> Result<()> {
        let Some(asked) = self.ends.reconfig.try_iter().last() else {
            return Ok(());
        };
        let params = &mut self.display.vd_params;
        crate::native::wiring::SizesOnGlass::settle(self.ends.glass.try_iter(), params);
        let new_mode = asked.mode();
        // Held until the new mode is published: a join in between reads neither.
        let moves = self.display.compositor.output().is_the_game();
        let _claim =
            moves.then(|| crate::vdisplay::admission::move_format(self.facts.life.stop_flag()));
        let rebuilt = self.rebuild(RebuildAsk::Mode(asked));
        // The game quit during the resize, or the client left.
        if self.facts.life.stopping() {
            return Ok(());
        }
        if let Rebuilt::Kept(e) = rebuilt.context("capture gamescope again after a resize")? {
            tracing::warn!(error = %format!("{e:#}"), ?new_mode,
                "mode-switch rebuild failed — staying on the current mode");
        }
        Ok(())
    }

    /// The client's codec or HDR ask, vetted by the control task: rebuild at the current mode
    /// with the depth, HDR and chroma the handshake's rule gives the codec and the client's HDR
    /// wish. The control task acks from the outcome; a failed or refused rebuild keeps the old
    /// plan and pipeline. A gamescope session answers an HDR ask with its capture alone
    /// ([`Self::turn_capture`]), and `Err` is that capture not coming back up.
    pub(super) fn on_format_change(&mut self) -> Result<()> {
        use crate::native::wiring::FormatAsk;
        let Some(asked) = self.ends.format_rx.try_iter().last() else {
            return Ok(());
        };
        #[cfg(target_os = "linux")]
        if let FormatAsk::Hdr(hdr) = asked {
            if self.turn_capture(hdr)? {
                return Ok(());
            }
        }
        let ask = match asked {
            FormatAsk::Codec(codec) => RebuildAsk::Format(codec),
            FormatAsk::Hdr(hdr) => RebuildAsk::Hdr(hdr),
        };
        if let Ok(Rebuilt::Kept(e)) | Err(e) = self.rebuild(ask) {
            tracing::warn!(error = %format!("{e:#}"), ?asked,
                "format-change rebuild failed — staying on the current format");
        }
        Ok(())
    }

    /// The client's HDR ask on a session that follows its gamescope's content. A display lit
    /// otherwise is a new gamescope, which ends the game in the running one, so only the capture
    /// turns. SDR attaches it again in SDR and holds it there; HDR gives the range back to
    /// [`Self::on_content`]. A capture that shows SDR already is left alone. `false` where the
    /// format rule answers the ask instead: any other source, a shared display, or a display the
    /// rule turned SDR.
    #[cfg(target_os = "linux")]
    fn turn_capture(&mut self, hdr: bool) -> Result<bool> {
        let facts = self.rebuild_facts();
        let lit_as_asked = facts.video_caps == facts.connect_caps;
        let own = !facts.vr && facts.tenure.follows_content(facts.hold);
        let content = self.facts.format_facts.content_hdr;
        let Some(shows) = content.filter(|_| own && lit_as_asked) else {
            return Ok(false);
        };
        let mut answer = Some(self.plan.codec);
        if !hdr && shows && self.display.vd_params.hdr {
            let stop = self.facts.life.stop_flag();
            match crate::vdisplay::admission::move_format(stop) {
                Some(_claim) => self
                    .rebuild(RebuildAsk::Content(false))
                    .context("re-attach capture in SDR for the client")
                    .map(drop)?,
                None => answer = None,
            }
        }
        self.sdr_asked = !hdr && answer.is_some();
        let _ = self.ends.format_result_tx.send(answer);
        Ok(true)
    }

    /// The content on the session's gamescope turned HDR or SDR: stop the capture and attach
    /// it again in that range, the display lit as it is. `Err` when no capture comes back up.
    /// A display that is not lit in HDR streams SDR whatever it shows, and is left alone, as is
    /// one lit in HDR under a client that takes none. A client that asked for SDR gets HDR
    /// content in SDR too. A screen with company streams as it is lit, and a capture a joiner is
    /// on stays as it is: the watcher's next look asks again.
    #[cfg(target_os = "linux")]
    pub(super) fn on_content(&mut self) -> Result<()> {
        let facts = &self.facts.format_facts;
        let takes_hdr = facts.video_caps & punktfunk_core::quic::VIDEO_CAP_HDR != 0;
        let streamed = (facts.content_hdr).filter(|_| self.display.vd_params.hdr && takes_hdr);
        let generation = self.live.cur_display_gen;
        let Some(follow) = self.content.as_mut() else {
            return Ok(());
        };
        follow.point(streamed.is_some(), generation);
        let Some((streamed, look)) = streamed.zip(follow.look()) else {
            return Ok(());
        };
        let stop = self.facts.life.stop_flag();
        let hdr = (look && !self.sdr_asked) || crate::vdisplay::admission::company(stop);
        if hdr == streamed {
            return Ok(());
        }
        // Held until the new range is published: a join in between reads neither.
        let Some(_claim) = crate::vdisplay::admission::move_format(stop) else {
            return Ok(());
        };
        self.rebuild(RebuildAsk::Content(hdr))
            .context("re-attach capture in the content's range")?;
        Ok(())
    }

    /// Only gamescope names the HDR state of its content.
    #[cfg(not(target_os = "linux"))]
    pub(super) fn on_content(&mut self) -> Result<()> {
        Ok(())
    }

    /// An exclusive-topology eviction bounced the Windows IDD-push display's modes: re-attach
    /// capture in place at the current mode, or rebuild the pipeline outright. Ending the session
    /// on an idle desktop would just loop the client.
    pub(super) fn on_topology_reassert(&mut self) -> Result<()> {
        let generation = crate::windows::idd::topology_reassert_gen();
        self.rebuild(RebuildAsk::TopologyReassert(generation))
            .context(
                "exclusive-topology eviction recovery failed, and the full pipeline rebuild \
                 after it failed too",
            )
            .map(drop)
    }

    /// Capture failed. A VR session ends cleanly (`Ok(false)`) once stopped: an eviction raises
    /// the stop before it ends the source. Else it waits for a new source
    /// ([`Self::on_vr_lost`]). On Linux a dedicated game session whose game exited emits
    /// `game.exited` and ends cleanly; otherwise [`rebuild_after_capture_loss`], re-detecting the
    /// live compositor each attempt. `Err` = the rebuild budget or the rebuild count is exhausted.
    pub(super) fn on_capture_lost(&mut self, e: anyhow::Error) -> Result<bool> {
        if self.vr.is_some() {
            if self.facts.life.stopping() {
                return Ok(false);
            }
            return self.on_vr_lost(e).map(|()| true);
        }
        if self.end_on_game_exit() {
            return Ok(false);
        }
        let keepalive = count_capture_loss(
            self.facts.conn.plane(),
            &mut self.capture_rebuilds,
            e,
            &mut *self.live.capturer,
        )?;
        self.rebuild(RebuildAsk::CaptureLost(keepalive))?;
        tracing::info!(
            compositor = self.display.compositor.id(),
            "capture loss: pipeline rebuilt — stream resumes"
        );
        Ok(true)
    }

    /// A dedicated game session whose game exited: report it and end the session cleanly.
    #[cfg(target_os = "linux")]
    fn end_on_game_exit(&mut self) -> bool {
        let exited = self.display.vd_params.launch.is_some()
            && crate::session_settings::get().session_on_game_exit
            && crate::vdisplay::launch_is_nested(
                self.display.compositor,
                self.display.vd_params.route.as_ref(),
            )
            && crate::vdisplay::dedicated_game_exited(self.live.cur_node_id);
        if !exited {
            return false;
        }
        tracing::info!("dedicated game session: the game exited — ending the session cleanly");
        if let Some(g) = self.game_life.as_ref() {
            crate::gamelease::report_exit(&g.shared());
        }
        self.facts
            .life
            .end(crate::events::SessionEndReason::GameExited);
        self.facts
            .conn
            .close(punktfunk_core::quic::APP_EXITED_CLOSE_CODE, b"game exited");
        true
    }

    /// Only a Linux dedicated game session ends with its game.
    #[cfg(not(target_os = "linux"))]
    fn end_on_game_exit(&mut self) -> bool {
        let _ = (&self.live.cur_node_id, &self.game_life);
        false
    }

    /// [`follow_source_mode`]: reopen the encoder at the delivered size and make it the
    /// session's mode, PyroWave's rate re-resolved for it as on a mode switch, and tell the
    /// client. `Ok(false)` = the reopen failed and the tick is spent on the backoff. A VR
    /// session's frames change format with the game's range ([`Self::follow_vr_range`]).
    pub(super) fn follow_source_mode(&mut self) -> Result<bool> {
        let from = self.live.enc_src;
        let to = (
            self.live.frame.format,
            self.live.frame.width,
            self.live.frame.height,
        );
        if self.vr.is_some() && from.0 != to.0 {
            return self.follow_vr_range();
        }
        // What the live geometry delivers on the source's new frame.
        let source = punktfunk_core::video_fit::Reframe::full((to.1, to.2));
        let reopen = |st: &mut Self| {
            let live = st.live.geometry;
            let delivered = live.reframed(live.intent(), source).delivered();
            match st.rebuild(RebuildAsk::SourceMode(delivered)) {
                Ok(Rebuilt::Kept(e)) => Err(e.context(format!(
                    "the capture source changed to {}x{} {:?} mid-session and the encoder could \
                     not be reopened at it",
                    to.1, to.2, to.0
                ))),
                other => other.map(drop),
            }
        };
        fn retry(st: &mut StreamState) -> (&mut EncoderWatchdog, &mut std::time::Instant) {
            (&mut st.clock.watchdog, &mut st.next)
        }
        let interval = self.live.geometry.interval();
        match follow_source_mode(self, from, to, interval, reopen, retry)? {
            SourceFollow::Unchanged => Ok(true),
            SourceFollow::BackedOff => Ok(false),
            SourceFollow::Reopened(()) => {
                tracing::info!(
                    from = %format!("{}x{} {:?}", from.1, from.2, from.0),
                    to = %format!("{}x{} {:?}", to.1, to.2, to.0),
                    "the capture source changed mode mid-session with no client reconfigure — \
                     reopened the encoder at the delivered size"
                );
                Ok(true)
            }
        }
    }
}

/// What the capture-loss build re-detects each attempt.
impl StreamState {
    /// The request a rebuild opens a display with: the session's, at `hw_cursor` and `route` of
    /// the compositor it lands on. `launch` is `None`: a rebuild never starts the game again.
    fn reopen_params(
        &self,
        hw_cursor: bool,
        route: Option<crate::vdisplay::GamescopeRoute>,
    ) -> crate::vdisplay::SessionParams {
        crate::vdisplay::SessionParams {
            hw_cursor,
            route,
            launch: None,
            ..self.display.vd_params.clone()
        }
    }

    /// The session on another compositor, whose display the next build opens: at the rate it runs
    /// of what the client stated (`exact`, or whole hertz), in the format the rule gives it.
    fn land_on(
        &mut self,
        c: crate::vdisplay::Compositor,
        route: Option<&crate::vdisplay::GamescopeRoute>,
        exact: bool,
    ) {
        self.display.compositor = c;
        let g = self.live.geometry;
        let intent = g.intent().moved_to(exact);
        self.live.geometry = g.reframed(intent, g.reframe());
        self.display.vd_params.hdr = self.follow_to(c, route, intent.mode());
    }

    /// One capture-loss attempt's re-detection: follow the live session's compositor, opening a
    /// new backend with the session's request when it changed, at the rate and format it runs
    /// there ([`Self::land_on`]), and re-derive the cursor plan. Input follows on commit, onto
    /// the compositor the build landed on.
    fn retarget_to_live_session(&mut self) {
        let active = crate::vdisplay::detect_active_session();
        crate::vdisplay::observe_session_instance(&active);
        let Some(c) = crate::vdisplay::compositor_for_kind(active.kind) else {
            return;
        };
        crate::vdisplay::apply_session_env(&active);
        let rebuilt_route =
            crate::vdisplay::resolve_gamescope_route(c, crate::vdisplay::OwnGamescope::Never);
        let mut reopened = false;
        if c != self.display.compositor {
            if c.settles_env() {
                crate::vdisplay::settle_desktop_portal(c);
            }
            let params = &self.display.vd_params;
            match crate::vdisplay::open_for(c, params.client_fp, params.screen.clone()) {
                Ok(v) => {
                    tracing::info!(
                        from = self.display.compositor.id(),
                        to = c.id(),
                        "capture loss: active session switched compositor — retargeting"
                    );
                    self.display.vd = v;
                    reopened = true;
                }
                Err(e2) => tracing::warn!(error = %format!("{e2:#}"),
                    "capture loss: opening the newly-detected compositor failed — retrying"),
            }
        }
        if reopened {
            let shared = self.display.tenure.shares_capture();
            let exact = crate::native::handshake::runs_exact_rate(Some(c), shared);
            self.land_on(c, rebuilt_route.as_ref(), exact);
        }
        // Also when only the gamescope route changed: Attach and Spawn differ in who draws.
        let hw_cursor = self.retarget_cursor_plan(self.display.compositor, rebuilt_route.as_ref());
        self.display.vd_params.route = rebuilt_route.clone();
        self.display.vd_params.hw_cursor = hw_cursor;
        if reopened {
            self.reopen_params(hw_cursor, rebuilt_route)
                .apply(&mut *self.display.vd);
        } else {
            // The live display keeps the rest of its request, launch included.
            self.display.vd.set_hw_cursor(hw_cursor);
            self.display.vd.set_gamescope_route(rebuilt_route);
        }
    }
}
#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use super::super::swap::tests::{frame, Fake as Session, WIDE};
    use crate::native::geometry::tests::asked as ask;
    use crate::native::geometry::Intent;
    use punktfunk_core::video_fit::Reframe;

    /// The fake running `intent` on its live frame, one frame every `interval`, framed as
    /// `framing`.
    fn running(f: &mut Session, intent: Intent, interval: std::time::Duration, framing: Reframe) {
        let size = (f.st.live.frame.width, f.st.live.frame.height);
        f.st.live.geometry = Geometry::of(intent, size, interval, framing);
    }

    /// The fake framed for `view` at the mode it runs.
    fn frame_at(f: &mut Session, view: Option<(punktfunk_core::video_fit::VideoFit, (u32, u32))>) {
        let g = f.st.live.geometry;
        running(
            f,
            Intent::of(g.intent().mode(), view),
            g.interval(),
            g.reframe(),
        );
    }

    /// What a site leaves when nothing new runs: its build failed (the fake's display never
    /// comes up, its encoder never opens) or it had nothing to build. `gap` is `None` where the
    /// failure is too quick to announce.
    struct KeptRow {
        site: &'static str,
        /// Hands the loop its ask and runs the site.
        run: fn(&mut Session),
        gap: Option<bool>,
        /// The client hears the mode that still runs, as a correction.
        corrects: bool,
        codec: Option<crate::native::wiring::FormatOutcome>,
        rate: Option<AckReason>,
        /// The frame open on the wire before the rebuild still is.
        frame_open: bool,
    }

    fn wide() -> punktfunk_core::Mode {
        punktfunk_core::Mode {
            width: WIDE.0,
            height: WIDE.1,
            refresh_hz: 60,
            refresh_mhz: 0,
        }
    }

    const KEPT: &[KeptRow] = &[
        KeptRow {
            site: "mode switch to the live mode: nothing rebuilt, the delivered mode told (S5-6)",
            run: |f| {
                let (tx, rx) = std::sync::mpsc::channel();
                f.st.ends.reconfig = rx;
                tx.send(ask(f.st.live.geometry.intent().mode(), None))
                    .expect("the loop's end is open");
                f.st.on_mode_switch().expect("the stream goes on");
            },
            gap: Some(false),
            corrects: true,
            codec: None,
            rate: None,
            frame_open: true,
        },
        KeptRow {
            site: "mode switch (44692a0dc)",
            run: |f| {
                let (tx, rx) = std::sync::mpsc::channel();
                f.st.ends.reconfig = rx;
                tx.send(ask(wide(), None)).expect("the loop's end is open");
                f.st.on_mode_switch().expect("the stream goes on");
            },
            gap: Some(true),
            corrects: true,
            codec: None,
            rate: None,
            frame_open: true,
        },
        KeptRow {
            site: "codec change (S5-4)",
            run: |f| {
                let (tx, rx) = std::sync::mpsc::channel();
                f.st.ends.format_rx = rx;
                tx.send(crate::native::wiring::FormatAsk::Codec(
                    crate::encode::Codec::H264,
                ))
                .expect("the loop's end is open");
                f.st.on_format_change().expect("the session goes on");
            },
            gap: Some(true),
            corrects: false,
            codec: Some(None),
            rate: None,
            frame_open: true,
        },
        KeptRow {
            site: "source mode",
            run: |f| {
                f.st.live.frame = frame(WIDE);
                let followed = f.st.follow_source_mode().expect("within the reset budget");
                assert!(!followed, "the tick goes on the backoff");
            },
            gap: None,
            corrects: false,
            codec: None,
            rate: None,
            frame_open: true,
        },
        KeptRow {
            site: "bitrate (S7-4)",
            run: |f| {
                let (tx, rx) = std::sync::mpsc::channel();
                f.st.ends.bitrate_rx = rx;
                tx.send(f.st.live.bitrate_kbps / 2)
                    .expect("the loop's end is open");
                f.st.on_bitrate_request();
            },
            gap: None,
            corrects: false,
            codec: None,
            rate: Some(AckReason::EncoderLimit),
            frame_open: true,
        },
    ];

    /// A rebuild that lands nothing leaves the session on what it ran: its plan, depth, cursor
    /// plan, display request, rate, mode and epoch. Each column a row names is what the site
    /// tells or keeps.
    #[test]
    #[cfg_attr(
        target_os = "macos",
        ignore = "VideoToolbox opens the 16x16 test size, so no rebuild is refused"
    )]
    fn a_failed_rebuild_keeps_what_runs() {
        for row in KEPT {
            let site = row.site;
            let mut f = super::super::swap::tests::fake();
            f.st.display.vd_params.hdr = true;
            f.st.display.vd_params.hw_cursor = true;
            f.st.clock.wire_frame_open = true;
            let plan = format!("{:?}", f.st.plan);
            let live = &f.st.live;
            let (mode, rate, epoch) = (live.geometry.intent(), live.bitrate_kbps, live.epoch);
            let delivered = live.geometry.delivered();

            (row.run)(&mut f);

            assert_eq!(format!("{:?}", f.st.plan), plan, "{site}: plan");
            assert_eq!(f.st.bit_depth, 8, "{site}: depth");
            let d = &f.st.display;
            assert_eq!(
                (d.gamescope_composite, d.metadata_composite),
                (false, false),
                "{site}: composite"
            );
            assert_eq!(
                (d.vd_params.hdr, d.vd_params.hw_cursor),
                (true, true),
                "{site}: display request"
            );
            let shown = f.display.lock().unwrap();
            assert_eq!(
                (shown.hdr.unwrap_or(true), shown.hw_cursor.unwrap_or(true)),
                (true, true),
                "{site}: the display shows the request that runs"
            );
            drop(shown);
            assert_eq!(
                (
                    f.st.live.geometry.intent(),
                    f.st.live.bitrate_kbps,
                    f.st.live.epoch
                ),
                (mode, rate, epoch),
                "{site}: mode, rate, epoch"
            );
            if let Some(gap) = row.gap {
                assert_eq!(f.gaps.try_recv().is_ok(), gap, "{site}: gap");
            }
            let told = f.told.try_recv().ok().map(|d| (d.delivered, d.corrects));
            let corrected = row.corrects.then_some((delivered, true));
            assert_eq!(told, corrected, "{site}: what the client hears");
            assert_eq!(f.codecs.try_recv().ok(), row.codec, "{site}: codec outcome");
            let rate_told = f.rates.try_recv().ok().map(|(_, why)| why);
            assert_eq!(rate_told, row.rate, "{site}: rate outcome");
            assert_eq!(
                f.st.clock.wire_frame_open, row.frame_open,
                "{site}: open wire frame"
            );
        }
    }
    use super::super::swap::tests::{CountsKeyframes, SMALL};
    use crate::native::wiring::FormatOutcome;
    use std::sync::atomic::AtomicU32;

    /// What a scripted build hands the performer.
    #[derive(Clone, Copy)]
    enum Script {
        /// A pipeline of this size, opened at this rate.
        Pipeline((u32, u32), u32),
        /// A pipeline at [`SMALL`] on a display that runs the rate asked.
        AtRate,
        /// An encoder alone.
        Encoder,
        Fails,
    }

    const fn mode((width, height): (u32, u32), refresh_hz: u32) -> punktfunk_core::Mode {
        punktfunk_core::Mode {
            width,
            height,
            refresh_hz,
            refresh_mhz: 0,
        }
    }

    /// The fake's mode, and what its 16 ms interval delivers at each size: 62.5 Hz.
    const ASKED: punktfunk_core::Mode = mode(SMALL, 60);
    const INTERVAL: std::time::Duration = std::time::Duration::from_millis(16);
    const DELIVERED: punktfunk_core::Mode = punktfunk_core::Mode::exact(SMALL.0, SMALL.1, 62_500);
    const DELIVERED_WIDE: punktfunk_core::Mode =
        punktfunk_core::Mode::exact(WIDE.0, WIDE.1, 62_500);

    /// `plan`'s build, at its intent: an encoder-only one on the fake's capture opens at the
    /// plan's rate.
    fn script(s: Script, plan: &RebuildPlan, keyframes: &Arc<AtomicU32>) -> Result<Built> {
        // A rebuild stalls the stream: long enough to announce.
        std::thread::sleep(std::time::Duration::from_millis(3));
        let enc = || Box::new(CountsKeyframes(keyframes.clone()));
        let at = |size| Geometry::of(plan.intent, size, INTERVAL, Default::default());
        match s {
            Script::Pipeline(size, kbps) => Ok(Built::pipeline(
                Pipeline {
                    capturer: Box::new(crate::capture::SyntheticCapturer::new(size.0, size.1, 60)),
                    enc: enc(),
                    frame: frame(size),
                    geometry: at(size),
                    node_id: 2,
                    display_gen: Some(2),
                    bitrate_kbps: kbps,
                    #[cfg(target_os = "linux")]
                    lease: None,
                },
                None,
            )),
            Script::AtRate => {
                let mut built = script(Script::Pipeline(SMALL, plan.rate_kbps), plan, keyframes)?;
                if let Next::Pipeline(p) = &mut built.next {
                    p.geometry = crate::native::geometry::tests::whole(plan.intent, SMALL);
                }
                Ok(built)
            }
            Script::Encoder => Ok(Built {
                next: Next::Encoder {
                    enc: enc(),
                    geometry: at(SMALL),
                    resized: None,
                },
                rate_kbps: plan.rate_kbps,
                vd: None,
            }),
            Script::Fails => anyhow::bail!("the scripted build failed"),
        }
    }

    /// One ask performed over a scripted build, and what the session holds after.
    struct PerformRow {
        name: &'static str,
        ask: fn() -> RebuildAsk,
        setup: fn(&mut Session),
        script: Script,
        /// `Some(true)` rebuilt, `Some(false)` kept, `None` the session ends.
        built: Option<bool>,
        compositor: Compositor,
        mode: punktfunk_core::Mode,
        rate_kbps: u32,
        /// Every `Delivered` the control task heard, the swap's own first.
        told: &'static [(punktfunk_core::Mode, bool)],
        codec: Option<FormatOutcome>,
        rate_told: Option<(u32, AckReason)>,
        keyframes: u32,
        gap: bool,
        /// The topology generation followed; `None` = the one there is now.
        seen_reassert_gen: Option<u64>,
        frame_open: bool,
    }

    fn switch() -> RebuildAsk {
        RebuildAsk::SessionSwitch(SessionSwitch {
            kind: crate::vdisplay::ActiveKind::Gaming,
            compositor: Compositor::Gamescope,
            env: None,
            launch: Some("steam".into()),
        })
    }

    /// The display change a seat's switch to `game` plans for a session built on `built`.
    #[cfg(target_os = "linux")]
    pub(in crate::native::stream) fn seat_switch(
        built: Compositor,
        game: bool,
    ) -> Option<DisplayChange> {
        let mut f = super::super::swap::tests::fake();
        f.st.display.compositor = built;
        let ask = RebuildAsk::SessionSwitch(SessionSwitch::seat(game));
        rebuild_plan::plan(&ask, &f.st.rebuild_facts()).and_then(|p| p.display)
    }

    fn idd_push(f: &mut Session) {
        f.st.plan.capture = crate::session_plan::CaptureBackend::IddPush;
    }

    const PERFORMED: &[PerformRow] = &[
        PerformRow {
            name: "session switch: the new compositor, its rate, a gap (S5-2)",
            ask: switch,
            setup: |_| {},
            script: Script::Pipeline(WIDE, 30_000),
            built: Some(true),
            compositor: Compositor::Gamescope,
            mode: ASKED,
            rate_kbps: 30_000,
            told: &[(DELIVERED_WIDE, false)],
            codec: None,
            rate_told: Some((30_000, AckReason::Granted)),
            keyframes: 0,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: false,
        },
        PerformRow {
            name: "mode switch: the mode adopted, the delivered one told",
            ask: || RebuildAsk::Mode(ask(mode(WIDE, 60), None)),
            setup: |_| {},
            script: Script::Pipeline(WIDE, 20_000),
            built: Some(true),
            compositor: Compositor::Kwin,
            mode: mode(WIDE, 60),
            rate_kbps: 20_000,
            told: &[(DELIVERED_WIDE, false), (DELIVERED_WIDE, true)],
            codec: None,
            rate_told: None,
            keyframes: 0,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: false,
        },
        PerformRow {
            name: "codec change: the control task hears the codec runs",
            ask: || RebuildAsk::Format(crate::encode::Codec::H264),
            setup: |_| {},
            script: Script::Pipeline(SMALL, 20_000),
            built: Some(true),
            compositor: Compositor::Kwin,
            mode: ASKED,
            rate_kbps: 20_000,
            told: &[(DELIVERED, false)],
            codec: Some(Some(crate::encode::Codec::H264)),
            rate_told: None,
            keyframes: 0,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: false,
        },
        PerformRow {
            name: "topology re-assert: the generation read again on commit (S5-9)",
            ask: || RebuildAsk::TopologyReassert(5),
            setup: idd_push,
            script: Script::Pipeline(SMALL, 20_000),
            built: Some(true),
            compositor: Compositor::Kwin,
            mode: ASKED,
            rate_kbps: 20_000,
            told: &[(DELIVERED, false)],
            codec: None,
            rate_told: None,
            keyframes: 0,
            gap: true,
            seen_reassert_gen: None,
            frame_open: false,
        },
        PerformRow {
            name: "capture lost: a keyframe asked of the new encoder, a gap (S5-2)",
            ask: || RebuildAsk::CaptureLost(None),
            setup: |_| {},
            script: Script::Pipeline(SMALL, 20_000),
            built: Some(true),
            compositor: Compositor::Kwin,
            mode: ASKED,
            rate_kbps: 20_000,
            told: &[(DELIVERED, false)],
            codec: None,
            rate_told: None,
            keyframes: 1,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: false,
        },
        PerformRow {
            name: "source mode: the delivered mode adopted and told as a correction (S5-2)",
            ask: || RebuildAsk::SourceMode(DELIVERED),
            setup: |_| {},
            script: Script::Encoder,
            built: Some(true),
            compositor: Compositor::Kwin,
            mode: DELIVERED,
            rate_kbps: 20_000,
            told: &[(DELIVERED, false), (DELIVERED, true)],
            codec: None,
            rate_told: None,
            keyframes: 0,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: false,
        },
        PerformRow {
            name: "a view alone: the encoder reopens, the client hears the mode it holds",
            ask: || RebuildAsk::Mode(ask(ASKED, Some((8, 8)))),
            setup: |_| {},
            script: Script::Encoder,
            built: Some(true),
            compositor: Compositor::Kwin,
            mode: ASKED,
            rate_kbps: 20_000,
            told: &[(DELIVERED, false), (DELIVERED, true)],
            codec: None,
            rate_told: None,
            keyframes: 0,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: false,
        },
        PerformRow {
            name: "failed view change: the view kept, the mode told as a correction",
            ask: || RebuildAsk::Mode(ask(ASKED, Some((8, 8)))),
            setup: |_| {},
            script: Script::Fails,
            built: Some(false),
            compositor: Compositor::Kwin,
            mode: ASKED,
            rate_kbps: 20_000,
            told: &[(DELIVERED, true)],
            codec: None,
            rate_told: None,
            keyframes: 0,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: true,
        },
        PerformRow {
            name: "bitrate: the rate runs, the epoch stays, the frame closes on commit",
            ask: || RebuildAsk::Bitrate(10_000),
            setup: |_| {},
            script: Script::Encoder,
            built: Some(true),
            compositor: Compositor::Kwin,
            mode: ASKED,
            rate_kbps: 10_000,
            told: &[],
            codec: None,
            rate_told: None,
            keyframes: 0,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: false,
        },
        PerformRow {
            name: "failed session switch: the backend kept, the stall announced",
            ask: switch,
            setup: |_| {},
            script: Script::Fails,
            built: Some(false),
            compositor: Compositor::Kwin,
            mode: ASKED,
            rate_kbps: 20_000,
            told: &[],
            codec: None,
            rate_told: None,
            keyframes: 0,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: true,
        },
        PerformRow {
            name: "failed mode switch: the mode kept is told as a correction (44692a0dc)",
            ask: || RebuildAsk::Mode(ask(mode(WIDE, 60), None)),
            setup: |_| {},
            script: Script::Fails,
            built: Some(false),
            compositor: Compositor::Kwin,
            mode: ASKED,
            rate_kbps: 20_000,
            told: &[(DELIVERED, true)],
            codec: None,
            rate_told: None,
            keyframes: 0,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: true,
        },
        PerformRow {
            name: "failed codec change: the control task hears it failed (S5-4)",
            ask: || RebuildAsk::Format(crate::encode::Codec::H264),
            setup: |_| {},
            script: Script::Fails,
            built: Some(false),
            compositor: Compositor::Kwin,
            mode: ASKED,
            rate_kbps: 20_000,
            told: &[],
            codec: Some(None),
            rate_told: None,
            keyframes: 0,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: true,
        },
        PerformRow {
            name: "failed topology re-assert: the session ends",
            ask: || RebuildAsk::TopologyReassert(5),
            setup: idd_push,
            script: Script::Fails,
            built: None,
            compositor: Compositor::Kwin,
            mode: ASKED,
            rate_kbps: 20_000,
            told: &[],
            codec: None,
            rate_told: None,
            keyframes: 0,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: true,
        },
        PerformRow {
            name: "failed capture loss: the session ends",
            ask: || RebuildAsk::CaptureLost(None),
            setup: |_| {},
            script: Script::Fails,
            built: None,
            compositor: Compositor::Kwin,
            mode: ASKED,
            rate_kbps: 20_000,
            told: &[],
            codec: None,
            rate_told: None,
            keyframes: 0,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: true,
        },
        PerformRow {
            name: "failed source mode: the tick goes on the backoff",
            ask: || RebuildAsk::SourceMode(DELIVERED),
            setup: |_| {},
            script: Script::Fails,
            built: Some(false),
            compositor: Compositor::Kwin,
            mode: ASKED,
            rate_kbps: 20_000,
            told: &[],
            codec: None,
            rate_told: None,
            keyframes: 0,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: true,
        },
        PerformRow {
            name: "failed rate drop: the client hears the rate kept (S7-4)",
            ask: || RebuildAsk::Bitrate(10_000),
            setup: |_| {},
            script: Script::Fails,
            built: Some(false),
            compositor: Compositor::Kwin,
            mode: ASKED,
            rate_kbps: 20_000,
            told: &[],
            codec: None,
            rate_told: Some((20_000, AckReason::EncoderLimit)),
            keyframes: 0,
            gap: true,
            seen_reassert_gen: Some(9),
            frame_open: true,
        },
    ];

    /// The performer over a scripted build: each reason's commit and rollback as its plan says.
    /// A failed build leaves the plan, depth, cursor plan and display request as they were.
    #[test]
    fn each_rebuild_commits_or_rolls_back_as_planned() {
        for row in PERFORMED {
            let name = row.name;
            let mut f = super::super::swap::tests::fake();
            f.st.clock.wire_frame_open = true;
            f.st.seen_reassert_gen = 9;
            f.st.display.vd_params.launch = Some("game".into());
            (row.setup)(&mut f);
            let (plan_before, keyframes) =
                (format!("{:?}", f.st.plan), Arc::new(AtomicU32::new(0)));
            let ask = (row.ask)();
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
            let switch = matches!(ask, RebuildAsk::SessionSwitch(_));
            let mut launch = None;
            let outcome = f.st.perform(plan, ask, |_, plan, prep, _| {
                launch = prep.launch.take();
                script(row.script, plan, &keyframes)
            });

            let built = outcome.ok().map(|r| matches!(r, Rebuilt::Built));
            assert_eq!(built, row.built, "{name}: outcome");
            let st = &f.st;
            assert_eq!(st.display.compositor, row.compositor, "{name}: compositor");
            assert_eq!(st.live.geometry.intent().mode(), row.mode, "{name}: mode");
            assert_eq!(st.live.bitrate_kbps, row.rate_kbps, "{name}: rate");
            let told: Vec<_> = std::iter::from_fn(|| f.told.try_recv().ok())
                .map(|d| (d.delivered, d.corrects))
                .collect();
            assert_eq!(told, row.told, "{name}: what the control task heard");
            assert_eq!(f.codecs.try_recv().ok(), row.codec, "{name}: codec outcome");
            assert_eq!(
                f.rates.try_recv().ok(),
                row.rate_told,
                "{name}: rate outcome"
            );
            let asked = keyframes.load(Ordering::Relaxed);
            assert_eq!(asked, row.keyframes, "{name}: keyframes");
            assert_eq!(f.gaps.try_recv().is_ok(), row.gap, "{name}: gap");
            let seen = row
                .seen_reassert_gen
                .unwrap_or_else(crate::windows::idd::topology_reassert_gen);
            assert_eq!(st.seen_reassert_gen, seen, "{name}: topology generation");
            let open = st.clock.wire_frame_open;
            assert_eq!(open, row.frame_open, "{name}: open wire frame");
            assert_eq!(
                st.display.vd_params.launch.as_deref(),
                Some("game"),
                "{name}: the session's launch stays its own"
            );
            if row.built == Some(false) {
                assert_eq!(format!("{:?}", st.plan), plan_before, "{name}: plan kept");
            }
            let display_launch = switch.then_some("steam");
            assert_eq!(
                launch.as_deref(),
                display_launch,
                "{name}: the new display's launch"
            );
        }
    }

    /// A mode ask's view is in the plan its build opens on; a codec ask keeps it; a later ask
    /// without one clears it.
    #[test]
    fn the_view_rides_the_mode_ask_into_the_plan() {
        use punktfunk_core::video_fit::VideoFit;
        let mut f = super::super::swap::tests::fake();
        let keyframes = Arc::new(AtomicU32::new(0));
        let mut opened_for = Vec::new();
        for ask in [
            RebuildAsk::Mode(ask(ASKED, Some((8, 8)))),
            RebuildAsk::Format(crate::encode::Codec::H264),
            RebuildAsk::Mode(ask(ASKED, None)),
        ] {
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
            let built = f.st.perform(plan, ask, |_, plan, _, _| {
                opened_for.push(plan.intent.framing());
                script(Script::Encoder, plan, &keyframes)
            });
            assert!(matches!(built, Ok(Rebuilt::Built)));
        }
        let view = Some((VideoFit::Fit, (8, 8)));
        assert_eq!(opened_for, [view, view, None]);
        assert_eq!(f.st.plan.codec, crate::encode::Codec::H264);
    }

    /// Content that turned HDR leaves the display lit as it is. The fact stays once its
    /// capture is built; a build that never comes up puts the old one back and ends the session.
    #[test]
    fn a_content_rebuild_keeps_the_display_lit_and_the_fact_it_built() {
        let mut f = super::super::swap::tests::fake();
        let keyframes = Arc::new(AtomicU32::new(0));
        f.st.facts.format_facts.content_hdr = Some(false);
        f.st.display.vd_params.hdr = true;
        for (build, fact) in [
            (Script::Fails, Some(false)),
            (Script::Pipeline(WIDE, 20_000), Some(true)),
        ] {
            let ask = RebuildAsk::Content(true);
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
            let out =
                f.st.perform(plan, ask, |_, plan, _, _| script(build, plan, &keyframes));
            assert_eq!(matches!(out, Ok(Rebuilt::Built)), fact == Some(true));
            assert_eq!(f.st.facts.format_facts.content_hdr, fact);
            assert!(f.st.display.vd_params.hdr, "the display stays lit");
        }
    }

    /// Another session holds the display: a smaller size asked reopens the encoder framed for
    /// it at the live mode, and the client, acked with the size it asked for, hears that mode.
    #[test]
    fn a_shared_display_keeps_its_mode_and_frames_the_asked_size() {
        use punktfunk_core::video_fit::VideoFit;
        let mut f = super::super::swap::tests::fake();
        let keyframes = Arc::new(AtomicU32::new(0));
        let ask = RebuildAsk::Mode(ask(mode((8, 8), 60), None));
        let facts = RebuildFacts {
            hold: Hold::Shared,
            ..f.st.rebuild_facts()
        };
        let plan = rebuild_plan::plan(&ask, &facts).expect("an encoder rebuild");
        assert_eq!(
            (plan.build.clone(), plan.intent.mode()),
            (Build::Encoder, ASKED)
        );
        let mut opened_for = None;
        let built = f.st.perform(plan, ask, |_, plan, _, _| {
            opened_for = plan.intent.framing();
            script(Script::Encoder, plan, &keyframes)
        });
        assert!(matches!(built, Ok(Rebuilt::Built)));
        assert_eq!(opened_for, Some((VideoFit::Fit, (8, 8))));
        assert_eq!(
            f.st.live.geometry.intent().mode(),
            ASKED,
            "the display's mode stays"
        );
        let told: Vec<_> = std::iter::from_fn(|| f.told.try_recv().ok())
            .map(|d| (d.delivered, d.corrects))
            .collect();
        assert_eq!(told, [(DELIVERED, false), (DELIVERED, true)]);
    }

    /// A joiner alone on its display builds as an owner: it stops joining once the build
    /// commits, and joins again, display and control task both, when it fails.
    #[test]
    fn a_lone_joiner_builds_a_display_of_its_own() {
        let keyframes = Arc::new(AtomicU32::new(0));
        for (built, joins_after) in [
            (Script::Pipeline(WIDE, 20_000), false),
            (Script::Fails, true),
        ] {
            let mut f = super::super::swap::tests::fake();
            let joiner = Tenure::of(Some((Default::default(), SMALL)), false);
            f.st.display.tenure = joiner;
            f.st.display.vd_params.join_live = true;
            f.st.shared.tenure.adopt(&joiner, Some(1));
            let ask = RebuildAsk::Mode(ask(mode(WIDE, 60), None));
            let facts = RebuildFacts {
                hold: Hold::Alone,
                ..f.st.rebuild_facts()
            };
            let plan = rebuild_plan::plan(&ask, &facts).expect("a rebuild");
            assert!(plan.stops_joining);
            let mut joined_in_build = None;
            let _ = f.st.perform(plan, ask, |st, plan, _, _| {
                joined_in_build = Some(st.display.vd_params.join_live);
                script(built, plan, &keyframes)
            });
            assert_eq!(
                joined_in_build,
                Some(false),
                "the build acquires as an owner"
            );
            assert_eq!(f.st.display.vd_params.join_live, joins_after);
            assert_eq!(f.st.display.tenure.join_live(), joins_after);
            assert_eq!(f.display.lock().unwrap().join_live, Some(joins_after));
            // Every other holder: only a joiner's display is held.
            let held = f.st.shared.tenure.held(|_| true);
            assert_eq!(held, joins_after, "what the control task reads");
        }
    }

    /// A new view whose encoder cannot frame it runs PyroWave at the size it opened at, and
    /// opens at that rate.
    #[test]
    fn an_encoder_that_cannot_frame_the_view_reprices_pyrowave() {
        use crate::native::bitrate::pyrowave_mode_kbps;
        use crate::native::geometry::Picture;
        let mut f = super::super::swap::tests::fake();
        let full = mode((1920, 1080), 60);
        f.st.live.frame = frame((1920, 1080));
        let g = f.st.live.geometry;
        running(&mut f, Intent::of(full, None), g.interval(), g.reframe());
        f.st.plan.codec = crate::encode::Codec::PyroWave;
        f.st.plan.pyrowave_bpp = 4.0;
        let ask = RebuildAsk::Mode(ask(full, Some((1280, 720))));
        let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("an encoder rebuild");
        let at_mode = pyrowave_mode_kbps(None, &Picture::of(full), &f.st.plan, None);
        assert!(plan.rate_kbps < at_mode, "the plan priced the view");
        let enc_bps = u64::from(f.st.enc_now().enc_kbps(at_mode)) * 1000;
        let mut opened = Vec::new();
        let built = f.st.perform(plan, ask, |st, plan, _, _| {
            st.build_encoder(plan, |_, p| {
                opened.push(((p.width, p.height), p.bitrate_bps));
                Ok(Box::new(super::super::swap::tests::NullEnc))
            })
        });
        assert!(matches!(built, Ok(Rebuilt::Built)));
        assert_eq!(f.st.live.bitrate_kbps, at_mode);
        assert_eq!(opened.last(), Some(&((1920, 1080), enc_bps)));
    }

    /// At a new rate the running software encoder makes the next one. A GPU's is opened anew.
    #[test]
    fn a_software_encoder_hands_over_at_a_new_rate() {
        use crate::encode::{EncodedFrame, Encoder, OpenParams};
        use crate::native::stream::swap::tests::NullEnc;
        use crate::session_plan::EncoderBackend::{PlatformAuto, Software};
        use std::sync::Mutex;
        struct Hands(Arc<Mutex<Vec<u64>>>);
        impl Encoder for Hands {
            fn submit(&mut self, _: &crate::capture::CapturedFrame) -> Result<()> {
                Ok(())
            }
            fn poll(&mut self) -> Result<Option<EncodedFrame>> {
                Ok(None)
            }
            fn flush(&mut self) -> Result<()> {
                Ok(())
            }
            fn hand_over(&mut self, p: &OpenParams) -> Option<Box<dyn Encoder>> {
                self.0.lock().unwrap().push(p.bitrate_bps);
                Some(Box::new(NullEnc))
            }
        }
        for (backend, hands) in [(Software, true), (PlatformAuto, false)] {
            let mut f = super::super::swap::tests::fake();
            let handed = Arc::new(Mutex::new(Vec::new()));
            f.st.plan.encoder = backend;
            f.st.live.enc = Box::new(Hands(handed.clone()));
            let ask = RebuildAsk::Bitrate(10_000);
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
            let bps = u64::from(f.st.enc_now().enc_kbps(10_000)) * 1000;
            let mut opened = Vec::new();
            let built = f.st.perform(plan, ask, |st, plan, _, _| {
                st.build_encoder(plan, |_, p| {
                    opened.push(p.bitrate_bps);
                    Ok(Box::new(NullEnc))
                })
            });
            assert!(matches!(built, Ok(Rebuilt::Built)), "{backend:?}");
            let (by_hand, by_open) = if hands {
                (vec![bps], vec![])
            } else {
                (vec![], vec![bps])
            };
            assert_eq!(*handed.lock().unwrap(), by_hand, "{backend:?}: handed over");
            assert_eq!(opened, by_open, "{backend:?}: opened");
        }
    }

    /// How a scripted `open_video` answers a framed open.
    #[derive(Clone, Copy, Debug)]
    enum Open {
        /// It opens, and the encoder frames on ingest.
        Frames,
        /// It opens, and the encoder neither crops nor scales.
        CannotFrame,
        /// Only an unframed open succeeds.
        FailsFramed,
    }

    /// A scripted `open_video` on a `captured` source that answers as `how`, and the sizes it
    /// was asked to open at.
    fn opener(
        how: Open,
        captured: (u32, u32),
        opened: &std::sync::Mutex<Vec<(u32, u32)>>,
    ) -> impl FnMut(
        &crate::encode::Resolved,
        crate::encode::OpenParams,
    ) -> Result<Box<dyn crate::encode::Encoder>>
           + '_ {
        use crate::session_plan::tests::Frames;
        move |_, p| {
            opened.lock().unwrap().push((p.width, p.height));
            match how {
                Open::FailsFramed if (p.width, p.height) != captured => {
                    anyhow::bail!("no scale pass")
                }
                Open::CannotFrame => Ok(Box::new(Frames(false, Default::default()))),
                _ => Ok(Box::new(Frames(true, Default::default()))),
            }
        }
    }

    /// The fake mid-stream at 1920×1080 and 60 Hz exactly, on its own display.
    fn hd_session() -> Session {
        let mut f = super::super::swap::tests::fake();
        let hd = mode((1920, 1080), 60);
        f.st.live.frame = frame((1920, 1080));
        let framing = f.st.live.geometry.reframe();
        running(&mut f, Intent::of(hd, None), hd.frame_interval(), framing);
        f
    }

    /// PyroWave at 1.6 bits per pixel; `auto` runs Automatic at 150 Mbit/s.
    fn pyrowave(f: &mut Session, auto: bool) {
        f.st.plan.codec = crate::encode::Codec::PyroWave;
        f.st.plan.pyrowave_bpp = 1.6;
        let terms = Arc::get_mut(&mut f.st.facts.terms).expect("the fake holds the only terms");
        terms.codec = crate::encode::Codec::PyroWave;
        if auto {
            (terms.hello.bitrate_kbps, f.st.live.bitrate_kbps) = (0, 150_000);
        }
    }

    /// `ask` performed as `StreamState::rebuild` performs it, with the encoder opened through
    /// `how`; `shared` stands in for another session on the display. `false`: nothing built.
    fn rebuild_with(f: &mut Session, ask: RebuildAsk, shared: bool, how: Open) -> bool {
        let facts = RebuildFacts {
            hold: if shared { Hold::Shared } else { Hold::Alone },
            ..f.st.rebuild_facts()
        };
        let Some(plan) = rebuild_plan::plan(&ask, &facts) else {
            if let RebuildAsk::Mode(asked) = ask {
                f.st.tell(f.st.live.geometry.delivered() != asked.mode());
            }
            return false;
        };
        let captured = (f.st.live.frame.width, f.st.live.frame.height);
        let opened = std::sync::Mutex::new(Vec::new());
        let out = f.st.perform(plan, ask, |st, plan, _, _| {
            st.build_encoder(plan, opener(how, captured, &opened))
        });
        matches!(out, Ok(Rebuilt::Built))
    }

    /// Every `Delivered` the control task heard, as `(mode, encoded, corrects)`.
    fn heard(f: &mut Session) -> Vec<(punktfunk_core::Mode, (u32, u32), bool)> {
        std::iter::from_fn(|| f.told.try_recv().ok())
            .map(|d| {
                let p = d.picture.mode();
                (d.delivered, (p.width, p.height), d.corrects)
            })
            .collect()
    }

    /// One encoder-only build for a 1280×720 view of the live 1920×1080: how its open answers,
    /// what it was asked to open at, and the framing, rate and picture told after.
    struct EncoderRow {
        name: &'static str,
        pyrowave: Option<bool>,
        open: Open,
        opened: Vec<(u32, u32)>,
        encoded: (u32, u32),
        rate_kbps: u32,
        verdict: crate::native::tests::Verdict,
    }

    #[rustfmt::skip]
    fn encoder_rows() -> Vec<EncoderRow> {
        use crate::native::tests::Verdict::Wanted;
        use Open::{CannotFrame, FailsFramed, Frames};
        let (view, hd) = ((1280, 720), (1920, 1080));
        let row = |name, pyrowave, open, opened: &[(u32, u32)], encoded, rate_kbps, verdict| {
            EncoderRow { name, pyrowave, open, opened: opened.to_vec(), encoded, rate_kbps, verdict }
        };
        vec![
            row("HEVC framed: the rate stands", None, Frames, &[view], view, 20_000, Wanted),
            row("HEVC, the framed open fails: the capture, the rate stands", None, FailsFramed,
                &[view, hd], hd, 20_000, Wanted),
            row("HEVC, a backend that cannot frame: the capture", None, CannotFrame, &[view, hd],
                hd, 20_000, Wanted),
            row("PyroWave framed: priced at the view", Some(false), Frames, &[view], view, 88_473,
                Wanted),
            row("PyroWave, the framed open fails: re-priced at the capture", Some(false),
                FailsFramed, &[view, hd], hd, 199_065, Wanted),
            row("PyroWave, a backend that cannot frame: re-priced at the capture", Some(false),
                CannotFrame, &[view, hd], hd, 199_065, Wanted),
            row("PyroWave Automatic, the framed open fails: the running rate inside the \
                 capture's bounds", Some(true), FailsFramed, &[view, hd], hd, 88_473, Wanted),
        ]
    }

    /// The encoder-only build for a new view at the live mode: the size it opens at, the rate it
    /// runs, and the picture the client hears, when the framed open works, fails or cannot frame.
    #[test]
    fn geometry_rows() {
        for r in encoder_rows() {
            let name = format!("{} ({:?})", r.name, r.verdict);
            let mut f = hd_session();
            if let Some(auto) = r.pyrowave {
                pyrowave(&mut f, auto);
            }
            let hd = f.st.live.geometry.intent().mode();
            let ask = RebuildAsk::Mode(ask(hd, Some((1280, 720))));
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
            assert_eq!(plan.build, Build::Encoder, "{name}");
            let opened = std::sync::Mutex::new(Vec::new());
            let built = f.st.perform(plan, ask, |st, plan, _, _| {
                st.build_encoder(plan, opener(r.open, (1920, 1080), &opened))
            });
            assert!(matches!(built, Ok(Rebuilt::Built)), "{name}");
            assert_eq!(opened.into_inner().unwrap(), r.opened, "{name}: opens");
            let encoded = f.st.shared.frame_map.framing().out;
            assert_eq!(encoded, r.encoded, "{name}: framing");
            assert_eq!(f.st.live.bitrate_kbps, r.rate_kbps, "{name}: rate");
            let told = heard(&mut f).last().map(|&(m, e, _)| (m, e));
            assert_eq!(told, Some((hd, r.encoded)), "{name}: told");
        }
    }

    /// A build's framing: the 16×16 capture scaled to 8×8.
    fn framing() -> punktfunk_core::video_fit::Reframe {
        punktfunk_core::video_fit::Reframe {
            source: SMALL,
            crop: [0, 0, SMALL.0, SMALL.1],
            out: (8, 8),
        }
    }

    /// `built` with the build's framing as [`framing`].
    fn framed(built: Result<Built>) -> Result<Built> {
        let mut built = built?;
        let geometry = match &mut built.next {
            Next::Pipeline(p) => &mut p.geometry,
            Next::Encoder { geometry, .. } => geometry,
        };
        *geometry = geometry.reframed(geometry.intent(), framing());
        Ok(built)
    }

    /// One swap reason and the build that lands it.
    struct MapRow {
        name: &'static str,
        ask: fn() -> RebuildAsk,
        setup: fn(&mut Session),
        script: Script,
        /// The client hears the new epoch.
        told: bool,
        verdict: crate::native::tests::Verdict,
    }

    #[rustfmt::skip]
    fn map_rows() -> Vec<MapRow> {
        use crate::native::tests::Verdict::Wanted;
        let row = |name, ask, setup, script, told, verdict| MapRow {
            name, ask, setup, script, told, verdict,
        };
        let pipe = Script::Pipeline(SMALL, 20_000);
        vec![
            row("session switch", switch as fn() -> RebuildAsk, (|_| {}) as fn(&mut Session),
                pipe, true, Wanted),
            row("mode switch", || RebuildAsk::Mode(ask(mode(WIDE, 60), None)), |_| {}, pipe, true,
                Wanted),
            row("a view alone", || RebuildAsk::Mode(ask(ASKED, Some((8, 8)))), |_| {}, Script::Encoder,
                true, Wanted),
            row("topology re-assert", || RebuildAsk::TopologyReassert(5), idd_push, pipe, true,
                Wanted),
            row("capture lost", || RebuildAsk::CaptureLost(None), |_| {}, pipe, true, Wanted),
            row("source mode", || RebuildAsk::SourceMode(DELIVERED), |_| {}, Script::Encoder, true,
                Wanted),
            row("codec change", || RebuildAsk::Format(crate::encode::Codec::H264), |_| {}, pipe,
                true, Wanted),
            row("content turned HDR", || RebuildAsk::Content(true), |_| {}, pipe, true, Wanted),
            row("rate the encoder could not take in place", || RebuildAsk::Bitrate(10_000),
                |_| {}, Script::Encoder, false, Wanted),
        ]
    }

    /// After each swap reason the input plane's frame map is the framing the build encodes, and
    /// every epoch the swap moved is told at that encoded size.
    #[test]
    fn frame_map_rows() {
        let keyframes = Arc::new(AtomicU32::new(0));
        for r in map_rows() {
            let name = format!("{} ({:?})", r.name, r.verdict);
            let mut f = super::super::swap::tests::fake();
            f.st.seen_reassert_gen = 9;
            (r.setup)(&mut f);
            let ask = (r.ask)();
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
            let built = f.st.perform(plan, ask, |_, plan, _, _| {
                framed(script(r.script, plan, &keyframes))
            });
            assert!(matches!(built, Ok(Rebuilt::Built)), "{name}");
            assert_eq!(
                *f.st.shared.frame_map.framing(),
                framing(),
                "{name}: frame map"
            );
            let told = heard(&mut f);
            assert_eq!(!told.is_empty(), r.told, "{name}: told");
            assert!(
                told.iter().all(|&(_, e, _)| e == (8, 8)),
                "{name}: {told:?}"
            );
        }
    }

    /// U5: a capture loss and a session switch rebuild at the view the session frames, and
    /// keep it after.
    #[test]
    fn the_view_survives_a_capture_loss_and_a_session_switch() {
        use punktfunk_core::video_fit::VideoFit;
        let view = Some((VideoFit::Fit, (8, 8)));
        let keyframes = Arc::new(AtomicU32::new(0));
        let lost: fn() -> RebuildAsk = || RebuildAsk::CaptureLost(None);
        for ask in [lost, switch] {
            let mut f = super::super::swap::tests::fake();
            frame_at(&mut f, view);
            let ask = ask();
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
            let mut opened_for = None;
            let built = f.st.perform(plan, ask, |st, plan, _, _| {
                opened_for = Some(
                    st.build_request(plan.intent, plan.rate_kbps)
                        .intent
                        .framing(),
                );
                script(Script::Pipeline(SMALL, 20_000), plan, &keyframes)
            });
            assert!(matches!(built, Ok(Rebuilt::Built)));
            assert_eq!(opened_for, Some(view), "the build opens framed");
            assert_eq!(
                f.st.live.geometry.intent().framing(),
                view,
                "the view stays"
            );
        }
    }

    /// The stream moves to `to`, by the box's session switch or by a capture loss that finds
    /// `to` streaming.
    fn moves(f: &mut Session, to: Compositor, by_loss: bool, how: Script) -> bool {
        let ask = match by_loss {
            true => RebuildAsk::CaptureLost(None),
            false => RebuildAsk::SessionSwitch(SessionSwitch {
                kind: crate::vdisplay::ActiveKind::Gaming,
                compositor: to,
                env: None,
                launch: None,
            }),
        };
        let runs_exact = |c, shared: bool| !shared && c != Some(Compositor::Gamescope);
        let facts = RebuildFacts {
            runs_exact,
            ..f.st.rebuild_facts()
        };
        let plan = rebuild_plan::plan(&ask, &facts).expect("a rebuild");
        let built = f.st.perform(plan, ask, |st, plan, _, _| {
            let mut plan = plan.clone();
            if by_loss {
                st.land_on(to, None, runs_exact(Some(to), false));
                st.display.vd_params.hw_cursor = st.retarget_cursor_plan(to, None);
                plan.intent = st.live.geometry.intent();
            }
            script(how, &plan, &Default::default())
        });
        matches!(built, Ok(Rebuilt::Built))
    }

    /// The rate a client states comes and goes with the compositor that runs it, on a session
    /// switch and on a capture loss, and the client hears the rate of each epoch. A client that
    /// states whole hertz is asked for the same all along, a failed switch changes nothing, and
    /// a rate the client picks later replaces the one it connected with.
    #[test]
    fn the_stated_rate_follows_the_compositor() {
        use Compositor::{Gamescope, Kwin};
        let at = |mhz| punktfunk_core::Mode::exact(SMALL.0, SMALL.1, mhz);
        let runs = |f: &Session| f.st.live.geometry.intent().mode();
        let told = |f: &mut Session| -> Vec<_> {
            std::iter::from_fn(|| f.told.try_recv().ok())
                .map(|d| d.delivered)
                .collect()
        };
        for by_loss in [false, true] {
            for (stated, in_game) in [(59_940, 60_000), (60_000, 60_000), (119_880, 120_000)] {
                let mut f = super::super::swap::tests::fake();
                let connected = ask(at(in_game), None).stating(stated);
                running(&mut f, connected, INTERVAL, Reframe::full(SMALL));
                f.st.display.compositor = Gamescope;
                for (to, mhz) in [(Kwin, stated), (Gamescope, in_game), (Kwin, stated)] {
                    let name = format!("{stated} mHz to {to:?}, by loss: {by_loss}");
                    assert!(moves(&mut f, to, by_loss, Script::AtRate), "{name}");
                    assert_eq!(runs(&f), at(mhz), "{name}");
                    assert_eq!(told(&mut f), [at(mhz)], "{name}");
                }
                if !by_loss {
                    assert!(!moves(&mut f, Gamescope, false, Script::Fails));
                    assert_eq!((runs(&f), told(&mut f)), (at(stated), vec![]));
                }
                let g = f.st.live.geometry;
                let picked = g.intent().ask(at(75_000), None, f.st.plan.codec);
                running(&mut f, picked, INTERVAL, g.reframe());
                for to in [Gamescope, Kwin] {
                    assert!(moves(&mut f, to, by_loss, Script::AtRate));
                    assert_eq!(runs(&f), at(75_000), "picked");
                }
            }
        }
    }

    /// What the control task heard of the session's compositor and its cursor channel.
    fn heard_caps(f: &mut Session) -> Vec<(Option<Compositor>, bool)> {
        std::iter::from_fn(|| f.caps.try_recv().ok())
            .map(|c| (c.compositor, c.cursor_forward))
            .collect()
    }

    const BUILDS: Script = Script::Pipeline(SMALL, 20_000);

    /// A client that follows its session's capabilities: the cursor channel is there on the
    /// desktop and gone in Game Mode, and one that comes back starts with the host drawing the
    /// pointer. A move whose build fails tells nobody and changes nothing.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_cursor_channel_follows_the_compositor() {
        use Compositor::{Gamescope, Kwin};
        for by_loss in [false, true] {
            let mut f = super::super::swap::tests::fake();
            let terms = Arc::get_mut(&mut f.st.facts.terms).expect("the fake's own terms");
            terms.follows_caps = true;
            terms.hello.client_caps = punktfunk_core::quic::CLIENT_CAP_CURSOR;
            // PyroWave blends a pointer on every box.
            f.st.plan.codec = crate::encode::Codec::PyroWave;
            assert!(moves(&mut f, Gamescope, by_loss, BUILDS));
            assert_eq!(heard_caps(&mut f), [(Some(Gamescope), false)]);
            assert!(f.st.display.cursor_fwd.is_none());
            let game = format!("{:?}", f.st.plan);

            f.st.shared
                .cursor_client_draws
                .store(true, Ordering::Relaxed);
            assert!(moves(&mut f, Kwin, by_loss, BUILDS));
            assert_eq!(heard_caps(&mut f), [(Some(Kwin), true)]);
            assert!(f.st.display.cursor_fwd.is_some() && f.st.plan.cursor_forward);
            assert!(
                f.st.display.vd_params.hw_cursor,
                "the pointer beside the picture"
            );
            assert!(!f.st.shared.cursor_client_draws.load(Ordering::Relaxed));
            assert!(!f.st.display.cursor_client_drew);
            let desk = format!("{:?}", f.st.plan);

            f.st.shared
                .cursor_client_draws
                .store(true, Ordering::Relaxed);
            assert!(!moves(&mut f, Gamescope, by_loss, Script::Fails));
            assert_eq!(heard_caps(&mut f), []);
            assert!(f.st.display.cursor_fwd.is_some());
            assert!(f.st.shared.cursor_client_draws.load(Ordering::Relaxed));
            assert_eq!(format!("{:?}", f.st.plan), desk);

            assert!(moves(&mut f, Gamescope, by_loss, BUILDS));
            assert_eq!(heard_caps(&mut f), [(Some(Gamescope), false)]);
            assert!(f.st.display.cursor_fwd.is_none());
            assert_eq!(
                format!("{:?}", f.st.plan),
                game,
                "two moves end where they began"
            );
        }
    }

    /// A client that does not: its cursor channel stays as its Welcome said, there or not, and
    /// the control task still hears of each compositor.
    #[test]
    fn a_client_that_follows_nothing_keeps_its_cursor_channel() {
        use Compositor::{Gamescope, Kwin};
        for (by_loss, forwards) in [(false, true), (true, true), (false, false), (true, false)] {
            let mut f = super::super::swap::tests::fake();
            let terms = Arc::get_mut(&mut f.st.facts.terms).expect("the fake's own terms");
            terms.hello.client_caps = punktfunk_core::quic::CLIENT_CAP_CURSOR;
            f.st.plan.codec = crate::encode::Codec::PyroWave;
            f.st.plan.cursor_forward = forwards;
            f.st.display.cursor_fwd =
                forwards.then(crate::native::cursor_fwd::CursorForwarder::new);
            f.st.shared
                .cursor_client_draws
                .store(true, Ordering::Relaxed);
            for to in [Gamescope, Kwin] {
                assert!(moves(&mut f, to, by_loss, BUILDS));
                assert_eq!(heard_caps(&mut f), [(Some(to), forwards)]);
                assert_eq!(f.st.plan.cursor_forward, forwards);
                assert_eq!(f.st.display.cursor_fwd.is_some(), forwards);
                assert!(f.st.shared.cursor_client_draws.load(Ordering::Relaxed));
            }
            assert!(!moves(&mut f, Gamescope, by_loss, Script::Fails));
            assert_eq!(heard_caps(&mut f), []);
        }
    }

    /// An encoder that draws the pointer while the flag says so.
    #[cfg(target_os = "linux")]
    struct Draws(Arc<AtomicBool>);

    #[cfg(target_os = "linux")]
    impl crate::encode::Encoder for Draws {
        fn submit(&mut self, _frame: &crate::capture::CapturedFrame) -> Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> Result<Option<crate::encode::EncodedFrame>> {
            Ok(None)
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
        fn caps(&self) -> crate::encode::EncoderCaps {
            crate::encode::EncoderCaps {
                blends_cursor: self.0.load(Ordering::Relaxed),
                ..Default::default()
            }
        }
    }

    /// The fake on `c`, its display sending the pointer beside the picture for the encoder to
    /// draw, with a cursor channel or without. Its encoder draws while the flag says so.
    #[cfg(target_os = "linux")]
    fn metadata_pointer(c: Compositor, channel: bool, follows: bool) -> (Session, Arc<AtomicBool>) {
        let mut f = super::super::swap::tests::fake();
        let terms = Arc::get_mut(&mut f.st.facts.terms).expect("the fake's own terms");
        terms.follows_caps = follows;
        if channel {
            terms.hello.client_caps = punktfunk_core::quic::CLIENT_CAP_CURSOR;
        }
        // PyroWave blends a pointer on every box.
        f.st.plan.codec = crate::encode::Codec::PyroWave;
        (f.st.plan.cursor_forward, f.st.plan.cursor_blend) = (channel, true);
        let draws = Arc::new(AtomicBool::new(true));
        f.st.live.enc = Box::new(Draws(draws.clone()));
        let d = &mut f.st.display;
        d.compositor = c;
        d.cursor_fwd = channel.then(crate::native::cursor_fwd::CursorForwarder::new);
        (d.metadata_composite, d.vd_params.hw_cursor) = (!channel, true);
        d.no_overlay_means_off_output = true;
        (f, draws)
    }

    /// The tick's own check, its rebuild performed over `how`. `None`: nothing was asked.
    #[cfg(target_os = "linux")]
    fn paints(f: &mut Session, how: Script) -> Option<bool> {
        if !f.st.pointer_undrawn() {
            return None;
        }
        let ask = RebuildAsk::Pointer;
        let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
        let built = f.st.perform(plan, ask, |_, plan, _, _| {
            script(how, plan, &Default::default())
        });
        Some(matches!(built, Ok(Rebuilt::Built)))
    }

    /// The pointer is in the picture: the display paints it, nothing blends it, and no tick asks
    /// for more. The plan of a later mode on the same compositor says the same.
    #[cfg(target_os = "linux")]
    fn painted(f: &mut Session, name: &str) {
        for again in [false, true] {
            if again {
                let (c, route) = (f.st.display.compositor, None);
                assert!(!f.st.retarget_cursor_plan(c, route), "{name}: metadata");
            }
            assert!(!f.st.plan.cursor_blend, "{name}: blend");
            assert!(!f.st.display.metadata_composite, "{name}: composite");
            assert_eq!(paints(f, BUILDS), None, "{name}: asked again");
        }
        assert!(!f.st.display.vd_params.hw_cursor, "{name}: request");
        let shown = f.display.lock().unwrap().hw_cursor;
        assert_eq!(shown, Some(false), "{name}: the display's cursor mode");
    }

    /// An encoder that was to draw the pointer and can't, from its open or from a later frame
    /// on, has the compositor paint it: with no cursor channel, and with one whose client left
    /// the pointer to the host. A client that can be told loses the channel; the channel of one
    /// that can't stays.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_pointer_the_encoder_cannot_draw_is_painted_into_the_picture() {
        use Compositor::{Hyprland, Kwin, Mutter};
        for (c, channel, follows) in [
            (Mutter, false, true),
            (Mutter, false, false),
            (Kwin, true, true),
            (Kwin, true, false),
            (Hyprland, true, true),
        ] {
            let name = format!("{c:?}, channel: {channel}, follows: {follows}");
            let (mut f, draws) = metadata_pointer(c, channel, follows);
            assert_eq!(paints(&mut f, BUILDS), None, "{name}: the encoder draws it");
            draws.store(false, Ordering::Relaxed);
            assert_eq!(paints(&mut f, BUILDS), Some(true), "{name}");
            painted(&mut f, &name);
            let keeps = channel && !follows;
            assert_eq!(f.st.plan.cursor_forward, keeps, "{name}: channel");
            assert_eq!(f.st.display.cursor_fwd.is_some(), keeps, "{name}");
            let heard = heard_caps(&mut f);
            let gone = [(Some(c), false)];
            assert_eq!(heard, gone[usize::from(channel == keeps)..], "{name}");
        }
    }

    /// Who draws the pointer decides: a client that draws it keeps its channel until it hands
    /// the pointer back. gamescope paints none, so no display of its own is asked for one, and
    /// a portal that painted the pointer in after all is left alone.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_pointer_somebody_draws_rebuilds_nothing() {
        let (mut f, draws) = metadata_pointer(Compositor::Kwin, true, true);
        draws.store(false, Ordering::Relaxed);
        let client = f.st.shared.cursor_client_draws.clone();
        client.store(true, Ordering::Relaxed);
        assert_eq!(paints(&mut f, BUILDS), None, "the client draws it");
        assert!(f.st.display.cursor_fwd.is_some());
        client.store(false, Ordering::Relaxed);
        assert_eq!(paints(&mut f, BUILDS), Some(true), "handed back");
        drop(f);

        let (mut f, draws) = metadata_pointer(Compositor::Hyprland, true, true);
        draws.store(false, Ordering::Relaxed);
        f.st.display.no_overlay_means_off_output = false;
        assert_eq!(paints(&mut f, BUILDS), None, "the portal painted it in");
        drop(f);

        let (mut f, draws) = metadata_pointer(Compositor::Gamescope, false, true);
        draws.store(false, Ordering::Relaxed);
        assert_eq!(paints(&mut f, BUILDS), None, "gamescope paints none");
    }

    /// A display that never comes up leaves the stream on what it runs, and is asked for once.
    /// The next display the session opens on that compositor paints the pointer in.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_pointer_rebuild_keeps_the_stream_and_is_not_repeated() {
        let (mut f, draws) = metadata_pointer(Compositor::Kwin, true, true);
        draws.store(false, Ordering::Relaxed);
        let before = format!("{:?}", f.st.plan);
        assert_eq!(paints(&mut f, Script::Fails), Some(false));
        assert_eq!(format!("{:?}", f.st.plan), before);
        assert!(f.st.display.vd_params.hw_cursor && f.st.display.cursor_fwd.is_some());
        assert_eq!(f.display.lock().unwrap().hw_cursor, Some(true));
        assert_eq!(heard_caps(&mut f), []);
        assert_eq!(paints(&mut f, BUILDS), None, "asked once");

        assert!(moves(&mut f, Compositor::Gamescope, false, BUILDS));
        assert!(moves(&mut f, Compositor::Kwin, false, BUILDS));
        assert!(!f.st.display.vd_params.hw_cursor && !f.st.plan.cursor_blend);
    }

    /// The loop asks before it takes a frame.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_loop_has_an_undrawn_pointer_painted() {
        let (mut f, draws) = metadata_pointer(Compositor::Mutter, false, true);
        draws.store(false, Ordering::Relaxed);
        let life = f.st.facts.life.clone();
        std::thread::scope(|s| {
            // The fake's display never comes up: a stop ends the attempts, then the loop.
            s.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(20));
                life.end(crate::events::SessionEndReason::HostError);
            });
            f.st.tick_loop().expect("the session goes on");
        });
        assert!(f.st.display.pointer_painted);
        assert!(f.display.lock().unwrap().creates >= 1);
    }

    /// U13: a switch into gamescope that runs the format rule for it again builds framed at the
    /// view, keeps it, and tells the new epoch at the size it encodes.
    #[test]
    fn the_view_survives_a_game_mode_switch() {
        use punktfunk_core::video_fit::VideoFit;
        let view = Some((VideoFit::Fit, (8, 8)));
        let keyframes = Arc::new(AtomicU32::new(0));
        let mut f = super::super::swap::tests::fake();
        frame_at(&mut f, view);
        f.st.facts.format_facts.follows = true;
        let ask = switch();
        let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
        let mut opened_for = None;
        let built = f.st.perform(plan, ask, |st, plan, _, _| {
            opened_for = Some(
                st.build_request(plan.intent, plan.rate_kbps)
                    .intent
                    .framing(),
            );
            framed(script(Script::Pipeline(SMALL, 20_000), plan, &keyframes))
        });
        assert!(matches!(built, Ok(Rebuilt::Built)));
        assert_eq!(f.st.display.compositor, Compositor::Gamescope);
        let framing = f.st.live.geometry.intent().framing();
        assert_eq!((opened_for, framing), (Some(view), view));
        let told: Vec<_> = heard(&mut f).into_iter().map(|(_, e, _)| e).collect();
        assert_eq!(told, [(8, 8)]);
    }

    /// U8: the owner of a display another session holds asks a smaller size, which is framed
    /// on the live mode and corrected; the control task takes the told view. A rate pick at the
    /// told size with no view, the ask a ring sends, keeps the framing, as one at the asked size
    /// does, and nothing builds.
    #[test]
    fn a_refresh_ask_on_a_shared_display_keeps_the_framed_view() {
        use crate::native::control::held_after;
        use crate::native::control::tests::control_ask;
        use crate::native::tests::Verdict;
        use punktfunk_core::quic::Reconfigure;
        use punktfunk_core::video_fit::VideoFit;
        let codec = crate::encode::Codec::H265;
        let req = |mode, view| Reconfigure {
            mode,
            exclude_codecs: 0,
            view,
            ..Default::default()
        };
        let (live, small) = (mode((1920, 1080), 60), mode((1280, 720), 60));
        let framed_720 = Some((VideoFit::Fit, (1280, 720)));
        for (pick, view, verdict) in [
            (mode((1920, 1080), 120), Some((1280, 720)), Verdict::Wanted),
            (mode((1280, 720), 120), None, Verdict::Wanted),
        ] {
            let mut f = hd_session();
            let held = Intent::of(live, None);
            let (asked, held) = control_ask(req(small, None), held, codec, false, true);
            let asked = asked.expect("the owner may resize");
            let asked_at = Some(f.st.live.epoch);
            assert!(rebuild_with(
                &mut f,
                RebuildAsk::Mode(asked),
                true,
                Open::Frames
            ));
            assert_eq!(
                f.st.live.geometry.intent().framing(),
                framed_720,
                "framed on the live mode"
            );
            let told: Vec<_> = std::iter::from_fn(|| f.told.try_recv().ok()).collect();
            let last = told.last().expect("a correction");
            let p = last.picture.mode();
            let correction = (last.delivered, (p.width, p.height), last.corrects);
            assert_eq!(correction, (live, (1280, 720), true), "corrected");
            let (held, _) = held_after(held, asked_at, last);
            let (asked, _) = control_ask(req(pick, None), held, codec, false, true);
            let asked = asked.expect("a rate pick is accepted");
            let carried = (asked.mode(), asked.view());
            assert_eq!(carried, (pick, view), "{pick:?} ({verdict:?})");
            let built = rebuild_with(&mut f, RebuildAsk::Mode(asked), true, Open::Frames);
            assert!(!built, "{pick:?} ({verdict:?})");
            let framing = f.st.live.geometry.intent().framing();
            assert_eq!(framing, framed_720, "{pick:?} ({verdict:?})");
            let told = heard(&mut f);
            assert_eq!(
                told.last(),
                Some(&(live, (1280, 720), true)),
                "{pick:?} ({verdict:?})"
            );
        }
    }

    /// U9: the owner of a display another session is on changes codec only where the display
    /// stays as it is lit. One that would relight it is refused: nothing builds, the display and
    /// the plan stay, and the control task hears the codec kept. A content change is refused
    /// there too.
    #[test]
    fn an_owners_codec_change_under_a_joiner() {
        use crate::encode::Codec::H264;
        use crate::native::tests::Verdict;
        let verdict = Verdict::Wanted;
        // The display lit in HDR, which H.264 does not carry, then in SDR.
        for (lit, changes) in [(true, false), (false, true)] {
            let mut f = super::super::swap::tests::fake();
            f.st.display.vd_params.hdr = lit;
            let keyframes = Arc::new(AtomicU32::new(0));
            let facts = RebuildFacts {
                hold: Hold::Shared,
                ..f.st.rebuild_facts()
            };
            assert!(rebuild_plan::plan(&RebuildAsk::Content(false), &facts).is_none());
            let (ask, before) = (RebuildAsk::Format(H264), f.st.plan.codec);
            assert_ne!(before, H264);
            let plan = rebuild_plan::plan(&ask, &facts).expect("a codec rebuild");
            assert_eq!(plan.display, Some(DisplayChange::FormatKept(H264)));
            let built = f.st.perform(plan, ask, |_, plan, _, _| {
                script(Script::Pipeline(SMALL, 20_000), plan, &keyframes)
            });
            let built = matches!(built, Ok(Rebuilt::Built));
            assert_eq!(built, changes, "lit {lit} ({verdict:?})");
            let relit = f.display.lock().unwrap().hdr;
            assert_ne!(
                relit,
                Some(!lit),
                "lit {lit}: the display stays as it is lit"
            );
            let runs = if changes { H264 } else { before };
            assert_eq!(f.st.plan.codec, runs, "lit {lit}");
            let heard = f.codecs.try_recv().ok();
            assert_eq!(heard, Some(changes.then_some(H264)), "lit {lit}");
        }
    }

    /// An HDR client's session that follows its source. Returns the abilities its connect stated.
    fn hdr_client(f: &mut Session) -> u8 {
        use punktfunk_core::quic::{VIDEO_CAP_10BIT, VIDEO_CAP_HDR};
        let connect = VIDEO_CAP_10BIT | VIDEO_CAP_HDR;
        let terms = Arc::get_mut(&mut f.st.facts.terms).expect("the fake's own terms");
        terms.hello.video_caps = connect;
        f.st.facts.format_facts.video_caps = connect;
        f.st.facts.format_facts.follows = true;
        connect
    }

    /// An SDR ask runs the format rule again for the codec that runs, with no HDR in the
    /// client's abilities: the display takes the verdict, and the control task hears the codec
    /// runs. A build that never comes up puts the abilities and the display back.
    #[test]
    fn an_sdr_ask_runs_the_format_rule_again() {
        use punktfunk_core::quic::VIDEO_CAP_HDR;
        let keyframes = Arc::new(AtomicU32::new(0));
        for (build, built) in [
            (Script::Fails, false),
            (Script::Pipeline(SMALL, 20_000), true),
        ] {
            let mut f = super::super::swap::tests::fake();
            let connect = hdr_client(&mut f);
            f.st.display.vd_params.hdr = true;
            let codec = f.st.plan.codec;
            let ask = RebuildAsk::Hdr(false);
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a format rebuild");
            assert_eq!(plan.display, Some(DisplayChange::Format(codec)));
            let out =
                f.st.perform(plan, ask, |_, plan, _, _| script(build, plan, &keyframes));
            assert_eq!(matches!(out, Ok(Rebuilt::Built)), built);
            let read = if built {
                connect & !VIDEO_CAP_HDR
            } else {
                connect
            };
            assert_eq!(f.st.facts.format_facts.video_caps, read, "built {built}");
            assert_eq!(
                f.st.display.vd_params.hdr, !built,
                "built {built}: the display"
            );
            assert_eq!(f.codecs.try_recv().ok(), Some(built.then_some(codec)));
        }
    }

    /// An HDR ask after an SDR one gives the rule the abilities the connect stated.
    #[test]
    fn an_ask_for_hdr_restores_what_the_connect_had() {
        use punktfunk_core::quic::VIDEO_CAP_HDR;
        let keyframes = Arc::new(AtomicU32::new(0));
        let mut f = super::super::swap::tests::fake();
        let connect = hdr_client(&mut f);
        for (hdr, read) in [(false, connect & !VIDEO_CAP_HDR), (true, connect)] {
            let ask = RebuildAsk::Hdr(hdr);
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a format rebuild");
            let out = f.st.perform(plan, ask, |_, plan, _, _| {
                script(Script::Pipeline(SMALL, 20_000), plan, &keyframes)
            });
            assert!(matches!(out, Ok(Rebuilt::Built)), "hdr {hdr}");
            assert_eq!(f.st.facts.format_facts.video_caps, read, "hdr {hdr}");
        }
    }

    /// A client's HDR ask on a gamescope whose capture is SDR already, or is let back to HDR,
    /// builds nothing: the display stays lit, the client's abilities stay, and the control task
    /// hears the codec that runs. A source that does not name its content is left to the rule.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_hdr_ask_on_gamescope_leaves_the_display_alone() {
        for (content, hdr, taken) in [
            (Some(false), false, true),
            (Some(false), true, true),
            (Some(true), true, true),
            (None, false, false),
        ] {
            let name = format!("content {content:?}, asked {hdr}");
            let mut f = super::super::swap::tests::fake();
            let connect = hdr_client(&mut f);
            f.st.facts.format_facts.content_hdr = content;
            f.st.display.vd_params.hdr = true;
            let codec = f.st.plan.codec;
            assert_eq!(f.st.turn_capture(hdr).expect("no build"), taken, "{name}");
            assert_eq!(f.st.sdr_asked, taken && !hdr, "{name}");
            assert_eq!(f.st.facts.format_facts.video_caps, connect, "{name}");
            assert_eq!(f.st.facts.format_facts.content_hdr, content, "{name}");
            assert!(f.st.display.vd_params.hdr, "{name}: the display stays lit");
            assert_eq!(
                f.codecs.try_recv().ok(),
                taken.then_some(Some(codec)),
                "{name}"
            );
        }
    }

    /// An HDR ask for the format that runs builds nothing, and the control task hears at once
    /// that the codec that runs stays.
    #[test]
    fn an_ask_for_the_running_format_is_answered_without_a_rebuild() {
        let mut f = super::super::swap::tests::fake();
        let connect = hdr_client(&mut f);
        let codec = f.st.plan.codec;
        let out = f.st.rebuild(RebuildAsk::Hdr(true));
        assert!(matches!(out, Ok(Rebuilt::Unchanged)));
        assert_eq!(f.st.facts.format_facts.video_caps, connect);
        assert_eq!(f.codecs.try_recv().ok(), Some(Some(codec)));
    }

    /// An HDR ask that would relight a display another session is on is refused, and so is one
    /// on a session that does not follow its source: nothing builds, the abilities and the
    /// display stay, and the control task hears the ask failed.
    #[test]
    fn a_shared_display_refuses_the_ask() {
        let keyframes = Arc::new(AtomicU32::new(0));
        for (hold, follows) in [(Hold::Shared, true), (Hold::Alone, false)] {
            let mut f = super::super::swap::tests::fake();
            let connect = hdr_client(&mut f);
            f.st.facts.format_facts.follows = follows;
            f.st.display.vd_params.hdr = true;
            let facts = RebuildFacts {
                hold,
                ..f.st.rebuild_facts()
            };
            let ask = RebuildAsk::Hdr(false);
            let plan = rebuild_plan::plan(&ask, &facts).expect("a format rebuild");
            let out = f.st.perform(plan, ask, |_, plan, _, _| {
                script(Script::Pipeline(SMALL, 20_000), plan, &keyframes)
            });
            let name = format!("{hold:?}, follows {follows}");
            assert!(!matches!(out, Ok(Rebuilt::Built)), "{name}");
            assert_eq!(f.st.facts.format_facts.video_caps, connect, "{name}");
            assert!(f.st.display.vd_params.hdr, "{name}: the display stays lit");
            assert_eq!(f.codecs.try_recv().ok(), Some(None), "{name}");
        }
    }

    /// U10: an owner's commit republishes what a later joiner reads off its row: the mode a
    /// switch built or a source moved to, the colour a codec change lit, the compositor, route
    /// and shared format a session switch moved to. A failed build leaves what runs.
    #[test]
    fn a_commit_republishes_what_joiners_read() {
        use crate::native::tests::Verdict::{self, Wanted};
        use crate::vdisplay::admission;
        // The ask, its build, whether a joiner then reads the mode that runs.
        type Row = (&'static str, fn() -> RebuildAsk, Script, bool, Verdict);
        let wide: fn() -> RebuildAsk = || RebuildAsk::Mode(ask(mode(WIDE, 60), None));
        let rows: [Row; 5] = [
            (
                "mode switch",
                wide,
                Script::Pipeline(WIDE, 20_000),
                true,
                Wanted,
            ),
            ("failed mode switch", wide, Script::Fails, true, Wanted),
            (
                "codec change",
                || RebuildAsk::Format(crate::encode::Codec::H264),
                Script::Pipeline(SMALL, 20_000),
                true,
                Wanted,
            ),
            (
                "session switch",
                switch,
                Script::Pipeline(SMALL, 20_000),
                true,
                Wanted,
            ),
            (
                "source mode",
                || RebuildAsk::SourceMode(DELIVERED),
                Script::Encoder,
                true,
                Wanted,
            ),
        ];
        for (name, ask, built, mode_told, verdict) in rows {
            let keyframes = Arc::new(AtomicU32::new(0));
            // The fake holds the registry's test lock, which every session that admits holds.
            let mut f = super::super::swap::tests::fake();
            f.st.display.vd_params.hdr = true;
            let sink = Arc::new(std::sync::Mutex::new(Some(name.to_string())));
            let owner = admission::LiveDisplay {
                compositor: Some(f.st.display.compositor),
                audio_sink: sink.clone(),
                hdr: true,
                ..Default::default()
            };
            let m = f.st.live.geometry.intent().mode();
            let stop = f.st.facts.life.stop_flag().clone();
            let at = (m.width, m.height, m.refresh_hz);
            let _row = admission::register(None, at, stop, name.into(), owner, None);
            let ask = ask();
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
            let _ =
                f.st.perform(plan, ask, |_, plan, _, _| script(built, plan, &keyframes));
            let joiner = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (joins_at, read) = admission::join_target(&joiner).expect("the owner's row");
            assert!(
                Arc::ptr_eq(&read.audio_sink, &sink),
                "{name}: the owner's row"
            );
            let (st, m) = (&f.st, f.st.live.geometry.intent().mode());
            let shared = admission::shares_capture(Some(st.display.compositor));
            let format = shared.then(|| admission::SampleFormat {
                bit_depth: st.bit_depth,
                chroma_444: st.plan.chroma.is_444(),
                full_range: st.plan.full_range(st.plan.hdr, st.bit_depth),
                hdr: st.plan.hdr,
            });
            let d = &st.display;
            let runs = (
                Some(d.compositor),
                d.vd_params.route.clone(),
                d.vd_params.hdr,
                format,
            );
            let reads = (read.compositor, read.route, read.hdr, read.format);
            assert_eq!(reads, runs, "{name}: the display a joiner reads");
            let ran = (m.width, m.height, m.refresh_hz);
            let told = joins_at == ran;
            assert_eq!(
                told, mode_told,
                "{name} ({verdict:?}): {joins_at:?} / {ran:?}"
            );
        }
    }

    /// A rebuild that opens another display tells the next joiner whether that is a monitor, also
    /// where the compositor stays.
    #[test]
    fn a_joiner_reads_the_monitor_a_rebuild_moved_to() {
        use crate::vdisplay::{admission, policy::DisplayTarget, DisplayKind};
        struct Shows(DisplayKind);
        impl crate::vdisplay::VirtualDisplay for Shows {
            fn kind(&self) -> DisplayKind {
                self.0
            }
            fn create(
                &mut self,
                _: &crate::vdisplay::Screen,
            ) -> Result<crate::vdisplay::VirtualOutput> {
                anyhow::bail!("the test opens no display")
            }
        }
        let mut f = super::super::swap::tests::fake();
        let on = DisplayTarget::Monitor("DP-1".into());
        f.st.display.vd_params.screen = Some(on.clone());
        let stop = f.st.facts.life.stop_flag().clone();
        let at = (SMALL.0, SMALL.1, 60);
        let _row = admission::register(None, at, stop, "o".into(), Default::default(), None);
        let kwin = crate::vdisplay::Compositor::Kwin;
        for (kind, reads) in [
            (DisplayKind::Mirror(kwin), on),
            (DisplayKind::Own(kwin), DisplayTarget::Own),
        ] {
            let ask = RebuildAsk::Format(crate::encode::Codec::H264);
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
            let _ = f.st.perform(plan, ask, |_, plan, _, _| {
                let built = script(Script::Pipeline(SMALL, 20_000), plan, &Arc::default())?;
                let vd = Some(Box::new(Shows(kind)) as Box<_>);
                Ok(Built { vd, ..built })
            });
            let (_, read) = admission::join_target(&Arc::default()).expect("the owner's row");
            assert_eq!(read.screen(), reads);
        }
    }

    /// A mirror set to another monitor opens on that monitor from then on, the format rule reads
    /// it, and the next joiner is told. A build that fails leaves all three as they were.
    #[test]
    fn a_monitor_rebuild_moves_the_request_and_a_failed_one_keeps_it() {
        use crate::vdisplay::{admission, policy::DisplayTarget, DisplayKind};
        struct Mirror;
        impl crate::vdisplay::VirtualDisplay for Mirror {
            fn kind(&self) -> DisplayKind {
                DisplayKind::Mirror(crate::vdisplay::Compositor::Kwin)
            }
            fn create(
                &mut self,
                _: &crate::vdisplay::Screen,
            ) -> Result<crate::vdisplay::VirtualOutput> {
                anyhow::bail!("the test opens no display")
            }
        }
        let mut f = super::super::swap::tests::fake();
        f.st.display.vd = Box::new(Mirror);
        f.st.display.vd_params.screen = Some(DisplayTarget::Monitor("DP-1".into()));
        f.st.facts.format_facts.mirrored = Some("DP-1".into());
        let stop = f.st.facts.life.stop_flag().clone();
        let at = (SMALL.0, SMALL.1, 60);
        let _row = admission::register(None, at, stop, "o".into(), Default::default(), None);
        let move_to_dp2 = |f: &mut Session, built: Script| {
            let ask = RebuildAsk::Monitor("DP-2".into());
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
            f.st.perform(plan, ask, |_, plan, _, _| {
                let built = script(built, plan, &Arc::default())?;
                let vd = Some(Box::new(Mirror) as Box<_>);
                Ok(Built { vd, ..built })
            })
        };
        let runs = |f: &Session| (f.st.mirrored(), f.st.facts.format_facts.mirrored.clone());

        let kept = move_to_dp2(&mut f, Script::Fails);
        assert!(matches!(kept, Ok(Rebuilt::Kept(_))), "the stream goes on");
        assert_eq!(runs(&f), (Some("DP-1".into()), Some("DP-1".into())));

        let built = move_to_dp2(&mut f, Script::Pipeline(SMALL, 20_000));
        assert!(matches!(built, Ok(Rebuilt::Built)));
        assert_eq!(runs(&f), (Some("DP-2".into()), Some("DP-2".into())));
        let (_, read) = admission::join_target(&Arc::default()).expect("the owner's row");
        assert_eq!(read.screen(), DisplayTarget::Monitor("DP-2".into()));
    }

    /// A mode ask whose picture changed size on the glass makes that the display's size, the
    /// newest one winning, and glass of no known size clears it. The monitor's size goes the
    /// same way, by itself. Any other ask leaves the sizes the session holds.
    #[test]
    fn a_mode_switch_takes_the_size_its_picture_has_on_the_glass() {
        use crate::native::wiring::SizesOnGlass;
        let mut f = super::super::swap::tests::fake();
        let held = f.st.display.vd_params.display_mm;
        let (tx, rx) = std::sync::mpsc::channel();
        let (mm_tx, mm_rx) = std::sync::mpsc::channel();
        (f.st.ends.reconfig, f.st.ends.glass) = (rx, mm_rx);
        let mut switch = |sizes: &[SizesOnGlass]| {
            for &s in sizes {
                mm_tx.send(s).expect("the loop's end is open");
            }
            tx.send(ask(wide(), None)).expect("the loop's end is open");
            f.st.on_mode_switch().expect("the stream goes on");
            let p = &f.st.display.vd_params;
            (p.display_mm, p.monitor_mm)
        };
        let picture = |mm| SizesOnGlass {
            picture: Some(mm),
            monitor: None,
        };
        let monitor = |mm| SizesOnGlass {
            picture: None,
            monitor: Some(mm),
        };
        assert_eq!(switch(&[]), (held, None));
        let resized = [picture(Some((286, 179))), picture(Some((143, 90)))];
        assert_eq!(switch(&resized), (Some((143, 90)), None));
        // An ask that states one size keeps the other, also when both wait.
        let moved = [monitor(Some((708, 398))), picture(Some((443, 249)))];
        assert_eq!(switch(&moved), (Some((443, 249)), Some((708, 398))));
        assert_eq!(switch(&[picture(None)]), (None, Some((708, 398))));
        assert_eq!(switch(&[monitor(None)]), (None, None));
    }

    /// The display a mode switch rebuilds on is handed the glass the ask stated, picture and
    /// monitor both.
    #[test]
    fn a_rebuild_hands_the_backend_the_clients_glass() {
        use crate::native::wiring::SizesOnGlass;
        let mut f = super::super::swap::tests::fake();
        let (tx, rx) = std::sync::mpsc::channel();
        let (mm_tx, mm_rx) = std::sync::mpsc::channel();
        (f.st.ends.reconfig, f.st.ends.glass) = (rx, mm_rx);
        let sizes = SizesOnGlass {
            picture: Some(Some((286, 179))),
            monitor: Some(Some((344, 215))),
        };
        mm_tx.send(sizes).expect("the loop's end is open");
        tx.send(ask(wide(), None)).expect("the loop's end is open");
        f.st.on_mode_switch().expect("the stream goes on");
        let asks = f.display.lock().unwrap();
        assert!(asks.creates > 0, "the rebuild reached the display");
        let glass = crate::vdisplay::Glass {
            picture: Some((286, 179)),
            monitor: Some((344, 215)),
        };
        assert_eq!(asks.glass, Some(glass));
    }

    /// U12: a mode switch runs no format rule at the new size: the depth and chroma stay under
    /// the client's decoder. A size the format does not take is the encoder's to refuse:
    /// PyroWave 4:4:4 past the rate controller's block range fails its open, and the session
    /// keeps the mode it ran.
    #[test]
    fn a_mode_switch_keeps_a_format_the_new_size_takes() {
        use crate::encode::{ChromaFormat, Codec};
        let verdict = crate::native::tests::Verdict::Wanted;
        let keyframes = Arc::new(AtomicU32::new(0));
        for (codec, to, opens) in [
            (Codec::H265, mode(WIDE, 60), true),
            (Codec::PyroWave, mode((7680, 4320), 60), false),
        ] {
            let mut f = super::super::swap::tests::fake();
            (f.st.plan.codec, f.st.plan.chroma) = (codec, ChromaFormat::Yuv444);
            (f.st.plan.bit_depth, f.st.bit_depth) = (10, 10);
            let ran = f.st.live.geometry.intent().mode();
            let ask = RebuildAsk::Mode(ask(to, None));
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
            assert_eq!(plan.display, None, "{codec:?} ({verdict:?})");
            let built = f.st.perform(plan, ask, |_, plan, _, _| {
                let open = if opens {
                    Script::Pipeline(WIDE, 20_000)
                } else {
                    Script::Fails
                };
                script(open, plan, &keyframes)
            });
            assert_eq!(matches!(built, Ok(Rebuilt::Built)), opens, "{codec:?}");
            let runs = f.st.live.geometry.intent().mode();
            assert_eq!(
                runs == ran,
                !opens,
                "{codec:?}: a refused size keeps the mode"
            );
            let kept = (f.st.plan.chroma, f.st.plan.bit_depth, f.st.bit_depth);
            assert_eq!(
                kept,
                (ChromaFormat::Yuv444, 10, 10),
                "{codec:?} ({verdict:?})"
            );
        }
    }

    /// A failed build can outlast the stall window, and nothing polls the encoder meanwhile. The
    /// kept encoder still owes its frames and is judged by the time after the build alone.
    #[test]
    fn a_kept_encoder_is_not_stalled_by_the_failed_builds_time() {
        let mut f = super::super::swap::tests::fake();
        let owed = f.st.clock.inflight.len();
        assert!(owed > 0);
        let (interval, long) = (
            f.st.live.geometry.interval(),
            std::time::Duration::from_secs(3),
        );
        let ask = RebuildAsk::Mode(ask(mode(WIDE, 60), None));
        let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
        let kept = f.st.perform(plan, ask, |st, _, _, _| {
            st.clock.watchdog.age(long);
            Err(anyhow::anyhow!("no output came up"))
        });
        assert!(matches!(kept, Ok(Rebuilt::Kept(_))));
        let clock = &mut f.st.clock;
        assert_eq!(clock.inflight.len(), owed);
        assert_eq!(clock.watchdog.stalled(owed, 1, interval), None);
        clock.watchdog.age(long);
        assert!(clock.watchdog.stalled(owed, 1, interval).is_some());
    }

    /// U17: a mode build that loses its capture keeps the mode and view that ran and corrects
    /// the client. The capture loss after it rebuilds at that intent, the one the client was
    /// told, not at the one it asked.
    #[test]
    fn a_loss_inside_a_mode_build_keeps_the_intent_that_ran() {
        use crate::native::tests::Verdict;
        use punktfunk_core::video_fit::VideoFit;
        let verdict = Verdict::Wanted;
        let view = Some((VideoFit::Fit, (8, 8)));
        let keyframes = Arc::new(AtomicU32::new(0));
        let mut f = super::super::swap::tests::fake();
        frame_at(&mut f, view);
        let ask = RebuildAsk::Mode(ask(mode(WIDE, 60), None));
        let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
        let kept = f.st.perform(plan, ask, |_, plan, _, _| {
            script(Script::Fails, plan, &keyframes)
        });
        assert!(matches!(kept, Ok(Rebuilt::Kept(_))));
        let kept = f.st.live.geometry.intent();
        assert_eq!((kept.mode(), kept.framing()), (ASKED, view));
        let told: Vec<_> = heard(&mut f).into_iter().map(|(m, _, c)| (m, c)).collect();
        assert_eq!(told, [(DELIVERED, true)], "{verdict:?}");
        let ask = RebuildAsk::CaptureLost(None);
        let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
        let mut retried = None;
        let built = f.st.perform(plan, ask, |st, plan, _, _| {
            let req = st.build_request(plan.intent, plan.rate_kbps);
            retried = Some((req.intent.mode(), req.intent.framing()));
            script(Script::Pipeline(SMALL, 20_000), plan, &keyframes)
        });
        assert!(matches!(built, Ok(Rebuilt::Built)));
        assert_eq!(retried, Some((ASKED, view)), "{verdict:?}");
    }

    use crate::native::geometry::tests::Case;

    /// The fake on `case`'s display: whether the control task holds it, off the tenure cell,
    /// and the facts the rebuild plan reads, with another session on an owned display.
    fn on_display(f: &mut Session, case: Case) -> (bool, RebuildFacts) {
        let (tenure, generation, shared) = case.held();
        f.st.display.tenure = tenure;
        f.st.display.vd_params.join_live = tenure.join_live();
        f.st.live.cur_display_gen = generation;
        f.st.plan.mirrored = tenure.mirrors();
        f.st.shared.tenure.adopt(&tenure, generation);
        let facts = f.st.rebuild_facts();
        let facts = RebuildFacts {
            hold: if shared { Hold::Shared } else { facts.hold },
            ..facts
        };
        let held = f.st.shared.tenure.held(crate::vdisplay::registry::shared);
        (held, facts)
    }

    /// What the stream decides on `case`'s display: whether content turned HDR rebuilds, how a
    /// larger mode builds and whether it stops joining, and the capture the plan picks.
    pub(in crate::native) fn tenure_plans(
        case: Case,
    ) -> (
        bool,
        Option<(Build, bool)>,
        crate::session_plan::CaptureBackend,
    ) {
        use crate::native::handshake::tests::{hello_at, terms_for};
        let mut f = super::super::swap::tests::fake();
        let (_, facts) = on_display(&mut f, case);
        let tenure = f.st.display.tenure;
        let content = rebuild_plan::plan(&RebuildAsk::Content(true), &facts).is_some();
        let larger = rebuild_plan::plan(&RebuildAsk::Mode(ask(mode(WIDE, 60), None)), &facts)
            .map(|p| (p.build, p.stops_joining));
        let terms = terms_for(hello_at(ASKED), f.st.facts.terms.encoder.clone());
        let capture = super::super::pipeline::plan_for(
            &terms,
            crate::encode::Codec::H265,
            &terms.verdict,
            &tenure,
            Compositor::Mutter,
            None,
        )
        .capture;
        (content, larger, capture)
    }

    /// U11: a joiner's capture loss rebuilds at the live mode, held or alone, and nothing turns
    /// its join off: the reopen joins the owner's display where one runs, else builds one of its
    /// own (pf-vdisplay's pool, past this fake). It stays a joiner, and the control task's cell
    /// takes the display the build opened.
    #[test]
    fn a_joiners_capture_loss_joins_again_or_builds_its_own() {
        use crate::native::tests::Verdict;
        let verdict = Verdict::Wanted;
        let keyframes = Arc::new(AtomicU32::new(0));
        for case in [Case::JoinerHeld, Case::JoinerAlone] {
            let mut f = super::super::swap::tests::fake();
            let (_, facts) = on_display(&mut f, case);
            let ask = RebuildAsk::CaptureLost(None);
            let plan = rebuild_plan::plan(&ask, &facts).expect("a loss rebuild");
            let planned = (plan.build.clone(), plan.intent.mode(), plan.stops_joining);
            assert_eq!(planned, (Build::CaptureLoss, ASKED, false), "{case:?}");
            let mut joins = None;
            let built = f.st.perform(plan, ask, |st, plan, _, _| {
                joins = Some(st.display.vd_params.join_live);
                // The scripted pipeline is on display generation 2.
                script(Script::Pipeline(SMALL, 20_000), plan, &keyframes)
            });
            assert!(matches!(built, Ok(Rebuilt::Built)), "{case:?}");
            assert_eq!(
                joins,
                Some(true),
                "{case:?} ({verdict:?}): the reopen joins"
            );
            assert_eq!(
                f.display.lock().unwrap().join_live,
                None,
                "{case:?}: join kept"
            );
            assert!(f.st.display.tenure.join_live(), "{case:?}: still a joiner");
            let cell = &f.st.shared.tenure;
            assert!(
                cell.held(|g| g == 2),
                "{case:?}: held while another is on it"
            );
            let held_alone = cell.held(|_| false);
            assert_eq!(held_alone, !cfg!(target_os = "linux"), "{case:?}: alone");
        }
    }

    /// An encoder on a `size` capture that frames on ingest, opened for `view` as a pipeline
    /// build opens it, and the framing it encodes.
    fn fitted(
        size: (u32, u32),
        view: Option<(punktfunk_core::video_fit::VideoFit, (u32, u32))>,
    ) -> Result<(
        Box<dyn crate::encode::Encoder>,
        punktfunk_core::video_fit::Reframe,
    )> {
        crate::session_plan::open_encoder_fitted(size, view, |_| {
            let crop = Default::default();
            Ok(Box::new(crate::session_plan::tests::Frames(true, crop)))
        })
    }

    /// A full build at the plan's mode, framed for the view `prepare` set.
    fn display_built(st: &StreamState, plan: &RebuildPlan) -> Result<Built> {
        let size = (plan.intent.mode().width, plan.intent.mode().height);
        let (enc, reframe) = fitted(size, plan.intent.framing())?;
        let interval = plan.intent.mode().frame_interval();
        let pipeline = Pipeline {
            capturer: Box::new(crate::capture::SyntheticCapturer::new(size.0, size.1, 60)),
            enc,
            frame: frame(size),
            geometry: Geometry::of(plan.intent, size, interval, reframe),
            node_id: 2,
            display_gen: st.live.cur_display_gen,
            bitrate_kbps: plan.rate_kbps,
            #[cfg(target_os = "linux")]
            lease: None,
        };
        Ok(Built::pipeline(pipeline, None))
    }

    /// A vector's `[w, h, hz]` mode.
    fn vector_mode(v: &serde_json::Value) -> punktfunk_core::Mode {
        let n = |i: usize| v[i].as_u64().expect("a whole number") as u32;
        mode((n(0), n(1)), n(2))
    }

    /// A vector's `[w, h]` size, `None` for `null`.
    fn vector_size(v: &serde_json::Value) -> Option<(u32, u32)> {
        let a = v.as_array()?;
        let n = |i: usize| a[i].as_u64().expect("a whole number") as u32;
        Some((n(0), n(1)))
    }

    /// `row` run through the host's functions: the control task's answer to the ask, then the
    /// rebuild it plans and performs on the fake. Its `build`, `kept` and `told`, as the
    /// vector file spells them.
    fn vector_run(row: &serde_json::Value) -> serde_json::Value {
        use crate::native::control::tests::control_ask;
        use punktfunk_core::quic::Reconfigure;
        use punktfunk_core::video_fit::VideoFit;
        use serde_json::json;
        let tenure = match row["tenure"].as_str() {
            Some("own") => Case::Own,
            Some("shared") => Case::OwnShared,
            Some("joiner-held") => Case::JoinerHeld,
            Some("joiner-alone") => Case::JoinerAlone,
            t => panic!("tenure {t:?}"),
        };
        let mut f = hd_session();
        if row["codec"] == "pyrowave" {
            pyrowave(&mut f, false);
        }
        let live = vector_mode(&row["live"]["mode"]);
        let size = (live.width, live.height);
        f.st.live.frame = frame(size);
        let view = vector_size(&row["live"]["view"]).map(|v| (VideoFit::Fit, v));
        let framing = fitted(size, view).expect("the live framing").1;
        running(
            &mut f,
            Intent::of(live, view),
            live.frame_interval(),
            framing,
        );
        let (held, facts) = on_display(&mut f, tenure);
        let req = Reconfigure {
            mode: vector_mode(&row["ask"]["mode"]),
            exclude_codecs: 0,
            view: vector_size(&row["ask"]["view"]),
            ..Default::default()
        };
        let hold = ask(
            vector_mode(&row["hold"]["mode"]),
            vector_size(&row["hold"]["view"]),
        );
        let exact = crate::native::handshake::runs_exact_rate(Some(Compositor::Mutter), false);
        let (asked, _) = control_ask(req, hold, f.st.plan.codec, exact, !held);
        let build = match asked {
            None => "refused",
            Some(asked) => match rebuild_plan::plan(&RebuildAsk::Mode(asked), &facts) {
                None => {
                    f.st.tell(f.st.live.geometry.delivered() != asked.mode());
                    "none"
                }
                Some(plan) => {
                    let encoder = plan.build == Build::Encoder;
                    let opened = std::sync::Mutex::new(Vec::new());
                    let built =
                        f.st.perform(plan, RebuildAsk::Mode(asked), |st, plan, _, _| {
                            if encoder {
                                st.build_encoder(plan, opener(Open::Frames, size, &opened))
                            } else {
                                display_built(st, plan)
                            }
                        });
                    assert!(matches!(built, Ok(Rebuilt::Built)), "{}", row["name"]);
                    if encoder {
                        "encoder"
                    } else {
                        "display"
                    }
                }
            },
        };
        let told = heard(&mut f).last().map_or(serde_json::Value::Null, |&(m, e, c)| {
            json!({"mode": [m.width, m.height, m.refresh_hz], "picture": [e.0, e.1], "corrects": c})
        });
        let kept = f.st.live.geometry.intent();
        let (m, framing) = (kept.mode(), kept.framing());
        json!({
            "build": build,
            "kept": {
                "mode": [m.width, m.height, m.refresh_hz],
                "view": framing.map(|(_, v)| [v.0, v.1]),
            },
            "told": told,
        })
    }

    /// A Hello row: the Welcome a joiner gets on a display of the `owner` mode, Automatic.
    fn vector_hello(row: &serde_json::Value) -> serde_json::Value {
        use crate::native::handshake::tests::{welcomed, Welcomed};
        let codec = match row["codec"].as_str() {
            Some("pyrowave") => crate::encode::Codec::PyroWave,
            _ => crate::encode::Codec::H265,
        };
        let (asked, view) = (
            vector_mode(&row["hello"]["mode"]),
            vector_size(&row["hello"]["view"]),
        );
        let owner = Welcomed::Joiner(vector_mode(&row["owner"]));
        let (m, kbps, picture) = welcomed(asked, view, codec, 0, owner);
        serde_json::json!({
            "mode": [m.width, m.height, m.refresh_hz],
            "kbps": kbps,
            "picture": picture.map(|(w, h)| [w, h]),
        })
    }

    /// The mode-and-view ask rule, rules 1 to 4, as `clients/shared/mode-view-vectors.json`
    /// pins it for every reader.
    #[test]
    fn mode_view_vectors() {
        let raw = include_str!("../../../../../../clients/shared/mode-view-vectors.json");
        let file: serde_json::Value = serde_json::from_str(raw).expect("vector file parses");
        let pyrowave_runs =
            crate::encode::validate_dimensions(crate::encode::Codec::PyroWave, 1920, 1080).is_ok();
        for row in file["rows"].as_array().expect("rows") {
            let name = format!("{} ({})", row["name"], row["verdict"]);
            let host_skips = match row["only"].as_str() {
                Some("linux") => !cfg!(target_os = "linux"),
                Some("windows") => !cfg!(target_os = "windows"),
                _ => false,
            };
            if host_skips || (row["codec"] == "pyrowave" && !pyrowave_runs) {
                continue;
            }
            if row["at"] == "hello" {
                assert_eq!(vector_hello(row), row["welcome"], "{name}");
                continue;
            }
            let want = serde_json::json!({
                "build": row["build"],
                "kept": row["kept"],
                "told": row["told"],
            });
            assert_eq!(vector_run(row), want, "{name}");
        }
    }

    use crate::vdisplay::Compositor;
    use std::collections::VecDeque;

    /// U6: a swap installs the geometry its build returned and writes the input plane's frame
    /// map from it, for a whole pipeline and for an encoder alone.
    #[test]
    fn a_swap_writes_the_frame_map_it_encodes() {
        let verdict = crate::native::tests::Verdict::Wanted;
        let keyframes = Arc::new(AtomicU32::new(0));
        let view_ask = || RebuildAsk::Mode(ask(ASKED, Some((8, 8))));
        for (ask, built) in [
            (
                RebuildAsk::CaptureLost(None),
                Script::Pipeline(SMALL, 20_000),
            ),
            (view_ask(), Script::Encoder),
        ] {
            let mut f = super::super::swap::tests::fake();
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
            let built = framed(script(built, &plan, &keyframes)).expect("a build");
            let installs = match &built.next {
                Next::Pipeline(p) => p.geometry,
                Next::Encoder { geometry, .. } => *geometry,
            };
            f.st.swap_pipeline(built.next, plan.reason);
            let name = format!("{:?} ({verdict:?})", plan.reason);
            assert_eq!(f.st.live.geometry, installs, "{name}");
            let map = *f.st.shared.frame_map.framing();
            assert_eq!((map, installs.reframe()), (framing(), framing()), "{name}");
        }
    }

    /// A mirror fits its head to the client's size. A source that delivers another mode keeps
    /// that framing, and the capture loss after it rebuilds framed at the client's size.
    #[test]
    fn a_mirror_keeps_the_clients_size_across_its_sources_mode() {
        use punktfunk_core::video_fit::VideoFit;
        let verdict = crate::native::tests::Verdict::Wanted;
        let keyframes = Arc::new(AtomicU32::new(0));
        let mut f = super::super::swap::tests::fake();
        let mirror = Tenure::of(None, true);
        (f.st.display.tenure, f.st.plan.mirrored) = (mirror, true);
        let g = f.st.live.geometry;
        let at = Intent::at_hello(g.intent().mode(), None, &mirror, f.st.plan.codec);
        running(&mut f, at, g.interval(), g.reframe());
        let fit = Some((VideoFit::Fit, SMALL));
        assert_eq!(at.framing(), fit, "fitted to the client's size");
        f.st.live.frame = frame(WIDE);
        let ask = RebuildAsk::SourceMode(DELIVERED_WIDE);
        let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("an encoder rebuild");
        let opened = std::sync::Mutex::new(Vec::new());
        let built = f.st.perform(plan, ask, |st, plan, _, _| {
            st.build_encoder(plan, opener(Open::Frames, WIDE, &opened))
        });
        assert!(matches!(built, Ok(Rebuilt::Built)));
        let g = f.st.live.geometry;
        let after = (g.intent().framing(), g.delivered(), g.encoded());
        let fitted = punktfunk_core::video_fit::Reframe::plan(VideoFit::Fit, WIDE, SMALL).out;
        assert_eq!(after, (fit, DELIVERED_WIDE, fitted), "{verdict:?}");
        let ask = RebuildAsk::CaptureLost(None);
        let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a loss rebuild");
        let mut retried = None;
        let built = f.st.perform(plan, ask, |st, plan, _, _| {
            retried = Some(
                st.build_request(plan.intent, plan.rate_kbps)
                    .intent
                    .framing(),
            );
            script(Script::Pipeline(WIDE, 20_000), plan, &keyframes)
        });
        assert!(matches!(built, Ok(Rebuilt::Built)));
        assert_eq!(retried, Some(fit), "{verdict:?}");
    }

    /// An IDD-push monitor as the in-place resize sees it: a mode set and a presentation
    /// restart each answer `restores`, then it delivers `frames`, oldest first.
    struct IddMonitor {
        restores: bool,
        frames: VecDeque<crate::capture::CapturedFrame>,
    }

    impl crate::capture::Capturer for IddMonitor {
        fn next_frame(
            &mut self,
            _: pf_capture::FirstFrame,
        ) -> Result<crate::capture::CapturedFrame> {
            anyhow::bail!("the resize takes frames as they come")
        }
        fn try_latest(&mut self) -> Result<Option<crate::capture::CapturedFrame>> {
            Ok(self.frames.pop_front())
        }
        fn display(&mut self) -> Option<&mut dyn pf_capture::DisplayControl> {
            Some(self)
        }
    }

    impl pf_capture::DisplayControl for IddMonitor {
        fn target_id(&self) -> u32 {
            1
        }
        fn resize(&mut self, _: u32, _: u32) -> bool {
            self.restores
        }
        fn restart_presentation(&mut self) -> bool {
            self.restores
        }
    }

    /// A frame of `size` the source composed as its `seq`th.
    fn composed(size: (u32, u32), seq: u64) -> crate::capture::CapturedFrame {
        crate::capture::CapturedFrame {
            provenance: pf_frame::Provenance::source(seq, 0),
            ..frame(size)
        }
    }

    /// The in-place resize past its mode set on the fake, for `plan` on a display that reads
    /// back 60 Hz, over `monitor`, its encoder opened as `how`: the geometry it swaps in and
    /// the rate it runs, or `None` for the full build. The driver's own open is Windows', so
    /// the fake's encoder opens on the host.
    fn resized(
        f: &mut Session,
        plan: &RebuildPlan,
        monitor: IddMonitor,
        recover_ring: bool,
        how: Open,
    ) -> Option<(Geometry, u32)> {
        let size = monitor.frames.back().map_or(SMALL, |m| (m.width, m.height));
        let portal = crate::session_plan::CaptureBackend::Portal;
        (f.st.live.capturer, f.st.plan.capture) = (Box::new(monitor), portal);
        let trace = Trace::start("resize-test", Arc::new(AtomicU32::new(0)));
        let (built, price) = (
            Geometry::built(plan.intent, (60, 60_000)),
            f.st.pricing(plan),
        );
        let opened = std::sync::Mutex::new(Vec::new());
        let open = opener(how, size, &opened);
        match f.st.resize_on(built, &price, &trace, recover_ring, open)? {
            Next::Encoder { geometry, .. } => Some((geometry, price(&geometry))),
            Next::Pipeline(_) => unreachable!("an in-place resize opens the encoder alone"),
        }
    }

    /// U1: an in-place resize delivers the size it mode-set at the rate the display runs,
    /// framed for the intent's view where the encoder takes it and at the capture where the
    /// framed open fails, and PyroWave runs at the picture it encodes.
    #[test]
    fn an_in_place_resize_frames_and_prices_what_it_opened() {
        use crate::native::bitrate::pyrowave_mode_kbps;
        use crate::native::geometry::Picture;
        use punktfunk_core::video_fit::VideoFit;
        let verdict = crate::native::tests::Verdict::Wanted;
        let (qhd, view) = (mode((2560, 1440), 60), (1280, 720));
        for (how, encoded) in [(Open::Frames, view), (Open::FailsFramed, (2560, 1440))] {
            let mut f = hd_session();
            pyrowave(&mut f, false);
            let ask = RebuildAsk::Mode(ask(qhd, Some(view)));
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a rebuild");
            let monitor = IddMonitor {
                restores: true,
                frames: [frame((2560, 1440))].into(),
            };
            let (g, rate) = resized(&mut f, &plan, monitor, false, how).expect("in place");
            let name = format!("{how:?} ({verdict:?})");
            let at = |(width, height)| {
                Picture::of(punktfunk_core::Mode {
                    width,
                    height,
                    ..qhd
                })
            };
            let framing = g.intent().framing();
            assert_eq!(
                (g.delivered(), framing),
                (qhd, Some((VideoFit::Fit, view))),
                "{name}"
            );
            assert_eq!((g.encoded(), g.picture()), (encoded, at(encoded)), "{name}");
            let priced = pyrowave_mode_kbps(None, &at(encoded), &f.st.plan, None);
            assert_eq!(rate, priced, "{name}");
        }
    }

    /// U2: a topology re-assert in place restores the presentation at the mode that runs and
    /// waits for a newer present: it keeps the live intent, size and framing, and falls back to
    /// the full build when the presentation does not come back.
    #[test]
    fn a_reassert_in_place_keeps_the_geometry_or_falls_back() {
        use punktfunk_core::video_fit::VideoFit;
        let verdict = crate::native::tests::Verdict::Wanted;
        for restores in [true, false] {
            let mut f = super::super::swap::tests::fake();
            frame_at(&mut f, Some((VideoFit::Fit, (8, 8))));
            idd_push(&mut f);
            let ask = RebuildAsk::TopologyReassert(5);
            let plan = rebuild_plan::plan(&ask, &f.st.rebuild_facts()).expect("a re-assert");
            let live = f.st.live.geometry.intent();
            let monitor = IddMonitor {
                restores,
                frames: [composed(SMALL, 5), composed(SMALL, 6)].into(),
            };
            let got = resized(&mut f, &plan, monitor, true, Open::Frames);
            let size = |g: &Geometry| (g.delivered().width, g.delivered().height);
            let kept = got.map(|(g, _)| (g.intent(), size(&g), g.encoded()));
            let fitted = punktfunk_core::video_fit::Reframe::plan(VideoFit::Fit, SMALL, (8, 8));
            let want = restores.then_some((live, SMALL, fitted.out));
            assert_eq!(kept, want, "restores {restores} ({verdict:?})");
        }
    }
}
