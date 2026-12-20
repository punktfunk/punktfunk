//! Install and uninstall **jobs** for the plugin store (`design/plugin-store.md`).
//!
//! A package op takes tens of seconds, so the API returns a job id (HTTP 202) and the console
//! polls. `bun add` / `bun remove` share a lockfile and `node_modules`, so every request queues
//! and one worker thread runs the queue in order. Store installs waiting next to each other go
//! in one `bun add`.
//!
//! Pipeline: resolve → verify pin vs registry integrity → install → check on-disk version (else
//! roll back) → record provenance → restart the runner (it rediscovers units only at startup) →
//! wait for the plugin to register.
//!
//! Verify is skipped for raw-spec installs: there is no pin.

use super::index::{scope_of, Entry};
use super::manifest::{self, Record, Tier};
use crate::plugin_host::{DeleteTitles, PluginTokens};
use anyhow::{anyhow, bail, Context, Result};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// 300s: `bun add` over a cold cache on a slow link is the worst case.
const JOB_TIMEOUT: Duration = Duration::from_secs(300);

/// Finished jobs kept for the console. An unfinished job is never dropped.
const JOB_HISTORY: usize = 20;

/// Unfinished jobs the queue holds before it refuses a request.
const MAX_UNFINISHED: usize = 64;

/// How long a fresh worker waits before its first batch. Requests one page sends together arrive
/// within it, and next to an install that takes seconds nobody notices it.
const GATHER: Duration = Duration::from_millis(250);

/// How long an installed plugin has to register after the runner restarted.
const START_TIMEOUT: Duration = Duration::from_secs(30);

const LOG_LINES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum State {
    Running,
    Done,
    Failed,
}

/// One install or uninstall. Snake_case matches the management API; index/sources/manifest files
/// use npm camelCase.
///
/// `phase` is an id clients key on: `queued` (waits for the jobs before it), `verifying`,
/// `installing`, `removing`, `checking`, `rolling back`, `recording`, `refreshing credentials`,
/// `restarting runner`, `starting runner`, `starting` (installed, waiting up to 30 s for the
/// plugin to register) and `done`. A failed job keeps the phase it failed in.
#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
pub(crate) struct Job {
    pub id: String,
    pub kind: String,
    pub target: String,
    pub state: State,
    pub phase: String,
    pub log: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub started_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    /// The oldest folder whose access is changing while the job runs, whoever it is for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub walk: Option<crate::plugins::walks::AccessWalk>,
    /// The npm package. A URL or git install has it once the install names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pkg: Option<String>,
    /// The catalog source of a store install.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The catalog entry of a store install.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
    /// The id the plugin registers under: its manifest's id once the package is installed, until
    /// then the catalog entry's id or one read from the package name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// Whether the plugin registered within 30 s of the runner's restart. Absent when nothing
    /// waited: a removal, a failure, a runner that did not come up, or no known plugin id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started: Option<bool>,
}

/// What a job was asked to do, to answer a repeated request with the same job.
#[derive(Debug, Clone, PartialEq)]
enum Ask {
    Catalog {
        source: String,
        entry_id: String,
        version: String,
    },
    Spec(String),
    Remove(String),
}

struct Tracked {
    job: Job,
    ask: Ask,
}

enum Work {
    Install(Plan),
    Uninstall {
        pkg: String,
        delete_titles: DeleteTitles,
    },
}

impl Work {
    fn ask(&self) -> Ask {
        match self {
            Work::Install(p) => match (&p.source, &p.entry_id, &p.version) {
                (Some(source), Some(entry_id), Some(version)) => Ask::Catalog {
                    source: source.clone(),
                    entry_id: entry_id.clone(),
                    version: version.clone(),
                },
                _ => Ask::Spec(p.spec.clone()),
            },
            Work::Uninstall { pkg, .. } => Ask::Remove(pkg.clone()),
        }
    }

    /// The plan of a store install, which names its package, version and registry.
    fn catalog(&self) -> Option<&Plan> {
        match self {
            Work::Install(p) if p.source.is_some() && p.pkg.is_some() && p.registry.is_some() => {
                Some(p)
            }
            _ => None,
        }
    }
}

struct Queued {
    id: String,
    work: Work,
    tokens: PluginTokens,
}

struct Jobs {
    /// Newest last.
    jobs: VecDeque<Tracked>,
    queue: VecDeque<Queued>,
    counter: u64,
    /// A worker thread drains `queue`.
    worker: bool,
    /// The worker holds a batch, and with it the plugins folder.
    slot: bool,
}

impl Jobs {
    const fn new() -> Jobs {
        Jobs {
            jobs: VecDeque::new(),
            queue: VecDeque::new(),
            counter: 0,
            worker: false,
            slot: false,
        }
    }
}

fn lock() -> MutexGuard<'static, Jobs> {
    static JOBS: Mutex<Jobs> = Mutex::new(Jobs::new());
    JOBS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The job a request repeats: the newest unfinished job on the same package, if it was asked
/// the same thing.
fn repeated(jobs: &VecDeque<Tracked>, target: &str, ask: &Ask) -> Option<String> {
    jobs.iter()
        .rev()
        .filter(|t| t.job.state == State::Running)
        .find(|t| t.job.target == target || t.job.pkg.as_deref() == Some(target))
        .filter(|t| t.ask == *ask)
        .map(|t| t.job.id.clone())
}

/// Drops the oldest finished jobs past [`JOB_HISTORY`].
fn trim(jobs: &mut VecDeque<Tracked>) {
    while jobs.len() > JOB_HISTORY {
        let Some(oldest) = jobs.iter().position(|t| t.job.state != State::Running) else {
            break;
        };
        jobs.remove(oldest);
    }
}

/// Queues `work` and returns its job id, or the id of the job it repeats. The flag is `true`
/// when no worker drains the queue yet: the caller starts one.
fn admit(g: &mut Jobs, work: Work, tokens: PluginTokens) -> Result<(String, bool)> {
    let ask = work.ask();
    let (kind, target, pkg, source, entry_id) = match &work {
        Work::Install(p) => {
            let target = p.pkg.as_ref().unwrap_or(&p.spec);
            (
                "install",
                target,
                p.pkg.clone(),
                p.source.clone(),
                p.entry_id.clone(),
            )
        }
        Work::Uninstall { pkg, .. } => ("uninstall", pkg, Some(pkg.clone()), None, None),
    };
    if let Some(id) = repeated(&g.jobs, target, &ask) {
        return Ok((id, false));
    }
    let unfinished = g
        .jobs
        .iter()
        .filter(|t| t.job.state == State::Running)
        .count();
    if unfinished >= MAX_UNFINISHED {
        bail!("{unfinished} plugin operations are unfinished");
    }
    g.counter += 1;
    let id = format!("job-{}-{}", crate::clock::unix_secs_u64(), g.counter);
    let job = Job {
        id: id.clone(),
        kind: kind.into(),
        target: target.clone(),
        state: State::Running,
        phase: "queued".into(),
        log: Vec::new(),
        error: None,
        started_at: crate::clock::unix_secs_u64(),
        finished_at: None,
        walk: None,
        plugin_id: entry_id
            .clone()
            .or_else(|| pkg.as_deref().and_then(super::plugin_id_for_pkg)),
        pkg,
        source,
        entry_id,
        started: None,
    };
    g.jobs.push_back(Tracked { job, ask });
    trim(&mut g.jobs);
    g.queue.push_back(Queued {
        id: id.clone(),
        work,
        tokens,
    });
    Ok((id, !std::mem::replace(&mut g.worker, true)))
}

/// Queues `work` and starts the worker when none runs. A refused thread spawn ends every
/// queued job `Failed`: nothing else would run them.
fn enqueue(work: Work, tokens: PluginTokens) -> Result<String> {
    let (id, start) = admit(&mut lock(), work, tokens)?;
    if start {
        let spawned = std::thread::Builder::new()
            .name("pf-store-jobs".into())
            .spawn(|| drain(GATHER, run_live));
        if let Err(e) = spawned {
            let stranded: Vec<String> = {
                let mut g = lock();
                g.worker = false;
                g.queue.drain(..).map(|q| q.id).collect()
            };
            for id in stranded {
                finish(&id, Err(anyhow!("spawn the plugin worker: {e}")));
            }
        }
    }
    Ok(id)
}

/// Runs the queue's batches in order until it is empty. A fresh worker first waits `gather`, so
/// requests sent together land in its first batch; each later batch gathers while the one before
/// it runs. The worker decides to stop under the lock [`admit`] takes, so a request queued
/// meanwhile finds no worker and starts one. A panicking batch ends its unfinished jobs `Failed`;
/// the next batch still runs.
fn drain(gather: Duration, run: impl Fn(Vec<Queued>)) {
    std::thread::sleep(gather);
    loop {
        let batch: Vec<Queued> = {
            let mut g = lock();
            let n = batch_len(g.queue.iter().map(|q| &q.work));
            g.slot = n > 0;
            if n == 0 {
                g.worker = false;
                return;
            }
            g.queue.drain(..n).collect()
        };
        let ids: Vec<String> = batch.iter().map(|q| q.id.clone()).collect();
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(batch)));
        if ran.is_err() {
            for id in &ids {
                finish(id, Err(anyhow!("the plugin worker panicked")));
            }
        }
    }
}

/// How many jobs from the queue's front run as one batch, out of what arrived while the worker
/// gathered or ran the batch before. A store install takes the store installs right behind it
/// while no package repeats and no scope names two registries: the plugins folder's
/// `bunfig.toml` maps one registry per scope. Anything else runs alone.
fn batch_len<'a>(queue: impl IntoIterator<Item = &'a Work>) -> usize {
    let mut queue = queue.into_iter();
    let Some(first) = queue.next() else {
        return 0;
    };
    let Some(first) = first.catalog() else {
        return 1;
    };
    let mut taken = vec![first];
    for next in queue.map_while(Work::catalog) {
        let clash = taken.iter().any(|t| {
            t.pkg == next.pkg
                || matches!((&t.registry, &next.registry),
                    (Some((a, a_url)), Some((b, b_url))) if a == b && a_url != b_url)
        });
        if clash {
            break;
        }
        taken.push(next);
    }
    taken.len()
}

/// Ends job `id` with `result`. A job ends once: a later end is ignored.
fn finish(id: &str, result: Result<()>) {
    let mut ended = false;
    update(id, |j| {
        if j.state != State::Running {
            return;
        }
        ended = true;
        j.finished_at = Some(crate::clock::unix_secs_u64());
        match &result {
            Ok(()) => {
                j.state = State::Done;
                j.phase = "done".into();
            }
            Err(e) => {
                j.state = State::Failed;
                j.error = Some(format!("{e:#}"));
            }
        }
    });
    if !ended {
        return;
    }
    match result {
        Ok(()) => tracing::info!(job = %id, "plugin store job finished"),
        Err(e) => tracing::warn!(job = %id, "plugin store job failed: {e:#}"),
    }
    crate::events::emit(crate::events::EventKind::StoreChanged);
}

fn update(id: &str, f: impl FnOnce(&mut Job)) {
    let mut g = lock();
    if let Some(t) = g.jobs.iter_mut().find(|t| t.job.id == id) {
        f(&mut t.job);
    }
}

fn set_phase(id: &str, phase: &str) {
    tracing::info!(job = %id, phase, "plugin store job");
    update(id, |j| j.phase = phase.to_string());
}

fn set_phases(ids: &[String], phase: &str) {
    for id in ids {
        set_phase(id, phase);
    }
}

fn log_line(id: &str, line: String) {
    update(id, |j| {
        if j.log.len() >= LOG_LINES {
            j.log.remove(0);
        }
        j.log.push(line);
    });
}

fn log_lines(ids: &[String], line: &str) {
    for id in ids {
        log_line(id, line.to_string());
    }
}

pub(crate) fn get(id: &str) -> Option<Job> {
    let mut job = lock()
        .jobs
        .iter()
        .find(|t| t.job.id == id)
        .map(|t| t.job.clone())?;
    if job.state == State::Running {
        job.walk = crate::plugins::walks::current();
    }
    Some(job)
}

/// Newest last.
pub(crate) fn list() -> Vec<Job> {
    lock().jobs.iter().map(|t| t.job.clone()).collect()
}

/// A job is queued or holds the plugins folder. A job that only waits for its plugin to register
/// does not count.
pub(crate) fn busy() -> bool {
    let g = lock();
    g.slot || !g.queue.is_empty()
}

/// Resolved install: spec, pins, and tier already decided.
pub(crate) struct Plan {
    /// Bare package name; `None` for URL/git specs.
    pub pkg: Option<String>,
    /// `bun add` operand: `pkg@version` for a catalog entry, else the raw spec.
    pub spec: String,
    pub version: Option<String>,
    /// `(scope, registry_url)` mapped into the plugins dir `bunfig.toml`.
    pub registry: Option<(String, String)>,
    pub integrity: Option<String>,
    pub tier: Tier,
    pub source: Option<String>,
    pub entry_id: Option<String>,
}

impl Plan {
    pub(crate) fn from_entry(entry: &Entry, source: &str, verified: bool) -> Result<Plan> {
        let scope = scope_of(&entry.pkg).context("catalog entry package must be scoped")?;
        // The scope's registry lands in bunfig for every later install and the SDK refresh, so
        // another source naming `@punktfunk` would redirect the official packages too.
        if scope == "@punktfunk" && source != super::sources::OFFICIAL_NAME {
            bail!("only the official source may install @punktfunk packages");
        }
        Ok(Plan {
            pkg: Some(entry.pkg.clone()),
            spec: format!("{}@{}", entry.pkg, entry.version),
            version: Some(entry.version.clone()),
            registry: Some((scope, entry.registry.clone())),
            integrity: Some(entry.integrity.clone()),
            tier: if verified {
                Tier::Verified
            } else {
                Tier::External
            },
            source: Some(source.to_string()),
            entry_id: Some(entry.id.clone()),
        })
    }

    /// Raw spec: no pin, no review, no catalog source.
    pub(crate) fn from_spec(spec: &str) -> Result<Plan> {
        let spec = validate_spec(spec)?;
        Ok(Plan {
            pkg: parse_spec_pkg(&spec),
            spec,
            version: None,
            registry: None,
            integrity: None,
            tier: Tier::Unverified,
            source: None,
            entry_id: None,
        })
    }
}

/// Specs the console may pass to `bun add`.
///
/// Not shell quoting (exec is an argv). A leading `-` is a flag; `file:` /
/// `link:` / `portal:` would install from the host filesystem. Those stay CLI-only.
fn validate_spec(spec: &str) -> Result<String> {
    let s = spec.trim();
    if s.is_empty() {
        bail!("empty package spec");
    }
    if s.len() > 400 {
        bail!("package spec is too long");
    }
    if s.starts_with('-') {
        bail!("a package spec cannot start with '-'");
    }
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("a package spec cannot contain whitespace or control characters");
    }
    let lower = s.to_ascii_lowercase();
    for bad in ["file:", "link:", "portal:"] {
        if lower.starts_with(bad) {
            bail!("`{bad}` specs are not installable from the console — use the `punktfunk-host plugins add` CLI");
        }
    }
    // Only https and git+https. http:// and git:// are unauthenticated.
    if lower.contains("://")
        && !(lower.starts_with("https://") || lower.starts_with("git+https://"))
    {
        bail!("only https:// and git+https:// URLs are accepted");
    }
    Ok(s.to_string())
}

/// Bare name from an npm spec (`@scope/name`, `@scope/name@1.2.3`, `name@1`).
/// `None` for URL/git — those are identified by diffing `node_modules`.
fn parse_spec_pkg(spec: &str) -> Option<String> {
    if spec.contains("://") {
        return None;
    }
    if let Some(rest) = spec.strip_prefix('@') {
        // Version separator is the '@' after the scope slash.
        let (scope_and_name, _) = match rest.split_once('/') {
            Some((scope, tail)) => match tail.split_once('@') {
                Some((name, ver)) => (format!("@{scope}/{name}"), Some(ver)),
                None => (format!("@{scope}/{tail}"), None),
            },
            None => return None,
        };
        return Some(scope_and_name);
    }
    Some(
        spec.split_once('@')
            .map(|(n, _)| n)
            .unwrap_or(spec)
            .to_string(),
    )
}

/// Queues the install of `plan`. The job id comes back at once; the job waits its turn.
pub(crate) fn queue_install(plan: Plan, plugin_tokens: PluginTokens) -> Result<String> {
    enqueue(Work::Install(plan), plugin_tokens)
}

/// Queues the removal of `pkg`, as [`queue_install`] queues an install.
pub(crate) fn queue_uninstall(
    pkg: String,
    plugin_tokens: PluginTokens,
    delete_titles: DeleteTitles,
) -> Result<String> {
    if super::valid_installed_pkg(&pkg).is_err() {
        bail!("not an installable plugin package name");
    }
    enqueue(Work::Uninstall { pkg, delete_titles }, plugin_tokens)
}

/// What a job reaches outside the plugins folder: the registry, `bun`, credentials, the runner.
trait Outside {
    /// The integrity `registry` advertises for `pkg@version`.
    fn integrity(&self, registry: &str, pkg: &str, version: &str) -> Result<String>;
    /// One run of the plugin runner's CLI, its output in each job's log.
    fn runner(&self, ids: &[String], args: &[String]) -> Result<()>;
    fn refresh_tokens(&self) -> Result<()>;
    /// Restarts the runner, switching it on first when `start`. `true` when it came up.
    fn restart(&self, ids: &[String], start: bool) -> bool;
}

/// The host's own registry, `bun`, credentials and runner.
struct Live(PluginTokens);

impl Outside for Live {
    fn integrity(&self, registry: &str, pkg: &str, version: &str) -> Result<String> {
        registry_integrity(registry, pkg, version)
    }

    fn runner(&self, ids: &[String], args: &[String]) -> Result<()> {
        run_runner(ids, args)
    }

    fn refresh_tokens(&self) -> Result<()> {
        refresh_plugin_tokens(&self.0)
    }

    fn restart(&self, ids: &[String], start: bool) -> bool {
        if start {
            start_runner(ids)
        } else {
            restart_runner(ids)
        }
    }
}

/// A batch as the host runs it. One thread per batch then waits for its installed plugins, so
/// the worker can take the next batch.
fn run_live(batch: Vec<Queued>) {
    let Some(tokens) = batch.first().map(|q| q.tokens.clone()) else {
        return;
    };
    let starting = run_batch(&Live(tokens), &super::plugins_dir(), batch);
    if starting.is_empty() {
        return;
    }
    let ids: Vec<String> = starting.iter().map(|s| s.id.clone()).collect();
    let spawned = std::thread::Builder::new()
        .name("pf-store-start".into())
        .spawn(move || {
            wait_started(starting, START_TIMEOUT, |id, since| {
                crate::plugin_host::registry::registry().registered_since(id, since)
            })
        });
    if let Err(e) = spawned {
        for id in &ids {
            log_line(id, format!("not waiting for the plugin to register: {e}"));
            finish(id, Ok(()));
        }
    }
}

/// An installed job waiting for `plugin` to register after the runner came up at `since`.
struct Starting {
    id: String,
    plugin: String,
    since: Instant,
}

/// Ends each starting job `done`: `started` once `registered(plugin, since)` holds, not started
/// once `timeout` has passed since its restart. A panic ends every job not yet ended `Failed`.
fn wait_started(
    starting: Vec<Starting>,
    timeout: Duration,
    registered: impl Fn(&str, Instant) -> bool,
) {
    let ids: Vec<String> = starting.iter().map(|s| s.id.clone()).collect();
    let mut starting = starting;
    let waited = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| loop {
        starting.retain(|s| {
            let started = registered(&s.plugin, s.since);
            if !started && s.since.elapsed() < timeout {
                return true;
            }
            update(&s.id, |j| {
                if j.state == State::Running {
                    j.started = Some(started);
                }
            });
            finish(&s.id, Ok(()));
            false
        });
        if starting.is_empty() {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }));
    if waited.is_err() {
        for id in &ids {
            finish(id, Err(anyhow!("the plugin start watch panicked")));
        }
    }
}

/// The plugins folder's change counter, which the runner reads: odd while a job changes the
/// folder, even while it is idle.
const CHANGES: &str = ".changes";

/// The counter of `dir`: 0 for a missing file, `None` for a file that holds no number.
fn changes(dir: &Path) -> Option<u64> {
    match std::fs::read_to_string(dir.join(CHANGES)) {
        Ok(text) => text.trim().parse().ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(0),
        Err(_) => None,
    }
}

/// Makes the counter of the plugins folder `dir` odd before a job changes the folder.
fn changing(dir: &Path) {
    mark(dir, true);
}

/// Makes the counter of `dir` even: before each runner restart, so a runner that starts then
/// reads the folder idle, and when a batch ends.
pub(crate) fn settled(dir: &Path) {
    mark(dir, false);
}

/// Steps the counter of `dir` to the next number when its parity is not `odd` yet. The value
/// goes to a temporary name and is renamed into place, so a reader never sees half of it.
fn mark(dir: &Path, odd: bool) {
    let n = changes(dir);
    if n.is_some_and(|n| (n % 2 == 1) == odd) {
        return;
    }
    // The runner compiles nothing beside a file that holds no number, so that file starts over.
    let next = n.map_or(u64::from(odd), |n| n + 1);
    let (path, tmp) = (dir.join(CHANGES), dir.join(".changes.tmp"));
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(&tmp, format!("{next}\n"))?;
        // The runner may run as another account.
        #[cfg(unix)]
        std::fs::set_permissions(
            &tmp,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o644),
        )?;
        std::fs::rename(&tmp, &path)
    };
    if let Err(e) = write() {
        let path = path.display();
        tracing::warn!(%path, error = %e, "plugins folder change counter not written");
    }
}

/// Settles the plugins folder when a batch ends, whichever way it ends, a panic included.
struct Settle<'a>(&'a Path);

impl Drop for Settle<'_> {
    fn drop(&mut self) {
        settled(self.0);
    }
}

/// Runs one batch from [`batch_len`] and returns the installed plugins to wait for.
fn run_batch(out: &dyn Outside, dir: &Path, batch: Vec<Queued>) -> Vec<Starting> {
    let _settle = Settle(dir);
    let installs: Vec<(&str, &Plan)> = batch
        .iter()
        .filter_map(|q| Some((q.id.as_str(), q.work.catalog()?)))
        .collect();
    if batch.len() > 1 && installs.len() == batch.len() {
        return install_together(out, dir, &installs);
    }
    let mut starting = Vec::new();
    for q in &batch {
        match &q.work {
            Work::Install(plan) => starting.extend(install_alone(out, dir, &q.id, plan)),
            Work::Uninstall { pkg, delete_titles } => {
                finish(&q.id, uninstall(out, dir, &q.id, pkg, *delete_titles));
            }
        }
    }
    starting
}

fn install_alone(out: &dyn Outside, dir: &Path, id: &str, plan: &Plan) -> Vec<Starting> {
    match install(out, dir, id, plan) {
        Ok(()) => activate(out, dir, &[id.to_string()]),
        Err(e) => {
            finish(id, Err(e));
            Vec::new()
        }
    }
}

/// Store installs in one `bun add`. A package whose pin its registry no longer serves fails
/// alone first. When the add or a package's check fails and the folder is back as it was, each
/// job installs alone and the runner restarts once for those that installed, so a bad package
/// fails by itself. When the folder could not be put back, every job of the batch fails.
fn install_together(out: &dyn Outside, dir: &Path, jobs: &[(&str, &Plan)]) -> Vec<Starting> {
    let mut verified = Vec::new();
    for &(id, plan) in jobs {
        match verify(out, id, plan) {
            Ok(()) => verified.push((id, plan)),
            Err(e) => finish(id, Err(e)),
        }
    }
    let one_by_one = |verified: &[(&str, &Plan)]| -> Vec<Starting> {
        let mut installed = Vec::new();
        for &(id, plan) in verified {
            match install(out, dir, id, plan) {
                Ok(()) => installed.push(id.to_string()),
                Err(e) => finish(id, Err(e)),
            }
        }
        activate(out, dir, &installed)
    };
    if verified.len() < 2 {
        return one_by_one(&verified);
    }
    match add_together(out, dir, &verified) {
        Together::Installed(versions) => {
            let mut recorded = Vec::new();
            for (&(id, plan), version) in verified.iter().zip(versions) {
                let pkg = plan.pkg.as_deref().unwrap_or_default();
                match record(dir, id, plan, pkg, version) {
                    Ok(()) => recorded.push(id.to_string()),
                    Err(e) => finish(id, Err(e)),
                }
            }
            activate(out, dir, &recorded)
        }
        Together::Undone(e) => {
            for &(id, _) in &verified {
                log_line(
                    id,
                    format!("the batch install failed, installing alone: {e:#}"),
                );
            }
            one_by_one(&verified)
        }
        Together::Stuck(e) => {
            for &(id, _) in &verified {
                finish(id, Err(anyhow!("{e:#}")));
            }
            Vec::new()
        }
    }
}

/// How the one `bun add` of a batch ended.
enum Together {
    /// The installed version of each package, in plan order.
    Installed(Vec<Option<String>>),
    /// The add or a check failed, and the folder is back as it was before the batch.
    Undone(anyhow::Error),
    /// The add or a check failed, and the folder could not be put back. Bytes the batch fetched
    /// and refused may still be there, where a single install would take them for kept ones.
    Stuck(anyhow::Error),
}

/// One `bun add` of every plan, each package checked as [`install`] checks one. On a failure the
/// replaced packages, `package.json` and `bun.lock` go back and the new packages are deleted.
fn add_together(out: &dyn Outside, dir: &Path, jobs: &[(&str, &Plan)]) -> Together {
    let ids: Vec<String> = jobs.iter().map(|(id, _)| id.to_string()).collect();
    let plans: Vec<&Plan> = jobs.iter().map(|&(_, plan)| plan).collect();
    let pkgs: Vec<&str> = plans.iter().filter_map(|p| p.pkg.as_deref()).collect();
    set_phases(&ids, "installing");
    changing(dir);
    let prepared = super::ensure_plugin_root(dir)
        .with_context(|| format!("prepare {}", dir.display()))
        .and_then(|()| {
            let before = super::installed_packages(dir);
            let replaced: Vec<&str> = pkgs
                .iter()
                .copied()
                .filter(|pkg| before.iter().any(|b| b.pkg == *pkg))
                .collect();
            let kept =
                Kept::take(dir, &replaced).context("keep the installed packages for a rollback")?;
            Ok((replaced, kept))
        });
    // No package has changed yet.
    let (replaced, kept) = match prepared {
        Ok(prepared) => prepared,
        Err(e) => return Together::Undone(e),
    };

    let added = (|| -> Result<Vec<Option<String>>> {
        for plan in &plans {
            map_scope(dir, plan)?;
        }
        out.runner(&ids, &add_args(dir, &plans))?;
        set_phases(&ids, "checking");
        let after = super::installed_packages(dir);
        let lock = std::fs::read_to_string(dir.join("bun.lock")).ok();
        let mut versions = Vec::new();
        for (plan, pkg) in plans.iter().zip(&pkgs) {
            let installed = after
                .iter()
                .find(|p| p.pkg == *pkg)
                .with_context(|| format!("{pkg} is not present after install"))?;
            let got = installed.version.as_deref();
            let (want, pin) = (plan.version.as_deref(), plan.integrity.as_deref());
            if let Some(why) = pin_drift(pkg, want, pin, got, lock.as_deref()) {
                bail!("{why}");
            }
            versions.push(installed.version.clone());
        }
        Ok(versions)
    })();
    let why = match added {
        Ok(versions) => return Together::Installed(versions),
        Err(why) => why,
    };
    set_phases(&ids, "rolling back");
    let mut undone = kept.put_back(dir);
    for pkg in pkgs.iter().filter(|pkg| !replaced.contains(pkg)) {
        match std::fs::remove_dir_all(dir.join("node_modules").join(pkg)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => undone = undone.and(Err(e)),
            _ => {}
        }
    }
    match undone {
        Ok(()) => Together::Undone(why),
        Err(e) => Together::Stuck(anyhow!("undo the batch after {why:#}: {e}")),
    }
}

/// Checks a pinned plan against what its registry serves now. A raw spec has no pin.
fn verify(out: &dyn Outside, id: &str, plan: &Plan) -> Result<()> {
    let (Some(integrity), Some(pkg), Some(version), Some((_, registry))) = (
        plan.integrity.as_deref(),
        plan.pkg.as_deref(),
        plan.version.as_deref(),
        plan.registry.as_ref(),
    ) else {
        return Ok(());
    };
    set_phase(id, "verifying");
    let advertised = out
        .integrity(registry, pkg, version)
        .with_context(|| format!("check {pkg}@{version} against {registry}"))?;
    if advertised != integrity {
        bail!(
            "integrity mismatch for {pkg}@{version}: the catalog pins {integrity} but the \
             registry now serves {advertised}. This version was republished after it was \
             reviewed — refusing to install."
        );
    }
    log_line(id, format!("integrity ok: {pkg}@{version}"));
    Ok(())
}

/// Map the scope in bunfig ourselves. An older runner would treat an unknown flag's value as a
/// package name (`ensure_bunfig_scope`).
fn map_scope(dir: &Path, plan: &Plan) -> Result<()> {
    if let Some((scope, url)) = &plan.registry {
        super::ensure_bunfig_scope(dir, scope, url)
            .with_context(|| format!("map {scope} to {url}"))?;
    }
    Ok(())
}

/// The runner's `add` of every plan's spec into `dir`.
fn add_args(dir: &Path, plans: &[&Plan]) -> Vec<String> {
    let mut args = vec!["add".to_string()];
    args.extend(plans.iter().map(|p| p.spec.clone()));
    if plans.iter().any(|p| p.version.is_some()) {
        // Pin the range so a later `bun install` cannot drift. An old runner skips an
        // unknown `-` flag; we still install an exact version either way.
        args.push("--exact".into());
    }
    if plans.iter().any(|p| !p.spec.starts_with("@punktfunk/")) {
        // The runner refuses non-Punktfunk registries unless this flag is set.
        // Catalog add or raw-spec install already made that choice.
        args.push("--allow-public-registry".into());
    }
    args.push("--plugins".into());
    args.push(dir.to_string_lossy().into_owned());
    args
}

/// The installed packages a change is about to replace: their own files, and `package.json` and
/// `bun.lock` as bun left them, copied aside before `bun add` touches any. A refused change puts
/// them back. The copy goes when this drops.
struct Kept {
    pkgs: Vec<String>,
    manifest: Vec<u8>,
    lock: Option<Vec<u8>>,
    files: PathBuf,
}

impl Kept {
    fn take(dir: &Path, pkgs: &[&str]) -> std::io::Result<Kept> {
        let files = dir.join(".kept-for-rollback");
        let _ = std::fs::remove_dir_all(&files);
        for pkg in pkgs {
            copy_tree(&dir.join("node_modules").join(pkg), &files.join(pkg))?;
        }
        Ok(Kept {
            pkgs: pkgs.iter().map(|p| p.to_string()).collect(),
            manifest: std::fs::read(dir.join("package.json"))?,
            lock: std::fs::read(dir.join("bun.lock")).ok(),
            files,
        })
    }

    /// Each package's files, `package.json` and `bun.lock` as they were when taken.
    fn put_back(&self, dir: &Path) -> std::io::Result<()> {
        for pkg in &self.pkgs {
            let at = dir.join("node_modules").join(pkg);
            let _ = std::fs::remove_dir_all(&at);
            copy_tree(&self.files.join(pkg), &at)?;
        }
        std::fs::write(dir.join("package.json"), &self.manifest)?;
        match &self.lock {
            Some(lock) => std::fs::write(dir.join("bun.lock"), lock),
            None => {
                let _ = std::fs::remove_file(dir.join("bun.lock"));
                Ok(())
            }
        }
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.files);
    }
}

/// `from`'s folders and plain files at `to`. A link is left out.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let kind = std::fs::symlink_metadata(from)?.file_type();
    if kind.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if kind.is_file() {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

/// A refused update of `pkg` undone: the kept version's files and bun's record of them are
/// back, and bun has put the other packages back to that record where it could.
fn restore(
    out: &dyn Outside,
    id: &str,
    dir: &Path,
    (pkg, version): (&str, &str),
    kept: &Kept,
    public: bool,
) -> Result<()> {
    kept.put_back(dir).context("put the kept version back")?;
    let mut args = vec![
        "add".to_string(),
        format!("{pkg}@{version}"),
        "--exact".to_string(),
    ];
    if public {
        args.push("--allow-public-registry".into());
    }
    args.push("--plugins".into());
    args.push(dir.to_string_lossy().into_owned());
    if let Err(e) = out.runner(&[id.to_string()], &args) {
        log_line(
            id,
            format!("packages not put back to the kept record: {e:#}"),
        );
    }
    // Whatever bun fetched or rewrote for the package itself, the kept bytes win.
    kept.put_back(dir).context("put the kept version back")
}

/// Verify, add, check (else roll back) and record one install. The runner restart is the
/// caller's.
fn install(out: &dyn Outside, dir: &Path, id: &str, plan: &Plan) -> Result<()> {
    verify(out, id, plan)?;
    changing(dir);

    set_phase(id, "installing");
    // Without a `package.json` here, `bun add` walks up and installs into the
    // nearest ancestor that has one — exit 0, wrong tree (`ensure_plugin_root`).
    super::ensure_plugin_root(dir).with_context(|| format!("prepare {}", dir.display()))?;
    let before = super::installed_packages(dir);
    // The version this replaces, kept so a refused update leaves it installed.
    let kept = plan.pkg.as_deref().and_then(|pkg| {
        let version = before.iter().find(|b| b.pkg == pkg)?.version.clone()?;
        Kept::take(dir, &[pkg])
            .inspect_err(|e| log_line(id, format!("installed {pkg} not kept for a rollback: {e}")))
            .ok()
            .map(|kept| (kept, version))
    });
    map_scope(dir, plan)?;
    let ids = [id.to_string()];
    out.runner(&ids, &add_args(dir, &[plan]))?;

    set_phase(id, "checking");
    let after = super::installed_packages(dir);
    let added: Vec<_> = after
        .iter()
        .filter(|p| !before.iter().any(|b| b.pkg == p.pkg))
        .collect();
    // Catalogued installs know the name; URL/git specs learn it from the diff.
    let pkg = plan
        .pkg
        .clone()
        .or_else(|| added.first().map(|p| p.pkg.clone()))
        .context(
            "the install finished but no new plugin package appeared — is this package a \
             punktfunk plugin? (it must be named `@scope/plugin-*` or `punktfunk-plugin-*`)",
        )?;
    if plan.pkg.is_none() {
        update(id, |j| {
            j.plugin_id = super::plugin_id_for_pkg(&pkg);
            j.pkg = Some(pkg.clone());
        });
    }
    let installed = after.iter().find(|p| p.pkg == pkg).with_context(|| {
        // Runner succeeded but the package is missing. Name the capturing ancestor
        // `package.json` if any (`ensure_plugin_root` seeds this dir).
        match super::capturing_ancestor(dir) {
            Some(p) => format!(
                "the runner reported success but {pkg} is not in {} — `{}` is capturing the \
                 install (bun installs into the nearest package.json above the working directory). \
                 Move or delete it, or add a package.json to the plugins dir.",
                dir.display(),
                p.display()
            ),
            None => format!("{pkg} is not present after install"),
        }
    })?;

    // Do not leave an unreviewed version under a verified badge. The pin is checked again on
    // what bun fetched: the check above asked the registry separately, which can answer bun
    // with other bytes.
    let lock = std::fs::read_to_string(dir.join("bun.lock")).ok();
    let drift = pin_drift(
        &pkg,
        plan.version.as_deref(),
        plan.integrity.as_deref(),
        installed.version.as_deref(),
        lock.as_deref(),
    );
    if let Some(why) = drift {
        log_line(id, format!("rolling back: {why}"));
        set_phase(id, "rolling back");
        // An update goes back to the version that was installed; only a first install is removed.
        if let Some((kept, version)) = &kept {
            let public = !plan.spec.starts_with("@punktfunk/");
            match restore(out, id, dir, (&pkg, version), kept, public) {
                Ok(()) => {
                    settled(dir);
                    out.restart(&ids, false);
                    bail!("{why} — kept {pkg}@{version}");
                }
                Err(e) => log_line(id, format!("{pkg}@{version} not restored: {e:#}")),
            }
        }
        let _ = out.runner(
            &ids,
            &[
                "remove".to_string(),
                pkg.clone(),
                "--plugins".to_string(),
                dir.to_string_lossy().into_owned(),
            ],
        );
        bail!("{why} — rolled back");
    }
    record(dir, id, plan, &pkg, installed.version.clone())
}

/// Install provenance of `pkg`, which `plan` installed at `version`, and the id its plugin
/// registers under: the runner keys a plugin's lease by its manifest's id.
fn record(dir: &Path, id: &str, plan: &Plan, pkg: &str, version: Option<String>) -> Result<()> {
    set_phase(id, "recording");
    let plugin_id = crate::plugins::manifest::id_of_package(dir, pkg)
        .or_else(|| plan.entry_id.clone())
        .or_else(|| super::plugin_id_for_pkg(pkg));
    update(id, |j| j.plugin_id = plugin_id);
    manifest::record(
        dir,
        pkg,
        Record {
            tier: plan.tier,
            source: plan.source.clone(),
            entry_id: plan.entry_id.clone(),
            version: version.or(plan.version.clone()),
            spec: (plan.tier == Tier::Unverified).then(|| plan.spec.clone()),
            installed_at: Some(manifest::now_stamp()),
        },
    )
    .context("record install provenance")?;
    // On a person's own account the store answers their lane alone: what it installs is theirs.
    if pf_paths::seat::own_account() {
        crate::plugins::manifest::mark_person(&pf_paths::config_dir(), pkg, true)
            .context("mark the plugin as the person's")?;
    }
    Ok(())
}

/// Refreshes the plugin tokens and restarts the runner once for the installed jobs `ids`. Each
/// then waits in `starting` for its plugin, unless the runner did not come up.
fn activate(out: &dyn Outside, dir: &Path, ids: &[String]) -> Vec<Starting> {
    if ids.is_empty() {
        return Vec::new();
    }
    set_phases(ids, "refreshing credentials");
    if let Err(e) = out.refresh_tokens() {
        for id in ids {
            finish(id, Err(anyhow!("{e:#}")));
        }
        return Vec::new();
    }
    settled(dir);
    let up = out.restart(ids, true);
    // A registration from before this instant is the old runner's.
    let since = Instant::now();
    let mut starting = Vec::new();
    for id in ids {
        let plugin = up
            .then(|| {
                let g = lock();
                let t = g.jobs.iter().find(|t| t.job.id == *id)?;
                t.job.plugin_id.clone()
            })
            .flatten();
        match plugin {
            Some(plugin) => {
                set_phase(id, "starting");
                starting.push(Starting {
                    id: id.clone(),
                    plugin,
                    since,
                });
            }
            None => finish(id, Ok(())),
        }
    }
    starting
}

/// Why `pkg`, installed at `got`, is not the catalog's pin, or `None` when it is. An integrity
/// pin holds only on the entry bun locked for that version: no lock, no entry or no installed
/// version is a mismatch.
fn pin_drift(
    pkg: &str,
    version: Option<&str>,
    integrity: Option<&str>,
    got: Option<&str>,
    lock: Option<&str>,
) -> Option<String> {
    if let (Some(want), Some(got)) = (version, got)
        && want != got
    {
        return Some(format!(
            "installed {pkg}@{got} but the catalog pinned {want}"
        ));
    }
    let want = integrity?;
    let Some(got) = got else {
        return Some(format!(
            "{pkg} has no version to check against the catalog pin"
        ));
    };
    match lock.and_then(|l| locked_integrity(l, pkg, got)) {
        Some(locked) if locked == want => None,
        Some(locked) => Some(format!(
            "bun installed {pkg}@{got} as {locked} but the catalog pins {want}"
        )),
        None => Some(format!(
            "no bun.lock entry for {pkg}@{got} to check against the catalog pin"
        )),
    }
}

/// [`restart_runner`], switching on a runner that is installed but off: an install asks for
/// the plugin to run, and a runner left off would keep it from ever starting. `true` when the
/// runner came up.
fn start_runner(ids: &[String]) -> bool {
    let st = crate::plugins::runtime_status();
    if !st.installed || st.enabled {
        return restart_runner(ids);
    }
    set_phases(ids, "starting runner");
    // Roots first, as a restart does: the new manifest may name paths the unit can't see yet.
    crate::plugins::converge_runner_roots();
    match crate::plugins::set_runtime_enabled(true) {
        Ok(()) => {
            log_lines(ids, "plugin runner switched on to start this plugin");
            true
        }
        Err(e) => {
            log_lines(ids, &format!("switch on the plugin runner: {e:#}"));
            false
        }
    }
}

fn uninstall(
    out: &dyn Outside,
    dir: &Path,
    id: &str,
    pkg: &str,
    delete_titles: DeleteTitles,
) -> Result<()> {
    let ids = [id.to_string()];
    // Its titles leave with it: nothing would launch an exec tile of a removed plugin.
    let provider = crate::plugins::manifest::id_of_package(dir, pkg);
    if provider.is_some() {
        update(id, |j| j.plugin_id = provider.clone());
    }
    set_phase(id, "removing");
    changing(dir);
    out.runner(
        &ids,
        &[
            "remove".to_string(),
            pkg.to_string(),
            "--plugins".to_string(),
            dir.to_string_lossy().into_owned(),
        ],
    )?;
    set_phase(id, "recording");
    manifest::forget(dir, pkg).context("update install provenance")?;
    if pf_paths::seat::own_account() {
        crate::plugins::manifest::mark_person(&pf_paths::config_dir(), pkg, false)
            .context("unmark the person's plugin")?;
    }
    if let Some(provider) = &provider {
        match delete_titles(provider) {
            Ok(n) if n > 0 => log_line(id, format!("removed {n} library titles of {provider}")),
            Ok(_) => {}
            Err(e) => log_line(
                id,
                format!("remove the library titles of {provider}: {e:#}"),
            ),
        }
    }
    set_phase(id, "refreshing credentials");
    out.refresh_tokens()?;
    // Its token is revoked now, so its own deregistration on the way out is refused.
    if let Some(provider) = provider
        && crate::plugin_host::registry::registry().remove(&provider)
    {
        crate::events::emit(crate::events::EventKind::PluginsChanged { id: provider });
    }
    settled(dir);
    out.restart(&ids, false);
    Ok(())
}

/// Persist the installed-id token set, then publish the same set to live authentication before
/// the runner starts. The file is the runner's handoff; the lock is the API's view, and swapping
/// it here also revokes an uninstalled plugin's token.
fn refresh_plugin_tokens(plugin_tokens: &PluginTokens) -> Result<()> {
    let refreshed = crate::mgmt_token::load_or_generate_per_plugin()
        .context("refresh per-plugin credentials")?;
    *plugin_tokens
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = refreshed;
    #[cfg(windows)]
    crate::plugin_host::TOKENS_CHANGED.notify_one();
    Ok(())
}

/// Best-effort restart so the runner rediscovers units. The package is already
/// installed: a restart failure is not an install failure. `true` when the runner restarted.
fn restart_runner(ids: &[String]) -> bool {
    set_phases(ids, "restarting runner");
    match crate::plugins::restart_runtime() {
        Ok(true) => {
            log_lines(ids, "plugin runner restarted");
            true
        }
        Ok(false) => {
            log_lines(
                ids,
                "the plugin runner is not enabled — enable it to start this plugin",
            );
            false
        }
        Err(e) => {
            log_lines(ids, &format!("restart the plugin runner: {e:#}"));
            false
        }
    }
}

/// Runs the plugin runner's CLI with `args`, its output in the log of each job in `ids`.
fn run_runner(ids: &[String], args: &[String]) -> Result<()> {
    let (program, prefix) = crate::plugins::runner_command()?;
    tracing::info!(jobs = ?ids, program = %program.display(), ?args, "spawning the plugin runner");
    let mut cmd = Command::new(&program);
    cmd.args(&prefix)
        .args(args)
        // `bun add` must not block on a prompt inside a service.
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Own process group, so a timeout also ends the bun the runner started.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd
        .spawn()
        .with_context(|| format!("run the plugin runner ({})", program.display()))?;

    // Pump both streams: a full pipe on either blocks the child.
    let mut pumps = Vec::new();
    if let Some(out) = child.stdout.take() {
        let ids = ids.to_vec();
        pumps.push(std::thread::spawn(move || pump(&ids, out)));
    }
    if let Some(err) = child.stderr.take() {
        let ids = ids.to_vec();
        pumps.push(std::thread::spawn(move || pump(&ids, err)));
    }

    let deadline = Instant::now() + JOB_TIMEOUT;
    let status = loop {
        match child.try_wait().context("wait for the plugin runner")? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                #[cfg(unix)]
                {
                    // SAFETY: kill(2) with a negative pid signals the process group created
                    // above; no memory is touched.
                    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                }
                #[cfg(not(unix))]
                let _ = child.kill();
                let _ = child.wait();
                bail!(
                    "the plugin runner timed out after {}s",
                    JOB_TIMEOUT.as_secs()
                );
            }
            None => std::thread::sleep(Duration::from_millis(150)),
        }
    };
    for p in pumps {
        let _ = p.join();
    }
    if !status.success() {
        bail!(
            "the plugin runner exited with status {} — see the job log",
            status.code().unwrap_or(-1)
        );
    }
    Ok(())
}

fn pump(ids: &[String], stream: impl std::io::Read) {
    for line in BufReader::new(stream).lines().map_while(Result::ok) {
        let line = line.trim_end();
        if !line.is_empty() {
            log_lines(ids, line);
        }
    }
}

/// Integrity hash the registry advertises for `pkg@version`.
///
/// Clients already refuse a tarball that mismatches this hash. The remaining
/// attack is a republish (same version, new bytes). Compare against the review
/// pin before download.
fn registry_integrity(registry: &str, pkg: &str, version: &str) -> Result<String> {
    let base = registry.trim_end_matches('/');
    // Packument path percent-encodes the scope slash.
    let url = format!("{base}/{}", pkg.replace('/', "%2f"));
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .max_redirects(3)
        .user_agent(format!("punktfunk-host/{}", super::index::host_version()))
        .build()
        .into();
    let mut resp = agent
        .get(&url)
        .header("Accept", "application/json")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(404) => {
                anyhow::anyhow!("the registry does not know this package")
            }
            other => anyhow::anyhow!("registry request failed: {other}"),
        })?;
    let body = pf_update_check::body::read_capped(&mut resp, 16 * 1024 * 1024)
        .context("read the registry response")?;
    let doc: serde_json::Value =
        serde_json::from_slice(&body).context("registry returned invalid JSON")?;
    let dist = doc
        .get("versions")
        .and_then(|v| v.get(version))
        .and_then(|v| v.get("dist"))
        .with_context(|| format!("the registry has no version {version} of this package"))?;
    dist.get("integrity")
        .and_then(|i| i.as_str())
        .map(str::to_string)
        .context("the registry did not advertise an integrity hash for this version")
}

/// The integrity `bun.lock` records for the top-level `pkg@version`. The text lockfile keeps
/// one package per line, its integrity the last string: `"pkg": ["pkg@1.0.0", "", {…}, "sha512-…"],`.
fn locked_integrity(lock: &str, pkg: &str, version: &str) -> Option<String> {
    let head = format!("\"{pkg}\": [\"{pkg}@{version}\",");
    let line = lock.lines().map(str::trim).find(|l| l.starts_with(&head))?;
    let tail = line.trim_end_matches(',').strip_suffix(']')?.trim_end();
    let tail = tail.strip_suffix('"')?;
    Some(tail[tail.rfind('"')? + 1..].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[test]
    fn locked_integrity_reads_the_top_level_entry() {
        let lock = r#"{
  "packages": {
    "@p/plugin-x": ["@p/plugin-x@1.2.0", "", { "dependencies": { "a": "^1" } }, "sha512-top=="],
    "@p/plugin-y/@p/plugin-x": ["@p/plugin-x@0.9.0", "", {}, "sha512-nested=="],
    "@p/plugin-z": ["@p/plugin-z@2.0.0", "https://r.example/", {}, "sha512-last=="]
  }
}"#;
        let got = |pkg, v| locked_integrity(lock, pkg, v);
        assert_eq!(got("@p/plugin-x", "1.2.0").as_deref(), Some("sha512-top=="));
        assert_eq!(
            got("@p/plugin-z", "2.0.0").as_deref(),
            Some("sha512-last==")
        );
        assert_eq!(got("@p/plugin-x", "0.9.0"), None);
        assert_eq!(got("@p/plugin-q", "1.0.0"), None);
    }

    #[test]
    fn pin_drift_refuses_what_the_lock_does_not_confirm() {
        let lock = r#"    "@p/plugin-x": ["@p/plugin-x@1.2.0", "", {}, "sha512-pinned=="],"#;
        let drift = |integrity: Option<&str>, got: Option<&str>, lock: Option<&str>| {
            pin_drift("@p/plugin-x", Some("1.2.0"), integrity, got, lock)
        };
        let pin = Some("sha512-pinned==");
        assert_eq!(drift(pin, Some("1.2.0"), Some(lock)), None);
        assert!(drift(Some("sha512-other=="), Some("1.2.0"), Some(lock)).is_some());
        assert!(drift(pin, Some("1.3.0"), Some(lock)).is_some());
        // What the lock can't confirm is refused, never passed.
        assert!(drift(pin, Some("1.2.0"), None).is_some());
        assert!(drift(pin, Some("1.2.0"), Some("{}")).is_some());
        assert!(drift(pin, None, Some(lock)).is_some());
        // An unpinned install has nothing to check.
        assert_eq!(drift(None, Some("1.2.0"), None), None);
    }

    /// What an update replaced comes back whole: the package's files, the manifest and the lock.
    #[test]
    fn a_kept_version_goes_back_as_it_was() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let pkg = "@p/plugin-x";
        let at = dir.join("node_modules").join(pkg);
        std::fs::create_dir_all(at.join("dist")).unwrap();
        let old: [(std::path::PathBuf, &str); 4] = [
            (at.join("package.json"), r#"{"version":"1.1.0"}"#),
            (at.join("dist/index.js"), "old"),
            (dir.join("package.json"), "old manifest"),
            (dir.join("bun.lock"), "old lock"),
        ];
        for (path, text) in &old {
            std::fs::write(path, text).unwrap();
        }
        let kept = Kept::take(dir, &[pkg]).unwrap();

        // What a refused `bun add` leaves: other files, a file more, and its own records.
        for (path, _) in &old {
            std::fs::write(path, "new").unwrap();
        }
        std::fs::write(at.join("dist/extra.js"), "new").unwrap();
        kept.put_back(dir).unwrap();
        for (path, text) in &old {
            assert_eq!(std::fs::read_to_string(path).unwrap(), *text, "{path:?}");
        }
        assert!(!at.join("dist/extra.js").exists());

        let copy = kept.files.clone();
        drop(kept);
        assert!(!copy.exists());
    }

    #[test]
    fn spec_validation_refuses_the_dangerous_shapes() {
        assert!(validate_spec("@scope/plugin-x").is_ok());
        assert!(validate_spec("@scope/plugin-x@1.2.3").is_ok());
        assert!(validate_spec("punktfunk-plugin-x").is_ok());
        assert!(validate_spec("https://e.org/p.tgz").is_ok());
        assert!(validate_spec("git+https://e.org/p.git").is_ok());

        assert!(validate_spec("").is_err());
        assert!(validate_spec("   ").is_err());
        // bun would parse a leading dash as a flag, not an operand
        assert!(validate_spec("--production").is_err());
        assert!(validate_spec("a b").is_err());
        // file:/link: would install from the host filesystem; that stays CLI-only
        assert!(validate_spec("file:/etc/passwd").is_err());
        assert!(validate_spec("link:../evil").is_err());
        // unauthenticated transports
        assert!(validate_spec("http://e.org/p.tgz").is_err());
        assert!(validate_spec("git://e.org/p.git").is_err());
    }

    #[test]
    fn spec_package_name_parsing() {
        assert_eq!(parse_spec_pkg("@a/b").as_deref(), Some("@a/b"));
        assert_eq!(parse_spec_pkg("@a/b@1.2.3").as_deref(), Some("@a/b"));
        assert_eq!(parse_spec_pkg("plain").as_deref(), Some("plain"));
        assert_eq!(parse_spec_pkg("plain@2").as_deref(), Some("plain"));
        // URL specs are identified by diffing node_modules after the install, not by parsing
        assert_eq!(parse_spec_pkg("https://e.org/p.tgz"), None);
    }

    #[test]
    fn plan_from_entry_pins_version_registry_and_integrity() {
        let idx = super::super::index::Index::parse(
            br#"{"schema":1,"plugins":[{"id":"rom-manager","pkg":"@punktfunk/plugin-rom-manager",
                "registry":"https://git.unom.io/api/packages/unom/npm/","title":"ROM",
                "version":"0.3.0","integrity":"sha512-AAAA"}]}"#,
        )
        .unwrap();
        let plan = Plan::from_entry(&idx.plugins[0], "unom", true).unwrap();
        assert_eq!(plan.spec, "@punktfunk/plugin-rom-manager@0.3.0");
        assert_eq!(plan.version.as_deref(), Some("0.3.0"));
        assert_eq!(plan.tier, Tier::Verified);
        assert_eq!(
            plan.registry.as_ref().unwrap().0,
            "@punktfunk",
            "the scope drives the bunfig registry mapping"
        );
        assert_eq!(plan.integrity.as_deref(), Some("sha512-AAAA"));

        // Another source may not claim the official scope: its registry would serve every
        // `@punktfunk` package from then on.
        assert!(Plan::from_entry(&idx.plugins[0], "retro-hub", false).is_err());
        let theirs = super::super::index::Index::parse(
            br#"{"schema":1,"plugins":[{"id":"hub","pkg":"@retro/plugin-hub",
                "registry":"https://example.org/npm/","title":"Hub",
                "version":"1.0.0","integrity":"sha512-BBBB"}]}"#,
        )
        .unwrap();
        let ext = Plan::from_entry(&theirs.plugins[0], "retro-hub", false).unwrap();
        assert_eq!(ext.tier, Tier::External);
        assert_eq!(ext.source.as_deref(), Some("retro-hub"));
    }

    #[test]
    fn plan_from_spec_is_unverified_and_unpinned() {
        let plan = Plan::from_spec("  @someone/punktfunk-plugin-x  ").unwrap();
        assert_eq!(plan.tier, Tier::Unverified);
        assert_eq!(plan.spec, "@someone/punktfunk-plugin-x");
        assert!(plan.version.is_none());
        assert!(
            plan.integrity.is_none(),
            "nothing to check a raw spec against"
        );
        assert!(plan.registry.is_none());
    }

    /// The queue is process-global; overlapping tests race. Empty on entry and on exit.
    struct Exclusive {
        _guard: MutexGuard<'static, ()>,
    }

    impl Drop for Exclusive {
        fn drop(&mut self) {
            reset();
        }
    }

    fn exclusive() -> Exclusive {
        static M: Mutex<()> = Mutex::new(());
        let guard = M.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        Exclusive { _guard: guard }
    }

    /// The counter keeps counting, so no job id repeats across tests.
    fn reset() {
        let mut g = lock();
        g.jobs.clear();
        g.queue.clear();
        g.worker = false;
        g.slot = false;
    }

    fn pin(pkg: &str) -> String {
        format!("sha512-{pkg}")
    }

    /// The store install of `@p/plugin-<name>`, pinned to the bytes [`Fake`] serves.
    fn store(name: &str, version: &str) -> Plan {
        let pkg = format!("@p/plugin-{name}");
        Plan {
            spec: format!("{pkg}@{version}"),
            version: Some(version.into()),
            registry: Some(("@p".into(), "https://r.example/npm/".into())),
            integrity: Some(pin(&pkg)),
            tier: Tier::External,
            source: Some("retro".into()),
            entry_id: Some(name.into()),
            pkg: Some(pkg),
        }
    }

    fn removal(name: &str) -> Work {
        Work::Uninstall {
            pkg: format!("@p/plugin-{name}"),
            delete_titles: |_| Ok(0),
        }
    }

    fn spec(s: &str) -> Work {
        Work::Install(Plan::from_spec(s).unwrap())
    }

    /// Queues `work` on the global queue and starts no worker.
    fn queue(work: Work) -> String {
        admit(&mut lock(), work, PluginTokens::default()).unwrap().0
    }

    fn job(id: &str) -> Job {
        get(id).unwrap()
    }

    fn installed(dir: &Path) -> Vec<String> {
        crate::store::installed_packages(dir)
            .into_iter()
            .map(|p| format!("{}@{}", p.pkg, p.version.unwrap_or_default()))
            .collect()
    }

    /// `package.json` and `bun.lock` as bun writes them for the packages in `node_modules/@p`.
    fn sync(dir: &Path) {
        let scope = dir.join("node_modules/@p");
        let mut names: Vec<String> = std::fs::read_dir(&scope)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        let (mut deps, mut lock) = (serde_json::Map::new(), String::from("{\n"));
        for name in names {
            let pkg = format!("@p/{name}");
            let bytes = std::fs::read(scope.join(&name).join("package.json")).unwrap();
            let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let (version, integrity) = (v["version"].as_str().unwrap(), &v["integrity"]);
            deps.insert(pkg.clone(), version.into());
            lock += &format!("    \"{pkg}\": [\"{pkg}@{version}\", \"\", {{}}, {integrity}],\n");
        }
        let manifest = serde_json::json!({ "dependencies": deps });
        std::fs::write(dir.join("package.json"), manifest.to_string()).unwrap();
        std::fs::write(dir.join("bun.lock"), lock + "}\n").unwrap();
    }

    /// A plugins folder with `@p/plugin-alpha@0.9.0` installed.
    fn folder() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let at = tmp.path().join("node_modules/@p/plugin-alpha");
        std::fs::create_dir_all(&at).unwrap();
        let pkg = serde_json::json!({"version": "0.9.0", "integrity": pin("@p/plugin-alpha")});
        std::fs::write(at.join("package.json"), pkg.to_string()).unwrap();
        sync(tmp.path());
        tmp
    }

    /// The registry, `bun` and the runner as a batch reaches them. An `add` writes each package
    /// with the integrity bun would lock: its pin, or other bytes for `bad`.
    #[derive(Default)]
    struct Fake {
        bad: Option<&'static str>,
        /// An `add` of several packages writes them, then exits non-zero.
        fail_together: bool,
        /// The registry serves other bytes for this package than its pin.
        republished: Option<&'static str>,
        /// An `add` also deletes the copies a batch keeps for its undo.
        lose_kept: bool,
        /// A package and the id its manifest gives, when that differs from its name.
        manifest_id: Option<(&'static str, &'static str)>,
        /// Each runner call, with the packages installed when it began.
        calls: RefCell<Vec<(String, Vec<String>)>>,
        refreshes: Cell<usize>,
        restarts: Cell<usize>,
        /// What the old runner does while the restart stops it.
        on_restart: Option<Box<dyn Fn()>>,
        /// The runner's CLI panics.
        panics: bool,
        /// The plugins folder of the last runner call.
        folder: RefCell<Option<PathBuf>>,
        /// The folder's change counter at each runner call and each restart, in order.
        counters: RefCell<Vec<(String, u64)>>,
    }

    impl Fake {
        /// Every `add` and `remove` met an odd counter, every restart an even one.
        fn assert_marked(&self) {
            for (call, n) in self.counters.borrow().iter() {
                let odd = call != "restart";
                assert_eq!(n % 2 == 1, odd, "{call} met the counter at {n}");
            }
        }

        fn ops(&self) -> Vec<String> {
            self.calls
                .borrow()
                .iter()
                .map(|(op, _)| op.clone())
                .collect()
        }
    }

    impl Outside for Fake {
        fn integrity(&self, _: &str, pkg: &str, _: &str) -> Result<String> {
            Ok(match self.republished == Some(pkg) {
                true => "sha512-republished".into(),
                false => pin(pkg),
            })
        }

        fn runner(&self, _: &[String], args: &[String]) -> Result<()> {
            let dir = Path::new(args.last().unwrap());
            let ops: Vec<&str> = args[1..]
                .iter()
                .map(String::as_str)
                .take_while(|a| !a.starts_with("--"))
                .collect();
            let call = format!("{} {}", args[0], ops.join(" "));
            self.calls.borrow_mut().push((call, installed(dir)));
            *self.folder.borrow_mut() = Some(dir.to_path_buf());
            self.counters
                .borrow_mut()
                .push((args[0].clone(), changes(dir).unwrap_or(0)));
            if self.panics {
                panic!("runner panic");
            }
            for op in &ops {
                let (pkg, version) = op
                    .rsplit_once('@')
                    .filter(|(pkg, _)| !pkg.is_empty())
                    .unwrap_or((op, ""));
                let at = dir.join("node_modules").join(pkg);
                if args[0] == "remove" {
                    std::fs::remove_dir_all(&at)?;
                    continue;
                }
                let integrity = match self.bad == Some(pkg) {
                    true => "sha512-other".into(),
                    false => pin(pkg),
                };
                std::fs::create_dir_all(&at)?;
                let mut manifest = serde_json::json!({"version": version, "integrity": integrity});
                if let Some((_, id)) = self.manifest_id.filter(|(named, _)| *named == pkg) {
                    manifest["punktfunk"] = serde_json::json!({"schema": 1, "id": id});
                }
                std::fs::write(at.join("package.json"), manifest.to_string())?;
            }
            if self.lose_kept && args[0] == "add" {
                let _ = std::fs::remove_dir_all(dir.join(".kept-for-rollback"));
            }
            sync(dir);
            if self.fail_together && ops.len() > 1 {
                bail!("bun exited with status 1");
            }
            Ok(())
        }

        fn refresh_tokens(&self) -> Result<()> {
            self.refreshes.set(self.refreshes.get() + 1);
            Ok(())
        }

        fn restart(&self, _: &[String], _: bool) -> bool {
            self.restarts.set(self.restarts.get() + 1);
            let n = self
                .folder
                .borrow()
                .as_deref()
                .and_then(changes)
                .unwrap_or(0);
            self.counters.borrow_mut().push(("restart".into(), n));
            if let Some(old_runner) = &self.on_restart {
                old_runner();
            }
            true
        }
    }

    /// Queues store installs of `names` and runs them as one batch through `fake`.
    fn run_together(fake: &Fake, dir: &Path, names: &[&str]) -> (Vec<String>, Vec<Starting>) {
        let ids: Vec<String> = names
            .iter()
            .map(|n| queue(Work::Install(store(n, "1.0.0"))))
            .collect();
        let batch: Vec<Queued> = lock().queue.drain(..).collect();
        (ids, run_batch(fake, dir, batch))
    }

    #[test]
    fn requests_queue_and_run_in_order() {
        let _g = exclusive();
        let ids = [
            queue(Work::Install(store("alpha", "1.0.0"))),
            queue(removal("beta")),
            queue(spec("@q/plugin-gamma")),
            queue(Work::Install(store("delta", "1.0.0"))),
        ];
        for id in &ids {
            let j = job(id);
            assert_eq!((j.state, j.phase.as_str()), (State::Running, "queued"));
        }
        assert!(busy());
        let batches = Mutex::new(Vec::new());
        drain(Duration::ZERO, |batch| {
            let ids: Vec<String> = batch.iter().map(|q| q.id.clone()).collect();
            for id in &ids {
                finish(id, Ok(()));
            }
            batches.lock().unwrap().push(ids);
        });
        let want: Vec<Vec<String>> = ids.iter().map(|id| vec![id.clone()]).collect();
        assert_eq!(*batches.lock().unwrap(), want);
        assert!(!busy());
        assert!(!lock().worker, "an empty queue ends the worker");
    }

    #[test]
    fn store_installs_next_to_each_other_merge() {
        let len = |works: Vec<Work>| batch_len(&works);
        let s = |name| Work::Install(store(name, "1.0.0"));
        assert_eq!(len(vec![]), 0);
        assert_eq!(len(vec![s("a"), s("b"), s("c")]), 3);
        assert_eq!(len(vec![s("a"), removal("x"), s("b")]), 1);
        assert_eq!(len(vec![s("a"), s("b"), spec("@q/plugin-x"), s("c")]), 2);
        assert_eq!(len(vec![removal("x"), s("a")]), 1);
        assert_eq!(len(vec![spec("@q/plugin-x"), s("a")]), 1);
        assert_eq!(len(vec![s("a"), Work::Install(store("a", "2.0.0"))]), 1);
        let elsewhere = |scope: &str| {
            let mut plan = store("b", "1.0.0");
            plan.registry = Some((scope.into(), "https://other.example/".into()));
            Work::Install(plan)
        };
        assert_eq!(
            len(vec![s("a"), elsewhere("@p")]),
            1,
            "one registry per scope"
        );
        assert_eq!(len(vec![s("a"), elsewhere("@q")]), 2);
    }

    #[test]
    fn store_installs_share_one_add_and_one_restart() {
        let _g = exclusive();
        let fake = Fake {
            republished: Some("@p/plugin-delta"),
            ..Fake::default()
        };
        let tmp = folder();
        let (ids, starting) = run_together(&fake, tmp.path(), &["alpha", "beta", "delta"]);
        assert_eq!(
            fake.ops(),
            ["add @p/plugin-alpha@1.0.0 @p/plugin-beta@1.0.0"]
        );
        let refused = job(&ids[2]);
        assert_eq!(refused.state, State::Failed);
        assert!(refused.error.unwrap().contains("integrity mismatch"));
        let waiting: Vec<&str> = starting.iter().map(|s| s.plugin.as_str()).collect();
        assert_eq!(waiting, ["alpha", "beta"]);
        assert_eq!((fake.refreshes.get(), fake.restarts.get()), (1, 1));
        let records = manifest::load(tmp.path());
        assert!(records.contains_key("@p/plugin-alpha") && records.contains_key("@p/plugin-beta"));
        let alpha = job(&ids[0]);
        assert_eq!(
            (alpha.state, alpha.phase.as_str()),
            (State::Running, "starting")
        );
        assert_eq!(alpha.pkg.as_deref(), Some("@p/plugin-alpha"));
        assert_eq!(alpha.source.as_deref(), Some("retro"));
        assert_eq!(alpha.entry_id.as_deref(), Some("alpha"));
        assert_eq!(alpha.plugin_id.as_deref(), Some("alpha"));
    }

    #[test]
    fn a_drifted_package_undoes_the_batch_and_fails_alone() {
        let _g = exclusive();
        let fake = Fake {
            bad: Some("@p/plugin-beta"),
            ..Fake::default()
        };
        let tmp = folder();
        let (ids, _) = run_together(&fake, tmp.path(), &["alpha", "beta", "gamma"]);
        assert_eq!(
            fake.ops(),
            [
                "add @p/plugin-alpha@1.0.0 @p/plugin-beta@1.0.0 @p/plugin-gamma@1.0.0",
                "add @p/plugin-alpha@1.0.0",
                "add @p/plugin-beta@1.0.0",
                "remove @p/plugin-beta",
                "add @p/plugin-gamma@1.0.0",
            ]
        );
        assert_eq!(
            fake.calls.borrow()[1].1,
            ["@p/plugin-alpha@0.9.0"],
            "the batch is undone before each installs alone"
        );
        let beta = job(&ids[1]);
        assert_eq!(beta.state, State::Failed);
        assert!(beta.error.unwrap().contains("rolled back"));
        for id in [&ids[0], &ids[2]] {
            let j = job(id);
            assert_eq!((j.state, j.phase.as_str()), (State::Running, "starting"));
            assert!(j.log.iter().any(|l| l.contains("installing alone")));
        }
        assert_eq!((fake.refreshes.get(), fake.restarts.get()), (1, 1));
        assert_eq!(
            installed(tmp.path()),
            ["@p/plugin-alpha@1.0.0", "@p/plugin-gamma@1.0.0"]
        );
    }

    #[test]
    fn a_failed_batch_add_installs_each_alone() {
        let _g = exclusive();
        let fake = Fake {
            fail_together: true,
            ..Fake::default()
        };
        let tmp = folder();
        let (ids, starting) = run_together(&fake, tmp.path(), &["alpha", "beta", "gamma"]);
        assert_eq!(fake.ops().len(), 4);
        assert_eq!(fake.calls.borrow()[1].1, ["@p/plugin-alpha@0.9.0"]);
        for id in &ids {
            assert_eq!(job(id).phase, "starting");
        }
        assert_eq!((fake.refreshes.get(), fake.restarts.get()), (1, 1));
        assert_eq!(starting.len(), 3);
        assert!(
            starting.iter().all(|s| s.since == starting[0].since),
            "every job waits from the one restart"
        );
        assert_eq!(installed(tmp.path()).len(), 3);
    }

    #[test]
    fn an_undo_that_does_not_complete_fails_the_whole_batch() {
        let _g = exclusive();
        let fake = Fake {
            fail_together: true,
            lose_kept: true,
            ..Fake::default()
        };
        let tmp = folder();
        let (ids, starting) = run_together(&fake, tmp.path(), &["alpha", "beta", "gamma"]);
        assert_eq!(fake.ops().len(), 1, "no package installs alone");
        assert!(starting.is_empty());
        assert_eq!(fake.restarts.get(), 0);
        for id in &ids {
            let j = job(id);
            assert_eq!(j.state, State::Failed);
            assert!(j.error.unwrap().contains("undo the batch"));
        }
    }

    #[test]
    fn a_drifted_update_in_a_batch_keeps_the_old_version() {
        let _g = exclusive();
        let fake = Fake {
            bad: Some("@p/plugin-alpha"),
            ..Fake::default()
        };
        let tmp = folder();
        let (ids, _) = run_together(&fake, tmp.path(), &["alpha", "beta"]);
        assert_eq!(
            fake.ops(),
            [
                "add @p/plugin-alpha@1.0.0 @p/plugin-beta@1.0.0",
                "add @p/plugin-alpha@1.0.0",
                "add @p/plugin-alpha@0.9.0",
                "add @p/plugin-beta@1.0.0",
            ]
        );
        assert_eq!(
            fake.calls.borrow()[1].1,
            ["@p/plugin-alpha@0.9.0"],
            "the undo puts the old version back"
        );
        let alpha = job(&ids[0]);
        assert_eq!(alpha.state, State::Failed);
        assert!(alpha.error.unwrap().contains("kept @p/plugin-alpha@0.9.0"));
        assert_eq!(job(&ids[1]).phase, "starting");
        assert_eq!(
            installed(tmp.path()),
            ["@p/plugin-alpha@0.9.0", "@p/plugin-beta@1.0.0"]
        );
        // One restart for the kept version, one for the installed plugins.
        assert_eq!((fake.refreshes.get(), fake.restarts.get()), (1, 2));
    }

    #[test]
    fn the_job_waits_for_the_id_the_manifest_gives() {
        use crate::plugin_host::registry::{validate, PluginRegistration, PluginRegistry};
        let _g = exclusive();
        let fake = Fake {
            manifest_id: Some(("@p/plugin-beta", "beta-runner")),
            ..Fake::default()
        };
        let tmp = folder();
        let (ids, starting) = run_together(&fake, tmp.path(), &["beta"]);
        assert_eq!(job(&ids[0]).plugin_id.as_deref(), Some("beta-runner"));
        let reg = PluginRegistry::new();
        let plugin = PluginRegistration {
            title: "Beta".into(),
            version: None,
            ui: None,
            category: None,
            holds: Vec::new(),
            hold_timeout_ms: None,
        };
        reg.upsert("beta-runner", validate(plugin, false).unwrap());
        wait_started(starting, Duration::from_millis(300), |id, since| {
            reg.registered_since(id, since)
        });
        assert_eq!(job(&ids[0]).started, Some(true));
    }

    #[test]
    fn a_panicking_start_watch_leaves_no_job_running() {
        let _g = exclusive();
        let (tmp, fake) = (folder(), Fake::default());
        let (ids, starting) = run_together(&fake, tmp.path(), &["beta", "gamma"]);
        assert_eq!(starting.len(), 2);
        wait_started(starting, Duration::from_secs(5), |_, _| {
            panic!("registry panic")
        });
        for id in &ids {
            let j = job(id);
            assert_eq!(j.state, State::Failed);
            assert!(j.error.unwrap().contains("panicked"));
        }
    }

    #[test]
    fn only_a_registration_after_the_restart_counts() {
        use crate::plugin_host::registry::{validate, PluginRegistration, PluginRegistry};
        let _g = exclusive();
        let reg: &'static PluginRegistry = Box::leak(Box::new(PluginRegistry::new()));
        let register = |id: &str| {
            let plugin = PluginRegistration {
                title: id.into(),
                version: None,
                ui: None,
                category: None,
                holds: Vec::new(),
                hold_timeout_ms: None,
            };
            reg.upsert(id, validate(plugin, false).unwrap());
        };
        let tmp = folder();
        let fake = Fake {
            on_restart: Some(Box::new(move || register("alpha"))),
            ..Fake::default()
        };
        let (ids, starting) = run_together(&fake, tmp.path(), &["alpha", "beta", "gamma"]);
        assert_eq!(starting.len(), 3);
        register("beta");
        wait_started(starting, Duration::from_millis(300), |id, since| {
            reg.registered_since(id, since)
        });
        let started: Vec<Option<bool>> = ids
            .iter()
            .map(|id| {
                let j = job(id);
                assert_eq!(j.state, State::Done);
                j.started
            })
            .collect();
        assert_eq!(started, [Some(false), Some(true), Some(false)]);
    }

    #[test]
    fn the_folder_is_odd_at_each_change_and_even_at_each_restart() {
        let _g = exclusive();
        // An update that drifts falls back to installing alone, restoring between two installs.
        let fake = Fake {
            bad: Some("@p/plugin-alpha"),
            ..Fake::default()
        };
        let tmp = folder();
        run_together(&fake, tmp.path(), &["alpha", "beta"]);
        fake.assert_marked();
        let calls: Vec<String> = fake.counters.borrow().iter().map(|c| c.0.clone()).collect();
        assert_eq!(calls, ["add", "add", "add", "restart", "add", "restart"]);
        assert_eq!(changes(tmp.path()), Some(4), "the folder ends idle");

        let fake = Fake::default();
        queue(removal("beta"));
        let batch: Vec<Queued> = lock().queue.drain(..).collect();
        run_batch(&fake, tmp.path(), batch);
        fake.assert_marked();
        assert_eq!(fake.counters.borrow().len(), 2, "a remove and a restart");
        assert_eq!(changes(tmp.path()), Some(6));
    }

    #[test]
    fn the_folder_ends_idle_after_a_failed_batch() {
        let _g = exclusive();
        let fake = Fake {
            fail_together: true,
            lose_kept: true,
            ..Fake::default()
        };
        let tmp = folder();
        run_together(&fake, tmp.path(), &["alpha", "beta"]);
        fake.assert_marked();
        assert_eq!(
            changes(tmp.path()),
            Some(2),
            "an undo that did not complete"
        );

        let fake = Fake {
            panics: true,
            ..Fake::default()
        };
        let id = queue(Work::Install(store("gamma", "1.0.0")));
        drain(Duration::ZERO, |batch| {
            drop(run_batch(&fake, tmp.path(), batch))
        });
        assert_eq!(job(&id).state, State::Failed);
        assert_eq!(changes(tmp.path()), Some(4), "a panicking batch");
    }

    #[test]
    fn a_counter_left_odd_is_settled_once() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        settled(dir);
        assert!(!dir.join(CHANGES).exists(), "missing reads as idle");
        std::fs::write(dir.join(CHANGES), "7\n").unwrap();
        settled(dir);
        settled(dir);
        assert_eq!(std::fs::read_to_string(dir.join(CHANGES)).unwrap(), "8\n");
        changing(dir);
        changing(dir);
        assert_eq!(changes(dir), Some(9));
        // A power cut can leave the file empty.
        std::fs::write(dir.join(CHANGES), "").unwrap();
        settled(dir);
        assert_eq!(changes(dir), Some(0), "a file with no number starts over");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(CHANGES))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o644);
        }
    }

    #[test]
    fn a_burst_of_installs_lands_in_one_batch() {
        let _g = exclusive();
        let (tmp, fake) = (folder(), Fake::default());
        queue(Work::Install(store("alpha", "1.0.0")));
        let late = std::thread::spawn(|| {
            for name in ["beta", "gamma"] {
                std::thread::sleep(Duration::from_millis(20));
                queue(Work::Install(store(name, "1.0.0")));
            }
        });
        // Two seconds against 40 ms of sends: a loaded test run still lands them inside the wait.
        drain(Duration::from_secs(2), |batch| {
            drop(run_batch(&fake, tmp.path(), batch))
        });
        late.join().unwrap();
        assert_eq!(
            fake.ops(),
            ["add @p/plugin-alpha@1.0.0 @p/plugin-beta@1.0.0 @p/plugin-gamma@1.0.0"]
        );
        assert_eq!(fake.restarts.get(), 1);
    }

    #[test]
    fn a_job_waiting_for_its_plugin_does_not_hold_the_folder() {
        let _g = exclusive();
        let (tmp, fake) = (folder(), Fake::default());
        let id = queue(Work::Install(store("beta", "1.0.0")));
        assert!(busy(), "a queued job counts");
        drain(Duration::ZERO, |batch| {
            drop(run_batch(&fake, tmp.path(), batch))
        });
        let j = job(&id);
        assert_eq!((j.state, j.phase.as_str()), (State::Running, "starting"));
        assert!(!busy());
    }

    #[test]
    fn a_repeated_request_answers_the_unfinished_job() {
        let mut g = Jobs::new();
        let mut ask = |work| admit(&mut g, work, PluginTokens::default()).unwrap();
        let (first, start) = ask(Work::Install(store("alpha", "1.0.0")));
        assert!(start, "the first job starts the worker");
        let again = ask(Work::Install(store("alpha", "1.0.0")));
        assert_eq!(again, (first.clone(), false));
        let newer = ask(Work::Install(store("alpha", "1.1.0"))).0;
        assert_ne!(newer, first, "another version is another request");
        let back = ask(Work::Install(store("alpha", "1.0.0"))).0;
        assert!(
            back != first && back != newer,
            "the newest job asked otherwise"
        );
        let gone = ask(removal("beta")).0;
        assert_eq!(ask(removal("beta")).0, gone);
        let url = ask(spec("https://e.org/p.tgz")).0;
        assert_eq!(ask(spec("https://e.org/p.tgz")).0, url);
        let finished = g.jobs.iter_mut().find(|t| t.job.id == gone).unwrap();
        finished.job.state = State::Done;
        let anew = admit(&mut g, removal("beta"), PluginTokens::default());
        assert_ne!(anew.unwrap().0, gone, "a finished job is not repeated");
    }

    #[test]
    fn the_queue_takes_64_unfinished_jobs() {
        let mut g = Jobs::new();
        let mut ask = |name: &str| admit(&mut g, removal(name), PluginTokens::default());
        let ids: Vec<String> = (0..MAX_UNFINISHED)
            .map(|i| ask(&format!("p{i}")).unwrap().0)
            .collect();
        assert!(ask("one-more").is_err());
        assert_eq!(ask("p3").unwrap().0, ids[3], "a repeat is no new job");
        g.jobs[0].job.state = State::Done;
        assert!(admit(&mut g, removal("one-more"), PluginTokens::default()).is_ok());
    }

    #[test]
    fn history_drops_finished_jobs_alone() {
        let mut g = Jobs::new();
        let mut ask = |name: String| admit(&mut g, removal(&name), PluginTokens::default());
        let ids: Vec<String> = (0..30).map(|i| ask(format!("p{i}")).unwrap().0).collect();
        assert_eq!(g.jobs.len(), 30, "an unfinished job is never dropped");
        for t in g.jobs.iter_mut().take(25) {
            t.job.state = State::Done;
        }
        let newest = admit(&mut g, removal("p30"), PluginTokens::default());
        let newest = newest.unwrap().0;
        let kept: Vec<&str> = g.jobs.iter().map(|t| t.job.id.as_str()).collect();
        assert_eq!(kept.len(), JOB_HISTORY);
        assert_eq!(kept[0], ids[11], "the oldest finished jobs went first");
        for id in ids[25..].iter().chain([&newest]) {
            assert!(kept.contains(&id.as_str()));
        }
    }

    #[test]
    fn a_panicking_batch_fails_its_jobs_and_the_queue_goes_on() {
        let _g = exclusive();
        let first = queue(removal("alpha"));
        let second = queue(removal("beta"));
        drain(Duration::ZERO, |batch| {
            if batch[0].id == first {
                panic!("worker panic");
            }
            finish(&batch[0].id, Ok(()));
        });
        let failed = job(&first);
        assert_eq!(failed.state, State::Failed);
        assert!(failed.error.unwrap().contains("panicked"));
        assert_eq!(job(&second).state, State::Done);
        assert!(!busy());
    }

    #[test]
    fn job_log_is_bounded_and_tails() {
        let _g = exclusive();
        let id = queue(removal("log"));
        for i in 0..(LOG_LINES + 50) {
            log_line(&id, format!("line {i}"));
        }
        let job = get(&id).unwrap();
        assert_eq!(job.log.len(), LOG_LINES);
        assert_eq!(job.log.last().unwrap(), &format!("line {}", LOG_LINES + 49));
        finish(&id, Err(anyhow::anyhow!("boom")));
        finish(&id, Ok(()));
        let job = get(&id).unwrap();
        assert_eq!(job.state, State::Failed, "a job ends once");
        assert!(job.error.unwrap().contains("boom"));
        assert!(job.finished_at.is_some());
    }
}
