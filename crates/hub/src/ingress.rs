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

mod messenger;

#[derive(Clone, Default)]
pub struct NativeIngress {
    messenger: messenger::Config,
    slack: Option<Endpoint<Vec<u8>>>,
    linear: Option<Endpoint<Vec<u8>>>,
    discord: Option<Endpoint<VerifyingKey>>,
    slack_attachment_auth: Option<reqwest::header::HeaderValue>,
    slack_bot_user: Option<String>,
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
            messenger: messenger::Config::from_env()?,
            slack: endpoint("SLACK", "SIGNING_SECRET", secret)?,
            linear: endpoint("LINEAR", "SIGNING_SECRET", secret)?,
            discord: endpoint("DISCORD", "PUBLIC_KEY", |key| {
                Ok(VerifyingKey::from_bytes(&parse_hex(&key).ok_or_else(
                    || anyhow::anyhow!("invalid Discord public key"),
                )?)?)
            })?,
            slack_bot_user: setting("PILSNER_HUB_SLACK_BOT_USER_ID")?
                .map(|id| {
                    anyhow::ensure!(chat_id(&id), "invalid Slack bot user ID");
                    Ok::<_, anyhow::Error>(id)
                })
                .transpose()?,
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
            _ => self.messenger.has_connection(org, provider, connection),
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
        messenger::routes(router)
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
        linear_scope: None,
        chat: None,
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

fn chat_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn discord_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit())
}

// Based on the signed workspace/guild, channel, and root-thread identities
// in Paseo Hub's Slack and Discord provider.ts (FSL-1.1-ALv2).
fn chat(
    org: &str,
    connection: &str,
    service: &str,
    account: &str,
    channel: &str,
    thread: &str,
    parent: Option<&str>,
) -> model::ChatConversation {
    let mut hash = Sha256::new();
    hash.update(b"pilsner.hub.chat.v1\0");
    for part in [org, connection, service, account, channel, thread] {
        hash.update(part.as_bytes());
        hash.update(b"\0");
    }
    model::ChatConversation {
        key: base16ct::lower::encode_string(&hash.finalize()),
        parent_channel: parent.map(str::to_owned),
    }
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
            || !raw["event"]["bot_profile"].is_null()
            || raw["event"]["subtype"] == "bot_message"
        {
            return Ok(ignored());
        }
        let delivery = str_at(&raw, "/event_id")
            .ok_or_else(|| Fault::Invalid("missing Slack event identifier".into()))?;
        let user = str_at(&raw, "/event/user");
        let mut prompt = str_at(&raw, "/event/text");
        let invocation;
        if let Some(bot) = &config.slack_bot_user {
            if user == Some(bot.as_str()) {
                return Ok(ignored());
            }
            let tag = format!("<@{bot}>");
            let Some((_, rest)) = prompt.and_then(|text| text.split_once(&tag)) else {
                return Ok(ignored());
            };
            invocation = rest.trim_start();
            prompt = Some(invocation);
        }
        let mut event = event(
            "slack.mention",
            cfg.connection.clone(),
            user,
            str_at(&raw, "/team_id"),
            str_at(&raw, "/event/channel"),
            prompt,
            json!({"slack":{"ts":raw["event"]["ts"],"thread_ts":raw["event"]["thread_ts"]}}),
        );
        let channel = event.channel.as_deref();
        let thread = if raw["event"]["thread_ts"].is_null() {
            str_at(&raw, "/event/ts")
        } else {
            str_at(&raw, "/event/thread_ts")
        };
        let target = channel
            .zip(thread)
            .and_then(|(channel, thread)| ReplyTarget::slack(channel, thread));
        if target.is_some()
            && let Some((team, (channel, thread))) = event
                .resource
                .as_deref()
                .filter(|team| chat_id(team))
                .zip(channel.zip(thread))
        {
            event.chat = Some(chat(
                &cfg.org,
                &cfg.connection,
                "slack",
                team,
                channel,
                thread,
                None,
            ));
        }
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
        let item = &raw["data"];
        let (scope, candidates) = if is_issue && (create || update) {
            let Some(after) = model::linear::Issue::read(item) else {
                return Ok(ignored());
            };
            let before = if update {
                let Some(before) = after.earlier(&raw["updatedFrom"]) else {
                    return Ok(ignored());
                };
                Some(before)
            } else {
                None
            };
            // Only these fields can change whether an issue matches a scope.
            let patch = &raw["updatedFrom"];
            let mut candidates = Vec::new();
            if before
                .as_ref()
                .is_some_and(|before| after.reassigned(before))
            {
                candidates.push("linear.issue_assigned");
            }
            if create
                || ["projectId", "stateId", "assigneeId", "labelIds"]
                    .iter()
                    .any(|key| patch.get(*key).is_some())
            {
                candidates.push("linear.issue_entered_scope");
            }
            (Some(model::linear::Scope { after, before }), candidates)
        } else if create && raw["type"] == "Comment" {
            let scope =
                model::linear::Issue::read(&item["issue"]).map(|after| model::linear::Scope {
                    after,
                    before: None,
                });
            (scope, vec!["linear.comment_created"])
        } else {
            return Ok(ignored());
        };
        let events: Vec<_> = candidates
            .into_iter()
            .map(|source| {
                let mut event = event(
                    source,
                    cfg.connection.clone(),
                    str_at(&raw, "/actor/id")
                        .or_else(|| str_at(&raw, "/data/user/id"))
                        .or_else(|| str_at(&raw, "/data/userId")),
                    scope
                        .as_ref()
                        .and_then(|scope| scope.after.project.as_deref())
                        .or_else(|| str_at(&raw, "/data/projectId"))
                        .or_else(|| str_at(&raw, "/data/issue/projectId"))
                        .or_else(|| str_at(&raw, "/data/teamId"))
                        .or_else(|| str_at(&raw, "/data/issue/teamId")),
                    None,
                    str_at(&raw, "/data/body").or_else(|| str_at(&raw, "/data/title")),
                    json!({"linear":{"id":raw["data"]["id"],"issue_id":raw["data"]["issueId"],
                "assignee_id":raw["data"]["assigneeId"],"url":raw["url"]}}),
                );
                event.linear_scope = scope.clone();
                event
            })
            .collect();
        if events.is_empty() {
            return Ok(ignored());
        }
        let target = if is_issue {
            str_at(&raw, "/data/id").and_then(|issue| ReplyTarget::linear(issue, None))
        } else {
            (|| {
                let issue =
                    str_at(&raw, "/data/issueId").or_else(|| str_at(&raw, "/data/issue/id"))?;
                let parent = str_at(&raw, "/data/parentId").or_else(|| str_at(&raw, "/data/id"))?;
                ReplyTarget::linear(issue, Some(parent))
            })()
        };
        s.store
            .ingest_signed_linear(&cfg.org, &delivery, &signature, events, target)?;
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
        if raw["member"]["user"]["bot"] == true || raw["user"]["bot"] == true {
            return Ok(Json(
                json!({"type":4,"data":{"content":"No Pilsner trigger matched.","flags":64}}),
            )
            .into_response());
        }
        let id = str_at(&raw, "/id")
            .ok_or_else(|| Fault::Invalid("missing Discord interaction identifier".into()))?;
        let prompt = raw["data"]["options"]
            .as_array()
            .and_then(|opts| opts.iter().find(|option| option["name"] == "prompt"))
            .and_then(|option| str_at(option, "/value"));
        let mut event = event(
            "discord.mention",
            cfg.connection.clone(),
            str_at(&raw, "/member/user/id").or_else(|| str_at(&raw, "/user/id")),
            str_at(&raw, "/guild_id"),
            str_at(&raw, "/channel_id"),
            prompt,
            json!({"discord":{"interaction_id":id}}),
        );
        // Do not save the interaction token or turn a private command in a root
        // channel into a public message. Thread replies use the operator's bot.
        let thread = if matches!(raw["channel"]["type"].as_u64(), Some(10..=12)) {
            str_at(&raw, "/channel_id")
                .filter(|channel| str_at(&raw, "/channel/id") == Some(*channel))
                .filter(|channel| discord_id(channel))
        } else {
            None
        };
        if let Some((guild, thread)) = event
            .resource
            .as_deref()
            .filter(|guild| discord_id(guild))
            .zip(thread)
        {
            let parent = str_at(&raw, "/channel/parent_id").filter(|parent| discord_id(parent));
            let channel = parent.unwrap_or(thread);
            event.chat = Some(chat(
                &cfg.org,
                &cfg.connection,
                "discord",
                guild,
                channel,
                thread,
                parent,
            ));
        }
        let target = thread.and_then(ReplyTarget::discord);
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
        let trigger = "name: check\non:\n  slack.mention: { filters: { from_users: [alice], workspace: synthetic-team } }\n  linear.issue_assigned: { filters: { from_users: [alice], project: synthetic-project } }\n  linear.issue_entered_scope: { filters: { project: synthetic-project, states: [synthetic-new-state] } }\n  discord.mention: { filters: { from_users: [alice], guild: synthetic-guild } }\nrun:\n  target: { workspace: synthetic }\n  agent: { provider: fixture }\n  prompt: test\n  reply: true\n";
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
                slack: secret("slack"),
                linear: secret("linear"),
                discord: Some(Endpoint {
                    org: "demo".into(),
                    connection: "discord".into(),
                    key: signing.verifying_key(),
                }),
                ..NativeIngress::default()
            },
        );
        let key = store
            .issue_key("demo", vec!["configure".into()])
            .unwrap()
            .token;
        let auth = format!("Bearer {key}");
        let worker = store
            .enroll("demo", "catalog", ["synthetic".into()].into())
            .unwrap();
        let catalog = serde_json::from_value(json!([{"workspace":"synthetic",
            "providers":[{"id":"fixture","modes":[],"models":{}}]}]))
        .unwrap();
        store
            .publish_launch_catalog(&worker.id, &worker.token, catalog, now_ms())
            .unwrap();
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
            "data":{"id":"e41ace55-723f-4caa-a02b-3f3519b4e0c8","assigneeId":"synthetic-user","projectId":"synthetic-project","stateId":"synthetic-new-state","title":"fixture"},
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

    #[tokio::test]
    async fn linear_scope_edges_and_assignment_retries_use_durable_signed_receipts() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("linear.sqlite");
        let open = || Store::open(&path, "synthetic-linear-scope-bootstrap").unwrap();
        let store = open();
        store.create_org("demo", "Demo").unwrap();
        let key = store
            .issue_key("demo", vec!["activity".into(), "dispatch".into()])
            .unwrap()
            .token;
        let make_app = |store: Store| {
            router_with_integrations(
                AppState {
                    store,
                    integration: None,
                },
                NativeIngress {
                    linear: Some(Endpoint {
                        org: "demo".into(),
                        connection: "linear".into(),
                        key: KEY.to_vec(),
                    }),
                    ..NativeIngress::default()
                },
            )
        };
        let trigger = |name: &str, source: &str, filter: &str| {
            format!(
                "name: {name}\non:\n  {source}: {{ connection: linear, filters: {filter} }}\nrun:\n  target: {{workspace: synthetic}}\n  agent: {{provider: fixture}}\n  prompt: fixture\n"
            )
        };
        let scope = "{project: team-project, states: [triage, started], assignees: [robot], labels: [reviewed], exclude_labels: [blocked]}";
        store
            .save_trigger(
                "demo",
                "scope",
                &trigger("scope", "linear.issue_entered_scope", scope),
                Some(0),
            )
            .unwrap();
        store
            .save_trigger(
                "demo",
                "assigned",
                &trigger(
                    "assigned",
                    "linear.issue_assigned",
                    "{from_users: [alice], assignees: [robot]}",
                ),
                Some(0),
            )
            .unwrap();
        let issue = |action: &str, patch: Value| {
            json!({
                "type":"Issue","action":action,"webhookTimestamp":now_ms(),
                "data":{"id":"e41ace55-723f-4caa-a02b-3f3519b4e0c8","title":"fixture",
                    "project":{"id":"team-project"},"stateId":"started","assigneeId":"robot","labelIds":["reviewed"]},
                "updatedFrom":patch,"actor":{"id":"alice"},
            })
        };
        async fn deliver(app: &Router, delivery: &str, raw: &Value) -> StatusCode {
            let raw = raw.to_string();
            let signature = mac(&[raw.as_bytes()]);
            send(
                app,
                "/integrations/linear/events",
                raw,
                &[
                    ("linear-signature", &signature),
                    ("linear-delivery", delivery),
                ],
            )
            .await
        }
        let count = |store: &Store, name: &str| {
            store
                .activity("demo", 50, 0, None)
                .unwrap()
                .runs
                .iter()
                .filter(|run| run["trigger"] == name)
                .count()
        };
        let app = make_app(store.clone());
        assert_eq!(
            deliver(&app, "create", &issue("create", json!({}))).await,
            StatusCode::OK
        );
        assert_eq!(count(&store, "scope"), 1);
        assert_eq!(count(&store, "assigned"), 0);
        assert_eq!(
            deliver(
                &app,
                "already-in",
                &issue("update", json!({"stateId":"triage"}))
            )
            .await,
            StatusCode::OK
        );
        assert_eq!(count(&store, "scope"), 1);
        assert_eq!(
            deliver(
                &app,
                "label-entry",
                &issue("update", json!({"labelIds":["reviewed","blocked"]}))
            )
            .await,
            StatusCode::OK
        );
        assert_eq!(count(&store, "scope"), 2);
        assert_eq!(
            deliver(
                &app,
                "no-op-assignee",
                &issue("update", json!({"assigneeId":"robot"}))
            )
            .await,
            StatusCode::OK
        );
        assert_eq!(count(&store, "assigned"), 0);
        assert_eq!(count(&store, "scope"), 2);
        let reassignment = issue("update", json!({"assigneeId":"human"}));
        assert_eq!(
            deliver(&app, "real-assignee", &reassignment).await,
            StatusCode::OK
        );
        assert_eq!(count(&store, "scope"), 3);
        assert_eq!(count(&store, "assigned"), 1);
        drop(app);
        let reopened = open();
        let app = make_app(reopened.clone());
        assert_eq!(
            deliver(&app, "real-assignee", &reassignment).await,
            StatusCode::OK
        );
        let mut resigned = reassignment.clone();
        resigned["webhookTimestamp"] =
            json!(reassignment["webhookTimestamp"].as_i64().unwrap() + 1);
        assert_eq!(
            deliver(&app, "real-assignee", &resigned).await,
            StatusCode::OK
        );
        assert_eq!(count(&reopened, "scope"), 3);
        assert_eq!(count(&reopened, "assigned"), 1);

        // A retained, unmatched delivery keeps its original before/after facts.
        let mut pending = issue("update", json!({"stateId":"backlog"}));
        pending["data"]["stateId"] = json!("waiting");
        assert_eq!(deliver(&app, "wait-entry", &pending).await, StatusCode::OK);
        let activity = reopened.activity("demo", 50, 0, None).unwrap();
        let receipt = activity
            .unmatched
            .iter()
            .find(|row| {
                row["source"] == "linear.issue_entered_scope"
                    && row["reason"] == "trigger_filters_rejected"
            })
            .unwrap();
        let different = activity
            .unmatched
            .iter()
            .filter(|row| row["source"] == "linear.issue_entered_scope")
            .filter_map(|row| row["receipt_id"].as_str())
            .collect::<Vec<_>>();
        assert!(different.contains(&receipt["receipt_id"].as_str().unwrap()));
        let url = |id: &str| format!("/v1/organizations/demo/activity/unmatched/{id}/replay");
        let auth = format!("Bearer {key}");
        let headers = [("authorization", auth.as_str())];
        // None of these unmatched receipts can start a run under the current rules.
        for id in &different {
            assert_eq!(
                send(&app, &url(id), String::new(), &headers).await,
                StatusCode::CONFLICT
            );
        }
        reopened.save_trigger("demo", "scope", &trigger("scope", "linear.issue_entered_scope",
            "{project: team-project, states: [waiting], assignees: [robot], labels: [reviewed]}"), Some(1)).unwrap();
        let mut recovered = None;
        for id in different {
            let status = send(&app, &url(id), String::new(), &headers).await;
            if status.is_success() {
                assert!(recovered.replace(id).is_none());
            } else {
                assert_eq!(status, StatusCode::CONFLICT);
            }
        }
        let replay = url(recovered.expect("the waiting-state entry is replayable"));
        assert!(
            send(&app, &replay, String::new(), &headers)
                .await
                .is_success()
        );
        assert_eq!(count(&reopened, "scope"), 4);
        assert_eq!(count(&reopened, "assigned"), 1);
    }
}

#[cfg(test)]
mod chat_tests;
