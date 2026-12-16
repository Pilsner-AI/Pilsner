use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, StatusCode, Url, redirect::Policy};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::time::Duration;

const MAX_RESPONSE: usize = 2 * 1024 * 1024;

pub(super) struct Hub {
    pub origin: String,
    client: Client,
    key: String,
}

fn origin(raw: &str) -> Result<String> {
    let url = Url::parse(raw).ok().context("invalid Hub origin")?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    ensure!(
        (url.scheme() == "https" || (url.scheme() == "http" && local))
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && !raw.contains('\\')
            && !raw.chars().any(char::is_control),
        "use an HTTPS Hub origin without credentials, path, query or fragment; HTTP requires loopback"
    );
    Ok(url.origin().ascii_serialization())
}

impl Hub {
    pub fn new(selected: Option<String>, key: Option<String>) -> Result<Self> {
        let configured = std::env::var("PILSNER_HUB_URL").ok();
        let target = origin(
            selected
                .as_deref()
                .or(configured.as_deref())
                .context("specify --hub or PILSNER_HUB_URL")?,
        )?;
        let key = match key {
            Some(explicit) => explicit,
            None => {
                if let Some(configured) = configured {
                    ensure!(
                        origin(&configured)? == target,
                        "provide a separate Hub API key when overriding PILSNER_HUB_URL"
                    );
                }
                std::env::var("PILSNER_HUB_API_KEY")
                    .map_err(|_| anyhow::anyhow!("set PILSNER_HUB_API_KEY or pass --api-key"))?
            }
        };
        ensure!(
            !key.is_empty() && key.len() <= 1024 && key.bytes().all(|b| b.is_ascii_graphic()),
            "invalid Hub API key"
        );
        let client = Client::builder()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(30))
            .build()
            .context("cannot initialize Hub transport")?;
        Ok(Self {
            origin: target,
            key,
            client,
        })
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.request(
            self.client.get(format!("{}{path}", self.origin)),
            StatusCode::OK,
        )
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
        )
        .await
    }

    async fn request<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
        expected: StatusCode,
    ) -> Result<T> {
        let mut response = request
            .bearer_auth(&self.key)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Hub request failed; check connectivity and TLS"))?;
        let status = response.status();
        ensure!(!status.is_redirection(), "Hub redirects are not supported");
        ensure!(
            response
                .content_length()
                .is_none_or(|len| len <= MAX_RESPONSE as u64),
            "Hub response too large"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.context("reading Hub response")? {
            ensure!(
                bytes.len() + chunk.len() <= MAX_RESPONSE,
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
                .unwrap_or_default();
            let reason = match code {
                "unauthorized" => "check the Hub API key",
                "insufficient_scope" => "the API key lacks the required scope",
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
                "invalid_trigger" | "trigger_invalid" => "invalid trigger",
                "configuration_conflict" | "trigger_conflict" => {
                    "the configuration conflicts with an existing revision"
                }
                _ => "unexpected response",
            };
            bail!("Hub HTTP {}: {reason}", status.as_u16());
        }
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid Hub response"))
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
