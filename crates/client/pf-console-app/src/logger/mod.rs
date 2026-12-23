//! Routes `tracing` to the log file (or TCP to a dev machine, named at launch), to the
//! platform's own log when it has one (nxlink's stdout, klog), and to an in-memory ring for a
//! log overlay.
//! One shared level filter; submodules are leaves and only this one wires them together.
mod launch;
mod level;
mod ring;
mod sink;

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::format::{FormatEvent, FormatFields, Writer};
use tracing_subscriber::fmt::time::FormatTime;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::Layer;

pub use launch::launch_param;
pub use ring::{recent_lines, set_ring_capture};
pub use sink::MAX_LOG_BYTES;

/// What a client's log files are called and where they live: the active log is
/// `<dir>/<app>-<version>.log`, and its rotations add `.1` to `.3`.
pub struct LogFiles {
    pub dir: PathBuf,
    /// The app's name: `punktfunk-switch`, `punktfunk-ps5`, `punktfunk-webos`.
    pub app: &'static str,
    /// The packaged version.
    pub version: &'static str,
}

/// The files [`init_subscriber`] opened.
static FILES: OnceLock<LogFiles> = OnceLock::new();

/// The run before this one, if it has any lines; `None` before [`init_subscriber`] ran.
pub fn previous_log_file() -> Option<PathBuf> {
    sink::previous_log_file(FILES.get()?)
}

/// The non-empty active log, otherwise the newest version or rotation; `None` before
/// [`init_subscriber`] ran.
pub fn latest_log_file() -> Option<PathBuf> {
    sink::latest_log_file(FILES.get()?)
}

/// Names the log files of a test process, which opens none itself.
#[cfg(test)]
pub(crate) fn files_for_test(files: LogFiles) {
    let _ = FILES.set(files);
}

/// Host-console bundle format: `<RFC3339-Z> <LEVEL> <target> <message>`.
struct HostLogFormat;

impl<S, N> FormatEvent<S, N> for HostLogFormat
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &tracing_subscriber::fmt::FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &tracing::Event<'_>,
    ) -> std::fmt::Result {
        tracing_subscriber::fmt::time::SystemTime.format_time(&mut writer)?;
        let meta = event.metadata();
        write!(writer, " {:5} {} ", meta.level(), meta.target())?;
        ctx.field_format().format_fields(writer.by_ref(), event)?;
        writeln!(writer)
    }
}

/// The appender's writer thread, held here rather than by `run` so [`flush`] can reach it from the
/// panic hook: with `panic = "abort"` no destructor runs, and the PANIC line would die in the queue.
static GUARD: Mutex<Vec<tracing_appender::non_blocking::WorkerGuard>> = Mutex::new(Vec::new());

/// Flushes the sink on drop. Hold it for the life of the process.
pub struct FlushOnDrop;

impl Drop for FlushOnDrop {
    fn drop(&mut self) {
        flush();
    }
}

/// While this lives the log file takes no write: its lines wait in memory and go to the file
/// when it drops. One at a time; a stream holds it.
pub struct NoFileWrites;

/// Keeps the log's lines out of the file until the returned value drops.
pub fn no_file_writes() -> NoFileWrites {
    sink::hold_writes(true);
    NoFileWrites
}

impl Drop for NoFileWrites {
    fn drop(&mut self) {
        sink::hold_writes(false);
    }
}

/// Drains queued lines to the sink and stops the writer thread. Later events are dropped.
/// Lines a stream held go to the file with them.
pub fn flush() {
    sink::hold_writes(false);
    let guards = std::mem::take(
        &mut *GUARD
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    drop(guards);
}

/// Installs the global subscriber: the file (or TCP) sink, `extra` when the platform has a log
/// of its own, and the ring, all under one level filter. The launch parameters come from argv[1]
/// or the first `launch.json` in `launch_dirs`. Call once, at startup.
pub fn init_subscriber(
    files: LogFiles,
    launch_dirs: &[PathBuf],
    extra: Option<Box<dyn std::io::Write + Send>>,
) -> Result<FlushOnDrop> {
    launch::read(launch_dirs);
    let files = FILES.get_or_init(|| files);
    let sink = sink::open(files).context("open log sink")?;
    let (writer, guard) = tracing_appender::non_blocking(sink);
    let level = level::resolved_level();
    level::install(level);
    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_ansi(false)
        .event_format(HostLogFormat)
        .with_filter(LevelFilter::from_level(level));
    let mut guards = vec![guard];
    let extra_layer = extra.map(|extra| {
        let (writer, guard) = tracing_appender::non_blocking(extra);
        guards.push(guard);
        tracing_subscriber::fmt::layer()
            .with_writer(writer)
            .with_ansi(false)
            .event_format(HostLogFormat)
            .with_filter(LevelFilter::from_level(level))
    });
    // The ring layer is gated by its own `Filter` (see `ring::CaptureFilter`) so an
    // inactive overlay can't silence `fmt_layer`.
    tracing_subscriber::registry()
        .with(fmt_layer)
        .with(extra_layer)
        .with(ring::layer())
        .init();
    *GUARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = guards;
    Ok(FlushOnDrop)
}
