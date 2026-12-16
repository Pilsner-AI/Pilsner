//! Host-side project icons; uploaded bytes never enter directory projections.
use super::{Host, directory_sync, project, session_frame};
use crate::{access::Principal, project_icon_image::validate};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use pilsner_storage::Project;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
};

const SET: &str = "project.icon.set.request";
const GET: &str = "project.icon.get.request";
const LEGACY: &str = "project_icon_request";
const LIMIT: usize = 512 * 1024;
const MAX_SCANS: usize = 128;
const MAX_CACHE_BYTES: usize = 1024 * 1024;
const NONE: &str = "automatic:none:v1";

#[derive(Default)]
pub(super) struct Cache {
    epoch: u64,
    bytes: usize,
    entries: HashMap<String, Observation>,
}

#[derive(Clone)]
struct Observation {
    root: String,
    revision: String,
    icon: Option<Arc<Value>>,
}

impl Observation {
    fn bytes(&self) -> usize {
        self.icon
            .as_ref()
            .and_then(|v| v["data"].as_str())
            .map_or(0, str::len)
    }
}

impl Cache {
    fn insert(&mut self, id: String, observation: Observation) -> bool {
        let old_bytes = self.entries.get(&id).map_or(0, Observation::bytes);
        let bytes = self.bytes - old_bytes + observation.bytes();
        if bytes > MAX_CACHE_BYTES
            || (self.entries.len() == MAX_SCANS && !self.entries.contains_key(&id))
        {
            return false;
        }
        self.entries.insert(id, observation);
        self.bytes = bytes;
        true
    }

    pub(super) fn invalidate(&mut self, id: &str) {
        self.epoch = self.epoch.wrapping_add(1);
        if let Some(entry) = self.entries.remove(id) {
            self.bytes -= entry.bytes();
        }
    }

    fn get(&self, project: &Project) -> Option<Option<Arc<Value>>> {
        self.entries
            .get(&project.id)
            .filter(|entry| entry.root == project.root)
            .map(|entry| entry.icon.clone())
    }
}

pub(super) type Snapshots = Arc<Mutex<Cache>>;
type Rows = Vec<(String, Value)>;

pub(super) struct Listing {
    epoch: u64,
    snapshots: Cache,
    pub rows: Rows,
}

impl Listing {
    pub(super) fn install(self, cache: &Snapshots) -> Result<()> {
        let mut current = cache.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(
            current.epoch == self.epoch,
            "Project icons changed during the list; retry"
        );
        *current = self.snapshots;
        Ok(())
    }
}

fn discover(path: &str) -> Observation {
    let mut mime = None;
    let image = pilsner_workspaces::project_icons::discover(Path::new(path), |bytes| {
        mime = validate(bytes, true);
        mime.is_some()
    });
    let (revision, icon) = match image.zip(mime) {
        Some((bytes, mime)) => {
            let data = STANDARD.encode(bytes);
            (
                revision("automatic", mime, &data),
                Some(Arc::new(json!({"mimeType":mime,"data":data}))),
            )
        }
        None => (NONE.to_string(), None),
    };
    Observation {
        root: path.to_owned(),
        revision,
        icon,
    }
}

fn private_root(path: &Path, home: &Path) -> bool {
    !path.is_absolute() || path.starts_with(home) || home.starts_with(path)
}

fn check_eligible(h: &Host, principal: &Principal, project: &Project, home: &Path) -> bool {
    project.id.len() <= 256
        && project.root.len() <= 8192
        && !private_root(Path::new(&project.root), home)
        && authorized(h, principal, GET, project).is_ok()
}

async fn observe(
    h: Arc<Host>,
    who: Principal,
    snapshots: &Snapshots,
    sequenced: bool,
) -> Result<Listing> {
    who.check(h.policy.as_ref(), "project.list.request", &Value::Null)?;
    let epoch = snapshots.lock().unwrap_or_else(|e| e.into_inner()).epoch;
    let permit = h
        .project_edits
        .clone()
        .try_acquire_owned()
        .context("Project icons busy; retry")?;
    let home = tokio::fs::canonicalize(&h.home).await?;
    let path = h.home.join("data/pilsner.db");
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let rows = super::Store::read_snapshot(&path, |db| {
            let mut projects = db.project_sync_rows()?;
            if !sequenced {
                projects.sort_unstable_by(|a, b| {
                    a.custom_name
                        .as_ref()
                        .unwrap_or(&a.name)
                        .cmp(b.custom_name.as_ref().unwrap_or(&b.name))
                        .then(a.id.cmp(&b.id))
                });
            }
            let mut eligible = Vec::with_capacity(MAX_SCANS);
            for p in &projects {
                if eligible.len() == MAX_SCANS {
                    break;
                }
                if p.custom_icon_revision.is_none()
                    && check_eligible(&h, &who, p, &home)
                    && db.settings_project(&p.root)?.as_ref() == Some(&p.id)
                {
                    eligible.push(p.id.clone());
                }
            }
            Ok((
                projects,
                eligible
                    .into_iter()
                    .collect::<std::collections::HashSet<_>>(),
            ))
        })?;
        let mut snapshots = Cache {
            epoch,
            ..Default::default()
        };
        let mut result = Vec::with_capacity(rows.0.len());
        for p in rows.0 {
            let mut item = project(&p);
            if rows.1.contains(&p.id) && authorized(&h, &who, GET, &p).is_ok() {
                let observation = discover(&p.root);
                let revision = observation.revision.clone();
                if snapshots.insert(p.id.clone(), observation) {
                    item["projectIconRevision"] = json!(revision);
                }
            }
            result.push((p.id, item));
        }
        Ok(Listing {
            epoch,
            snapshots,
            rows: result,
        })
    })
    .await?
}

pub(super) async fn event(
    h: &Host,
    who: &Principal,
    project_record: &Project,
    snapshots: &Snapshots,
) -> Result<Value> {
    let mut item = project(project_record);
    if project_record.custom_icon_revision.is_some() {
        return Ok(item);
    }
    let Ok(permit) = h.project_edits.clone().try_acquire_owned() else {
        return Ok(item);
    };
    let home = tokio::fs::canonicalize(&h.home).await?;
    if !check_eligible(h, who, project_record, &home) {
        return Ok(item);
    }
    let path = project_record.root.clone();
    let activity_path = path.clone();
    let active =
        h.db.call(move |db| db.settings_project(&activity_path))
            .await?;
    if active.as_ref() != Some(&project_record.id) {
        return Ok(item);
    }
    let epoch = snapshots.lock().unwrap_or_else(|e| e.into_inner()).epoch;
    let observation = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        discover(&path)
    })
    .await?;
    authorized(h, who, GET, project_record)?;
    let revision = observation.revision.clone();
    let mut cache = snapshots.lock().unwrap_or_else(|e| e.into_inner());
    if epoch == cache.epoch && cache.insert(project_record.id.clone(), observation) {
        item["projectIconRevision"] = json!(revision);
    }
    Ok(item)
}

pub(super) async fn list(
    h: Arc<Host>,
    who: Principal,
    request: Value,
    snapshots: Snapshots,
) -> Value {
    let result = async {
        let sequenced = request.get("sync").is_some();
        if sequenced {
            directory_sync::validate_project_request(&request)?;
        }
        let index = directory_sync::Scope::Projects.lock(&h).await;
        let mut listing = observe(h.clone(), who.clone(), &snapshots, sequenced).await?;
        who.check(h.policy.as_ref(), "project.list.request", &request)?;
        let rows = std::mem::take(&mut listing.rows);
        let mut payload = json!({"requestId":request["requestId"]});
        if sequenced {
            let (projects, sync) =
                directory_sync::project_list(&h, &request["sync"], rows, index).await?;
            payload["projects"] = Value::Array(projects);
            payload["sync"] = sync;
        } else {
            // Legacy lists can still subscribe to sequenced project changes.
            let mut index = index;
            for (id, row) in &rows {
                index
                    .replace(id, Some(row))
                    .context("project version limit")?;
            }
            payload["projects"] = Value::Array(rows.into_iter().map(|(_, row)| row).collect());
        }
        listing.install(&snapshots)?;
        Ok::<_, anyhow::Error>(session_frame("project.list.response", payload))
    }
    .await;
    result.unwrap_or_else(|e| session_frame("rpc_error", json!({
        "requestId":request["requestId"],"requestType":"project.list.request","code":"invalid_request","error":e.to_string()
    })))
}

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

fn revision(source: &str, mime: &str, data: &str) -> String {
    let digest = Sha256::new()
        .chain_update(mime.as_bytes())
        .chain_update([0])
        .chain_update(data.as_bytes())
        .finalize();
    format!("{source}:{}", base16ct::lower::encode_string(&digest))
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
    ensure!(!private_root(root, &home), "private path");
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
            Ok(Some((revision("custom", mime, data), bytes)))
        }
        _ => anyhow::bail!("invalid source"),
    }
}

async fn execute(
    h: Arc<Host>,
    who: Principal,
    m: &mut Value,
    snapshots: Snapshots,
) -> Result<Value> {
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
            snapshots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .invalidate(&id);
            let _ = events.send(json!({"projectChanged":id,"iconReset":true}));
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
    let cached = if method == GET && expected.is_none() {
        snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&project)
    } else {
        None
    };
    let result = if let Some(cached) = cached {
        cached.as_deref().cloned().unwrap_or(Value::Null)
    } else {
        tokio::task::spawn_blocking(move || -> Result<Value> {
            let _permit = permit;
            if let Some(bytes) = custom {
                let mime = validate(&bytes, false).context("invalid stored icon")?;
                let data = STANDARD.encode(bytes);
                ensure!(
                    Some(revision("custom", mime, &data)) == expected,
                    "icon revision mismatch"
                );
                return Ok(json!({"mimeType":mime,"data":data}));
            }
            Ok(discover(&path)
                .icon
                .as_deref()
                .cloned()
                .unwrap_or(Value::Null))
        })
        .await??
    };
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

pub(super) async fn reply(
    host: Arc<Host>,
    principal: Principal,
    mut request: Value,
    snapshots: Snapshots,
) -> Value {
    let result = execute(host, principal, &mut request, snapshots).await;
    answer(&request, result)
}
