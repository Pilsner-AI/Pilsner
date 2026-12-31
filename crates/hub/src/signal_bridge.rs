use anyhow::{Context, Result, anyhow, ensure};
use hmac::{Hmac, KeyInit, Mac};
use reqwest::{Client, StatusCode, Url, header::RETRY_AFTER, redirect::Policy};
use serde_json::{Value, json};
use sha2::Sha256;
use std::{
    net::{IpAddr, SocketAddr},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader};
use tokio::time::Instant;

const PATH: &str = "/integrations/signal/events";
const MAX_LINE_BYTES: usize = 256 * 1024;
const MAX_TEXT_BYTES: usize = 16 * 1024;
const FRESH_MS: u64 = 300_000;
const ATTEMPTS: u32 = 3;
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
const DELIVERY_LIMIT: Duration = Duration::from_secs(70);
const REQUEST_LIMIT: Duration = Duration::from_secs(4);

struct Delivery {
    body: Vec<u8>,
    message_ms: i64,
}

struct Bridge {
    secret: Vec<u8>,
    account_id: String,
    bridge_account: String,
    url: Url,
    client: Client,
}

pub async fn run() -> Result<()> {
    Bridge::new(
        env("PILSNER_HUB_SIGNAL_SIGNING_SECRET")?,
        env("PILSNER_HUB_SIGNAL_ACCOUNT_ID")?,
        env("PILSNER_HUB_SIGNAL_BRIDGE_ACCOUNT")?,
        &env("PILSNER_HUB_SIGNAL_BRIDGE_URL")?,
    )?
    .read(BufReader::new(tokio::io::stdin()))
    .await
}

fn env(name: &str) -> Result<String> {
    std::env::var(name).map_err(|_| anyhow!("missing or invalid {name}"))
}

impl Bridge {
    fn new(secret: String, account_id: String, bridge_account: String, url: &str) -> Result<Self> {
        ensure!(
            (24..=1024).contains(&secret.len()),
            "invalid PILSNER_HUB_SIGNAL_SIGNING_SECRET"
        );
        ensure!(
            canonical_uuid(&account_id),
            "invalid PILSNER_HUB_SIGNAL_ACCOUNT_ID"
        );
        ensure!(
            canonical_uuid(&bridge_account) || canonical_phone(&bridge_account),
            "invalid PILSNER_HUB_SIGNAL_BRIDGE_ACCOUNT"
        );
        let url =
            bridge_url(url).ok_or_else(|| anyhow!("invalid PILSNER_HUB_SIGNAL_BRIDGE_URL"))?;
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .resolve("localhost", SocketAddr::from(([127, 0, 0, 1], 0)))
            .connect_timeout(Duration::from_secs(2))
            .timeout(REQUEST_LIMIT)
            .build()
            .map_err(|_| anyhow!("could not initialize Signal bridge HTTP client"))?;
        Ok(Self {
            secret: secret.into_bytes(),
            account_id,
            bridge_account,
            url,
            client,
        })
    }

    async fn read(&self, mut input: impl AsyncBufRead + Unpin) -> Result<()> {
        let mut line = Vec::new();
        let mut failed = false;
        while read_line(&mut input, &mut line)
            .await
            .map_err(|_| anyhow!("could not read Signal bridge input"))?
        {
            let Some(delivery) =
                normalize(&line, &self.bridge_account, &self.account_id, now_ms()?)
            else {
                continue;
            };
            if !self.send(&delivery).await? {
                eprintln!("Signal bridge could not deliver a command");
                failed = true;
            }
        }
        ensure!(!failed, "Signal bridge could not deliver all commands");
        Ok(())
    }

    async fn send(&self, delivery: &Delivery) -> Result<bool> {
        let deadline = Instant::now() + DELIVERY_LIMIT;
        for attempt in 0..ATTEMPTS {
            let now = now_ms()?;
            let time_left = deadline.saturating_duration_since(Instant::now());
            if now.abs_diff(delivery.message_ms) > FRESH_MS || time_left.is_zero() {
                return Ok(false);
            }
            let timestamp = (now / 1000).to_string();
            let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret)
                .map_err(|_| anyhow!("could not sign Signal bridge request"))?;
            mac.update(b"pilsner.signal.v1:");
            mac.update(timestamp.as_bytes());
            mac.update(b":");
            mac.update(&delivery.body);
            let signature = base16ct::lower::encode_string(&mac.finalize().into_bytes());
            let result = self
                .client
                .post(self.url.clone())
                .header("content-type", "application/json")
                .header("x-pilsner-timestamp", timestamp)
                .header("x-pilsner-signature", format!("v1={signature}"))
                .timeout(time_left.min(REQUEST_LIMIT))
                .body(delivery.body.clone())
                .send()
                .await;
            let retry_after = match result {
                Ok(response) if response.status().is_success() => return Ok(true),
                Ok(response)
                    if response.status() == StatusCode::TOO_MANY_REQUESTS
                        || response.status().is_server_error() =>
                {
                    response
                        .headers()
                        .get(RETRY_AFTER)
                        .and_then(|value| value.to_str().ok())
                        .filter(|value| {
                            !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
                        })
                        .map(|value| Duration::from_secs(value.parse().unwrap_or(u64::MAX)))
                }
                Err(error) if error.is_connect() || error.is_timeout() || error.is_request() => {
                    None
                }
                _ => return Ok(false),
            };
            let delay = Duration::from_millis(200 << attempt).max(retry_after.unwrap_or_default());
            // Never retry sooner than requested or after the command's freshness window.
            if attempt + 1 == ATTEMPTS
                || delay > MAX_RETRY_AFTER
                || delay >= deadline.saturating_duration_since(Instant::now())
                || now_ms()?.saturating_add(delay.as_millis() as i64)
                    > delivery.message_ms.saturating_add(FRESH_MS as i64)
            {
                return Ok(false);
            }
            tokio::time::sleep(delay).await;
        }
        Ok(false)
    }
}

fn bridge_url(raw: &str) -> Option<Url> {
    let (_, tail) = raw.split_once("://")?;
    let (authority, path) = tail.split_once('/')?;
    if path != &PATH[1..]
        || authority.contains(['@', '\\', '?', '#'])
        || raw
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?;
    let loopback = host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|addr| addr.is_loopback());
    if url.path() != PATH
        || !matches!(url.scheme(), "https" | "http")
        || (url.scheme() == "http" && !loopback)
    {
        return None;
    }
    Some(url)
}

fn normalize(line: &[u8], bridge_account: &str, account_id: &str, now: i64) -> Option<Delivery> {
    let raw: Value = serde_json::from_slice(line).ok()?;
    if raw["jsonrpc"] != "2.0" || raw["method"] != "receive" || raw.get("id").is_some() {
        return None;
    }
    let params = &raw["params"];
    let received = if let Some(result) = params.get("result") {
        let subscription = params.get("subscription")?;
        if (subscription.as_u64().is_none() && subscription.as_str().is_none_or(str::is_empty))
            || params.get("account").is_some()
            || params.get("envelope").is_some()
        {
            return None;
        }
        result
    } else {
        if params.get("subscription").is_some() {
            return None;
        }
        params
    };
    if received["account"].as_str()? != bridge_account {
        return None;
    }

    let envelope = &received["envelope"];
    let data = &envelope["dataMessage"];
    let text = data["message"].as_str()?;
    let command = text.strip_prefix("/pilsner ")?.trim();
    if command.is_empty()
        || command.contains('\0')
        || text.len() > MAX_TEXT_BYTES
        || present(
            envelope,
            &[
                "groupInfo",
                "groupId",
                "syncMessage",
                "typingMessage",
                "receiptMessage",
                "storyMessage",
                "editMessage",
                "callMessage",
            ],
        )
        || present(
            data,
            &[
                "groupInfo",
                "groupV2",
                "groupId",
                "quote",
                "storyContext",
                "reaction",
                "remoteDelete",
                "isViewOnce",
                "expirationUpdate",
                "isExpirationUpdate",
                "forwarded",
                "isForwarded",
                "editMessage",
            ],
        )
        || ["attachments", "contacts", "mentions", "previews", "sticker"]
            .iter()
            .any(|key| {
                data.get(key)
                    .is_some_and(|v| !v.is_null() && v.as_array().is_none_or(|a| !a.is_empty()))
            })
    {
        return None;
    }

    let actor = envelope["sourceUuid"].as_str()?;
    if !canonical_uuid(actor) || actor == account_id || actor == bridge_account {
        return None;
    }
    let source_number = optional_string(envelope, "sourceNumber")?;
    if source_number.is_some_and(|number| !canonical_phone(number) || number == bridge_account) {
        return None;
    }
    if let Some(source) = optional_string(envelope, "source")? {
        let same_phone = canonical_phone(source)
            && source != bridge_account
            && source_number.is_none_or(|number| source == number);
        if source != actor && !same_phone {
            return None;
        }
    }
    if let Some(service_id) = optional_string(envelope, "sourceServiceId")?
        && service_id.strip_prefix("ACI:").unwrap_or(service_id) != actor
    {
        return None;
    }
    let timestamp = envelope["timestamp"].as_i64()?;
    if timestamp <= 0
        || data["timestamp"].as_i64()? != timestamp
        || now.abs_diff(timestamp) > FRESH_MS
    {
        return None;
    }

    let body = serde_json::to_vec(&json!({
        "jsonrpc": "2.0", "method": "receive",
        "params": {
            "account": account_id,
            "envelope": {
                "sourceUuid": actor, "timestamp": timestamp,
                "dataMessage": { "timestamp": timestamp, "message": format!("/pilsner {command}") }
            }
        }
    }))
    .ok()?;
    Some(Delivery {
        body,
        message_ms: timestamp,
    })
}

fn present(object: &Value, keys: &[&str]) -> bool {
    keys.iter().any(|key| {
        object
            .get(key)
            .is_some_and(|value| !value.is_null() && *value != false)
    })
}

fn optional_string<'a>(object: &'a Value, key: &str) -> Option<Option<&'a str>> {
    match object.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(v) => v.as_str().map(Some),
    }
}

fn canonical_uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| !id.is_nil() && id.to_string() == value)
}

fn canonical_phone(value: &str) -> bool {
    value.strip_prefix('+').is_some_and(|digits| {
        (1..=15).contains(&digits.len())
            && !digits.starts_with('0')
            && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

fn now_ms() -> Result<i64> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("invalid Signal bridge clock")?;
    i64::try_from(elapsed.as_millis()).map_err(|_| anyhow!("invalid Signal bridge clock"))
}

async fn read_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    line: &mut Vec<u8>,
) -> std::io::Result<bool> {
    line.clear();
    let mut oversized = false;
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            return Ok(oversized || !line.is_empty());
        }
        let newline = buf.iter().position(|&byte| byte == b'\n');
        let bytes = &buf[..newline.unwrap_or(buf.len())];
        if !oversized {
            if line.len() + bytes.len() <= MAX_LINE_BYTES {
                line.extend_from_slice(bytes);
            } else {
                oversized = true;
                line.clear();
            }
        }
        let consumed = bytes.len() + usize::from(newline.is_some());
        reader.consume(consumed);
        if newline.is_some() {
            return Ok(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        body::Bytes,
        extract::State,
        http::{HeaderMap, header},
        routing::post,
    };
    use std::sync::{Arc, Mutex};

    type Received = Arc<Mutex<Vec<(HeaderMap, Bytes)>>>;

    const ACCOUNT_ID: &str = "10000000-0000-4000-8000-000000000001";
    const OTHER_ID: &str = "10000000-0000-4000-8000-000000000002";
    const ACTOR: &str = "10000000-0000-4000-8000-000000000003";
    const ACCOUNT: &str = "+15550100000";
    const ACTOR_PHONE: &str = "+15550100001";
    const SECRET: &str = "synthetic-signing-secret-used-only-in-tests";
    const EXAMPLE_TIME: i64 = 1_798_650_000_000;

    fn receive(timestamp: i64, message: &str) -> Value {
        json!({
            "jsonrpc":"2.0", "method":"receive",
            "params":{
                "account":ACCOUNT,
                "envelope":{
                    "source":ACTOR_PHONE, "sourceNumber":ACTOR_PHONE, "sourceUuid":ACTOR,
                    "sourceName":"Synthetic private profile", "sourceDevice":1, "timestamp":timestamp,
                    "dataMessage":{
                        "timestamp":timestamp, "message":message, "attachments":[],
                        "unrelated":"Synthetic private metadata"
                    }
                }
            }
        })
    }

    fn expected(timestamp: i64) -> Value {
        json!({
            "jsonrpc":"2.0", "method":"receive",
            "params":{
                "account":ACCOUNT_ID,
                "envelope":{
                    "sourceUuid":ACTOR,"timestamp":timestamp,
                    "dataMessage":{"timestamp":timestamp,"message":"/pilsner demo"}
                }
            }
        })
    }

    fn example(event: &Value) -> Option<Value> {
        normalize(
            &serde_json::to_vec(event).unwrap(),
            ACCOUNT,
            ACCOUNT_ID,
            EXAMPLE_TIME,
        )
        .map(|delivery| serde_json::from_slice(&delivery.body).unwrap())
    }

    #[test]
    fn normalizes_both_notification_shapes_and_drops_private_metadata() {
        let mut native = receive(EXAMPLE_TIME, "/pilsner  demo  ");
        assert_eq!(example(&native), Some(expected(EXAMPLE_TIME)));
        let result = native["params"].take();
        native["params"] = json!({"subscription":7,"result":result});
        assert_eq!(example(&native), Some(expected(EXAMPLE_TIME)));
        native["params"]["account"] = json!(ACCOUNT);
        assert!(example(&native).is_none());
    }

    #[test]
    fn ignores_unknown_accounts_noncommands_stale_and_indirect_messages() {
        for (path, replacement) in [
            ("/params/account", json!(ACTOR_PHONE)),
            ("/params/envelope/sourceUuid", json!(ACTOR_PHONE)),
            ("/params/envelope/source", json!(OTHER_ID)),
            ("/params/envelope/sourceNumber", json!(ACCOUNT)),
            (
                "/params/envelope/dataMessage/message",
                json!("synthetic personal message"),
            ),
            ("/params/envelope/dataMessage/message", json!("/pilsner")),
            ("/params/envelope/dataMessage/message", json!("/pilsner  ")),
            (
                "/params/envelope/dataMessage/attachments",
                json!([{"id":"attachment"}]),
            ),
            (
                "/params/envelope/dataMessage/timestamp",
                json!(EXAMPLE_TIME - 1),
            ),
        ] {
            let mut item = receive(EXAMPLE_TIME, "/pilsner demo");
            *item.pointer_mut(path).unwrap() = replacement;
            assert!(example(&item).is_none(), "{path}");
        }
        for (at, key, value) in [
            ("/params/envelope", "syncMessage", json!({})),
            ("/params/envelope", "sourceServiceId", json!(OTHER_ID)),
            ("/params/envelope/dataMessage", "quote", json!({})),
            (
                "/params/envelope/dataMessage",
                "groupInfo",
                json!({"groupId":"group"}),
            ),
            ("/params/envelope/dataMessage", "isForwarded", json!(true)),
        ] {
            let mut item = receive(EXAMPLE_TIME, "/pilsner demo");
            item.pointer_mut(at).unwrap()[key] = value;
            assert!(example(&item).is_none(), "{key}");
        }
        assert!(
            example(&receive(
                EXAMPLE_TIME - FRESH_MS as i64 - 1,
                "/pilsner demo"
            ))
            .is_none()
        );
        assert!(
            example(&receive(
                EXAMPLE_TIME,
                &format!("/pilsner {}", "x".repeat(MAX_TEXT_BYTES))
            ))
            .is_none()
        );
    }

    #[test]
    fn limits_destination_to_the_signal_route_without_credentials() {
        for allowed in [
            "https://relay.test/integrations/signal/events",
            "http://127.0.0.1:1234/integrations/signal/events",
            "http://localhost:1234/integrations/signal/events",
            "http://[::1]/integrations/signal/events",
        ] {
            assert!(bridge_url(allowed).is_some(), "{allowed}");
        }
        for rejected in [
            "http://relay.test/integrations/signal/events",
            "https://user:password@relay.test/integrations/signal/events",
            "https://@relay.test/integrations/signal/events",
            "https://relay.test/integrations/signal/events?x=1",
            "https://relay.test/integrations/signal/events#x",
            "https://relay.test/other/../integrations/signal/events",
            "https://relay.test/integrations/telegram/events",
        ] {
            assert!(bridge_url(rejected).is_none(), "{rejected}");
        }
    }

    #[tokio::test]
    async fn sends_minimized_signed_command_and_retries_transient_failures() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        async fn accept(
            State(received): State<Received>,
            headers: HeaderMap,
            body: Bytes,
        ) -> (StatusCode, HeaderMap) {
            let mut received = received.lock().unwrap();
            received.push((headers, body));
            let mut headers = HeaderMap::new();
            let status = match received.len() {
                1 => StatusCode::SERVICE_UNAVAILABLE,
                2 => {
                    headers.insert(RETRY_AFTER, "1".parse().unwrap());
                    StatusCode::TOO_MANY_REQUESTS
                }
                _ => StatusCode::OK,
            };
            (status, headers)
        }

        let server = Router::new()
            .route(PATH, post(accept))
            .with_state(Arc::clone(&requests));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let local_port = listener.local_addr().unwrap().port();
        let handle = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        let bridge = bridge(&format!("http://localhost:{local_port}{PATH}"));
        let timestamp = now_ms().unwrap();
        let command = receive(timestamp, "/pilsner demo");
        let mut input = vec![b'x'; MAX_LINE_BYTES + 1];
        input.extend_from_slice(b"\n{bad JSON}\n");
        serde_json::to_writer(
            &mut input,
            &receive(timestamp, "synthetic personal message"),
        )
        .unwrap();
        input.push(b'\n');
        serde_json::to_writer(&mut input, &command).unwrap();
        let started = Instant::now();
        bridge.read(BufReader::new(input.as_slice())).await.unwrap();
        assert!(started.elapsed() >= Duration::from_secs(1));
        handle.abort();
        let _ = handle.await;

        let received = requests.lock().unwrap();
        assert_eq!(received.len(), 3);
        for (headers, body) in received.iter() {
            assert_eq!(
                serde_json::from_slice::<Value>(body).unwrap(),
                expected(timestamp)
            );
            assert_eq!(body, &received[0].1);
            let seconds = headers["x-pilsner-timestamp"].to_str().unwrap();
            assert!(
                seconds
                    .parse::<i64>()
                    .is_ok_and(|value| value.abs_diff(timestamp / 1_000) <= 10)
            );
            let mut signature = [0; 32];
            base16ct::lower::decode(
                headers["x-pilsner-signature"]
                    .to_str()
                    .unwrap()
                    .strip_prefix("v1=")
                    .unwrap(),
                &mut signature,
            )
            .unwrap();
            let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
            mac.update(format!("pilsner.signal.v1:{seconds}:").as_bytes());
            mac.update(body);
            mac.verify_slice(&signature).unwrap();
        }
    }

    #[tokio::test]
    async fn refuses_redirect_without_retrying_it() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let received = Arc::clone(&hits);
        let server = Router::new()
            .route(
                PATH,
                post(move || {
                    let received = Arc::clone(&received);
                    async move {
                        received.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::TEMPORARY_REDIRECT,
                            [(header::LOCATION, "/leak")],
                        )
                    }
                }),
            )
            .route(
                "/leak",
                post(|| async { panic!("bridge followed redirect") }),
            );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        let bridge = bridge(&format!("http://{addr}{PATH}"));
        let delivery = Delivery {
            body: b"{}".to_vec(),
            message_ms: now_ms().unwrap(),
        };
        assert!(!bridge.send(&delivery).await.unwrap());
        handle.abort();
        let _ = handle.await;
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn does_not_wait_past_freshness_or_retry_budget() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let received = Arc::clone(&hits);
        let server = Router::new().route(
            PATH,
            post(move || {
                let received = Arc::clone(&received);
                async move {
                    let previous = received.fetch_add(1, Ordering::SeqCst);
                    let delay = if previous == 0 { "60" } else { "600" };
                    (StatusCode::TOO_MANY_REQUESTS, [(RETRY_AFTER, delay)])
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        let bridge = bridge(&format!("http://{addr}{PATH}"));
        for message_ms in [
            now_ms().unwrap() - FRESH_MS as i64 + 30_000,
            now_ms().unwrap(),
        ] {
            let delivery = Delivery {
                body: b"{}".to_vec(),
                message_ms,
            };
            let delivered = tokio::time::timeout(Duration::from_secs(2), bridge.send(&delivery))
                .await
                .unwrap()
                .unwrap();
            assert!(!delivered);
        }
        handle.abort();
        let _ = handle.await;
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    fn bridge(url: &str) -> Bridge {
        Bridge::new(SECRET.into(), ACCOUNT_ID.into(), ACCOUNT.into(), url).unwrap()
    }
}
