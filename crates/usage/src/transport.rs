use crate::{Meter, Native, Source, iso, normalize};
use chrono::{DateTime, Utc};
use reqwest::{Client, ClientBuilder, StatusCode, header};
use serde_json::{Value, json};
use std::time::Duration;

const BODY_LIMIT: usize = 512 * 1024;
const CODEX_USAGE_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)";
const GO_CONSOLE: &str = "https://opencode.ai/console/api/go/status";

#[derive(Clone, Copy)]
enum Payload {
    Provider(Source, Option<Meter>),
    GoConsole,
}

impl From<Source> for Payload {
    fn from(source: Source) -> Self {
        Self::Provider(source, None)
    }
}

impl Payload {
    fn source(self) -> Source {
        match self {
            Self::Provider(source, _) => source,
            Self::GoConsole => Source::OpencodeGo,
        }
    }

    fn parse(self, data: &Value) -> Value {
        match self {
            Self::Provider(Source::OpenrouterHost, meter) => {
                normalize::router_native(data, matches!(meter, Some(Meter::Credits)))
            }
            Self::Provider(Source::OpencodeGo, _) => normalize::go_usage_native(data),
            Self::GoConsole => normalize::go_console(data),
            Self::Provider(source, _) => normalize::normalize(source, data),
        }
    }
}

pub(crate) fn endpoint(source: Source, meter: Option<Meter>) -> Option<&'static str> {
    Some(match (source, meter) {
        (Source::Codex, None) => "https://chatgpt.com/backend-api/wham/usage",
        (Source::OpenrouterHost, None | Some(Meter::Key)) => "https://openrouter.ai/api/v1/key",
        (Source::OpenrouterHost, Some(Meter::Credits)) => "https://openrouter.ai/api/v1/credits",
        (Source::Minimax, None | Some(Meter::Global)) => {
            "https://api.minimax.io/v1/token_plan/remains"
        }
        (Source::Minimax, Some(Meter::China)) => "https://api.minimaxi.com/v1/token_plan/remains",
        (Source::Copilot, None) => "https://api.github.com/copilot_internal/user",
        (Source::Cursor, None) => {
            "https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage"
        }
        (Source::Grok, None) => "https://cli-chat-proxy.grok.com/v1/billing?format=credits",
        (Source::Kimi, None) => "https://api.kimi.com/coding/v1/usages",
        (Source::Kimi, Some(Meter::Global)) => "https://api.kimi.ai/coding/v1/usages",
        (Source::Zai, None) => "https://api.z.ai/api/biz/subscription/list",
        (Source::OpencodeGo, None) => "https://opencode.ai/zen/go/v1/usage",
        _ => return None,
    })
}

pub(crate) fn client() -> Option<Client> {
    client_builder().https_only(true).build().ok()
}

fn client_builder() -> ClientBuilder {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(4))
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
    if source == Source::OpencodeGo {
        return fetch_go(client, GO_CONSOLE, url, &token).await;
    }
    fetch_at(client, Payload::Provider(source, native.meter), url, &token).await
}

async fn fetch_go(client: &Client, console: &str, usage: &str, token: &str) -> Value {
    let console = tokio::time::timeout(
        Duration::from_secs(3),
        fetch_at(client, Payload::GoConsole, console, token),
    )
    .await;
    if let Ok(report) = console
        && report["status"] == "available"
    {
        return report;
    }
    fetch_at(client, Source::OpencodeGo, usage, token).await
}

async fn fetch_at(client: &Client, payload: impl Into<Payload>, url: &str, token: &str) -> Value {
    let payload = payload.into();
    let Ok(response) = request(client, payload.source(), url, token).send().await else {
        return error("Usage HTTPS request failed or timed out.");
    };
    read(payload, response, token).await
}

fn request(client: &Client, source: Source, url: &str, token: &str) -> reqwest::RequestBuilder {
    let request = match source {
        Source::Cursor => client
            .post(url)
            .header(header::CONTENT_TYPE, "application/json")
            .header("connect-protocol-version", "1")
            .body("{}"),
        _ => client.get(url),
    };
    let request = request.header(header::ACCEPT, "application/json");
    if source == Source::Copilot {
        let mut auth = header::HeaderValue::from_str(&format!("token {token}"))
            .expect("usage token is validated as printable ASCII");
        auth.set_sensitive(true);
        return request
            .header(header::AUTHORIZATION, auth)
            .header("editor-version", "vscode/1.96.2")
            .header("editor-plugin-version", "copilot-chat/0.26.7")
            .header(header::USER_AGENT, "GitHubCopilotChat/0.26.7")
            .header("x-github-api-version", "2025-04-01");
    }
    let request = request.bearer_auth(token);
    match source {
        Source::Codex => request.header(header::USER_AGENT, CODEX_USAGE_AGENT),
        Source::Grok => request.header("x-xai-token-auth", "xai-grok-cli"),
        _ => request,
    }
}

async fn read(payload: Payload, mut response: reqwest::Response, token: &str) -> Value {
    let source = payload.source();
    let status = response.status();
    if matches!(payload, Payload::Provider(Source::OpencodeGo, _))
        && status == StatusCode::FORBIDDEN
    {
        return normalize::go_no_subscription();
    }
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
            let unsafe_body = match source {
                Source::Codex => codex_echoes_credential(&body, token),
                Source::Kimi => normalize::kimi_echoes_credential(&body, token),
                _ => false,
            };
            if unsafe_body {
                return error("Usage API returned an unsafe response.");
            }
            let report = payload.parse(&body);
            let echoed = match source {
                Source::Copilot | Source::Zai => echoes_report_credential(&report, token),
                // MiniMax uses model_name verbatim in both the window ID and label.
                Source::Minimax => report["windows"].as_array().is_some_and(|windows| {
                    windows.iter().any(|row| {
                        row["label"]
                            .as_str()
                            .is_some_and(|label| label.contains(token))
                    })
                }),
                _ => false,
            };
            if echoed {
                return error("Usage API returned an unsafe response.");
            }
            report
        }
        Err(_) => error("Usage API returned invalid JSON."),
    }
}

fn codex_echoes_credential(raw: &Value, token: &str) -> bool {
    // Feature names can become URL-encoded IDs, so check the original text.
    let contains = |value: &Value| value.as_str().is_some_and(|s| s.contains(token));
    contains(&raw["plan_type"])
        || raw["additional_rate_limits"]
            .as_array()
            .is_some_and(|limits| {
                limits.iter().any(|limit| {
                    contains(&limit["limit_name"]) || contains(&limit["metered_feature"])
                })
            })
}

fn echoes_report_credential(report: &Value, token: &str) -> bool {
    // Copilot and Z.ai accept provider text in the plan and report details.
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
            if source == Source::Cursor {
                assert!(request.starts_with("post / http/1.1\r\n"));
                assert!(request.contains("\r\ncontent-type: application/json\r\n"));
                assert!(request.contains("\r\nconnect-protocol-version: 1\r\n"));
                assert!(request.contains("\r\ncontent-length: 2\r\n"));
                let mut body = [0; 2];
                socket.read_exact(&mut body).await.unwrap();
                assert_eq!(&body, b"{}");
            } else {
                assert!(request.starts_with("get / http/1.1\r\n"));
            }
            if source == Source::Copilot {
                assert!(request.contains("\r\nauthorization: token fixture-secret\r\n"));
                assert!(request.contains("\r\neditor-version: vscode/1.96.2\r\n"));
                assert!(request.contains("\r\neditor-plugin-version: copilot-chat/0.26.7\r\n"));
                assert!(request.contains("\r\nuser-agent: githubcopilotchat/0.26.7\r\n"));
                assert!(request.contains("\r\nx-github-api-version: 2025-04-01\r\n"));
            } else {
                assert!(request.contains("\r\nauthorization: bearer fixture-secret\r\n"));
            }
            assert!(request.contains("\r\naccept: application/json\r\n"));
            assert_eq!(
                request.contains("\r\nx-xai-token-auth: xai-grok-cli\r\n"),
                source == Source::Grok
            );
            socket.write_all(&response).await.unwrap();
            socket.shutdown().await.unwrap();
        });
        let client = client_builder().build().unwrap();
        let report = fetch_at(&client, source, &format!("http://{address}"), FIXTURE_TOKEN).await;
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
    fn router_selected_meter_controls_native_projection_and_units() {
        let body = json!({"data":{
            "usage_daily":0.125,"usage_weekly":2,"usage_monthly":3,
            "total_credits":10,"total_usage":12
        }});
        let key = Payload::Provider(Source::OpenrouterHost, None).parse(&body);
        assert_eq!(key["balances"][0]["used"], 0.125);
        assert_eq!(key["balances"][0]["unit"], "usd");
        assert_eq!(key["balances"].as_array().unwrap().len(), 3);
        let credits = Payload::Provider(Source::OpenrouterHost, Some(Meter::Credits)).parse(&body);
        assert_eq!(credits["balances"][0]["remaining"], -2.0);
        assert_eq!(credits["balances"][0]["tone"], "danger");
        assert_eq!(credits["balances"][0]["unit"], "usd");
        assert!(credits["balances"][0].get("used").is_none());
        let wrong = json!({"data":{"usage_daily":0.1,"usage_weekly":2,"usage_monthly":3}});
        assert_eq!(
            Payload::Provider(Source::OpenrouterHost, Some(Meter::Credits)).parse(&wrong),
            error("OpenRouter returned invalid usage data.")
        );
        let missing = json!({"data":{"usage_daily":0.1,"usage_weekly":2}});
        assert_eq!(
            Payload::Provider(Source::OpenrouterHost, Some(Meter::Key)).parse(&missing),
            error("OpenRouter returned invalid usage data.")
        );
    }

    async fn scripted_go(steps: &[(&'static str, &'static str, &'static str)]) -> Value {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let steps = steps.to_vec();
        let server = tokio::spawn(async move {
            for (path, status, body) in steps {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut received = Vec::new();
                while !received.ends_with(b"\r\n\r\n") {
                    assert!(received.len() < 4096);
                    received.push(socket.read_u8().await.unwrap());
                }
                let text = String::from_utf8(received).unwrap().to_ascii_lowercase();
                assert!(text.starts_with(&format!("get {path} http/1.1\r\n")));
                assert!(text.contains("\r\nauthorization: bearer fixture-secret\r\n"));
                assert!(!text.contains("x-org-id"));
                socket.write_all(format!(
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()
                ).as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        let report = fetch_go(
            &client_builder().build().unwrap(),
            &format!("http://{addr}/console"),
            &format!("http://{addr}/usage"),
            FIXTURE_TOKEN,
        )
        .await;
        server.await.unwrap();
        report
    }

    #[tokio::test]
    async fn opencode_go_console_precision_and_fallback_match_workspace_key() {
        assert_eq!(GO_CONSOLE, "https://opencode.ai/console/api/go/status");
        assert_eq!(
            endpoint(Source::OpencodeGo, None),
            Some("https://opencode.ai/zen/go/v1/usage")
        );
        let result = scripted_go(&[("/console", "200 OK", r#"{
            "product":"go-teams","access":{"meters":{
                "fiveHour":{"limitMicroCents":"10000","usedMicroCents":"1234","resetsAt":"2027-01-02T00:00:00Z"},
                "week":{"limitMicroCents":0,"usedMicroCents":5,"resetsAt":"2027-01-02T00:00:00Z"},
                "month":{"limitMicroCents":100,"usedMicroCents":900,"resetsAt":"2027-01-31T00:00:00Z"}
            }},"private":"fixture-secret"
        }"#)]).await;
        assert_eq!(result["planLabel"], "Go");
        assert_eq!(result["windows"][0]["id"], "rolling");
        assert!((result["windows"][0]["usedPct"].as_f64().unwrap() - 12.34).abs() < 1e-9);
        assert_eq!(result["windows"][1]["id"], "monthly");
        assert_eq!(result["windows"][1]["usedPct"], 100.0);
        assert!(!result.to_string().contains(FIXTURE_TOKEN));
        let fallback = scripted_go(&[
            (
                "/console",
                "200 OK",
                r#"{"product":"go","access":{"meters":{"week":{"limitMicroCents":0}}}}"#,
            ),
            (
                "/usage",
                "200 OK",
                r#"{"usage":{
                "rolling":{"status":"ok","percent":12,"resetsAt":"2027-01-03T00:00:00Z"},
                "weekly":{"status":"ok","percent":2,"resetsAt":"2027-01-04T00:00:00Z"},
                "monthly":{"status":"ok","percent":1,"resetsAt":"2027-01-31T00:00:00Z"}
            }}"#,
            ),
        ])
        .await;
        assert_eq!(fallback["windows"].as_array().unwrap().len(), 3);
        assert_eq!(fallback["windows"][0]["usedPct"], 12.0);
        let inactive = scripted_go(&[
            ("/console", "401 Unauthorized", FIXTURE_TOKEN),
            ("/usage", "403 Forbidden", FIXTURE_TOKEN),
        ])
        .await;
        assert_eq!(inactive, normalize::go_no_subscription());
        let rejected = scripted_go(&[
            ("/console", "503 Service Unavailable", FIXTURE_TOKEN),
            ("/usage", "401 Unauthorized", FIXTURE_TOKEN),
        ])
        .await;
        assert_eq!(
            rejected,
            json!({"status":"unavailable","problem":{"kind":"rejected","status":401}})
        );
    }

    #[test]
    fn minimax_native_pins_the_two_coding_plan_regions() {
        for (meter, url) in [
            (None, "https://api.minimax.io/v1/token_plan/remains"),
            (
                Some(Meter::Global),
                "https://api.minimax.io/v1/token_plan/remains",
            ),
            (
                Some(Meter::China),
                "https://api.minimaxi.com/v1/token_plan/remains",
            ),
        ] {
            let pinned = endpoint(Source::Minimax, meter).unwrap();
            assert_eq!(pinned, url);
            let req = request(&client().unwrap(), Source::Minimax, pinned, FIXTURE_TOKEN)
                .build()
                .unwrap();
            assert_eq!(req.url().as_str(), url);
            assert_eq!(req.method(), reqwest::Method::GET);
            assert!(req.headers()[header::AUTHORIZATION].is_sensitive());
        }
        assert!(endpoint(Source::Minimax, Some(Meter::Key)).is_none());
        assert!(endpoint(Source::Minimax, Some(Meter::Credits)).is_none());
    }

    #[tokio::test]
    async fn minimax_native_keeps_provider_text_and_rejections_off_the_wire() {
        async fn report(body: &str) -> Value {
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            synthetic_response(Source::Minimax, response.as_bytes()).await
        }
        let unavailable = json!({"status":"unavailable","problem":{
            "kind":"no_quota","detail":"No active coding plan"
        }});
        for body in [
            r#"{"base_resp":{"status_code":2062,"status_msg":"fixture-secret"},
                "model_remains":[{"model_name":"M2","current_interval_remaining_percent":70}]}"#,
            r#"{"base_resp":{"status_code":0},"model_remains":[]}"#,
        ] {
            assert_eq!(report(body).await, unavailable);
        }
        assert_eq!(
            report(r#"{"model_remains":[{"model_name":"echo-fixture-secret","current_interval_remaining_percent":75}]}"#).await,
            error("Usage API returned an unsafe response.")
        );
        let denied = synthetic_response(
            Source::Minimax,
            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 14\r\n\r\nfixture-secret",
        )
        .await;
        assert_eq!(
            denied,
            json!({"status":"unavailable","problem":{"kind":"rejected","status":403}})
        );
    }

    #[test]
    fn copilot_request_uses_the_fixed_github_endpoint_and_sensitive_token_auth() {
        for meter in [Meter::Key, Meter::Credits, Meter::Global, Meter::China] {
            assert!(endpoint(Source::Copilot, Some(meter)).is_none());
        }
        let url = endpoint(Source::Copilot, None).unwrap();
        assert_eq!(url, "https://api.github.com/copilot_internal/user");
        let req = request(&client().unwrap(), Source::Copilot, url, FIXTURE_TOKEN)
            .build()
            .unwrap();
        assert_eq!(req.method(), reqwest::Method::GET);
        assert_eq!(req.url().as_str(), url);
        assert!(req.body().is_none());
        let auth = &req.headers()[header::AUTHORIZATION];
        assert_eq!(auth, "token fixture-secret");
        assert!(auth.is_sensitive());
        assert!(!format!("{req:?}").contains(FIXTURE_TOKEN));
    }

    #[tokio::test]
    async fn copilot_native_sanitizes_quota_responses_rejections_and_redirects() {
        async fn report(body: &str) -> Value {
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            synthetic_response(Source::Copilot, response.as_bytes()).await
        }
        let available = report(r#"{"copilot_plan":"pro","quota_reset_date":"2027-01-02",
          "quota_reset_date_utc":"2027-01-02T12:30:00Z",
          "quota_snapshots":{"premium_interactions":{"entitlement":300,"remaining":0,"percent_remaining":0}},
          "private":"fixture-secret"}"#).await;
        assert_eq!(
            available,
            json!({"status":"available","planLabel":"pro","windows":[
                {"id":"premium_interactions","label":"Premium requests","usedPct":100.0,"remainingPct":0.0,
                 "resetsAt":"2027-01-02T12:30:00.000Z","tone":"danger","summary":true}
            ],"details":[
                {"id":"premium_remaining","label":"Premium requests remaining","value":"0 / 300"},
                {"id":"reset","label":"Quota reset","value":"2027-01-02"}
            ]})
        );
        let unlimited = report(r#"{"copilot_plan":"enterprise","quota_snapshots":{
          "premium_interactions":{"unlimited":true,"percent_remaining":100,"remaining":200,"entitlement":200}}}"#).await;
        assert_eq!(
            unlimited,
            json!({"status":"available","planLabel":"enterprise","windows":[]})
        );
        for body in [
            r#"{"copilot_plan":"Plan: fixture-secret"}"#,
            r#"{"quota_reset_date":"fixture-secret"}"#,
        ] {
            assert_eq!(
                report(body).await,
                error("Usage API returned an unsafe response.")
            );
        }
        for (code, status) in [(401, "401 Unauthorized"), (403, "403 Forbidden")] {
            let response =
                format!("HTTP/1.1 {status}\r\nContent-Length: 14\r\n\r\n{FIXTURE_TOKEN}");
            assert_eq!(
                synthetic_response(Source::Copilot, response.as_bytes()).await,
                json!({"status":"unavailable","problem":{"kind":"rejected","status":code}})
            );
        }
        let redirect = synthetic_response(
            Source::Copilot,
            b"HTTP/1.1 302 Found\r\nLocation: /do-not-forward\r\nContent-Length: 0\r\n\r\n",
        )
        .await;
        assert_eq!(redirect, error("Usage API returned HTTP 302."));
    }

    #[test]
    fn codex_request_uses_the_fixed_subscription_endpoint() {
        for meter in [Meter::Key, Meter::Credits, Meter::Global, Meter::China] {
            assert!(endpoint(Source::Codex, Some(meter)).is_none());
        }
        let url = endpoint(Source::Codex, None).unwrap();
        assert_eq!(url, "https://chatgpt.com/backend-api/wham/usage");
        let request = request(&client().unwrap(), Source::Codex, url, FIXTURE_TOKEN)
            .build()
            .unwrap();
        assert_eq!(request.method(), reqwest::Method::GET);
        let headers = request.headers();
        assert_eq!(headers[header::ACCEPT], "application/json");
        assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-secret");
        assert!(headers[header::AUTHORIZATION].is_sensitive());
        assert_eq!(headers[header::USER_AGENT], CODEX_USAGE_AGENT);
        assert!(!headers.contains_key("chatgpt-account-id"));
    }

    #[tokio::test]
    async fn codex_native_projects_quota_and_omits_identity_data() {
        let body = json!({
            "plan_type": "team",
            "email": FIXTURE_TOKEN,
            "account_id": "private-account-82",
            "organization_id": "private-org-65",
            "rate_limit": {
                "primary_window": {
                    "used_percent": "0", "limit_window_seconds": 18000, "reset_at": 1798779600
                },
                "secondary_window": {
                    "used_percent": 22.5, "limit_window_seconds": 604800, "reset_at": 1799366400
                }
            },
            "additional_rate_limits": [{
                "limit_name": "Extra models",
                "metered_feature": "fast/models",
                "rate_limit": {"primary_window": {"used_percent": 75, "limit_window_seconds": 18000}}
            }],
            "code_review_rate_limit": {
                "primary_window": {"used_percent": 18, "limit_window_seconds": 604800}
            },
            "spend_control": {"individual_limit": {
                "remaining_percent": 60, "unit": "usd", "limit": 10, "used": 4, "remaining": 6
            }},
            "credits": {"balance": "0"}
        });
        let available = codex_response(&body.to_string()).await;
        assert_eq!(available["status"], "available");
        assert_eq!(available["planLabel"], "team");
        let windows = available["windows"].as_array().unwrap();
        let measurements: Vec<_> = windows
            .iter()
            .map(|row| {
                (
                    row["id"].as_str().unwrap(),
                    row["usedPct"].as_f64().unwrap(),
                    row["summary"].as_bool().unwrap_or(false),
                )
            })
            .collect();
        assert_eq!(
            measurements,
            [
                ("five_hour", 0., true),
                ("weekly", 22.5, true),
                ("limit:fast%2Fmodels:five_hour", 75., false),
                ("code_review:weekly", 18., false),
                ("individual_limit", 40., true)
            ]
        );
        assert_eq!(windows[0]["resetsAt"], "2027-01-01T05:00:00.000Z");
        let balances = available["balances"].as_array().unwrap();
        assert_eq!(balances[0]["unit"], "usd");
        assert_eq!(balances[0]["remaining"], 6.);
        assert_eq!(balances[1]["unit"], "credits");
        assert_eq!(balances[1]["remaining"], 0.);
        let wire = available.to_string();
        for private in [
            "email",
            FIXTURE_TOKEN,
            "private-account-82",
            "private-org-65",
        ] {
            assert!(!wire.contains(private));
        }
    }

    async fn codex_response(body: &str) -> Value {
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        synthetic_response(Source::Codex, response.as_bytes()).await
    }

    #[tokio::test]
    async fn codex_native_rejects_unsafe_responses_and_reports_failures() {
        for body in [
            r#"{"plan_type":"Plan: fixture-secret"}"#,
            r#"{"additional_rate_limits":[{"limit_name":"fixture-secret","metered_feature":"safe"}]}"#,
            r#"{"additional_rate_limits":[{"limit_name":"Safe","metered_feature":"hidden/fixture-secret"}]}"#,
        ] {
            assert_eq!(
                codex_response(body).await,
                error("Usage API returned an unsafe response.")
            );
        }
        assert_eq!(
            codex_response("<html>fixture-secret</html>").await,
            error("Usage API returned invalid JSON.")
        );
        let no_quota = codex_response(r#"{"rate_limit":{"primary_window":null}}"#).await;
        assert_eq!(no_quota["problem"]["kind"], "no_quota");
        for (code, status) in [(401, "Unauthorized"), (403, "Forbidden")] {
            let response = format!(
                "HTTP/1.1 {code} {status}\r\nContent-Length: {}\r\n\r\n{FIXTURE_TOKEN}",
                FIXTURE_TOKEN.len()
            );
            assert_eq!(
                synthetic_response(Source::Codex, response.as_bytes()).await,
                json!({"status":"unavailable","problem":{"kind":"rejected","status":code}})
            );
        }
        let redirect = synthetic_response(
            Source::Codex,
            b"HTTP/1.1 302 Found\r\nLocation: /other-origin\r\nContent-Length: 0\r\n\r\n",
        )
        .await;
        assert_eq!(redirect, error("Usage API returned HTTP 302."));
    }

    #[test]
    fn cursor_request_matches_the_pinned_dashboard_rpc() {
        for meter in [Meter::Key, Meter::Credits, Meter::Global, Meter::China] {
            assert!(endpoint(Source::Cursor, Some(meter)).is_none());
        }
        let url = endpoint(Source::Cursor, None).unwrap();
        assert_eq!(
            url,
            "https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage"
        );
        let request = request(&client().unwrap(), Source::Cursor, url, FIXTURE_TOKEN)
            .build()
            .unwrap();
        assert_eq!(request.method(), reqwest::Method::POST);
        assert_eq!(request.url().as_str(), url);
        assert_eq!(request.headers()["connect-protocol-version"], "1");
        assert_eq!(request.headers()[header::CONTENT_TYPE], "application/json");
        assert_eq!(request.body().unwrap().as_bytes().unwrap(), b"{}");
        assert!(request.headers()[header::AUTHORIZATION].is_sensitive());
        assert!(!format!("{request:?}").contains(FIXTURE_TOKEN));
    }

    #[tokio::test]
    async fn cursor_native_preserves_plan_windows_and_spend_only_balances() {
        async fn report(body: &str) -> Value {
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            synthetic_response(Source::Cursor, response.as_bytes()).await
        }
        let windows = report(
            r#"{
            "billingCycleEnd":1800000000,
            "planUsage":{"totalPercentUsed":"0","autoPercentUsed":33,"apiPercentUsed":98,
                         "totalSpend":14700,"limit":11000},
            "private":"fixture-secret"
        }"#,
        )
        .await;
        assert_eq!(
            windows,
            json!({"status":"available","windows":[
                {"id":"plan_usage","label":"Total","usedPct":0.0,"remainingPct":100.0,
                 "resetsAt":"2027-01-15T08:00:00.000Z","summary":true,"tone":"ok"},
                {"id":"cursor_usage","label":"Cursor","usedPct":33.0,"remainingPct":67.0,
                 "resetsAt":"2027-01-15T08:00:00.000Z","tone":"ok"},
                {"id":"third_party_usage","label":"Third Party","usedPct":98.0,"remainingPct":2.0,
                 "resetsAt":"2027-01-15T08:00:00.000Z","tone":"danger"}
            ]})
        );
        let spend = report(
            r#"{
            "billingCycleEnd":"1800000000000",
            "planUsage":{"totalSpend":"751","remaining":1429,"limit":2180}
        }"#,
        )
        .await;
        assert_eq!(
            spend,
            json!({"status":"available","windows":[],"balances":[{
                "id":"plan_usage","label":"Plan usage","unit":"usd","used":7.51,
                "remaining":14.29,"limit":21.80,"resetsAt":"2027-01-15T08:00:00.000Z","shortLabel":"","tone":"ok"
            }]})
        );
        for (code, head) in [(401, "401 Unauthorized"), (403, "403 Forbidden")] {
            let response = format!("HTTP/1.1 {head}\r\nContent-Length: 14\r\n\r\n{FIXTURE_TOKEN}");
            assert_eq!(
                synthetic_response(Source::Cursor, response.as_bytes()).await,
                json!({"status":"unavailable","problem":{"kind":"rejected","status":code}})
            );
        }
        let redirect = synthetic_response(
            Source::Cursor,
            b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /do-not-forward\r\nContent-Length: 0\r\n\r\n",
        ).await;
        assert_eq!(redirect, error("Usage API returned HTTP 307."));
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
    fn kimi_request_targets_only_the_two_pinned_coding_endpoints() {
        let client = client().unwrap();
        for (meter, expected_url) in [
            (None, "https://api.kimi.com/coding/v1/usages"),
            (Some(Meter::Global), "https://api.kimi.ai/coding/v1/usages"),
        ] {
            let url = endpoint(Source::Kimi, meter).unwrap();
            assert_eq!(url, expected_url);
            let request = request(&client, Source::Kimi, url, FIXTURE_TOKEN)
                .build()
                .unwrap();
            assert_eq!(request.method(), reqwest::Method::GET);
            assert_eq!(request.url().as_str(), expected_url);
            assert_eq!(request.headers()[header::ACCEPT], "application/json");
            let auth = &request.headers()[header::AUTHORIZATION];
            assert_eq!(auth, "Bearer fixture-secret");
            assert!(auth.is_sensitive());
            assert!(!format!("{request:?}").contains(FIXTURE_TOKEN));
        }
        for meter in [Meter::Key, Meter::Credits, Meter::China] {
            assert!(endpoint(Source::Kimi, Some(meter)).is_none());
        }
    }

    #[tokio::test]
    async fn kimi_http_usage_normalizes_windows_without_exposing_credentials() {
        async fn report(body: &'static str) -> Value {
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            synthetic_response(Source::Kimi, response.as_bytes()).await
        }

        let available = report(
            r#"{
                "usage":{"limit":"100","remaining":"74","resetTime":"2026-02-11T17:32:50Z"},
                "limits":[
                    {"window":{"duration":300,"timeUnit":"TIME_UNIT_MINUTE"},
                     "detail":{"limit":"100","used":"100"}},
                    {"window":{"duration":"bad"},"detail":{}},
                    {"title":"Burst quota","limit":80,"remaining":20,"reset_at":"2026-02-10T16:30:00Z"}
                ],
                "private":"fixture-secret"
            }"#,
        )
        .await;
        assert_eq!(
            available,
            json!({"status":"available","windows":[
                {"id":"coding_usage","label":"Usage limit","usedPct":26.0,"remainingPct":74.0,
                 "resetsAt":"2026-02-11T17:32:50.000Z","tone":"ok","summary":true},
                {"id":"coding_limit_300_time_unit_minute","label":"5-hour limit","usedPct":100.0,
                 "remainingPct":0.0,"resetsAt":null,"tone":"danger"},
                {"id":"coding_limit_burst_quota","label":"Burst quota","usedPct":75.0,
                 "remainingPct":25.0,"resetsAt":"2026-02-10T16:30:00.000Z","tone":"warning"}
            ]})
        );

        for body in [
            r#"{"usage":{"limit":"100","remaining":"74","name":"fixture-secret"}}"#,
            r#"{"limits":[{"limit":"100","used":"10","window":{"duration":2,"timeUnit":"fixture-secret"}}]}"#,
        ] {
            assert_eq!(
                report(body).await,
                error("Usage API returned an unsafe response.")
            );
        }
        assert_eq!(
            report("fixture-secret").await,
            error("Usage API returned invalid JSON.")
        );
    }

    #[tokio::test]
    async fn kimi_http_rejection_and_redirect_do_not_trigger_another_request() {
        for (status, response) in [
            (
                401,
                b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 14\r\n\r\nfixture-secret".as_slice(),
            ),
            (
                403,
                b"HTTP/1.1 403 Forbidden\r\nContent-Length: 14\r\n\r\nfixture-secret".as_slice(),
            ),
        ] {
            assert_eq!(
                synthetic_response(Source::Kimi, response).await,
                json!({"status":"unavailable","problem":{"kind":"rejected","status":status}})
            );
        }

        let redirect = synthetic_response(
            Source::Kimi,
            b"HTTP/1.1 302 Found\r\nLocation: /do-not-forward\r\nConnection: close\r\nContent-Length: 14\r\n\r\nfixture-secret",
        )
        .await;
        assert_eq!(redirect, error("Usage API returned HTTP 302."));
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
