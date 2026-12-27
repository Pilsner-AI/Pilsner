use super::error::CommandError;
use anyhow::{Context, Result, ensure};
use reqwest::{Client, StatusCode, Url, header::HeaderMap, redirect::Policy};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::time::Duration;

const MAX_RESPONSE: usize = 2 * 1024 * 1024;
const MAX_TRIGGER_PAGE: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub(super) struct NetworkFailure;

impl std::fmt::Display for NetworkFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Hub request failed; check connectivity and TLS")
    }
}
impl std::error::Error for NetworkFailure {}

#[derive(Debug)]
pub(super) struct Problem {
    pub status: StatusCode,
    pub code: String,
    pub launch_choices: bool,
    reason: &'static str,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Hub HTTP {}: {}", self.status.as_u16(), self.reason)
    }
}
impl std::error::Error for Problem {}

#[derive(Debug)]
pub(super) struct InsufficientScope;

#[cfg(unix)]
#[derive(Debug)]
pub(super) struct EnrollmentRejected(pub StatusCode);

#[cfg(unix)]
impl std::fmt::Display for EnrollmentRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let detail = if self.0 == StatusCode::CONFLICT {
            "worker name already registered"
        } else {
            "worker registration rejected"
        };
        write!(f, "Hub HTTP {}: {detail}", self.0.as_u16())
    }
}
#[cfg(unix)]
impl std::error::Error for EnrollmentRejected {}

impl std::fmt::Display for InsufficientScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Hub HTTP 403: the API key lacks the required scope")
    }
}

impl std::error::Error for InsufficientScope {}

pub(super) struct Hub {
    pub origin: String,
    client: Client,
    key: String,
}

pub(super) fn origin(raw: &str) -> Result<String> {
    pilsner_hub_connector::origin(raw).map_err(|_| {
        CommandError::new(
            "HUB_INVALID_ORIGIN",
            "Use an HTTPS Hub origin without credentials, path, query or fragment; HTTP requires loopback.",
        ).into()
    })
}

#[derive(Debug)]
pub(super) struct InvalidResponse(pub &'static str);

impl std::fmt::Display for InvalidResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for InvalidResponse {}

impl Hub {
    #[cfg(unix)]
    pub(super) fn worker(origin: &str, key: String) -> Result<Self> {
        Ok(Self {
            origin: origin.to_owned(),
            key,
            client: Self::transport()?,
        })
    }

    #[cfg(unix)]
    pub(super) async fn enrollment<T: DeserializeOwned>(&self) -> Result<T> {
        let url = format!("{}/api/v1/daemons/enrollment-tokens", self.origin);
        self.request(self.client.post(url), StatusCode::CREATED, 4096)
            .await
            .map(|(body, _)| body)
    }

    #[cfg(unix)]
    pub(super) async fn revoke(&self, id: uuid::Uuid) -> Result<()> {
        let status = self
            .client
            .delete(format!("{}/v1/workers/{id}", self.origin))
            .bearer_auth(&self.key)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Hub unreachable; local registration retained"))?
            .status();
        ensure!(
            status == StatusCode::NO_CONTENT,
            "Hub did not confirm revocation (HTTP {}); local registration retained",
            status.as_u16()
        );
        Ok(())
    }

    #[cfg(unix)]
    pub(super) async fn permissions<T: DeserializeOwned>(
        &self,
        id: uuid::Uuid,
        body: &Value,
    ) -> Result<T> {
        let request = self
            .client
            .put(format!("{}/v1/workers/{id}/permissions", self.origin))
            .json(body);
        self.request(request, StatusCode::OK, MAX_RESPONSE)
            .await
            .map(|(body, _)| body)
    }

    pub fn new(
        home: &std::path::Path,
        selected: Option<String>,
        key: Option<String>,
    ) -> Result<Self> {
        let configured = std::env::var("PILSNER_HUB_URL").ok();
        let target = selected
            .as_deref()
            .or(configured.as_deref())
            .map(origin)
            .transpose()?;
        let provided = key.is_some();
        let (target, key) = if let Some(key) =
            key.or_else(|| std::env::var("PILSNER_HUB_API_KEY").ok())
        {
            let target = target.ok_or_else(|| {
                CommandError::new(
                    "HUB_ORIGIN_REQUIRED",
                    "Specify --hub or PILSNER_HUB_URL for the supplied API key.",
                )
            })?;
            if !provided
                && let Some(configured) = configured
                && origin(&configured)? != target
            {
                return Err(CommandError::new(
                    "HUB_API_KEY_ORIGIN_MISMATCH",
                    "Provide a separate --api-key when overriding PILSNER_HUB_URL.",
                )
                .into());
            }
            (target, key)
        } else {
            super::credentials::lookup(home, target.as_deref())?.ok_or_else(|| CommandError::new(
                "HUB_API_KEY_REQUIRED",
                "No matching saved Hub login; run pilsner hub login <origin> or supply an API key with its origin.",
            ))?
        };
        if key.is_empty() || key.len() > 1024 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(CommandError::new("HUB_INVALID_API_KEY", "Invalid Hub API key.").into());
        }
        let client = Self::transport()?;
        Ok(Self {
            origin: target,
            key,
            client,
        })
    }

    pub(super) fn transport() -> Result<Client> {
        Client::builder()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(30))
            .build()
            .context("cannot initialize Hub transport")
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.request(
            self.client.get(format!("{}{path}", self.origin)),
            StatusCode::OK,
            MAX_RESPONSE,
        )
        .await
        .map(|(body, _)| body)
    }

    pub async fn trigger_page<T: DeserializeOwned>(
        &self,
        after: Option<&str>,
        project: Option<&str>,
    ) -> Result<(T, HeaderMap)> {
        let mut url = Url::parse(&format!("{}/api/v1/triggers", self.origin))?;
        if let Some(cursor) = after {
            url.query_pairs_mut()
                .append_pair("limit", "25")
                .append_pair("after", cursor);
        }
        let mut request = self
            .client
            .get(url)
            .header("x-pilsner-trigger-revisions", "1");
        if let Some(project) = project.filter(|_| after.is_none()) {
            request = request.header("x-pilsner-project-workflows", project);
        }
        self.request(request, StatusCode::OK, MAX_TRIGGER_PAGE)
            .await
    }

    pub async fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
        status: StatusCode,
    ) -> Result<T> {
        self.request(
            self.client
                .post(format!("{}{path}", self.origin))
                .json(body),
            status,
            MAX_RESPONSE,
        )
        .await
        .map(|(body, _)| body)
    }

    pub(super) async fn install_starter(&self, body: &Value) -> Result<Value> {
        // A starter must not silently replace a trigger already active on Hub.
        let request = self
            .client
            .post(format!("{}/api/v1/triggers/install", self.origin))
            .header(reqwest::header::IF_MATCH, "0")
            .json(body);
        self.request(request, StatusCode::CREATED, MAX_RESPONSE)
            .await
            .map(|(value, _)| value)
    }

    async fn request<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
        expected: StatusCode,
        max_bytes: usize,
    ) -> Result<(T, HeaderMap)> {
        let mut response = request
            .bearer_auth(&self.key)
            .send()
            .await
            .map_err(|_| NetworkFailure)?;
        let status = response.status();
        #[cfg(unix)]
        if (response.url().path() == "/v1/workers/enroll"
            || (response.url().path().ends_with("/permissions") && status != StatusCode::CONFLICT))
            && matches!(
                status,
                StatusCode::BAD_REQUEST
                    | StatusCode::UNAUTHORIZED
                    | StatusCode::FORBIDDEN
                    | StatusCode::CONFLICT
                    | StatusCode::PAYLOAD_TOO_LARGE
            )
        {
            return Err(EnrollmentRejected(status).into());
        }
        ensure!(!status.is_redirection(), "Hub redirects are not supported");
        ensure!(
            response
                .content_length()
                .is_none_or(|len| len <= max_bytes as u64),
            "Hub response too large"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| NetworkFailure)? {
            ensure!(
                bytes.len() + chunk.len() <= max_bytes,
                "Hub response too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        if status != expected {
            // Do not print a remote response body: it may echo the request or the credential.
            let problem = serde_json::from_slice::<Value>(&bytes).ok();
            let code = problem
                .as_ref()
                .and_then(|p| p["code"].as_str())
                .filter(|code| {
                    code.len() <= 64 && code.bytes().all(|c| c.is_ascii_lowercase() || c == b'_')
                })
                .unwrap_or_default();
            let launch_choices = status == StatusCode::UNPROCESSABLE_ENTITY
                && code == "invalid_trigger"
                && problem.as_ref().is_some_and(|p| {
                    p["issues"].as_array().is_some_and(|issues| {
                        !issues.is_empty()
                            && issues.iter().all(|issue| {
                                let path = &issue["path"];
                                path[0] == "run"
                                    && ((path[1] == "target" && path[2] == "workspace")
                                        || path[1] == "agent")
                            })
                    })
                });
            let reason = match code {
                "unauthorized" => "check the Hub API key",
                "insufficient_scope" if status == StatusCode::FORBIDDEN => {
                    return Err(InsufficientScope.into());
                }
                "daemon_offline" => "the selected worker is offline",
                "configuration_changed" => "the expected version does not match",
                "project_grant_changed" => "the project grant has changed",
                "dispatch_conflict" => "the delivery key belongs to a different request",
                "actor_forbidden" => "the actor is not allowed for this trigger",
                "trigger_not_found" => "manual trigger not found",
                "project_not_found" => "project not found",
                "configuration_not_found" => "no active configuration for this project",
                "invalid_input" => "the trigger rejected its inputs",
                "invalid_configuration" | "invalid_bundle" | "invalid_configuration_bundle" => {
                    "invalid workflow bundle or grant"
                }
                "invalid_trigger" if launch_choices => {
                    "no connector reports the requested workspace and agent settings"
                }
                "invalid_trigger" | "trigger_invalid" => "invalid trigger",
                "configuration_conflict" | "trigger_conflict" => {
                    "the configuration conflicts with an existing revision"
                }
                _ => "unexpected response",
            };
            return Err(Problem {
                status,
                code: code.to_owned(),
                launch_choices,
                reason,
            }
            .into());
        }
        let body = serde_json::from_slice(&bytes)
            .map_err(|_| InvalidResponse("Hub returned a malformed response."))?;
        Ok((body, std::mem::take(response.headers_mut())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_origin_never_accepts_plain_remote_or_embedded_credentials() {
        assert_eq!(
            origin("https://HUB.Example:443/").unwrap(),
            "https://hub.example"
        );
        assert_eq!(origin("http://[::1]:4317").unwrap(), "http://[::1]:4317");
        for address in [
            "http://hub.example",
            "https://user@example.test/",
            "https://hub.example/api",
            "https://hub.example/?token=example",
            "https://hub.example/#fragment",
            "file:///",
        ] {
            assert!(origin(address).is_err());
        }
    }
}
