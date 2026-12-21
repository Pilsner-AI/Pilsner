use anyhow::{Context, Result, ensure};
use pilsner_client::{Auth, Client, ConnectionError};
use serde_json::{Value, json};
use tokio::time::{Duration, timeout};

async fn request(client: &mut Client, message: Value, reply: &str) -> Result<Value> {
    let id = message["requestId"].clone();
    client.send_session(message).await?;
    timeout(Duration::from_secs(10), async {
        loop {
            let wire = client.recv().await?;
            let message = &wire["message"];
            let payload = &message["payload"];
            if payload["requestId"] == id {
                ensure!(
                    message["type"] == reply,
                    "expected {reply}, received {}",
                    message["type"]
                );
                return Ok(payload.clone());
            }
        }
    })
    .await
    .context("frozen host reply timed out")?
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let endpoint = args.next().context("expected endpoint")?;
    let version = args.next().context("expected release")?;
    let root = args.next().context("expected workspace")?;
    let password = std::env::var("FROZEN_FIXTURE_PASSWORD")?;
    let error = Client::connect(&endpoint, Auth::Password("wrong-fixture-password".into()))
        .await
        .err()
        .context("expected rejection")?;
    ensure!(
        matches!(
            error.downcast_ref::<ConnectionError>(),
            Some(ConnectionError::Authentication) | Some(ConnectionError::Rejected { .. })
        ),
        "unexpected rejection: {error}"
    );
    let mut client = Client::connect(&endpoint, Auth::Password(password)).await?;
    ensure!(
        client.info["version"] == version,
        "unexpected host release: {}",
        client.info["version"]
    );
    let features = &client.info["features"];
    ensure!(
        features["binaryChunkingV1"] == true
            && features["frameCodecs"]
                .as_array()
                .is_some_and(|codecs| codecs.iter().any(|codec| codec == "deflate-raw")),
        "frozen host did not advertise the expected frame transport"
    );
    let snapshot = request(
        &mut client,
        json!({"type":"get_providers_snapshot_request","cwd":root,"requestId":"providers"}),
        "get_providers_snapshot_response",
    )
    .await?;
    let entries = snapshot["entries"]
        .as_array()
        .context("frozen host did not return legacy entries")?;
    ensure!(
        entries.iter().any(|entry| entry["provider"] == "codex"),
        "Codex absent from provider catalog"
    );
    ensure!(
        entries
            .iter()
            .all(|entry| entry["status"] != "ready" || entry["enabled"] == false),
        "A native provider was unexpectedly ready"
    );
    let status = request(
        &mut client,
        json!({"type":"checkout_status_request","cwd":root,"requestId":"checkout"}),
        "checkout_status_response",
    )
    .await?;
    ensure!(
        status["error"].is_null()
            && status["isGit"] == true
            && status["currentBranch"] == "frozen-fixture",
        "synthetic checkout not observed: {status}"
    );
    ensure!(
        status["repoRoot"] == root && status["isDirty"] == true,
        "incorrect checkout facts: {status}"
    );
    let projects = request(
        &mut client,
        // A compressible request above the codec threshold must survive
        // Rust encoding, the frozen server's decoder and the reverse trip.
        json!({"type":"project.list.request","requestId":"projects-".repeat(500)}),
        "project.list.response",
    )
    .await?;
    ensure!(
        projects["projects"].as_array().is_some_and(Vec::is_empty),
        "fresh frozen host unexpectedly has projects"
    );
    println!(
        "PASS Paseo {version}: rejected wrong credentials, provider discovery ({} entries), dirty Git checkout inspection and compressed project list round trip",
        entries.len()
    );
    client.close().await
}
