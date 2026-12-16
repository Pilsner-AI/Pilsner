use crate::{Meter, Native, Source, iso, normalize};
use chrono::{DateTime, Utc};
use reqwest::{Client, StatusCode, header};
use serde_json::{Value, json};
use std::time::Duration;

const BODY_LIMIT: usize = 512 * 1024;

pub(crate) fn endpoint(source: Source, meter: Option<Meter>) -> Option<&'static str> {
    Some(match (source, meter) {
        (Source::OpenrouterHost, None | Some(Meter::Key)) => "https://openrouter.ai/api/v1/key",
        (Source::OpenrouterHost, Some(Meter::Credits)) => "https://openrouter.ai/api/v1/credits",
        (Source::Minimax, None | Some(Meter::Global)) => {
            "https://api.minimax.io/v1/token_plan/remains"
        }
        (Source::Minimax, Some(Meter::China)) => "https://api.minimaxi.com/v1/token_plan/remains",
        (Source::Grok, None) => "https://cli-chat-proxy.grok.com/v1/billing?format=credits",
        (Source::Zai, None) => "https://api.z.ai/api/biz/subscription/list",
        (Source::OpencodeGo, None) => "https://opencode.ai/zen/go/v1/usage",
        _ => return None,
    })
}

pub(crate) fn client() -> Option<Client> {
    Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(4))
        .build()
        .ok()
}

pub(crate) fn token(name: &str) -> Option<String> {
    let token = std::env::var(name).ok()?;
    let token = token.trim();
    if token.is_empty() || token.len() > 4096 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    Some(token.to_owned())
}

pub(crate) async fn fetch(
    client: &Client,
    source: Source,
    native: &Native,
    token: String,
) -> Value {
    let Some(url) = endpoint(source, native.meter) else {
        return error("Native usage is unsupported for this source.");
    };
    let Ok(response) = request(client, source, url, &token).send().await else {
        return error("Usage HTTPS request failed or timed out.");
    };
    read(source, response, &token).await
}

fn request(client: &Client, source: Source, url: &str, token: &str) -> reqwest::RequestBuilder {
    let request = client
        .get(url)
        .bearer_auth(token)
        .header(header::ACCEPT, "application/json");
    if source == Source::Grok {
        request.header("x-xai-token-auth", "xai-grok-cli")
    } else {
        request
    }
}

async fn read(source: Source, mut response: reqwest::Response, token: &str) -> Value {
    let status = response.status();
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        return json!({"status":"unavailable","problem":{"kind":"rejected","status":status.as_u16()}});
    }
    if status == StatusCode::TOO_MANY_REQUESTS {
        let mut report = error("Usage API rate limit reached.");
        if let Some(retry_at) = response
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_retry_after)
        {
            report["retryAt"] = json!(retry_at);
        }
        return report;
    }
    if !status.is_success() {
        return error(&format!("Usage API returned HTTP {}.", status.as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|n| n > BODY_LIMIT as u64)
    {
        return error("Usage response exceeds the size limit.");
    }
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= BODY_LIMIT - bytes.len() => {
                bytes.extend_from_slice(&chunk)
            }
            Ok(Some(_)) => return error("Usage response exceeds the size limit."),
            Ok(None) => break,
            Err(_) => return error("Usage response was interrupted."),
        }
    }
    match serde_json::from_slice(&bytes) {
        Ok(body) => {
            let report = normalize::normalize(source, &body);
            if source == Source::Zai && echoes_zai_credential(&report, token) {
                return error("Usage API returned an unsafe response.");
            }
            report
        }
        Err(_) => error("Usage API returned invalid JSON."),
    }
}

fn echoes_zai_credential(report: &Value, token: &str) -> bool {
    // The Z.ai subscription API provides free text for the plan and its details.
    let contains_token = |value: &Value| value.as_str().is_some_and(|s| s.contains(token));
    contains_token(&report["planLabel"])
        || report["details"].as_array().is_some_and(|details| {
            details
                .iter()
                .any(|detail| contains_token(&detail["value"]))
        })
}

fn parse_retry_after(value: &str) -> Option<String> {
    let now = Utc::now();
    let at = if let Ok(seconds) = value.parse::<u64>() {
        now + chrono::Duration::seconds(seconds.min(3600) as i64)
    } else {
        DateTime::<Utc>::from(httpdate::parse_http_date(value).ok()?)
    };
    Some(iso(at.clamp(now, now + chrono::Duration::hours(1))))
}

fn error(message: &str) -> Value {
    json!({"status":"error","error":message})
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    const FIXTURE_TOKEN: &str = "fixture-secret";

    async fn synthetic_response(source: Source, response: &[u8]) -> Value {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let response = response.to_vec();
        let peer = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut received = Vec::new();
            while !received.ends_with(b"\r\n\r\n") {
                assert!(received.len() < 4096);
                received.push(socket.read_u8().await.unwrap());
            }
            let request = String::from_utf8(received).unwrap().to_ascii_lowercase();
            assert!(request.starts_with("get / http/1.1\r\n"));
            assert!(request.contains("\r\nauthorization: bearer fixture-secret\r\n"));
            assert!(request.contains("\r\naccept: application/json\r\n"));
            assert_eq!(
                request.contains("\r\nx-xai-token-auth: xai-grok-cli\r\n"),
                source == Source::Grok
            );
            socket.write_all(&response).await.unwrap();
            socket.shutdown().await.unwrap();
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let response = request(&client, source, &format!("http://{address}"), FIXTURE_TOKEN)
            .send()
            .await
            .unwrap();
        let report = read(source, response, FIXTURE_TOKEN).await;
        peer.await.unwrap();
        report
    }

    #[tokio::test]
    async fn transport_bounds_responses_and_reports_rate_limit_without_body() {
        let rejected = synthetic_response(
            Source::Zai,
            b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 14\r\n\r\nfixture-secret",
        )
        .await;
        assert_eq!(rejected["problem"]["status"], 401);
        assert!(!rejected.to_string().contains("fixture-secret"));

        let limited = synthetic_response(
            Source::OpenrouterHost,
            b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 75\r\nContent-Length: 0\r\n\r\n",
        )
        .await;
        let retry_at = DateTime::parse_from_rfc3339(limited["retryAt"].as_str().unwrap()).unwrap();
        assert!((70..=75).contains(&retry_at.signed_duration_since(Utc::now()).num_seconds()));

        let oversized = synthetic_response(
            Source::OpenrouterHost,
            b"HTTP/1.1 200 OK\r\nContent-Length: 524289\r\n\r\n",
        )
        .await;
        assert_eq!(oversized["error"], "Usage response exceeds the size limit.");
    }
    #[test]
    fn grok_request_uses_the_cli_credits_endpoint_and_header() {
        for meter in [Meter::Key, Meter::Credits, Meter::Global, Meter::China] {
            assert!(endpoint(Source::Grok, Some(meter)).is_none());
        }
        let url = endpoint(Source::Grok, None).unwrap();
        assert_eq!(
            url,
            "https://cli-chat-proxy.grok.com/v1/billing?format=credits"
        );
        let request = request(&client().unwrap(), Source::Grok, url, FIXTURE_TOKEN)
            .build()
            .unwrap();
        assert_eq!(request.method(), reqwest::Method::GET);
        assert_eq!(request.url().as_str(), url);
        assert_eq!(request.headers()["x-xai-token-auth"], "xai-grok-cli");
        assert!(request.headers()[header::AUTHORIZATION].is_sensitive());
        assert!(!format!("{request:?}").contains(FIXTURE_TOKEN));
    }

    #[tokio::test]
    async fn grok_credit_usage_handles_zero_and_rejects_without_exposing_the_body() {
        let body = r#"{"config":{"used":{"val":"0"},"monthlyLimit":{"val":200},"creditUsagePercent":0,"currentPeriod":{"type":"USAGE_PERIOD_TYPE_WEEKLY","end":"2026-12-20T00:00:00Z"}},"usage":{"creditUsage":15},"account":"fixture-secret"}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let report = synthetic_response(Source::Grok, response.as_bytes()).await;
        assert_eq!(report["status"], "available");
        let window = &report["windows"][0];
        assert_eq!(window["id"], "weekly");
        assert_eq!(window["usedPct"], 0.0);
        assert_eq!(window["resetsAt"], "2026-12-20T00:00:00.000Z");
        let balance = &report["balances"][0];
        assert_eq!(balance["id"], "monthly_credits");
        assert_eq!(balance["used"], 0.0);
        assert_eq!(balance["remaining"], 200.0);
        assert_eq!(balance["limit"], 200.0);
        assert!(!report.to_string().contains(FIXTURE_TOKEN));

        let rejected = synthetic_response(
            Source::Grok,
            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 14\r\n\r\nfixture-secret",
        )
        .await;
        assert_eq!(
            rejected,
            json!({"status":"unavailable","problem":{"kind":"rejected","status":403}})
        );
    }

    #[test]
    fn zai_request_uses_the_pinned_subscription_endpoint() {
        for meter in [Meter::Key, Meter::Credits, Meter::Global, Meter::China] {
            assert!(endpoint(Source::Zai, Some(meter)).is_none());
        }
        let url = endpoint(Source::Zai, None).unwrap();
        assert_eq!(url, "https://api.z.ai/api/biz/subscription/list");
        let request = request(&client().unwrap(), Source::Zai, url, FIXTURE_TOKEN)
            .build()
            .unwrap();
        assert_eq!(request.method(), reqwest::Method::GET);
        assert_eq!(request.url().as_str(), url);
        assert_eq!(request.headers()[header::ACCEPT], "application/json");
        let auth = &request.headers()[header::AUTHORIZATION];
        assert_eq!(auth, "Bearer fixture-secret");
        assert!(auth.is_sensitive());
        assert!(!format!("{request:?}").contains(FIXTURE_TOKEN));
    }

    #[tokio::test]
    async fn zai_http_success_normalizes_subscription_and_sanitizes_rejections() {
        async fn report(body: &'static str) -> Value {
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            synthetic_response(Source::Zai, response.as_bytes()).await
        }

        let available = report(r#"{"data":[{"productName":"GLM Coding Max","status":"VALID","purchaseTime":"2026-01-12 16:55:13","valid":"2026-02-12 16:55:13-2026-03-12 16:55:13"},{"productName":"Older plan"}]}"#).await;
        assert_eq!(
            available,
            json!({
                "status":"available", "planLabel":"GLM Coding Max", "windows":[],
                "details":[
                    {"id":"status","label":"Status","value":"VALID"},
                    {"id":"valid","label":"Valid","value":"2026-02-12 16:55:13-2026-03-12 16:55:13"},
                    {"id":"purchase_time","label":"Purchased","value":"2026-01-12 16:55:13"}
                ]
            })
        );
        assert_eq!(
            report(r#"{"success":true,"code":200,"data":[]}"#).await,
            json!({"status":"unavailable","problem":{"kind":"no_quota","detail":"No active coding plan"}})
        );

        let rejected = report(r#"{"success":false,"code":403,"msg":"fixture-secret"}"#).await;
        assert_eq!(
            rejected,
            json!({"status":"unavailable","problem":{"kind":"rejected","status":403}})
        );
        let echoed = report(r#"{"data":[{"status":"Invalid token: fixture-secret"}]}"#).await;
        assert_eq!(echoed, error("Usage API returned an unsafe response."));
    }
}
