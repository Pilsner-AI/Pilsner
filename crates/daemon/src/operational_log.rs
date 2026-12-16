//! Standalone host diagnostics. Only a fixed vocabulary and numeric counts reach stderr.
use std::fmt;
use tracing::{
    Event, Metadata, Subscriber,
    field::{Field, Visit},
};
use tracing_subscriber::{
    Layer,
    filter::filter_fn,
    fmt::{
        self as subscriber_fmt, FmtContext, FormatEvent, FormatFields, MakeWriter, format::Writer,
    },
    layer::SubscriberExt,
    registry::LookupSpan,
};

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

fn description(meta: &Metadata<'_>) -> Option<(&'static str, &'static str, bool)> {
    if !meta.is_event() || meta.target() != TARGET {
        return None;
    }
    Some(match meta.name() {
        "checkout_missing" => ("warn", "managed worktree or repository is missing", true),
        "agents_recovered" => ("warn", "interrupted agents require review", true),
        "ready" => ("info", "daemon ready", false),
        "shutdown" => ("info", "daemon shutting down", false),
        "stopped" => ("info", "daemon stopped", false),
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

struct Formatter;

impl<S, N> FormatEvent<S, N> for Formatter
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        _: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let Some((level, message, counted)) = description(event.metadata()) else {
            return Ok(());
        };
        let mut line = serde_json::json!({
            "time":chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "event":event.metadata().name(),
            "level":level,
            "message":message,
        });
        if counted {
            let mut count = Count::default();
            event.record(&mut count);
            if let Some(count) = count.0 {
                line["count"] = count.into();
            }
        }
        writeln!(writer, "{line}")
    }
}

fn subscriber(
    writer: impl for<'a> MakeWriter<'a> + Send + Sync + 'static,
) -> impl Subscriber + Send + Sync {
    tracing_subscriber::registry().with(
        subscriber_fmt::layer()
            .event_format(Formatter)
            .with_writer(writer)
            .with_filter(filter_fn(|meta| description(meta).is_some())),
    )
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
    tracing::subscriber::set_global_default(subscriber(std::io::stderr))
        .map_err(|_| anyhow::anyhow!("Could not initialize daemon diagnostics"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn operational_log_ignores_other_events_spans_and_unapproved_fields() -> anyhow::Result<()> {
        let output = Arc::new(Mutex::new(Vec::new()));
        let sink = output.clone();
        tracing::subscriber::with_default(subscriber(move || Capture(sink.clone())), || {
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
        });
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
