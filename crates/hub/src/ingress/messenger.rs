use super::{
    AppState, Endpoint, NativeIngress, background, chat, endpoint, event, model, parse_hex,
    payload, recent_seconds, secret, setting, verify_hmac,
};
use crate::store::{Fault, now_ms};
use axum::{
    Extension, Router,
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

#[cfg(test)]
mod tests;
mod whatsapp;

#[derive(Clone, Default)]
pub(super) struct Config {
    telegram: Option<Endpoint<Credentials>>,
    whatsapp: Option<Endpoint<Credentials>>,
    signal: Option<Endpoint<Credentials>>,
}

#[derive(Clone)]
struct Credentials {
    account: String,
    secret: Vec<u8>,
    verify_token: Option<Vec<u8>>,
}

struct Message {
    id: String,
    actor: String,
    text: String,
    timestamp_ms: i64,
}

impl Config {
    pub(super) fn from_env() -> anyhow::Result<Self> {
        Ok(Self {
            telegram: configured("TELEGRAM", "SECRET_TOKEN", "BOT_ID")?,
            whatsapp: configured("WHATSAPP", "APP_SECRET", "PHONE_NUMBER_ID")?,
            signal: configured("SIGNAL", "SIGNING_SECRET", "ACCOUNT_ID")?,
        })
    }

    pub(super) fn has_connection(&self, org: &str, provider: &str, slug: &str) -> bool {
        match provider {
            "telegram" => &self.telegram,
            "whatsapp" => &self.whatsapp,
            "signal" => &self.signal,
            _ => return false,
        }
        .as_ref()
        .is_some_and(|ep| ep.matches(org, slug))
    }
}

impl NativeIngress {
    pub(crate) fn direct_connections(
        &self,
        org: &str,
    ) -> std::collections::BTreeMap<&'static str, &str> {
        [
            ("telegram.message", &self.messenger.telegram),
            ("whatsapp.message", &self.messenger.whatsapp),
            ("signal.message", &self.messenger.signal),
        ]
        .into_iter()
        .filter_map(|(source, endpoint)| {
            let ep = endpoint.as_ref().filter(|ep| ep.org == org)?;
            Some((source, ep.connection.as_str()))
        })
        .collect()
    }

    pub(crate) fn check_direct_connections(
        &self,
        org: &str,
        trigger: &model::Trigger,
    ) -> Result<(), Fault> {
        for (source, rule) in &trigger.on {
            if model::direct_source(source)
                && !source.split_once('.').is_some_and(|(provider, _)| {
                    self.has_connection(
                        org,
                        provider,
                        rule.connection.as_deref().unwrap_or_default(),
                    )
                })
            {
                return Err(Fault::Invalid(format!(
                    "No matching {source} connection is configured for this organization."
                )));
            }
        }
        Ok(())
    }
}

fn configured(
    provider: &str,
    secret_name: &str,
    account_name: &str,
) -> anyhow::Result<Option<Endpoint<Credentials>>> {
    let prefix = format!("PILSNER_HUB_{provider}");
    let account = setting(&format!("{prefix}_{account_name}"))?;
    let token = if provider == "WHATSAPP" {
        setting("PILSNER_HUB_WHATSAPP_VERIFY_TOKEN")?
    } else {
        None
    };
    let configured = endpoint(provider, secret_name, secret)?;
    let Some(ep) = configured else {
        anyhow::ensure!(
            account.is_none()
                && token.is_none()
                && setting(&format!("{prefix}_CONNECTION"))?.is_none(),
            "incomplete {provider} configuration"
        );
        return Ok(None);
    };
    let account = account.ok_or_else(|| anyhow::anyhow!("missing {prefix}_{account_name}"))?;
    let valid = match provider {
        "TELEGRAM" => {
            model::direct_sender("telegram.message", &account)
                && ep.key.len() <= 256
                && ep
                    .key
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(b))
        }
        "WHATSAPP" => {
            !account.starts_with('0')
                && (1..=32).contains(&account.len())
                && account.bytes().all(|b| b.is_ascii_digit())
                && token.is_some()
        }
        "SIGNAL" => model::direct_sender("signal.message", &account),
        _ => false,
    };
    anyhow::ensure!(valid, "invalid {provider} direct message configuration");
    let verify_token = token.map(secret).transpose()?;
    anyhow::ensure!(
        verify_token.as_ref().is_none_or(|verify| verify != &ep.key),
        "use an independent WhatsApp verification token"
    );
    Ok(Some(Endpoint {
        org: ep.org,
        connection: ep.connection,
        key: Credentials {
            account,
            secret: ep.key,
            verify_token,
        },
    }))
}

pub(super) fn routes(router: Router<AppState>) -> Router<AppState> {
    router
        .route("/integrations/telegram/events", post(telegram))
        .route(
            "/integrations/whatsapp/events",
            get(challenge).post(whatsapp),
        )
        .route("/integrations/signal/events", post(signal))
}

fn unique<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, Fault> {
    let mut values = headers.get_all(name).iter();
    let Some(value) = values.next() else {
        return Err(Fault::Unauthorized);
    };
    if values.next().is_some() {
        return Err(Fault::Unauthorized);
    }
    value.to_str().map_err(|_| Fault::Unauthorized)
}

fn admit(
    state: &AppState,
    ep: &Endpoint<Credentials>,
    source: &str,
    messages: Vec<Message>,
) -> Result<StatusCode, Fault> {
    let mut batch = Vec::new();
    let now = now_ms();
    for message in messages {
        // Acknowledge but never dispatch delayed messages. A redelivery may
        // contain both stale messages and new commands for the same phone.
        if now.abs_diff(message.timestamp_ms) > 300_000
            || !model::direct_sender(source, &message.actor)
        {
            continue;
        }
        let Some(command) = message.text.strip_prefix("/pilsner ") else {
            continue;
        };
        let command = command.trim();
        if command.is_empty() || command.contains('\0') || message.text.len() > 16 * 1024 {
            continue;
        }
        let mut message_event = event(
            source,
            ep.connection.clone(),
            Some(&message.actor),
            None,
            None,
            Some(command),
            json!({"direct":true}),
        );
        message_event.chat = Some(chat(
            &ep.org,
            &ep.connection,
            source,
            &ep.key.account,
            &message.actor,
            "direct",
            None,
        ));
        let identity = json!([source, ep.key.account, message.actor, message.id]);
        let delivery = base16ct::lower::encode_string(&Sha256::digest(identity.to_string()));
        batch.push((delivery, message_event));
    }
    state.store.ingest_messages(&ep.org, batch)?;
    Ok(StatusCode::OK)
}

async fn telegram(
    State(state): State<AppState>,
    Extension(native): Extension<NativeIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, Fault> {
    background(move || {
        let ep = native.messenger.telegram.ok_or(Fault::NotFound)?;
        let supplied = unique(&headers, "x-telegram-bot-api-secret-token")?;
        if !bool::from(ep.key.secret.as_slice().ct_eq(supplied.as_bytes())) {
            return Err(Fault::Unauthorized);
        }
        let raw = payload(&body)?;
        let Some(m) = raw.get("message") else {
            return Ok(StatusCode::OK);
        };
        if m["chat"]["type"] != "private"
            || m["from"]["is_bot"] != false
            || m["from"]["id"] != m["chat"]["id"]
            || [
                "forward_origin",
                "forward_from",
                "forward_date",
                "via_bot",
                "sender_chat",
                "business_connection_id",
                "is_automatic_forward",
                "sender_business_bot",
                "reply_to_message",
                "external_reply",
            ]
            .iter()
            .any(|key| m.get(key).is_some())
        {
            return Ok(StatusCode::OK);
        }
        let Some(text) = m["text"].as_str() else {
            return Ok(StatusCode::OK);
        };
        let invalid = || Fault::Invalid("invalid Telegram message".into());
        let actor = m["from"]["id"].as_u64().ok_or_else(invalid)?.to_string();
        if actor == ep.key.account {
            return Ok(StatusCode::OK);
        }
        let id = m["message_id"]
            .as_u64()
            .filter(|id| *id > 0)
            .ok_or_else(invalid)?
            .to_string();
        let timestamp_ms = m["date"]
            .as_i64()
            .and_then(|v| v.checked_mul(1000))
            .ok_or_else(invalid)?;
        admit(
            &state,
            &ep,
            "telegram.message",
            vec![Message {
                id,
                actor,
                text: text.into(),
                timestamp_ms,
            }],
        )
    })
    .await
}

#[derive(Deserialize)]
struct Verification {
    #[serde(rename = "hub.mode")]
    mode: String,
    #[serde(rename = "hub.verify_token")]
    token: String,
    #[serde(rename = "hub.challenge")]
    challenge: String,
}

async fn challenge(
    Extension(native): Extension<NativeIngress>,
    query: Result<Query<Verification>, axum::extract::rejection::QueryRejection>,
) -> Result<String, Fault> {
    let ep = native.messenger.whatsapp.ok_or(Fault::NotFound)?;
    let Query(query) = query.map_err(|_| Fault::Unauthorized)?;
    let key = ep.key.verify_token.ok_or(Fault::NotFound)?;
    if query.mode != "subscribe"
        || !bool::from(key.as_slice().ct_eq(query.token.as_bytes()))
        || !(1..=128).contains(&query.challenge.len())
        || !query.challenge.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(Fault::Unauthorized);
    }
    Ok(query.challenge)
}

async fn whatsapp(
    State(state): State<AppState>,
    Extension(native): Extension<NativeIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, Fault> {
    background(move || {
        let ep = native.messenger.whatsapp.ok_or(Fault::NotFound)?;
        let signature: [u8; 32] = unique(&headers, "x-hub-signature-256")?
            .strip_prefix("sha256=")
            .and_then(parse_hex)
            .ok_or(Fault::Unauthorized)?;
        verify_hmac(&ep.key.secret, &[&body], &signature)?;
        let messages = whatsapp::messages(&payload(&body)?, &ep.key.account)?;
        admit(&state, &ep, "whatsapp.message", messages)
    })
    .await
}

// A local bridge attests to signal-cli's JSON-RPC receive notification.
// Signal itself does not provide a signed, hosted webhook.
async fn signal(
    State(state): State<AppState>,
    Extension(native): Extension<NativeIngress>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, Fault> {
    background(move || {
        let ep = native.messenger.signal.ok_or(Fault::NotFound)?;
        let timestamp = unique(&headers, "x-pilsner-timestamp")?;
        recent_seconds(timestamp)?;
        let signature: [u8; 32] = unique(&headers, "x-pilsner-signature")?
            .strip_prefix("v1=")
            .and_then(parse_hex)
            .ok_or(Fault::Unauthorized)?;
        verify_hmac(
            &ep.key.secret,
            &[b"pilsner.signal.v1:", timestamp.as_bytes(), b":", &body],
            &signature,
        )?;
        let raw = payload(&body)?;
        let params = &raw["params"];
        let envelope = &params["envelope"];
        let data = &envelope["dataMessage"];
        if raw["jsonrpc"] != "2.0"
            || raw["method"] != "receive"
            || params["account"] != ep.key.account
            // The bridge sends only a normalized, direct text message.
            // Never accept a raw envelope with extra routing or group fields.
            || raw.as_object().is_none_or(|fields| fields.len() != 3)
            || params.as_object().is_none_or(|fields| fields.len() != 2)
            || envelope.as_object().is_none_or(|fields| fields.len() != 3)
            || data.as_object().is_none_or(|fields| fields.len() != 2)
        {
            return Ok(StatusCode::OK);
        }
        let Some(text) = data["message"].as_str() else {
            return Ok(StatusCode::OK);
        };
        let invalid = || Fault::Invalid("invalid Signal bridge message".into());
        let actor = envelope["sourceUuid"].as_str().ok_or_else(invalid)?;
        if actor == ep.key.account || !model::direct_sender("signal.message", actor) {
            return Ok(StatusCode::OK);
        }
        let timestamp_ms = envelope["timestamp"].as_i64().ok_or_else(invalid)?;
        if data["timestamp"] != timestamp_ms {
            return Err(invalid());
        }
        admit(
            &state,
            &ep,
            "signal.message",
            vec![Message {
                id: timestamp_ms.to_string(),
                actor: actor.into(),
                text: text.into(),
                timestamp_ms,
            }],
        )
    })
    .await
}
