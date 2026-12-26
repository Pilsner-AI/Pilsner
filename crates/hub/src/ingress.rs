use crate::{
    http::{AppState, background},
    model::{self, Event},
    replies::ReplyTarget,
    store::{Fault, now_ms},
};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use ed25519_dalek::{Signature, VerifyingKey};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Clone, Default)]
pub struct NativeIngress {
    slack: Option<Endpoint<Vec<u8>>>,
    linear: Option<Endpoint<Vec<u8>>>,
    discord: Option<Endpoint<VerifyingKey>>,
    slack_attachment_auth: Option<reqwest::header::HeaderValue>,
}

#[derive(Clone)]
struct Endpoint<T> {
    org: String,
    connection: String,
    key: T,
}

impl<T> Endpoint<T> {
    fn matches(&self, org: &str, connection: &str) -> bool {
        self.org == org && self.connection == connection
    }
}

impl NativeIngress {
    pub fn from_env() -> anyhow::Result<Self> {
        Ok(Self {
            slack: endpoint("SLACK", "SIGNING_SECRET", secret)?,
            linear: endpoint("LINEAR", "SIGNING_SECRET", secret)?,
            discord: endpoint("DISCORD", "PUBLIC_KEY", |key| {
                Ok(VerifyingKey::from_bytes(&parse_hex(&key).ok_or_else(
                    || anyhow::anyhow!("invalid Discord public key"),
                )?)?)
            })?,
            slack_attachment_auth: setting("PILSNER_HUB_SLACK_ATTACHMENT_TOKEN")?
                .map(attachment_auth)
                .transpose()?,
        })
    }

    #[cfg(test)]
    pub(crate) fn attachment_fixture(org: &str, key: VerifyingKey, slack_key: &[u8]) -> Self {
        Self {
            slack: Some(Endpoint {
                org: org.into(),
                connection: "slack".into(),
                key: slack_key.to_vec(),
            }),
            slack_attachment_auth: Some(
                attachment_auth("synthetic-test-slack-token".into()).unwrap(),
            ),
            discord: Some(Endpoint {
                org: org.into(),
                connection: "discord".into(),
                key,
            }),
            ..Self::default()
        }
    }

    pub(crate) fn has_connection(&self, org: &str, provider: &str, connection: &str) -> bool {
        match provider {
            "slack" => self
                .slack
                .as_ref()
                .is_some_and(|ep| ep.matches(org, connection)),
            "linear" => self
                .linear
                .as_ref()
                .is_some_and(|ep| ep.matches(org, connection)),
            "discord" => self
                .discord
                .as_ref()
                .is_some_and(|ep| ep.matches(org, connection)),
            _ => false,
        }
    }

    pub(crate) fn attachment_auth(
        &self,
        org: &str,
        provider: &str,
        connection: &str,
    ) -> Option<Option<reqwest::header::HeaderValue>> {
        if !self.has_connection(org, provider, connection) {
            return None;
        }
        match provider {
            "discord" => Some(None),
            "slack" => self.slack_attachment_auth.clone().map(Some),
            _ => None,
        }
    }

    pub(crate) fn route(self, router: Router<AppState>) -> Router<AppState> {
        router
            .route("/integrations/slack/events", post(slack))
            .route("/integrations/linear/events", post(linear))
            .route("/integrations/discord/interactions", post(discord))
            .layer(Extension(self))
    }
}

fn attachment_auth(token: String) -> anyhow::Result<reqwest::header::HeaderValue> {
    anyhow::ensure!(
        token.len() >= 24 && token.len() <= 1024 && token.bytes().all(|b| b.is_ascii_graphic()),
        "invalid Slack attachment token"
    );
    let mut header = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| anyhow::anyhow!("invalid Slack attachment token"))?;
    header.set_sensitive(true);
    Ok(header)
}

fn endpoint<T>(
    provider: &str,
    key_name: &str,
    parse: impl FnOnce(String) -> anyhow::Result<T>,
) -> anyhow::Result<Option<Endpoint<T>>> {
    let prefix = format!("PILSNER_HUB_{provider}");
    let org = setting(&format!("{prefix}_ORG"))?;
    let key = setting(&format!("{prefix}_{key_name}"))?;
    match (org, key) {
        (None, None) => Ok(None),
        (Some(org), Some(key)) => {
            let connection = setting(&format!("{prefix}_CONNECTION"))?
                .unwrap_or_else(|| provider.to_ascii_lowercase());
            anyhow::ensure!(
                model::valid_slug(&org) && model::valid_slug(&connection),
                "invalid {provider} organization or connection slug"
            );
            Ok(Some(Endpoint {
                org,
                connection,
                key: parse(key)?,
            }))
        }
        _ => anyhow::bail!("configure both {prefix}_ORG and {prefix}_{key_name}"),
    }
}

fn setting(name: &str) -> anyhow::Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => anyhow::bail!("{name} is not valid UTF-8"),
    }
}

fn secret(value: String) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(
        (24..=1024).contains(&value.len()),
        "signing secrets must be 24 to 1024 bytes"
    );
    Ok(value.into_bytes())
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, Fault> {
    headers
        .get(name)
        .and_then(|s| s.to_str().ok())
        .ok_or(Fault::Unauthorized)
}

fn verify_hmac(key: &[u8], bytes: &[&[u8]], signature: &[u8]) -> Result<(), Fault> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| Fault::Internal)?;
    for part in bytes {
        mac.update(part);
    }
    mac.verify_slice(signature).map_err(|_| Fault::Unauthorized)
}

fn recent_ms(timestamp_ms: i64) -> Result<(), Fault> {
    (now_ms().abs_diff(timestamp_ms) <= 5 * 60 * 1000)
        .then_some(())
        .ok_or(Fault::Unauthorized)
}

fn recent_seconds(timestamp: &str) -> Result<(), Fault> {
    let ms: i64 = timestamp
        .parse::<i64>()
        .ok()
        .and_then(|t| t.checked_mul(1000))
        .ok_or(Fault::Unauthorized)?;
    recent_ms(ms)
}

pub(crate) fn parse_hex<const N: usize>(hex: &str) -> Option<[u8; N]> {
    if hex.len() != N * 2 || !hex.is_ascii() {
        return None;
    }
    let mut result = [0; N];
    for (i, byte) in result.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(result)
}

fn payload(body: &Bytes) -> Result<Value, Fault> {
    serde_json::from_slice(body)
        .map_err(|_| Fault::Invalid("invalid provider event payload".into()))
}

fn str_at<'a>(json: &'a Value, path: &str) -> Option<&'a str> {
    json.pointer(path)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn event(
    source: &str,
    connection: String,
    actor: Option<&str>,
    resource: Option<&str>,
    channel: Option<&str>,
    body: Option<&str>,
    context: Value,
) -> Event {
    Event {
        source: source.into(),
        connection: Some(connection),
        actor: actor.map(str::to_owned),
        github_association: None,
        resource: resource.map(str::to_owned),
        channel: channel.map(str::to_owned),
        label: None,
        labels: Default::default(),
        body: body.unwrap_or_default().into(),
        inputs: Default::default(),
        context: Some(context),
    }
}

fn ignored() -> Response {
    (StatusCode::ACCEPTED, Json(json!({"ignored":true}))).into_response()
}

async fn slack(
    State(s): State<AppState>,
    Extension(config): Extension<NativeIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Fault> {
    background(move || {
        let cfg = config.slack.ok_or(Fault::NotFound)?;
        let timestamp = header(&headers, "x-slack-request-timestamp")?;
        recent_seconds(timestamp)?;
        let signature: [u8; 32] = header(&headers, "x-slack-signature")?
            .strip_prefix("v0=")
            .and_then(parse_hex)
            .ok_or(Fault::Unauthorized)?;
        verify_hmac(
            &cfg.key,
            &[b"v0:", timestamp.as_bytes(), b":", &body],
            &signature,
        )?;
        let raw = payload(&body)?;
        if raw["type"] == "url_verification" {
            let challenge = str_at(&raw, "/challenge")
                .ok_or_else(|| Fault::Invalid("missing Slack verification challenge".into()))?;
            return Ok(Json(json!({"challenge":challenge})).into_response());
        }
        if raw["type"] != "event_callback"
            || raw["event"]["type"] != "app_mention"
            || !raw["event"]["bot_id"].is_null()
        {
            return Ok(ignored());
        }
        let delivery = str_at(&raw, "/event_id")
            .ok_or_else(|| Fault::Invalid("missing Slack event identifier".into()))?;
        let event = event(
            "slack.mention",
            cfg.connection,
            str_at(&raw, "/event/user"),
            str_at(&raw, "/team_id"),
            str_at(&raw, "/event/channel"),
            str_at(&raw, "/event/text"),
            json!({"slack":{"ts":raw["event"]["ts"],"thread_ts":raw["event"]["thread_ts"]}}),
        );
        let target = (|| {
            let channel = event.channel.as_deref()?;
            let thread = if raw["event"]["thread_ts"].is_null() {
                str_at(&raw, "/event/ts")?
            } else {
                str_at(&raw, "/event/thread_ts")?
            };
            ReplyTarget::slack(channel, thread)
        })();
        let attachments = if config.slack_attachment_auth.is_some() {
            crate::attachments::slack(&raw)
        } else {
            Vec::new()
        };
        s.store.ingest_signed_with_attachments(
            &cfg.org,
            delivery,
            &signature,
            event,
            target,
            attachments,
        )?;
        Ok(StatusCode::OK.into_response())
    })
    .await
}

async fn linear(
    State(s): State<AppState>,
    Extension(config): Extension<NativeIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Fault> {
    background(move || {
        let cfg = config.linear.ok_or(Fault::NotFound)?;
        let signature: [u8; 32] =
            parse_hex(header(&headers, "linear-signature")?).ok_or(Fault::Unauthorized)?;
        verify_hmac(&cfg.key, &[&body], &signature)?;
        let raw = payload(&body)?;
        recent_ms(
            raw["webhookTimestamp"]
                .as_i64()
                .ok_or(Fault::Unauthorized)?,
        )?;
        let delivery = header(&headers, "linear-delivery")
            .ok()
            .map(str::to_owned)
            .unwrap_or_else(|| base16ct::lower::encode_string(&Sha256::digest(&body)));
        if raw["type"] == "Comment"
            && (raw["actor"]["type"] == "application"
                || str_at(&raw, "/data/body").is_some_and(crate::replies::is_completion))
        {
            return Ok(ignored());
        }
        let create = raw["action"] == "create";
        let update = raw["action"] == "update";
        let is_issue = raw["type"] == "Issue";
        let previous = &raw["updatedFrom"];
        let mut sources = Vec::new();
        if create && raw["type"] == "Comment" {
            sources.push("linear.comment_created");
        }
        if is_issue
            && raw["data"]["assigneeId"].is_string()
            && (create || (update && previous.get("assigneeId").is_some()))
        {
            sources.push("linear.issue_assigned");
        }
        if is_issue
            && (create
                || (update
                    && ["teamId", "projectId", "stateId"]
                        .iter()
                        .any(|key| previous.get(*key).is_some())))
        {
            sources.push("linear.issue_entered_scope");
        }
        if sources.is_empty() {
            return Ok(ignored());
        }
        for source in sources {
            let event = event(
                source,
                cfg.connection.clone(),
                str_at(&raw, "/actor/id").or_else(|| str_at(&raw, "/data/userId")),
                str_at(&raw, "/data/projectId")
                    .or_else(|| str_at(&raw, "/data/issue/projectId"))
                    .or_else(|| str_at(&raw, "/data/teamId"))
                    .or_else(|| str_at(&raw, "/data/issue/teamId")),
                None,
                str_at(&raw, "/data/body").or_else(|| str_at(&raw, "/data/title")),
                json!({"linear":{"id":raw["data"]["id"],"issue_id":raw["data"]["issueId"],
                "assignee_id":raw["data"]["assigneeId"],"url":raw["url"]}}),
            );
            let target = if is_issue {
                str_at(&raw, "/data/id").and_then(|issue| ReplyTarget::linear(issue, None))
            } else {
                (|| {
                    let issue =
                        str_at(&raw, "/data/issueId").or_else(|| str_at(&raw, "/data/issue/id"))?;
                    let parent =
                        str_at(&raw, "/data/parentId").or_else(|| str_at(&raw, "/data/id"))?;
                    ReplyTarget::linear(issue, Some(parent))
                })()
            };
            let fingerprint = [signature.as_slice(), source.as_bytes()].concat();
            s.store
                .ingest_signed_with_reply(&cfg.org, &delivery, &fingerprint, event, target)?;
        }
        Ok(StatusCode::OK.into_response())
    })
    .await
}

async fn discord(
    State(s): State<AppState>,
    Extension(config): Extension<NativeIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Fault> {
    background(move || {
        let cfg = config.discord.ok_or(Fault::NotFound)?;
        let timestamp = header(&headers, "x-signature-timestamp")?;
        recent_seconds(timestamp)?;
        let signature =
            parse_hex(header(&headers, "x-signature-ed25519")?).ok_or(Fault::Unauthorized)?;
        let message = [timestamp.as_bytes(), &body].concat();
        cfg.key
            .verify_strict(&message, &Signature::from_bytes(&signature))
            .map_err(|_| Fault::Unauthorized)?;
        let raw = payload(&body)?;
        if raw["type"] == 1 {
            return Ok(Json(json!({"type":1})).into_response());
        }
        if raw["type"] != 2 || raw["data"]["name"] != "pilsner" {
            return Ok(Json(
                json!({"type":4,"data":{"content":"Unsupported Pilsner command","flags":64}}),
            )
            .into_response());
        }
        let id = str_at(&raw, "/id")
            .ok_or_else(|| Fault::Invalid("missing Discord interaction identifier".into()))?;
        let prompt = raw["data"]["options"]
            .as_array()
            .and_then(|opts| opts.iter().find(|option| option["name"] == "prompt"))
            .and_then(|option| str_at(option, "/value"));
        let event = event(
            "discord.mention",
            cfg.connection,
            str_at(&raw, "/member/user/id").or_else(|| str_at(&raw, "/user/id")),
            str_at(&raw, "/guild_id"),
            str_at(&raw, "/channel_id"),
            prompt,
            json!({"discord":{"interaction_id":id}}),
        );
        // Do not save the interaction token or turn a private command in a root
        // channel into a public message. Thread replies use the operator's bot.
        let target = if matches!(raw["channel"]["type"].as_u64(), Some(10..=12)) {
            str_at(&raw, "/channel_id")
                .filter(|channel| str_at(&raw, "/channel/id") == Some(*channel))
                .and_then(ReplyTarget::discord)
        } else {
            None
        };
        let receipt = s.store.ingest_signed_with_attachments(
            &cfg.org,
            id,
            &signature,
            event,
            target,
            crate::attachments::discord(&raw),
        )?;
        let content = if receipt.run_ids.is_empty() {
            "No Pilsner trigger matched."
        } else {
            "Pilsner run queued."
        };
        Ok(Json(json!({"type":4,"data":{"content":content,"flags":64}})).into_response())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{http::router_with_integrations, store::Store};
    use axum::{body::Body, http::Request};
    use ed25519_dalek::{Signer, SigningKey};
    use tower::ServiceExt;

    const KEY: &[u8] = b"synthetic-test-key-for-ingress-only";

    fn mac(parts: &[&[u8]]) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(KEY).unwrap();
        for part in parts {
            mac.update(part);
        }
        hex(mac.finalize().into_bytes())
    }

    fn hex(bytes: impl AsRef<[u8]>) -> String {
        bytes
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    async fn send(app: &Router, path: &str, body: String, headers: &[(&str, &str)]) -> StatusCode {
        let mut request = Request::post(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        app.clone()
            .oneshot(request.body(Body::from(body)).unwrap())
            .await
            .unwrap()
            .status()
    }

    #[test]
    fn verifies_rfc_4231_hmac_sha256() {
        // RFC 4231 test case 1; split the input as in the ingress verifier.
        let key = [0x0b; 20];
        let signature =
            parse_hex::<32>("b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7")
                .unwrap();
        assert!(verify_hmac(&key, &[b"Hi ", b"There"], &signature).is_ok());
        assert!(matches!(
            verify_hmac(&key, &[b"Hi ", b"there"], &signature),
            Err(Fault::Unauthorized)
        ));
        assert!(matches!(
            verify_hmac(&key, &[b"Hi There"], &signature[..31]),
            Err(Fault::Unauthorized)
        ));
    }

    #[tokio::test]
    async fn signed_provider_events_are_authenticated_mapped_and_deduplicated() {
        let fixture = tempfile::tempdir().unwrap();
        let store = Store::open(
            &fixture.path().join("hub.sqlite"),
            "synthetic-bootstrap-token-long",
        )
        .unwrap();
        store.create_org("demo", "Demo").unwrap();
        let trigger = "name: check\non:\n  slack.mention: { filters: { from_users: [alice], workspace: synthetic-team } }\n  linear.issue_assigned: { filters: { from_users: [alice], project: synthetic-project } }\n  linear.issue_entered_scope: { filters: { project: synthetic-project } }\n  discord.mention: { filters: { from_users: [alice], guild: synthetic-guild } }\nrun:\n  target: { workspace: synthetic }\n  agent: { provider: fixture }\n  prompt: test\n  reply: true\n";
        store
            .save_trigger("demo", "check", trigger, Some(0))
            .unwrap();
        let secret = |connection: &str| {
            Some(Endpoint {
                org: "demo".into(),
                connection: connection.into(),
                key: KEY.to_vec(),
            })
        };
        let signing = SigningKey::from_bytes(&[37; 32]);
        let app = router_with_integrations(
            AppState {
                store: store.clone(),
                integration: None,
            },
            NativeIngress {
                slack_attachment_auth: None,
                slack: secret("slack"),
                linear: secret("linear"),
                discord: Some(Endpoint {
                    org: "demo".into(),
                    connection: "discord".into(),
                    key: signing.verifying_key(),
                }),
            },
        );
        let key = store
            .issue_key("demo", vec!["configure".into()])
            .unwrap()
            .token;
        let auth = format!("Bearer {key}");
        let explicit = trigger
            .replace("slack.mention: {", "slack.mention: { connection: slack,")
            .replace(
                "linear.issue_assigned: {",
                "linear.issue_assigned: { connection: linear,",
            )
            .replace(
                "discord.mention: {",
                "discord.mention: { connection: discord,",
            );
        assert_eq!(
            send(
                &app,
                "/api/v1/triggers/validate",
                json!({"yaml":explicit}).to_string(),
                &[
                    ("authorization", &auth),
                    ("content-type", "application/json")
                ],
            )
            .await,
            StatusCode::OK
        );
        let secs = (now_ms() / 1000).to_string();
        let raw = json!({"type":"event_callback","team_id":"synthetic-team","event_id":"fixture-slack",
            "event":{"type":"app_mention","text":"fixture","channel":"fixture-channel","user":"alice","ts":"1234567890.123456","thread_ts":"1234567880.123456"}}).to_string();
        let slack_sig = format!(
            "v0={}",
            mac(&[b"v0:", secs.as_bytes(), b":", raw.as_bytes()])
        );
        let slack_headers = [
            ("x-slack-request-timestamp", secs.as_str()),
            ("x-slack-signature", slack_sig.as_str()),
        ];
        assert_eq!(
            send(
                &app,
                "/integrations/slack/events",
                format!("{raw} "),
                &slack_headers
            )
            .await,
            StatusCode::UNAUTHORIZED
        );
        for _ in 0..2 {
            assert_eq!(
                send(
                    &app,
                    "/integrations/slack/events",
                    raw.clone(),
                    &slack_headers
                )
                .await,
                StatusCode::OK
            );
        }

        let raw = json!({"type":"Issue","action":"update","webhookTimestamp":now_ms(),
            "data":{"id":"e41ace55-723f-4caa-a02b-3f3519b4e0c8","assigneeId":"synthetic-user","projectId":"synthetic-project","title":"fixture"},
            "updatedFrom":{"assigneeId":null,"stateId":"synthetic-state"},"actor":{"id":"alice"}}).to_string();
        let linear_sig = mac(&[raw.as_bytes()]);
        assert_eq!(
            send(
                &app,
                "/integrations/linear/events",
                raw.clone(),
                &[
                    ("linear-signature", &linear_sig),
                    ("linear-delivery", "fixture-linear")
                ]
            )
            .await,
            StatusCode::OK
        );

        let raw = json!({"type":2,"id":"fixture-discord","guild_id":"synthetic-guild",
            "member":{"user":{"id":"alice"}},"token":"synthetic-ignored-token",
            "data":{"name":"pilsner","options":[{"name":"prompt","value":"fixture"}]}})
        .to_string();
        let sig = signing.sign(&[secs.as_bytes(), raw.as_bytes()].concat());
        let discord_sig = hex(sig.to_bytes());
        let discord_headers = [
            ("x-signature-timestamp", secs.as_str()),
            ("x-signature-ed25519", discord_sig.as_str()),
        ];
        assert_eq!(
            send(
                &app,
                "/integrations/discord/interactions",
                raw,
                &discord_headers
            )
            .await,
            StatusCode::OK
        );

        let activity = store.activity("demo", 10, 0, None).unwrap();
        let mut sources: Vec<_> = activity
            .runs
            .into_iter()
            .map(|run| {
                let source = run["source"].as_str().unwrap();
                if source == "discord.mention" {
                    assert!(run["reply_state"].is_null());
                } else {
                    assert_eq!(run["reply_state"], "waiting", "{source}");
                }
                source.to_owned()
            })
            .collect();
        sources.sort();
        assert_eq!(
            sources,
            [
                "discord.mention",
                "linear.issue_assigned",
                "linear.issue_entered_scope",
                "slack.mention"
            ]
        );
    }

    #[test]
    fn signed_timestamp_must_be_recent() {
        assert!(recent_ms(now_ms()).is_ok());
        assert!(recent_ms(now_ms() - 310_000).is_err());
        assert!(recent_ms(now_ms() + 310_000).is_err());
        assert!(recent_seconds("9223372036854775807").is_err());
    }
}
