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
    let Ok(response) = client
        .get(url)
        .bearer_auth(token)
        .header(header::ACCEPT, "application/json")
        .send()
        .await
    else {
        return error("Usage HTTPS request failed or timed out.");
    };
    read(source, response).await
}

async fn read(source: Source, mut response: reqwest::Response) -> Value {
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
        Ok(body) => normalize::normalize(source, &body),
        Err(_) => error("Usage API returned invalid JSON."),
    }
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

    async fn synthetic_response(response: &'static [u8]) -> Value {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let peer = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut received = Vec::new();
            while !received.ends_with(b"\r\n\r\n") {
                assert!(received.len() < 4096);
                received.push(socket.read_u8().await.unwrap());
            }
            socket.write_all(response).await.unwrap();
            socket.shutdown().await.unwrap();
        });
        let response = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
            .get(format!("http://{address}"))
            .send()
            .await
            .unwrap();
        let report = read(Source::OpenrouterHost, response).await;
        peer.await.unwrap();
        report
    }

    #[tokio::test]
    async fn transport_bounds_responses_and_reports_rate_limit_without_body() {
        let rejected = synthetic_response(
            b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 14\r\n\r\nfixture-secret",
        )
        .await;
        assert_eq!(rejected["problem"]["status"], 401);
        assert!(!rejected.to_string().contains("fixture-secret"));

        let limited = synthetic_response(
            b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 75\r\nContent-Length: 0\r\n\r\n",
        )
        .await;
        let retry_at = DateTime::parse_from_rfc3339(limited["retryAt"].as_str().unwrap()).unwrap();
        assert!((70..=75).contains(&retry_at.signed_duration_since(Utc::now()).num_seconds()));

        let oversized =
            synthetic_response(b"HTTP/1.1 200 OK\r\nContent-Length: 524289\r\n\r\n").await;
        assert_eq!(oversized["error"], "Usage response exceeds the size limit.");
    }
}
