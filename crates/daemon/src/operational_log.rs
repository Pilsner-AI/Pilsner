//! Standalone host diagnostics; only a fixed vocabulary and numeric counts reach the sinks.
use crate::log_settings::{Format, Level, Resolved};
use std::{
    fmt,
    io::Write,
    path::{Path, PathBuf},
};
use tracing::{
    Event, Metadata, Subscriber,
    field::{Field, Visit},
};
use tracing_subscriber::{
    Layer,
    filter::filter_fn,
    layer::{Context, SubscriberExt},
};

#[cfg(unix)]
mod file;

const TARGET: &str = "pilsner.daemon.operational";

pub(crate) fn checkout_missing(count: usize) {
    tracing::warn!(name: "checkout_missing", target: TARGET, count = count as u64);
}

pub(crate) fn agents_recovered(count: usize) {
    tracing::warn!(name: "agents_recovered", target: TARGET, count = count as u64);
}

pub(crate) fn ready() {
    tracing::info!(name: "ready", target: TARGET, "");
}

pub(crate) fn shutdown() {
    tracing::info!(name: "shutdown", target: TARGET, "");
}

pub(crate) fn stopped() {
    tracing::info!(name: "stopped", target: TARGET, "");
}

fn description(meta: &Metadata<'_>) -> Option<(Level, &'static str, bool)> {
    if !meta.is_event() || meta.target() != TARGET {
        return None;
    }
    Some(match meta.name() {
        "checkout_missing" => (
            Level::Warn,
            "managed worktree or repository is missing",
            true,
        ),
        "agents_recovered" => (Level::Warn, "interrupted agents require review", true),
        "ready" => (Level::Info, "daemon ready", false),
        "shutdown" => (Level::Info, "daemon shutting down", false),
        "stopped" => (Level::Info, "daemon stopped", false),
        _ => return None,
    })
}

#[derive(Default)]
struct Count(Option<u64>);

impl Visit for Count {
    fn record_u64(&mut self, field: &Field, value: u64) {
        if field.name() == "count" {
            self.0 = Some(value);
        }
    }

    fn record_debug(&mut self, _: &Field, _: &dyn fmt::Debug) {}
}

struct Diagnostics<C, F> {
    console: C,
    console_level: Level,
    console_format: Format,
    file: F,
    file_level: Level,
}

impl<S, C, F> Layer<S> for Diagnostics<C, F>
where
    S: Subscriber,
    C: Fn(&[u8]) + Send + Sync + 'static,
    F: Fn(&[u8]) + Send + Sync + 'static,
{
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let Some((priority, message, counted)) = description(event.metadata()) else {
            return;
        };
        let console = priority >= self.console_level;
        let file = priority >= self.file_level;
        if !console && !file {
            return;
        }
        let level = match priority {
            Level::Warn => "warn",
            _ => "info",
        };
        let time = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let name = event.metadata().name();
        let mut count = Count::default();
        if counted {
            event.record(&mut count);
        }
        if console && self.console_format == Format::Pretty {
            let count = count
                .0
                .map(|count| format!(" (count={count})"))
                .unwrap_or_default();
            (self.console)(format!("{time} {level} {name}: {message}{count}\n").as_bytes());
        }
        if file || (console && self.console_format == Format::Json) {
            let mut line = serde_json::json!({
                "time":time, "event":name, "level":level, "message":message,
            });
            if let Some(count) = count.0 {
                line["count"] = count.into();
            }
            let mut line = line.to_string();
            line.push('\n');
            if console && self.console_format == Format::Json {
                (self.console)(line.as_bytes());
            }
            if file {
                (self.file)(line.as_bytes());
            }
        }
    }
}

fn subscriber(
    console: impl Fn(&[u8]) + Send + Sync + 'static,
    console_level: Level,
    console_format: Format,
    file: impl Fn(&[u8]) + Send + Sync + 'static,
    file_level: Level,
) -> impl Subscriber + Send + Sync {
    tracing_subscriber::registry().with(
        Diagnostics {
            console,
            console_level,
            console_format,
            file,
            file_level,
        }
        .with_filter(filter_fn(|meta| description(meta).is_some())),
    )
}

fn stderr(line: &[u8]) {
    let _ = std::io::stderr().lock().write_all(line);
}

#[cfg(unix)]
pub(super) fn preflight(home: &Path, settings: &Resolved) -> anyhow::Result<()> {
    if settings.file_level != Level::Silent {
        file::preflight(home, settings)
            .map_err(|_| anyhow::anyhow!("Could not open the private daemon log."))?;
    }
    Ok(())
}

pub(super) fn install(home: &Path, settings: Resolved) -> anyhow::Result<Option<PathBuf>> {
    #[cfg(unix)]
    let (file, path) = {
        use std::sync::Mutex;
        let file = if settings.file_level == Level::Silent {
            None
        } else {
            Some(Mutex::new(Some(
                file::Rotating::open(home, &settings)
                    .map_err(|_| anyhow::anyhow!("Could not open the private daemon log."))?,
            )))
        };
        let path = file.as_ref().map(|_| home.join(&settings.file_path));
        let write = move |line: &[u8]| {
            if let Some(file) = &file
                && let Ok(mut file) = file.lock()
                && let Some(sink) = file.as_mut()
                && sink.append(line).is_err()
            {
                *file = None;
                stderr(b"Could not write further records to the private daemon log.\n");
            }
        };
        (write, path)
    };
    #[cfg(not(unix))]
    let (file, path) = {
        let _ = home;
        (|_: &[u8]| {}, None)
    };
    tracing::subscriber::set_global_default(subscriber(
        stderr,
        settings.console_level,
        settings.console_format,
        file,
        settings.file_level,
    ))
    .map_err(|_| anyhow::anyhow!("Could not initialize daemon diagnostics"))?;
    Ok(path)
}

#[derive(Debug)]
pub(crate) enum RecoveryFault {
    OutsideHome,
    ConflictingIdentity,
}

impl fmt::Display for RecoveryFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OutsideHome => {
                "A managed worktree is registered outside this home. Restore at the original paths."
            }
            Self::ConflictingIdentity => {
                "A managed worktree has conflicting Git identity. Check the restored paths."
            }
        })
    }
}

impl std::error::Error for RecoveryFault {}

/// Return an actionable startup error without exposing raw paths or configuration.
pub fn operational_failure(error: anyhow::Error) -> anyhow::Error {
    match error.downcast::<RecoveryFault>() {
        Ok(failure) => failure.into(),
        Err(_) => anyhow::anyhow!("Could not run the daemon. Check its configuration and storage."),
    }
}

/// Install the standalone host's allowlisted JSON diagnostics on stderr.
///
/// Call this explicitly at the binary entry point. Embedders own their
/// tracing dispatcher and should not call this process-wide installer.
pub fn install_operational_tracing() -> anyhow::Result<()> {
    tracing::subscriber::set_global_default(subscriber(
        stderr,
        Level::Info,
        Format::Json,
        |_| {},
        Level::Silent,
    ))
    .map_err(|_| anyhow::anyhow!("Could not initialize daemon diagnostics"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn operational_log_ignores_other_events_spans_and_unapproved_fields() -> anyhow::Result<()> {
        let output = Arc::new(Mutex::new(Vec::new()));
        let sink = output.clone();
        tracing::subscriber::with_default(
            subscriber(
                move |line| sink.lock().unwrap().extend_from_slice(line),
                Level::Trace,
                Format::Json,
                |_| {},
                Level::Silent,
            ),
            || {
                tracing::error!(password = "different-secret", "raw provider failure");
                tracing::error!(name: "unknown", target: TARGET, path = "/secret/path");
                tracing::info_span!(target: TARGET, "context", agent_id = "sensitive-id").in_scope(|| {
                tracing::warn!(name: "checkout_missing", target: TARGET,
                    count = 2_u64, path = "/secret/path", id = "sensitive-id", "private message");
                tracing::warn!(name: "agents_recovered", target: TARGET, count = "private text");
                ready();
                shutdown();
                stopped();
            });
            },
        );
        let output = output.lock().unwrap();
        let text = std::str::from_utf8(&output)?;
        for secret in [
            "secret",
            "sensitive-id",
            "private",
            "provider failure",
            "context",
        ] {
            assert!(!text.contains(secret), "{text}");
        }
        let lines = text
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(
            lines
                .iter()
                .map(|line| line["event"].as_str())
                .collect::<Vec<_>>(),
            [
                Some("checkout_missing"),
                Some("agents_recovered"),
                Some("ready"),
                Some("shutdown"),
                Some("stopped")
            ]
        );
        assert_eq!(lines[0]["count"], 2);
        assert_eq!(lines[0].as_object().unwrap().len(), 5);
        assert_eq!(lines[1].as_object().unwrap().len(), 4);
        Ok(())
    }
}
