use crate::{
    audit_delivery::AuditFailure,
    http::utc_seconds,
    store::{AuditEvent, Store, StoreError},
    valid_id,
};
use reqwest::{Client, StatusCode, redirect};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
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
    #[serde(default)]
    pub include_pseudonyms: bool,
    #[serde(default)]
    pub format: DestinationFormat,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DestinationFormat {
    #[default]
    Batch,
    SplunkHec,
    OtlpHttp,
    AzureHttp,
}

#[derive(Debug, Error)]
pub enum DeliveryError {
    #[error("invalid audit sink configuration")]
    Configuration,
    #[error("audit sink could not be reached")]
    Unavailable,
    #[error("audit sink returned HTTP {0}")]
    Http(StatusCode),
    #[error("audit sink did not acknowledge the entire page")]
    Partial,
    #[error("audit stream retry deferred until Unix time {0}")]
    Deferred(i64),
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
    #[serde(skip_serializing_if = "Option::is_none")]
    subject_fingerprint: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resource_fingerprint: Option<&'a str>,
}

impl<'a> Event<'a> {
    fn new(event: &'a AuditEvent, identifiers: bool, pseudonyms: bool) -> Self {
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
            subject_fingerprint: event.subject_fingerprint.as_deref().filter(|_| pseudonyms),
            resource_fingerprint: event.resource_fingerprint.as_deref().filter(|_| pseudonyms),
        }
    }
}

#[derive(Serialize)]
struct Batch<'a> {
    schema: u8,
    stream: &'a str,
    events: &'a [Event<'a>],
}

fn attribute(key: &str, value: impl AsRef<str>) -> Value {
    json!({"key":key,"value":{"stringValue":value.as_ref()}})
}

fn extra_fields<'a>(event: &'a Event<'a>) -> [(&'static str, Option<&'a str>); 7] {
    [
        ("Action", event.action),
        ("Decision", event.decision),
        ("OrganizationId", event.organization_id),
        ("MachineId", event.machine_id),
        ("ObjectId", event.object_id),
        ("SubjectFingerprint", event.subject_fingerprint),
        ("ResourceFingerprint", event.resource_fingerprint),
    ]
}

fn otlp_record(event: &Event<'_>) -> Value {
    let mut attributes = vec![
        json!({"key":"pilsner.sequence","value":{"intValue":event.sequence.to_string()}}),
        json!({"key":"pilsner.revision","value":{"intValue":event.revision.to_string()}}),
    ];
    for (label, value) in extra_fields(event) {
        if let Some(value) = value {
            attributes.push(attribute(&format!("pilsner.{label}"), value));
        }
    }
    let nanos = u64::try_from(event.at)
        .unwrap_or_default()
        .saturating_mul(1_000_000_000);
    json!({"timeUnixNano":nanos.to_string(),"body":{"stringValue":event.kind},"attributes":attributes})
}

fn azure_row(event: &Event<'_>, stream: &str) -> Result<Value, DeliveryError> {
    let timestamp =
        chrono::DateTime::from_timestamp(event.at, 0).ok_or(DeliveryError::Configuration)?;
    let mut object = serde_json::Map::from_iter([
        (
            "TimeGenerated".into(),
            json!(timestamp.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
        ),
        ("Stream".into(), json!(stream)),
        ("PilsnerSequence".into(), json!(event.sequence)),
        ("Kind".into(), json!(event.kind)),
        ("Revision".into(), json!(event.revision)),
    ]);
    for (label, value) in extra_fields(event) {
        if let Some(value) = value {
            object.insert(label.into(), json!(value));
        }
    }
    Ok(Value::Object(object))
}

async fn verify_ack(
    mut response: reqwest::Response,
    format: DestinationFormat,
) -> Result<(), DeliveryError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| DeliveryError::Unavailable)?
    {
        if bytes.len() + chunk.len() > 16 * 1024 {
            return Err(DeliveryError::Partial);
        }
        bytes.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| DeliveryError::Partial)?;
    let accepted = match format {
        DestinationFormat::SplunkHec => value.get("code").and_then(Value::as_u64) == Some(0),
        DestinationFormat::OtlpHttp => value.as_object().is_some_and(|object| {
            object.get("partialSuccess").is_none_or(|partial| {
                partial.as_object().is_some_and(|data| {
                    data.get("rejectedLogRecords").is_none_or(|rejected| {
                        rejected.as_u64() == Some(0) || rejected.as_str() == Some("0")
                    })
                })
            })
        }),
        _ => false,
    };
    if accepted {
        Ok(())
    } else {
        Err(DeliveryError::Partial)
    }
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
            || (matches!(
                self.format,
                DestinationFormat::AzureHttp | DestinationFormat::SplunkHec
            ) && self.bearer_token.is_none())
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

    fn format_request(
        &self,
        client: &Client,
        events: &[Event<'_>],
    ) -> Result<reqwest::RequestBuilder, DeliveryError> {
        let req = client.post(self.endpoint.clone());
        let req = match self.format {
            DestinationFormat::Batch => req.json(&Batch {
                schema: 1,
                stream: &self.sink,
                events,
            }),
            DestinationFormat::SplunkHec => {
                let mut payload = String::new();
                for event in events {
                    let value = json!({"time":event.at,"source":self.sink,"sourcetype":"pilsner:audit","event":event});
                    payload.push_str(&value.to_string());
                    payload.push('\n');
                }
                req.header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(payload)
            }
            DestinationFormat::OtlpHttp => {
                let logs: Vec<_> = events.iter().map(otlp_record).collect();
                req.json(&json!({"resourceLogs":[{
                    "resource":{"attributes":[attribute("service.name","pilsner-enterprise"),attribute("pilsner.stream",&self.sink)]},
                    "scopeLogs":[{"scope":{"name":"pilsner.audit"},"logRecords":logs}]
                }]}))
            }
            DestinationFormat::AzureHttp => {
                let rows: Vec<_> = events
                    .iter()
                    .map(|event| azure_row(event, &self.sink))
                    .collect::<Result<_, _>>()?;
                req.query(&[("api-version", "2023-01-01")]).json(&rows)
            }
        };
        Ok(match &self.bearer_token {
            Some(token) if matches!(self.format, DestinationFormat::SplunkHec) => {
                req.header(reqwest::header::AUTHORIZATION, format!("Splunk {token}"))
            }
            Some(token) => req.bearer_auth(token),
            None => req,
        })
    }

    /// Sends at most one durable page. Duplicate delivery is possible if interrupted after
    /// collector acceptance; the collector should deduplicate by stream and sequence.
    pub async fn deliver(
        &self,
        store: &Store,
        organization: &str,
        limit: u32,
    ) -> Result<Delivery, DeliveryError> {
        self.deliver_scheduled(store, organization, limit, false)
            .await
    }

    pub async fn deliver_scheduled(
        &self,
        store: &Store,
        organization: &str,
        limit: u32,
        respect_backoff: bool,
    ) -> Result<Delivery, DeliveryError> {
        self.validate()?;
        let client = Client::builder()
            .https_only(true)
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| DeliveryError::Configuration)?;
        self.deliver_with_clock(
            &client,
            store,
            organization,
            limit,
            respect_backoff,
            utc_seconds,
        )
        .await
    }

    #[cfg(test)]
    async fn deliver_with(
        &self,
        client: &Client,
        store: &Store,
        organization: &str,
        limit: u32,
    ) -> Result<Delivery, DeliveryError> {
        self.deliver_with_clock(client, store, organization, limit, false, utc_seconds)
            .await
    }

    async fn deliver_with_clock(
        &self,
        client: &Client,
        store: &Store,
        organization: &str,
        limit: u32,
        respect_backoff: bool,
        clock: impl Fn() -> i64,
    ) -> Result<Delivery, DeliveryError> {
        let _lock = store.lock_audit_delivery(organization, &self.sink)?;
        if respect_backoff
            && let Some(at) = store.audit_retry_at(organization, &self.sink)?
            && clock() < at
        {
            return Err(DeliveryError::Deferred(at));
        }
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
            .map(|event| Event::new(event, self.include_identifiers, self.include_pseudonyms))
            .collect::<Vec<_>>();
        let request = self.format_request(client, &events)?;
        store.begin_audit_delivery(
            organization,
            &self.sink,
            page[0].sequence,
            last.sequence,
            clock(),
        )?;
        let response = match request.send().await {
            Ok(response) => response,
            Err(_) => {
                store.mark_audit_failure(
                    organization,
                    &self.sink,
                    AuditFailure {
                        state: "unavailable",
                        http_status: None,
                        retry_after: None,
                    },
                    clock(),
                )?;
                return Err(DeliveryError::Unavailable);
            }
        };
        if !response.status().is_success() {
            let status = response.status();
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<i64>().ok());
            store.mark_audit_failure(
                organization,
                &self.sink,
                AuditFailure {
                    state: "http_error",
                    http_status: Some(status.as_u16()),
                    retry_after,
                },
                clock(),
            )?;
            return Err(DeliveryError::Http(status));
        }
        if matches!(
            self.format,
            DestinationFormat::SplunkHec | DestinationFormat::OtlpHttp
        ) && let Err(error) = verify_ack(response, self.format).await
        {
            store.mark_audit_failure(
                organization,
                &self.sink,
                AuditFailure {
                    state: "invalid_ack",
                    http_status: None,
                    retry_after: None,
                },
                clock(),
            )?;
            return Err(error);
        }
        store.complete_audit_delivery(organization, &self.sink, last.sequence, clock())?;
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

    fn seed_license(store: &Store, signing: &SigningKey, key_id: &str, org: &str, timestamp: i64) {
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
        let signature = signing.sign(&signing_message(Domain::License, key_id, &bytes).unwrap());
        let signed = signed_envelope(key_id, &bytes, &signature.to_bytes()).unwrap();
        store.install_license(org, &signed, timestamp).unwrap();
    }

    #[tokio::test]
    async fn delivery_health_and_backoff_survive_restart_without_skipping_pages() {
        use axum::response::IntoResponse as _;
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("retry.sqlite");
        let signing = SigningKey::from_bytes(&[23; 32]);
        let keys = BTreeMap::from([("test".into(), signing.verifying_key().to_bytes())]);
        let open = || {
            Store::open(
                &db,
                LicenseVerifier::new(keys.clone()).unwrap(),
                PolicyVerifier::new(keys.clone(), None).unwrap(),
            )
            .unwrap()
        };
        let store = open();
        let org = "fixture-org";
        let sink = "fixture-sink";
        store
            .configure_audit_outbox(org, 10, &[sink.into()])
            .unwrap();
        seed_license(&store, &signing, "test", org, 100);
        store
            .set_audit_policy(org, Default::default(), 101)
            .unwrap();

        let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let router = Router::new().route("/", post(
            |State(calls): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
                let mut calls = calls.lock().unwrap();
                calls.push(body);
                match calls.len() {
                    1 => (StatusCode::TOO_MANY_REQUESTS, [("retry-after","30")]).into_response(),
                    2 => StatusCode::BAD_GATEWAY.into_response(),
                    _ => StatusCode::NO_CONTENT.into_response(),
                }
            }
        )).with_state(calls.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let config = Config {
            sink: sink.into(),
            endpoint,
            bearer_token: None,
            include_identifiers: false,
            include_pseudonyms: false,
            format: DestinationFormat::Batch,
        };
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        assert!(matches!(
            config
                .deliver_with_clock(&client, &store, org, 1, true, || 100)
                .await,
            Err(DeliveryError::Http(StatusCode::TOO_MANY_REQUESTS))
        ));
        drop(store);

        let store = open();
        let status = store.audit_delivery_status(org, sink).unwrap();
        assert_eq!(status.pending, 2);
        assert_eq!(status.through, 0);
        let attempt = status.last_attempt.unwrap();
        assert_eq!(attempt.state, "http_error");
        assert_eq!(attempt.http_status, Some(429));
        assert_eq!(attempt.retry_at, Some(130));
        assert!(matches!(
            config
                .deliver_with_clock(&client, &store, org, 1, true, || 129)
                .await,
            Err(DeliveryError::Deferred(130))
        ));
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert!(matches!(
            config
                .deliver_with_clock(&client, &store, org, 1, true, || 130)
                .await,
            Err(DeliveryError::Http(StatusCode::BAD_GATEWAY))
        ));
        let attempt = store
            .audit_delivery_status(org, sink)
            .unwrap()
            .last_attempt
            .unwrap();
        assert_eq!(attempt.consecutive_failures, 2);
        assert_eq!(attempt.retry_at, Some(140));
        assert_eq!(
            config
                .deliver_with_clock(&client, &store, org, 1, true, || 140)
                .await
                .unwrap()
                .through,
            1
        );
        let status = store.audit_delivery_status(org, sink).unwrap();
        assert_eq!((status.through, status.pending), (1, 1));
        let attempt = status.last_attempt.unwrap();
        assert_eq!(attempt.state, "delivered");
        assert_eq!(attempt.last_success_at, Some(140));
        assert_eq!(attempt.consecutive_failures, 0);
        assert_eq!(attempt.retry_at, None);
        // Simulate an interrupted process after persisting its next send.
        store.begin_audit_delivery(org, sink, 2, 2, 141).unwrap();
        drop(store);
        let store = open();
        let status = store.audit_delivery_status(org, sink).unwrap();
        assert_eq!(status.through, 1);
        assert_eq!(status.last_attempt.unwrap().state, "sending");
        assert_eq!(
            config
                .deliver_with_clock(&client, &store, org, 1, true, || 142)
                .await
                .unwrap()
                .through,
            2
        );
        let observed = calls.lock().unwrap();
        assert_eq!(observed.len(), 4);
        assert_eq!(observed[0], observed[1]);
        assert_eq!(observed[1], observed[2]);
        assert_eq!(observed[3]["events"][0]["sequence"], 2);
        server.abort();
    }

    #[tokio::test]
    async fn required_streams_preserve_accepted_events_at_capacity_through_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("audit.sqlite");
        let signing = SigningKey::from_bytes(&[92; 32]);
        let keys = BTreeMap::from([("fixture".to_owned(), signing.verifying_key().to_bytes())]);
        let open = || {
            Store::open(
                &path,
                LicenseVerifier::new(keys.clone()).unwrap(),
                PolicyVerifier::new(keys.clone(), None).unwrap(),
            )
            .unwrap()
        };
        let store = open();
        let org = "protected";
        let sinks = ["fixture-stream".into(), "archive-stream".into()];
        store.configure_audit_outbox(org, 2, &sinks).unwrap();
        seed_license(&store, &signing, "fixture", org, 100);
        seed_license(&store, &signing, "fixture", "other", 101);
        store
            .set_audit_policy(org, Default::default(), 102)
            .unwrap();
        let changed = crate::audit_policy::AuditPolicy {
            retention_days: 1,
            ..Default::default()
        };
        assert!(matches!(
            store.set_audit_policy(org, changed, 104),
            Err(StoreError::AuditCapacity)
        ));
        assert_eq!(store.audit_policy(org).unwrap().retention_days, 90);
        let pruning_time = 200 * 24 * 60 * 60;
        assert_eq!(store.prune_audit(org, pruning_time).unwrap(), 0);
        assert_eq!(store.prune_audit("other", pruning_time).unwrap(), 1);

        let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint: Url = format!("http://{}/audit", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let router = Router::new().route("/audit", post(
            |State(calls): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
                let mut calls = calls.lock().unwrap();
                let result = if calls.is_empty() { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::NO_CONTENT };
                calls.push(body);
                result
            }
        )).with_state(calls.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let config = |sink: &str| Config {
            sink: sink.into(),
            endpoint: endpoint.clone(),
            bearer_token: None,
            include_identifiers: false,
            include_pseudonyms: false,
            format: DestinationFormat::Batch,
        };
        let client = Client::builder().no_proxy().build().unwrap();
        let main = config(&sinks[0]);
        let archive = config(&sinks[1]);
        let other_connection = open();
        let held = other_connection
            .lock_audit_delivery(org, &main.sink)
            .unwrap();
        assert!(matches!(
            main.deliver_with(&client, &store, org, 1).await,
            Err(DeliveryError::Store(StoreError::AuditDeliveryBusy))
        ));
        assert!(calls.lock().unwrap().is_empty());
        drop(held);
        assert!(matches!(
            main.deliver_with(&client, &store, org, 1).await,
            Err(DeliveryError::Http(StatusCode::SERVICE_UNAVAILABLE))
        ));
        drop(store);
        drop(other_connection);

        let store = open();
        assert_eq!(store.audit_outbox(org).unwrap().unwrap().pending, 2);
        assert_eq!(
            main.deliver_with(&client, &store, org, 1)
                .await
                .unwrap()
                .through,
            1
        );
        assert_eq!(
            main.deliver_with(&client, &store, org, 1)
                .await
                .unwrap()
                .through,
            3
        );
        assert_eq!(store.prune_audit(org, pruning_time).unwrap(), 0);
        assert!(matches!(
            store.set_audit_policy(org, changed, 104),
            Err(StoreError::AuditCapacity)
        ));
        assert_eq!(
            archive
                .deliver_with(&client, &store, org, 1)
                .await
                .unwrap()
                .through,
            1
        );
        assert_eq!(store.prune_audit(org, pruning_time).unwrap(), 1);
        store.set_audit_policy(org, changed, 104).unwrap();
        assert_eq!(store.audit_outbox(org).unwrap().unwrap().pending, 2);
        assert_eq!(
            archive
                .deliver_with(&client, &store, org, 1)
                .await
                .unwrap()
                .through,
            3
        );
        assert_eq!(
            main.deliver_with(&client, &store, org, 1)
                .await
                .unwrap()
                .through,
            4
        );
        assert_eq!(
            archive
                .deliver_with(&client, &store, org, 1)
                .await
                .unwrap()
                .through,
            4
        );
        assert_eq!(store.audit_outbox(org).unwrap().unwrap().pending, 0);
        assert_eq!(store.prune_audit(org, pruning_time).unwrap(), 2);
        let calls = calls.lock().unwrap();
        assert_eq!(calls[0], calls[1]);
        let sequences = calls
            .iter()
            .map(|page| page["events"][0]["sequence"].as_i64().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(sequences, [1, 1, 3, 1, 3, 4, 4]);
        server.abort();
    }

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
            seed_license(&store, &signing, "fixture", org, timestamp);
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
            include_pseudonyms: false,
            format: DestinationFormat::Batch,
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

    #[tokio::test]
    async fn vendor_payloads_and_partial_acknowledgments_are_checked_locally() {
        use axum::http::{HeaderMap, Uri};
        let workspace = tempfile::tempdir().unwrap();
        let signing = SigningKey::from_bytes(&[44; 32]);
        let keys = BTreeMap::from([("fixture".to_owned(), signing.verifying_key().to_bytes())]);
        let store = Store::open(
            workspace.path().join("audit.sqlite"),
            LicenseVerifier::new(keys.clone()).unwrap(),
            PolicyVerifier::new(keys, None).unwrap(),
        )
        .unwrap();
        seed_license(&store, &signing, "fixture", "confidential-org", 100);

        let attempts = Arc::new(Mutex::new(BTreeMap::<String, usize>::new()));
        let route = |State(attempts): State<Arc<Mutex<BTreeMap<String, usize>>>>,
                     uri: Uri,
                     headers: HeaderMap,
                     body: String| async move {
            assert!(!body.contains("confidential-org"));
            let mut attempts = attempts.lock().unwrap();
            let count = attempts.entry(uri.path().into()).or_default();
            *count += 1;
            match uri.path() {
                "/services/collector/event" => {
                    assert_eq!(headers["authorization"], "Splunk fixture-token");
                    let event: Value = serde_json::from_str(body.trim()).unwrap();
                    assert_eq!(event["sourcetype"], "pilsner:audit");
                    assert_eq!(event["event"]["sequence"], 1);
                    Json(json!({"code":if *count == 1 { 5 } else { 0 }}))
                }
                "/v1/logs" => {
                    assert_eq!(headers["authorization"], "Bearer fixture-token");
                    let message: Value = serde_json::from_str(&body).unwrap();
                    let log = &message["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0];
                    assert_eq!(log["body"]["stringValue"], "license_installed");
                    assert_eq!(log["timeUnixNano"], "100000000000");
                    assert_eq!(log["attributes"][0]["value"]["intValue"], "1");
                    if *count == 1 {
                        Json(json!({"partialSuccess":{"rejectedLogRecords":"1"}}))
                    } else {
                        Json(json!({}))
                    }
                }
                "/dataCollectionRules/example/streams/Custom-Pilsner" => {
                    assert_eq!(uri.query(), Some("api-version=2023-01-01"));
                    assert_eq!(headers["authorization"], "Bearer fixture-token");
                    let rows: Value = serde_json::from_str(&body).unwrap();
                    assert_eq!(rows[0]["TimeGenerated"], "1970-01-01T00:01:40Z");
                    assert_eq!(rows[0]["PilsnerSequence"], 1);
                    Json(json!({}))
                }
                _ => panic!("unexpected collector URL"),
            }
        };
        let router = Router::new().fallback(post(route)).with_state(attempts);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let worker = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let client = Client::builder().no_proxy().build().unwrap();
        for (sink, format, path) in [
            (
                "splunk",
                DestinationFormat::SplunkHec,
                "/services/collector/event",
            ),
            ("otlp", DestinationFormat::OtlpHttp, "/v1/logs"),
            (
                "azure",
                DestinationFormat::AzureHttp,
                "/dataCollectionRules/example/streams/Custom-Pilsner",
            ),
        ] {
            let config = Config {
                sink: sink.into(),
                endpoint: format!("{origin}{path}").parse().unwrap(),
                bearer_token: Some("fixture-token".into()),
                include_identifiers: false,
                include_pseudonyms: false,
                format,
            };
            if !matches!(format, DestinationFormat::AzureHttp) {
                assert!(matches!(
                    config
                        .deliver_with(&client, &store, "confidential-org", 100)
                        .await,
                    Err(DeliveryError::Partial)
                ));
                assert_eq!(store.audit_checkpoint("confidential-org", sink).unwrap(), 0);
            }
            assert_eq!(
                config
                    .deliver_with(&client, &store, "confidential-org", 100)
                    .await
                    .unwrap()
                    .through,
                1
            );
            assert_eq!(store.audit_checkpoint("confidential-org", sink).unwrap(), 1);
        }
        worker.abort();
    }
}
