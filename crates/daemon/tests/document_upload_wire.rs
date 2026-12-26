#![cfg(unix)]

#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Context, Result};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{create_password_verifier, init_home, serve};
use serde_json::{Value, json};
use std::{fs, time::Duration};

async fn response(client: &mut Client, id: &str, kind: &str) -> Result<Value> {
    // The client starts its 60 s receipt deadline after FileEnd. Uploads
    // acknowledge only after both data and directory entries are durable.
    let deadline = if kind == "file.upload.response" {
        60
    } else {
        10
    };
    tokio::time::timeout(Duration::from_secs(deadline), async {
        loop {
            let message = client.recv().await?["message"].clone();
            if message["payload"]["requestId"] == id {
                assert_eq!(message["type"], kind, "{message}");
                return Ok(message["payload"].clone());
            }
        }
    })
    .await
    .with_context(|| format!("waiting for {kind} ({id}) after {deadline}s"))?
}

async fn upload(
    client: &mut Client,
    id: &str,
    name: &str,
    mime: &str,
    bytes: &[u8],
) -> Result<Value> {
    const TIME: &str = "2026-01-01T00:00:00.000Z";
    client
        .send_session(json!({
            "type":"file.upload.request","requestId":id,"fileName":name,
            "mimeType":mime,"size":bytes.len(),"modifiedAt":TIME
        }))
        .await?;
    let metadata = serde_json::to_vec(&json!({
        "mime":mime,"size":bytes.len(),"encoding":"binary","fileName":name,"modifiedAt":TIME
    }))?;
    let begin = [&(metadata.len() as u16).to_be_bytes()[..], &metadata].concat();
    for (op, body) in [(0x10, begin.as_slice()), (0x11, bytes), (0x12, &[][..])] {
        client
            .send_binary([&[op, id.len() as u8], id.as_bytes(), body].concat())
            .await?;
    }
    response(client, id, "file.upload.response").await
}

#[tokio::test]
async fn document_receipts_are_private_and_preserve_composer_queue_metadata() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().canonicalize()?.join("host");
    init_home(&home)?;
    let password = "synthetic-upload-test-credential";
    fs::write(
        home.join("config.json"),
        serde_json::to_vec(&json!({
            "listen":"127.0.0.1:0","passwordVerifier":create_password_verifier(password)?,
            "providers":{"mock":{"adapter":"mock","probe":false}}
        }))?,
    )?;
    let daemon = DaemonFixture::start(&home, serve(home.clone(), None, None)).await?;
    let url = format!("ws://{}/ws", daemon.endpoint.listen);
    let mut browser = Client::connect(
        &url,
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;

    let config = br#"{"composer":"drop"}"#;
    let json = upload(
        &mut browser,
        "config",
        "config.json",
        "application/json",
        config,
    )
    .await?;
    assert!(json["error"].is_null(), "{json}");
    let descriptor = &json["file"];
    let id = descriptor["id"].as_str().context("missing upload ID")?;
    assert!(id.starts_with("upload_"));
    assert_eq!(
        descriptor,
        &json!({
            "type":"uploaded_file","id":id,"fileName":"config.json","mimeType":"application/json",
            "size":config.len(),"path":home.join("uploads").join(id).join("config.json")
        })
    );
    let markdown = upload(
        &mut browser,
        "notes",
        "notes.md",
        "text/markdown",
        "# Notes: caf\u{e9}".as_bytes(),
    )
    .await?;
    assert!(markdown["error"].is_null(), "{markdown}");
    assert!(
        upload(
            &mut browser,
            "bad-json",
            "bad.json",
            "application/json",
            b"{bad"
        )
        .await?["error"]
            .is_string()
    );
    assert!(
        upload(&mut browser, "bad-text", "bad.md", "text/markdown", b"\xff").await?["error"]
            .is_string()
    );

    let preview = |request_id| {
        json!({
            "type":"file_explorer_request","requestId":request_id,"cwd":temp.path(),
            "path":descriptor["path"],"mode":"file"
        })
    };
    browser.send_session(preview("owner-preview")).await?;
    let owner_file = response(&mut browser, "owner-preview", "file_explorer_response").await?;
    assert_eq!(owner_file["file"]["content"], std::str::from_utf8(config)?);
    assert_eq!(owner_file["file"]["kind"], "text");
    assert_eq!(owner_file["file"]["mimeType"], "application/json");

    let mut other = Client::connect(&url, Auth::Password(password.into())).await?;
    other.send_session(preview("other-preview")).await?;
    let refused = response(&mut other, "other-preview", "file_explorer_response").await?;
    assert!(refused["file"].is_null());
    assert!(refused["error"].is_string());
    other.close().await?;

    let agent = browser
        .request(
            "agent.create",
            json!({
                "cwd":temp.path(),"provider":"mock","model":"one-minute-stream"
            }),
        )
        .await?;
    let agent = agent["id"].as_str().context("missing mock agent")?;
    browser
        .request(
            "agent.send",
            json!({"id":agent,"prompt":"Keep the next prompt queued."}),
        )
        .await?;
    let send = |request_id, attachments| {
        json!({
            "type":"send_agent_message_request","requestId":request_id,"messageId":request_id,
            "agentId":agent,"text":"Review the attachment","activeTurnBehavior":"queue","attachments":attachments
        })
    };

    let mut wrong_role = descriptor.clone();
    wrong_role["role"] = json!("image");
    let mut forged_path = descriptor.clone();
    forged_path["path"] = json!(home.join("config.json"));
    for (id, forged) in [("wrong-role", wrong_role), ("wrong-path", forged_path)] {
        browser.send_session(send(id, json!([forged]))).await?;
        assert_eq!(
            response(&mut browser, id, "send_agent_message_response").await?["accepted"],
            false
        );
    }
    fs::write(
        markdown["file"]["path"].as_str().unwrap(),
        vec![b'x'; "# Notes: caf\u{e9}".len()],
    )?;
    browser
        .send_session(send("altered-bytes", json!([markdown["file"]])))
        .await?;
    assert_eq!(
        response(&mut browser, "altered-bytes", "send_agent_message_response").await?["accepted"],
        false
    );

    let expected = json!([descriptor]);
    browser
        .send_session(send("valid-document", expected.clone()))
        .await?;
    let receipt = response(
        &mut browser,
        "valid-document",
        "send_agent_message_response",
    )
    .await?;
    assert_eq!(receipt["accepted"], true, "{receipt}");
    browser
        .send_session(json!({
            "type":"agent.queue.sync.request","requestId":"attachment-queue","args":{"agentId":agent}
        }))
        .await?;
    let queue = response(
        &mut browser,
        "attachment-queue",
        "agent.queue.sync.response",
    )
    .await?;
    assert!(queue["error"].is_null(), "{queue}");
    assert!(
        queue["snapshot"]["items"]
            .as_array()
            .context("missing queue snapshot")?
            .iter()
            .any(|item| item["value"]["attachments"] == expected),
        "{queue}"
    );
    daemon.stop(&mut browser).await
}
