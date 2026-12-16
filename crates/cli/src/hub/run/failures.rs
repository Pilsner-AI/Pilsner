use super::{Hub, inputs::Manual, triggers};
use crate::hub::http::{InsufficientScope, NetworkFailure, Problem};
use serde::Serialize;
use std::{fmt, time::Duration};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub(in crate::hub) struct Failure {
    name: &'static str,
    code: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<String>,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)?;
        if let Some(details) = &self.details {
            write!(f, "\n{details}")?;
        }
        Ok(())
    }
}
impl std::error::Error for Failure {}

impl Failure {
    pub(super) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            name: "HubCommandError",
            code,
            message: message.into(),
            details: None,
        }
    }

    fn advise(mut self, details: impl Into<String>) -> Self {
        self.details = Some(details.into());
        self
    }

    fn retry(self, key: &str, expected: Option<Uuid>) -> Self {
        let key = if key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./:".contains(&b))
        {
            key.to_owned()
        } else {
            format!("'{}'", key.replace('\'', "'\\''"))
        };
        let revision = expected
            .map(|id| format!(" --expected-version-id {id}"))
            .unwrap_or_default();
        self.advise(format!(
            "To avoid duplicate work, retry only the original request with --delivery-key {key}{revision}."
        ))
    }

    pub(super) fn invalid_receipt(key: &str, expected: Option<Uuid>) -> Self {
        Self::new(
            "HUB_INVALID_RESPONSE",
            "Hub did not return a matching run receipt.",
        )
        .retry(key, expected)
    }

    pub(super) fn input(error: anyhow::Error) -> Self {
        if error.is::<crate::hub::prompt::Cancelled>() {
            Self::new("HUB_RUN_CANCELLED", "Cancelled. Nothing was started.")
        } else {
            Self::new("HUB_RUN_INPUT", error.to_string())
        }
    }
}

pub(super) struct Attempt<'a> {
    pub hub: &'a Hub,
    pub trigger: &'a str,
    pub explicit_project: bool,
    pub delivery: &'a str,
    pub explicit_key: bool,
    pub retry_revision: Option<Uuid>,
    pub manual: Option<&'a Manual>,
    pub listed: Option<&'a [triggers::Trigger]>,
}

impl Attempt<'_> {
    pub async fn explain(&self, error: anyhow::Error) -> Failure {
        let request = "HUB_REQUEST_FAILED";
        if error.is::<NetworkFailure>() {
            return Failure::new("HUB_NETWORK_ERROR", error.to_string())
                .retry(self.delivery, self.retry_revision);
        }
        if error.is::<InsufficientScope>() {
            return Failure::new(request, error.to_string())
                .advise("Use a Hub credential with runs:dispatch.");
        }
        let Some(problem) = error.downcast_ref::<Problem>() else {
            return Failure::invalid_receipt(self.delivery, self.retry_revision);
        };
        let failure = Failure::new(request, problem.to_string());
        let status = problem.status.as_u16();
        if status >= 500 || matches!(status, 408 | 429) {
            return failure.retry(self.delivery, self.retry_revision);
        }
        match (status, problem.code.as_str()) {
            (401, _) => failure.advise(format!(
                "Run pilsner hub login {} or check the configured API key.",
                self.hub.origin
            )),
            (409, "dispatch_conflict") => failure.retry(self.delivery, self.retry_revision),
            (409, "configuration_changed") => {
                failure.advise("Review the current trigger revision before submitting a new run.")
            }
            (409, "daemon_offline") => {
                failure.advise("Reconnect the project worker and check its workspace grant.")
            }
            (403, "actor_forbidden") => failure.advise(self.correction(
                "Check --actor <name> against the trigger's filters.from_users.".to_owned(),
            )),
            (400, "invalid_input") => {
                let catalog = self.hints().await;
                let rows = self.listed.unwrap_or(&catalog);
                let details = self
                    .manual
                    .map(Manual::describe)
                    .or_else(|| {
                        rows.iter()
                            .find(|row| row.name == self.trigger)
                            .and_then(|row| Manual::parse(&row.yaml, &row.format))
                            .map(|manual| manual.describe())
                    })
                    .unwrap_or_else(|| "Check the trigger's required inputs and choices.".into());
                Failure::new("HUB_INVALID_INPUT", "Invalid trigger input.")
                    .advise(self.correction(details))
            }
            (404, "trigger_not_found" | "project_not_found") if !self.explicit_project => {
                let catalog = self.hints().await;
                self.missing(self.listed.unwrap_or(&catalog))
            }
            (404, _) => Failure::new("HUB_NOT_FOUND", problem.to_string()),
            _ => failure,
        }
    }

    fn correction(&self, mut detail: String) -> String {
        if self.explicit_key {
            detail.push_str("\nSend the corrected request with a new --delivery-key.");
        }
        detail
    }

    // Hints must not replace the dispatch error or retry the original POST.
    async fn hints(&self) -> Vec<triggers::Trigger> {
        if self.listed.is_some() {
            return Vec::new();
        }
        tokio::time::timeout(Duration::from_secs(3), triggers::list(self.hub))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    }

    fn missing(&self, rows: &[triggers::Trigger]) -> Failure {
        let code = "HUB_TRIGGER_NOT_FOUND";
        let label = self.trigger.escape_default();
        let origin = &self.hub.origin;
        if let Some(row) = rows.iter().find(|row| row.name == self.trigger) {
            if !row.enabled {
                return Failure::new(
                    code,
                    format!("Trigger \"{label}\" is disabled on {origin}."),
                )
                .advise("Enable it in Hub, then run it again.");
            }
            if Manual::non_manual(&row.yaml, &row.format) {
                return Failure::new(
                    code,
                    format!("Trigger \"{label}\" has no manual.run event on {origin}."),
                )
                .advise("Add manual.run: {} under on and deploy it.");
            }
        }
        let mut names: Vec<_> = rows
            .iter()
            .filter(|row| {
                row.enabled
                    && super::inputs::safe_name(&row.name)
                    && Manual::parse(&row.yaml, &row.format).is_some()
            })
            .map(|row| row.name.as_str())
            .collect();
        names.sort_unstable();
        let error = Failure::new(code, format!("No manual trigger \"{label}\" on {origin}."));
        if names.is_empty() {
            error.advise("Check the trigger name, or pass --project for a project workflow.")
        } else {
            error.advise(format!("Manual triggers: {}", names.join(", ")))
        }
    }
}
