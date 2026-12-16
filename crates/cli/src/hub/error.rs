use super::http::{InvalidResponse, NetworkFailure, Problem};
use serde::Serialize;
use std::fmt;

#[derive(Debug, Serialize)]
pub(in crate::hub) struct CommandError {
    name: &'static str,
    code: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<String>,
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)?;
        if let Some(details) = &self.details {
            write!(f, "\n{details}")?;
        }
        Ok(())
    }
}
impl std::error::Error for CommandError {}

impl CommandError {
    pub(in crate::hub) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            name: "HubCommandError",
            code,
            message: message.into(),
            details: None,
        }
    }

    pub(in crate::hub) fn advise(mut self, details: impl Into<String>) -> Self {
        self.details = Some(details.into());
        self
    }

    pub(super) fn from_error(error: anyhow::Error) -> Self {
        match error.downcast::<Self>() {
            Ok(explicit) => explicit,
            Err(error) => {
                let code = if error.is::<NetworkFailure>() {
                    "HUB_NETWORK_ERROR"
                } else if error.is::<InvalidResponse>() {
                    "HUB_INVALID_RESPONSE"
                } else if let Some(problem) = error.downcast_ref::<Problem>() {
                    match problem.status.as_u16() {
                        404 => "HUB_NOT_FOUND",
                        422 => "HUB_VALIDATION_FAILED",
                        _ => "HUB_REQUEST_FAILED",
                    }
                } else {
                    "HUB_REQUEST_FAILED"
                };
                Self::new(code, format!("{error:#}"))
            }
        }
    }

    pub(super) fn redact(mut self, secrets: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        for secret in secrets {
            let secret = secret.as_ref();
            if !secret.is_empty() {
                self.message = self.message.replace(secret, "[redacted]");
                self.details = self
                    .details
                    .map(|value| value.replace(secret, "[redacted]"));
            }
        }
        self
    }
}
