//! Log files.
//!
//! Kastell writes what it does and what goes wrong to daily files in the
//! `logs` folder next to the database, and keeps the last seven. Passwords
//! and tokens never reach a file: every line passes [`redact`] first. A
//! crash is logged with its backtrace and also written as a crash report to
//! `logs/crashes`. [`export_report`] puts the crash reports and the end of
//! the log into one text file the user can attach to a bug report.
//!
//! `KASTELL_LOG` (for example `KASTELL_LOG=debug`) overrides the level that
//! the settings choose.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, OnceLock};

use gpui_kit::{App, Global};
use regex::Regex;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Registry, reload};

/// Overrides the level from the settings.
pub const ENV: &str = "KASTELL_LOG";

/// How many daily files are kept.
const KEEP_FILES: usize = 7;

/// Whether the log is detailed; kept in a file next to the database.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LogSettings {
    pub verbose: bool,
    path: Option<PathBuf>,
}

impl Global for LogSettings {}

impl LogSettings {
    /// Reads the choice; a missing or unreadable file means not verbose.
    pub fn load(path: PathBuf) -> Self {
        let verbose = std::fs::read_to_string(&path).is_ok_and(|value| value.trim() == "verbose");
        Self { verbose, path: Some(path) }
    }

    /// The file next to the database that keeps the choice.
    pub fn default_path() -> PathBuf {
        kastell_core::store::default_path().with_file_name("logging")
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let value = if self.verbose { "verbose" } else { "normal" };
        if let Err(error) = std::fs::write(path, value) {
            tracing::warn!(%error, "could not save the log setting");
        }
    }
}

/// The folder with the log files.
pub fn default_dir() -> PathBuf {
    kastell_core::store::default_path().with_file_name("logs")
}

/// Whether the log is detailed.
pub fn verbose(cx: &App) -> bool {
    cx.try_global::<LogSettings>().is_some_and(|s| s.verbose)
}

/// Turns the detailed log on or off, at once and for later starts.
pub fn set_verbose(verbose: bool, cx: &mut App) {
    let mut settings = cx.try_global::<LogSettings>().cloned().unwrap_or_default();
    settings.verbose = verbose;
    settings.save();
    cx.set_global(settings);
    if let Some(handle) = FILTER.get()
        && std::env::var_os(ENV).is_none()
        && let Err(error) = handle.reload(filter(verbose))
    {
        tracing::warn!(%error, "could not change the log level");
    }
    tracing::info!(verbose, "log level changed");
    cx.refresh_windows();
}

/// Changes the level while Kastell runs.
static FILTER: OnceLock<reload::Handle<EnvFilter, Registry>> = OnceLock::new();

/// The levels: Kastell's own crates in detail, the libraries only when
/// something is wrong.
pub fn filter(verbose: bool) -> EnvFilter {
    let own = if verbose { "debug" } else { "info" };
    let others = if verbose { "info" } else { "warn" };
    EnvFilter::new(format!("{others},kastell={own},kastell_core={own},kastell_desktop={own},kastell_mcp={own}"))
}

/// Starts writing to the log files in `dir` and logs crashes. Keep the
/// returned guard until Kastell ends: dropping it writes what is left.
pub fn init(dir: &Path, verbose: bool) -> Option<WorkerGuard> {
    let filter = match std::env::var(ENV) {
        Ok(value) => EnvFilter::try_new(value).unwrap_or_else(|_| self::filter(verbose)),
        Err(_) => self::filter(verbose),
    };
    let (filter, handle) = reload::Layer::new(filter);
    let appender = std::fs::create_dir_all(dir).map_err(|error| error.to_string()).and_then(|()| {
        RollingFileAppender::builder()
            .rotation(Rotation::DAILY)
            .filename_prefix("kastell")
            .filename_suffix("log")
            .max_log_files(KEEP_FILES)
            .build(dir)
            .map_err(|error| error.to_string())
    });
    let (file, guard) = match appender {
        Ok(appender) => {
            let (writer, guard) = tracing_appender::non_blocking(appender);
            let layer = tracing_subscriber::fmt::layer().with_ansi(false).with_writer(Redacting(writer));
            (Some(layer), Some(guard))
        }
        Err(error) => {
            eprintln!("Kastell writes no log file to {}: {error}", dir.display());
            (None, None)
        }
    };
    // Developer builds and Linux terminals also show the log on stderr.
    let console = tracing_subscriber::fmt::layer().with_writer(Redacting(std::io::stderr));
    if tracing_subscriber::registry().with(filter).with(file).with(console).try_init().is_err() {
        return guard;
    }
    let _ = FILTER.set(handle);
    log_panics(crash_dir(dir));
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
        dir = %dir.display(),
        "Kastell starts"
    );
    guard
}

/// Logs a crash with where it happened and the backtrace, writes it as a
/// crash report, then lets the default handling go on.
fn log_panics(crashes: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        let thread = std::thread::current().name().unwrap_or("unnamed").to_owned();
        tracing::error!(%thread, %backtrace, "Kastell crashed: {info}");
        let report = format!("{}Thread: {thread}\n\n{info}\n\nBacktrace:\n{backtrace}\n", report_header());
        let name = format!("crash-{}.txt", jiff::ZonedDateTime::now().strftime("%Y%m%d-%H%M%S"));
        let written = std::fs::create_dir_all(&crashes)
            .and_then(|()| std::fs::write(crashes.join(&name), redact(&report).as_bytes()));
        if let Err(error) = written {
            eprintln!("Kastell could not write the crash report: {error}");
        }
        previous(info);
    }));
}

/// Where crash reports go.
pub fn crash_dir(log_dir: &Path) -> PathBuf {
    log_dir.join("crashes")
}

/// Version and system, at the top of every report.
fn report_header() -> String {
    format!(
        "Kastell {}\nSystem: {} {}\nTime: {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        jiff::ZonedDateTime::now().strftime("%Y-%m-%d %H:%M:%S %Z"),
    )
}

/// Files in `dir` with the given prefix and suffix, newest first.
fn files(dir: &Path, prefix: &str, suffix: &str) -> Vec<PathBuf> {
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with(prefix) && name.ends_with(suffix)
        })
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    found.into_iter().map(|(_, path)| path).collect()
}

/// Crash reports written since the last call, newest first. Remembers that
/// they were seen, so each crash is announced once.
pub fn new_crashes(log_dir: &Path) -> Vec<PathBuf> {
    let dir = crash_dir(log_dir);
    let marker = dir.join("seen");
    let seen = std::fs::read_to_string(&marker).unwrap_or_default();
    let crashes = files(&dir, "crash-", ".txt");
    let new: Vec<PathBuf> = crashes
        .iter()
        .take_while(|path| path.file_name().is_some_and(|name| name.to_string_lossy() != seen.trim()))
        .cloned()
        .collect();
    if let Some(newest) = crashes.first().and_then(|path| path.file_name())
        && let Err(error) = std::fs::write(&marker, newest.to_string_lossy().as_bytes())
    {
        tracing::warn!(%error, "could not remember the crash reports");
    }
    new
}

/// How much of the log a report carries.
const REPORT_LOG_LINES: usize = 1000;
/// How many crash reports a report carries.
const REPORT_CRASHES: usize = 5;

/// One text with version and system, the latest crash reports and the end
/// of the log, for a bug report. Secrets are hidden again, to be safe.
pub fn report(log_dir: &Path) -> String {
    let mut out = format!("Kastell bug report\n{}\n", report_header());
    let crashes = files(&crash_dir(log_dir), "crash-", ".txt");
    out.push_str(&format!("== Crash reports ({} in total, newest first)\n\n", crashes.len()));
    if crashes.is_empty() {
        out.push_str("none\n\n");
    }
    for path in crashes.iter().take(REPORT_CRASHES) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let text = std::fs::read_to_string(path).unwrap_or_default();
        out.push_str(&format!("--- {name}\n{text}\n"));
    }
    // The newest files hold the end of the log; read back until enough lines.
    let mut lines: Vec<String> = Vec::new();
    for path in files(log_dir, "kastell", ".log") {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut older: Vec<String> = text.lines().map(str::to_owned).collect();
        older.append(&mut lines);
        lines = older;
        if lines.len() >= REPORT_LOG_LINES {
            break;
        }
    }
    let start = lines.len().saturating_sub(REPORT_LOG_LINES);
    out.push_str(&format!("== Log (last {} lines)\n\n", lines.len() - start));
    for line in &lines[start..] {
        out.push_str(line);
        out.push('\n');
    }
    redact(&out).into_owned()
}

/// Writes [`report`] to `path`.
pub fn export_report(log_dir: &Path, path: &Path) -> std::io::Result<()> {
    std::fs::write(path, report(log_dir))
}

/// The suggested file name for an exported report.
pub fn report_file_name() -> String {
    format!("kastell-report-{}.txt", jiff::ZonedDateTime::now().strftime("%Y%m%d-%H%M"))
}

/// Hides passwords and tokens in a log line.
pub fn redact(line: &str) -> std::borrow::Cow<'_, str> {
    static SCHEMES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(bearer|basic)(\s+)[A-Za-z0-9._~+/=-]{4,}").expect("valid pattern"));
    static FIELDS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)((?:password|passwd|passphrase|secret|access_token|refresh_token|id_token|token|authorization|client_secret|code_verifier)"?\s*[=:]\s*"?)(?:Some\()?"?(?:(?:basic|bearer)\s+)?[^"\s,&;)}\]]+"#,
        )
        .expect("valid pattern")
    });
    match FIELDS.replace_all(line, "$1[hidden]") {
        std::borrow::Cow::Borrowed(line) => SCHEMES.replace_all(line, "$1$2[hidden]"),
        std::borrow::Cow::Owned(line) => {
            std::borrow::Cow::Owned(SCHEMES.replace_all(&line, "$1$2[hidden]").into_owned())
        }
    }
}

/// Passes every log line through [`redact`] before it is written.
struct Redacting<M>(M);

impl<'a, M: MakeWriter<'a>> MakeWriter<'a> for Redacting<M> {
    type Writer = RedactingWriter<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter { inner: self.0.make_writer(), buffer: Vec::new() }
    }
}

/// Collects one event and writes it, redacted, when dropped.
struct RedactingWriter<W: Write> {
    inner: W,
    buffer: Vec<u8>,
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&self.buffer);
        let result = self.inner.write_all(redact(&text).as_bytes());
        self.buffer.clear();
        result.and_then(|()| self.inner.flush())
    }
}

impl<W: Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_secrets() {
        let cases = [
            ("authorization: Basic bWFydGluOnB3", "authorization: [hidden]"),
            ("header=\"Bearer eyJhbGciOi.abc-def\"", "header=\"Bearer [hidden]\""),
            ("password=hunter2 user=martin", "password=[hidden] user=martin"),
            (r#"{"access_token":"abc123","expires_in":3600}"#, r#"{"access_token":"[hidden]","expires_in":3600}"#),
            ("refresh_token: Some(\"r3fr3sh\")", "refresh_token: [hidden]\")"),
            ("url=https://x/?code_verifier=xyz&state=1", "url=https://x/?code_verifier=[hidden]&state=1"),
        ];
        for (line, expected) in cases {
            assert_eq!(redact(line), expected, "{line}");
        }
    }

    #[test]
    fn keeps_ordinary_lines() {
        let line = "unexpected HTTP status status=402 url=https://mail.example.org/jmap/session";
        assert_eq!(redact(line), line);
    }

    #[test]
    fn writer_redacts_each_event() {
        let mut out = Vec::new();
        {
            let mut writer = RedactingWriter { inner: &mut out, buffer: Vec::new() };
            write!(writer, "login password=").unwrap();
            writeln!(writer, "geheim done").unwrap();
        }
        assert_eq!(String::from_utf8(out).unwrap(), "login password=[hidden] done\n");
    }

    #[test]
    fn settings_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logging");
        assert!(!LogSettings::load(path.clone()).verbose);
        LogSettings { verbose: true, path: Some(path.clone()) }.save();
        assert!(LogSettings::load(path).verbose);
    }

    #[test]
    fn report_has_crashes_and_the_end_of_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let crashes = crash_dir(dir.path());
        std::fs::create_dir_all(&crashes).unwrap();
        std::fs::write(crashes.join("crash-20261218-120000.txt"), "panicked at mail_view.rs").unwrap();
        let log: String = (0..1500).map(|i| format!("line {i} password=geheim\n")).collect();
        std::fs::write(dir.path().join("kastell.2026-12-18.log"), log).unwrap();
        let report = report(dir.path());
        assert!(report.contains(&format!("Kastell {}", env!("CARGO_PKG_VERSION"))));
        assert!(report.contains("panicked at mail_view.rs"));
        assert!(report.contains("line 1499"));
        assert!(!report.contains("line 499 "), "only the last lines");
        assert!(!report.contains("geheim"));

        let target = dir.path().join("export.txt");
        export_report(dir.path(), &target).unwrap();
        // The report names the time it was made, which can tick on between the two.
        let without_time =
            |text: &str| text.lines().filter(|l| !l.starts_with("Time: ")).collect::<Vec<_>>().join("\n");
        assert_eq!(without_time(&std::fs::read_to_string(target).unwrap()), without_time(&report));
    }

    #[test]
    fn writes_log_files_and_crash_reports() {
        let dir = tempfile::tempdir().unwrap();
        let guard = init(dir.path(), false).expect("log file");
        tracing::info!(password = "geheim", "signing in");
        let crashed = std::thread::spawn(|| panic!("test crash")).join();
        assert!(crashed.is_err());
        // Back to the default handling for the other tests.
        let _ = std::panic::take_hook();
        drop(guard);
        let log = files(dir.path(), "kastell", ".log");
        let text = std::fs::read_to_string(&log[0]).unwrap();
        assert!(text.contains("Kastell starts"));
        assert!(text.contains("signing in"));
        assert!(text.contains("Kastell crashed"));
        assert!(!text.contains("geheim"), "{text}");
        let crashes = files(&crash_dir(dir.path()), "crash-", ".txt");
        assert_eq!(crashes.len(), 1);
        assert!(std::fs::read_to_string(&crashes[0]).unwrap().contains("test crash"));
    }

    #[test]
    fn each_crash_is_announced_once() {
        let dir = tempfile::tempdir().unwrap();
        assert!(new_crashes(dir.path()).is_empty());
        let crashes = crash_dir(dir.path());
        std::fs::create_dir_all(&crashes).unwrap();
        std::fs::write(crashes.join("crash-20261218-120000.txt"), "one").unwrap();
        assert_eq!(new_crashes(dir.path()).len(), 1);
        assert!(new_crashes(dir.path()).is_empty());
    }

    #[test]
    fn verbose_filter_is_more_detailed() {
        assert!(filter(true).to_string().contains("kastell_core=debug"));
        assert!(filter(false).to_string().contains("kastell_core=info"));
    }
}
