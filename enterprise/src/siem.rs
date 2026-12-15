use crate::{
    store::{AuditEvent, Store, StoreError},
    valid_id,
};
use reqwest::{Client, StatusCode, redirect};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use thiserror::Error;
use url::Url;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub sink: String,
    pub endpoint: Url,
    pub bearer_token: Option<String>,
    #[serde(default)]
    pub include_identifiers: bool,
}

#[derive(Debug, Error)]
pub enum DeliveryError {
    #[error("invalid audit sink configuration")]
    Configuration,
    #[error("audit sink could not be reached")]
    Unavailable,
    #[error("audit sink returned HTTP {0}")]
    Http(StatusCode),
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct Delivery {
    pub delivered: usize,
    pub through: i64,
}

#[derive(Serialize)]
struct Event<'a> {
    sequence: i64,
    at: i64,
    kind: &'a str,
    revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    action: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decision: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    organization_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    machine_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    object_id: Option<&'a str>,
}

impl<'a> Event<'a> {
    fn new(event: &'a AuditEvent, identifiers: bool) -> Self {
        Self {
            sequence: event.sequence,
            at: event.at,
            kind: &event.kind,
            revision: event.revision,
            action: event.action.as_deref(),
            decision: event.decision.as_deref(),
            organization_id: identifiers.then_some(event.organization_id.as_str()),
            machine_id: event.machine_id.as_deref().filter(|_| identifiers),
            object_id: event.object_id.as_deref().filter(|_| identifiers),
        }
    }
}

#[derive(Serialize)]
struct Batch<'a> {
    schema: u8,
    stream: &'a str,
    events: Vec<Event<'a>>,
}

impl Config {
    fn validate(&self) -> Result<(), DeliveryError> {
        let endpoint = &self.endpoint;
        if !valid_id(&self.sink)
            || endpoint.scheme() != "https"
            || endpoint.host().is_none()
            || endpoint.fragment().is_some()
            || endpoint.query().is_some()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || self.bearer_token.as_ref().is_some_and(|token| {
                token.is_empty()
                    || token.len() > 4096
                    || !token.bytes().all(|b| b.is_ascii_graphic())
            })
        {
            return Err(DeliveryError::Configuration);
        }
        Ok(())
    }

    /// Sends at most one durable page. Duplicate delivery is possible if interrupted after
    /// collector acceptance; the collector should deduplicate by stream and sequence.
    pub async fn deliver(
        &self,
        store: &Store,
        organization: &str,
        limit: u32,
    ) -> Result<Delivery, DeliveryError> {
        self.validate()?;
        let client = Client::builder()
            .https_only(true)
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| DeliveryError::Configuration)?;
        self.deliver_with(&client, store, organization, limit).await
    }

    async fn deliver_with(
        &self,
        client: &Client,
        store: &Store,
        organization: &str,
        limit: u32,
    ) -> Result<Delivery, DeliveryError> {
        let after = store.audit_checkpoint(organization, &self.sink)?;
        let page = store.audit_events(organization, after, limit)?;
        let Some(last) = page.last() else {
            return Ok(Delivery {
                delivered: 0,
                through: after,
            });
        };
        let events = page
            .iter()
            .map(|event| Event::new(event, self.include_identifiers))
            .collect();
        let batch = Batch {
            schema: 1,
            stream: &self.sink,
            events,
        };
        let mut request = client.post(self.endpoint.clone()).json(&batch);
        if let Some(token) = &self.bearer_token {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .map_err(|_| DeliveryError::Unavailable)?;
        if !response.status().is_success() {
            return Err(DeliveryError::Http(response.status()));
        }
        store.acknowledge_audit(organization, &self.sink, last.sequence)?;
        Ok(Delivery {
            delivered: page.len(),
            through: last.sequence,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Domain, license::LicenseTerms, license::LicenseVerifier, policy::PolicyVerifier,
        signed_envelope, signing_message,
    };
    use axum::{Json, Router, extract::State, routing::post};
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::Value;
    use std::{
        collections::{BTreeMap, BTreeSet},
        sync::{Arc, Mutex},
    };
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn unsuccessful_delivery_retries_from_the_same_sequence_and_redacts_identifiers() {
        let workspace = tempfile::tempdir().unwrap();
        let signing = SigningKey::from_bytes(&[73; 32]);
        let keys = BTreeMap::from([("fixture".to_owned(), signing.verifying_key().to_bytes())]);
        let store = Store::open(
            workspace.path().join("audit.sqlite"),
            LicenseVerifier::new(keys.clone()).unwrap(),
            PolicyVerifier::new(keys, None).unwrap(),
        )
        .unwrap();
        for (org, timestamp) in [("private-org", 100), ("unrelated-org", 101)] {
            let license = LicenseTerms {
                schema: 1,
                license_id: "fixture".into(),
                organization_id: org.into(),
                revision: 1,
                not_before: 100,
                expires_at: 200,
                max_machines: 1,
                machine_ids: BTreeSet::from(["private-machine".into()]),
                revoked: false,
            };
            let bytes = serde_json::to_vec(&license).unwrap();
            let signature =
                signing.sign(&signing_message(Domain::License, "fixture", &bytes).unwrap());
            let signed = signed_envelope("fixture", &bytes, &signature.to_bytes()).unwrap();
            store.install_license(org, &signed, timestamp).unwrap();
        }
        store
            .mint_enrollment("private-org", "private-machine", 10, 102)
            .unwrap();

        let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/audit", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let router = Router::new().route("/audit", post(|State(calls): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
            let mut calls = calls.lock().unwrap();
            let status = if calls.is_empty() { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::NO_CONTENT };
            calls.push(body);
            status
        })).with_state(calls.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let config = Config {
            sink: "fixture-stream".into(),
            endpoint,
            bearer_token: None,
            include_identifiers: false,
        };
        assert!(matches!(
            config.validate(),
            Err(DeliveryError::Configuration)
        ));
        let client = Client::builder().no_proxy().build().unwrap();
        let send = || config.deliver_with(&client, &store, "private-org", 1);
        assert!(matches!(
            send().await,
            Err(DeliveryError::Http(StatusCode::SERVICE_UNAVAILABLE))
        ));
        assert_eq!(
            store
                .audit_checkpoint("private-org", "fixture-stream")
                .unwrap(),
            0
        );
        assert_eq!(
            send().await.unwrap(),
            Delivery {
                delivered: 1,
                through: 1
            }
        );
        assert_eq!(
            send().await.unwrap(),
            Delivery {
                delivered: 1,
                through: 3
            }
        );
        assert_eq!(
            send().await.unwrap(),
            Delivery {
                delivered: 0,
                through: 3
            }
        );
        assert!(
            store
                .acknowledge_audit("private-org", "fixture-stream", 2)
                .is_err()
        );
        store
            .acknowledge_audit("private-org", "fixture-stream", 1)
            .unwrap();
        assert_eq!(
            store
                .audit_checkpoint("private-org", "fixture-stream")
                .unwrap(),
            3
        );
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0], calls[1]);
        assert_eq!(calls[2]["events"][0]["sequence"], 3);
        let wire = serde_json::to_string(&*calls).unwrap();
        for secret in [
            "private-org",
            "private-machine",
            "unrelated-org",
            "organization_id",
            "machine_id",
            "object_id",
        ] {
            assert!(!wire.contains(secret));
        }
        server.abort();
    }
}
