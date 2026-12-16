//! Host-side project icons; uploaded bytes never enter directory projections.
use super::{Host, session_frame};
use crate::{access::Principal, project_icon_image::validate};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use pilsner_storage::Project;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc};

const SET: &str = "project.icon.set.request";
const GET: &str = "project.icon.get.request";
const LEGACY: &str = "project_icon_request";
const LIMIT: usize = 512 * 1024;

pub(super) fn reject(m: &Value, bytes: usize, active: usize) -> Option<Value> {
    let string = |key: &str, max| {
        m[key]
            .as_str()
            .is_some_and(|v| !v.is_empty() && v.len() <= max)
    };
    let valid = string("requestId", 512)
        && if m["type"] == LEGACY {
            string("cwd", 8192)
        } else {
            string("projectId", 256)
        };
    if !valid
        || bytes
            > if m["type"] == SET {
                768 * 1024
            } else {
                16 * 1024
            }
    {
        return Some(session_frame(
            "rpc_error",
            json!({
                "requestType":m["type"], "code":"invalid_request", "error":"Invalid project icon request",
                "requestId":m["requestId"].as_str().filter(|v| v.len()<=512).unwrap_or_default()
            }),
        ));
    }
    if active >= 32 || (m["type"] == SET && active >= 4) {
        return Some(answer(m, Err(anyhow::anyhow!("busy"))));
    }
    None
}

fn answer(m: &Value, result: Result<Value>) -> Value {
    let error = result
        .is_err()
        .then_some("Project icon unavailable or invalid");
    let mut payload = json!({"requestId":m["requestId"],"error":error});
    let kind = if m["type"] == SET {
        payload["accepted"] = json!(result.is_ok());
        "project.icon.set.response"
    } else {
        payload["icon"] = result.unwrap_or(Value::Null);
        if m["type"] == LEGACY {
            "project_icon_response"
        } else {
            "project.icon.get.response"
        }
    };
    let key = if m["type"] == LEGACY {
        "cwd"
    } else {
        "projectId"
    };
    payload[key] = m[key].clone();
    session_frame(kind, payload)
}

fn revision(mime: &str, data: &str) -> String {
    let digest = Sha256::new()
        .chain_update(mime.as_bytes())
        .chain_update([0])
        .chain_update(data.as_bytes())
        .finalize();
    format!("custom:{}", base16ct::lower::encode_string(&digest))
}

async fn resolve(h: &Host, m: &Value) -> Result<Project> {
    let cwd = if m["type"] == LEGACY {
        let path = Path::new(m["cwd"].as_str().context("cwd")?);
        ensure!(path.is_absolute(), "absolute cwd required");
        Some(
            tokio::fs::canonicalize(path)
                .await?
                .to_str()
                .context("cwd")?
                .to_owned(),
        )
    } else {
        None
    };
    let id = m["projectId"].as_str().unwrap_or_default().to_owned();
    let record =
        h.db.call(move |db| {
            if let Some(cwd) = cwd {
                return db.project(&db.settings_project(&cwd)?.context("inactive project")?);
            }
            let p = db.project(&id)?;
            ensure!(
                db.settings_project(&p.root)?.as_ref() == Some(&p.id),
                "inactive project"
            );
            Ok(p)
        })
        .await?;
    let home = tokio::fs::canonicalize(&h.home).await?;
    let root = Path::new(&record.root);
    ensure!(
        root.is_absolute() && !root.starts_with(&home) && !home.starts_with(root),
        "private path"
    );
    Ok(record)
}

fn authorized(h: &Host, p: &Principal, method: &str, project: &Project) -> Result<()> {
    let scope = json!({"cwd":project.root,"projectId":project.id,"repoRoot":project.root});
    p.check(h.policy.as_ref(), "project.list.request", &Value::Null)?;
    p.check(h.policy.as_ref(), method, &scope)?;
    if method == SET {
        p.check(h.policy.as_ref(), "project.rename", &scope)
    } else {
        p.check(h.policy.as_ref(), "file.read", &scope)
    }
}

fn decode(source: Value) -> Result<Option<(String, Vec<u8>)>> {
    match source["type"].as_str() {
        Some("automatic") => Ok(None),
        Some("upload") => {
            let data = source["data"].as_str().context("data")?;
            ensure!(data.len() <= LIMIT.div_ceil(3) * 4, "too large");
            let bytes = STANDARD.decode(data)?;
            let mime = validate(&bytes, false).context("invalid image")?;
            Ok(Some((revision(mime, data), bytes)))
        }
        _ => anyhow::bail!("invalid source"),
    }
}

async fn execute(h: Arc<Host>, who: Principal, m: &mut Value) -> Result<Value> {
    let method = match m["type"].as_str() {
        Some(SET) => SET,
        Some(GET) => GET,
        _ => LEGACY,
    };
    who.check(h.policy.as_ref(), "project.list.request", &Value::Null)?;
    let permit = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        h.project_edits.clone().acquire_owned(),
    )
    .await??;
    let project = resolve(&h, m).await?;
    authorized(&h, &who, method, &project)?;
    let id = project.id.clone();
    if method == SET {
        let source = m["source"].take();
        let (_permit, icon) = tokio::task::spawn_blocking(move || (permit, decode(source))).await?;
        let icon = icon?;
        let policy = h.policy.clone();
        let events = h.events.clone();
        let actor = who.clone();
        let target = project.clone();
        h.db.call(move |db| {
            let scope = json!({"projectId":id,"cwd":target.root,"repoRoot":target.root});
            actor.check(policy.as_ref(), "project.list.request", &Value::Null)?;
            actor.check(policy.as_ref(), SET, &scope)?;
            actor.check(policy.as_ref(), "project.rename", &scope)?;
            db.set_project_icon(
                &id,
                icon.as_ref()
                    .map(|(rev, data)| (rev.as_str(), data.as_slice())),
            )?;
            let _ = events.send(json!({"projectChanged":id}));
            Ok(())
        })
        .await?;
        return Ok(Value::Null);
    }
    let custom = if method == GET
        && let Some(rev) = project.custom_icon_revision.clone()
    {
        let bytes = h.db.call(move |db| db.project_icon(&id, &rev)).await?;
        Some(bytes)
    } else {
        None
    };
    let path = project.root.clone();
    let expected = project.custom_icon_revision.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Value> {
        let _permit = permit;
        if let Some(bytes) = custom {
            let mime = validate(&bytes, false).context("invalid stored icon")?;
            let data = STANDARD.encode(bytes);
            ensure!(
                Some(revision(mime, &data)) == expected,
                "icon revision mismatch"
            );
            return Ok(json!({"mimeType":mime,"data":data}));
        }
        let mut mime = None;
        let image = pilsner_workspaces::project_icons::discover(Path::new(&path), |bytes| {
            mime = validate(bytes, true);
            mime.is_some()
        });
        Ok(match image {
            Some(bytes) => json!({"mimeType":mime,"data":STANDARD.encode(bytes)}),
            None => Value::Null,
        })
    })
    .await??;
    let latest = resolve(&h, m).await?;
    ensure!(
        latest.id == project.id
            && latest.root == project.root
            && (method == LEGACY || latest.custom_icon_revision == project.custom_icon_revision),
        "project changed"
    );
    authorized(&h, &who, method, &latest)?;
    Ok(result)
}

pub(super) async fn reply(host: Arc<Host>, principal: Principal, mut request: Value) -> Value {
    let result = execute(host, principal, &mut request).await;
    answer(&request, result)
}
