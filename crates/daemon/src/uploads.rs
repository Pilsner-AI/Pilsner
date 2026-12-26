//! A receipt refers to one authenticated host-local upload, never an arbitrary path.
use super::*;
use crate::access::Principal;
use crate::upload_frames::{Finished, Uploads};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

static PUBLICATION: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn owner(host: &Host, actor: &Principal) -> String {
    let mut hash = Sha256::new();
    hash.update(b"pilsner-upload-owner-v1\0");
    hash.update(host.server_id.as_bytes());
    hash.update(format!("\0{:?}\0", actor.origin));
    if let Some(session) = &actor.session {
        hash.update(session.as_bytes());
    }
    base16ct::lower::encode_string(&hash.finalize())
}

pub(super) async fn preview(
    host: &Host,
    actor: &Principal,
    m: &Value,
    binary: bool,
) -> Result<Vec<pilsner_workspace_bridge::Frame>> {
    ensure!(m["mode"] == "file", "upload directories are private");
    let path = dispatch::string(m, "path")?;
    let max = match m.get("maxBytes") {
        None => u64::MAX,
        Some(max) => max
            .as_u64()
            .filter(|v| *v > 0)
            .context("invalid preview limit")?,
    };
    let owner = owner(host, actor);
    let home = host.home.clone();
    let file =
        tokio::task::spawn_blocking(move || upload_store::preview(&home, &owner, &path, max))
            .await
            .context("preview unavailable")??;
    actor.check(host.policy.as_ref(), "file_explorer_request", m)?;
    pilsner_workspace_bridge::upload_preview(
        m,
        binary,
        file.bytes,
        file.mime,
        file.modified,
        format!("sha256:{}", file.revision),
    )
}

pub(super) fn announce(uploads: &mut Uploads, m: &Value) -> Result<()> {
    ensure!(cfg!(unix), "binary upload unavailable");
    ensure!(
        m["mimeType"].as_str().is_some_and(upload_store::supported),
        "unsupported upload MIME type"
    );
    ensure!(
        m["size"].as_u64().is_some_and(|v| v > 0
            && (!m["mimeType"]
                .as_str()
                .is_some_and(upload_store::is_document)
                || v <= upload_store::MAX_DOCUMENT)),
        "invalid upload size"
    );
    ensure!(
        m["modifiedAt"].is_string(),
        "missing upload modification time"
    );
    uploads.announce(m)
}

pub(super) async fn publish(host: &Host, actor: &Principal, file: Finished) -> Result<Value> {
    let slot = if upload_store::is_image(&file.mime_type) {
        Some(
            prompts::DECODERS
                .try_acquire()
                .context("image decoders busy; retry later")?,
        )
    } else {
        None
    };
    let owner = owner(host, actor);
    let policy = host.policy.clone();
    let actor = actor.clone();
    let home = host.home.clone();
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        if _slot.is_some() {
            inline_images::validate_bytes(&file.bytes, &file.mime_type)?;
        } else {
            validate_document(&file.mime_type, &file.bytes)?;
        }
        let _writer = PUBLICATION.lock().map_err(|_|anyhow::anyhow!("upload store unavailable"))?;
        let request = json!({"type":"file.upload.request","requestId":file.request_id,
            "fileName":file.file_name,"mimeType":file.mime_type,"size":file.bytes.len(),
            "modifiedAt":file.modified_at.and_then(chrono::DateTime::from_timestamp_millis).map(|t|t.to_rfc3339())});
        actor.check(policy.as_ref(), "file.upload.request", &request)?;
        upload_store::publish(&home,&owner,&file.file_name,&file.mime_type,&file.bytes)
    }).await.context("upload unavailable")?
}

fn validate_document(mime: &str, bytes: &[u8]) -> Result<()> {
    ensure!(
        upload_store::is_document(mime),
        "unsupported upload MIME type"
    );
    ensure!(
        !bytes.is_empty() && bytes.len() as u64 <= upload_store::MAX_DOCUMENT,
        "document upload exceeds its byte limit"
    );
    let text = std::str::from_utf8(bytes).context("document upload is not UTF-8")?;
    ensure!(!text.contains('\0'), "document upload contains NUL");
    if mime == "application/json" {
        serde_json::from_str::<Value>(text).map_err(|_| anyhow::anyhow!("invalid JSON upload"))?;
    }
    Ok(())
}

pub(super) async fn verify_documents(
    host: &Host,
    actor: &Principal,
    documents: Vec<Value>,
) -> Result<()> {
    if documents.is_empty() {
        return Ok(());
    }
    let owner = owner(host, actor);
    let home = host.home.clone();
    tokio::task::spawn_blocking(move || {
        for document in documents {
            ensure!(
                document.get("role").is_none()
                    && document["mimeType"]
                        .as_str()
                        .is_some_and(upload_store::is_document),
                "unsupported uploaded attachment role or MIME type"
            );
            upload_store::resolve(&home, &owner, &document)
                .context("invalid uploaded document receipt")?;
        }
        Ok(())
    })
    .await
    .context("document validation unavailable")?
}

pub(super) async fn resolve(
    host: &Host,
    actor: &Principal,
    raw: &Value,
    uploaded: Vec<Value>,
) -> Result<Vec<Value>> {
    if uploaded.is_empty() && (raw.is_null() || raw.as_array().is_some_and(Vec::is_empty)) {
        return Ok(vec![]);
    }
    let slot = prompts::DECODERS
        .try_acquire()
        .context("image decoders busy; retry later")?;
    let owner = owner(host, actor);
    let home = host.home.clone();
    let raw = raw.clone();
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let (mut images, mut remaining) = inline_images::normalize_with_budget(&raw)?;
        ensure!(
            images.len() + uploaded.len() <= inline_images::MAX_IMAGES,
            "too many images (maximum 8)"
        );
        for descriptor in uploaded {
            ensure!(
                descriptor["role"] == "image",
                "unsupported uploaded attachment role"
            );
            ensure!(
                descriptor["size"]
                    .as_u64()
                    .is_some_and(|v| v <= remaining as u64),
                "uploaded image exceeds remaining budget"
            );
            let bytes = upload_store::resolve(&home, &owner, &descriptor)
                .context("invalid uploaded image receipt")?;
            remaining = remaining
                .checked_sub(bytes.len())
                .context("image byte limit exceeded")?;
            images.push(json!({"mimeType":descriptor["mimeType"],"data":STANDARD.encode(bytes)}));
        }
        Ok(images)
    })
    .await
    .context("image validation unavailable")?
}
