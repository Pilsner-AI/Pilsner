//! Opt-in project suggestions from a metadata snapshot owned by the local operator.
//! On Unix, set data/project-suggestion-sources.json under the Pilsner home to
//! {"version":1,"codexThreadsDb":"/absolute/path/to/snapshot.sqlite"}.
//! Use a closed, checkpointed copy, not an index being modified by Codex.
//! An explicit absolute CLAUDE_CONFIG_DIR also opts in to Claude metadata.
use super::{Host, Origin, session_frame};
use crate::access::Principal;
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Days, SecondsFormat, Utc};
use futures_util::{StreamExt, stream};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::AsyncReadExt;

#[cfg(unix)]
mod claude;

const KIND: &str = "project.suggestions.request";
const RESPONSE: &str = "project.suggestions.response";
const CONFIG: &str = "data/project-suggestion-sources.json";
const MAX_CONFIG: u64 = 8192;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Sources {
    version: u8,
    codex_threads_db: PathBuf,
}

struct Row {
    cwd: String,
    updated_ms: i64,
    provider: &'static str,
}

fn claude_dir() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.parent().is_some())
}

pub(super) async fn available(h: &Host, origin: Origin) -> bool {
    cfg!(unix)
        && origin == Origin::Local
        && (claude_dir().is_some() || codex_configured(&h.home).await)
}

async fn codex_configured(home: &Path) -> bool {
    tokio::fs::symlink_metadata(home.join(CONFIG))
        .await
        .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_CONFIG)
}

pub(super) fn error(request: &Value, code: &str, text: &str) -> Value {
    session_frame(
        "rpc_error",
        json!({
            "requestId":request["requestId"], "requestType":KIND, "code":code, "error":text
        }),
    )
}

pub(super) async fn reply(h: &Host, principal: &Principal, request: &Value) -> Value {
    if principal.origin != Origin::Local
        || principal.check(h.policy.as_ref(), KIND, request).is_err()
        || principal
            .check(h.policy.as_ref(), "project.list.request", &Value::Null)
            .is_err()
    {
        return error(
            request,
            "access_denied",
            "Project suggestions require local owner access",
        );
    }
    let Some(limit) = request
        .get("limit")
        .map_or(Some(20), |v| v.as_u64().filter(|v| (1..=100).contains(v)))
        .map(|v| v as usize)
    else {
        return error(
            request,
            "invalid_request",
            "Limit must be between 1 and 100",
        );
    };
    if !request["requestId"]
        .as_str()
        .is_some_and(|v| !v.is_empty() && v.len() <= 256)
    {
        return error(request, "invalid_request", "Invalid request ID");
    }
    let providers = match request.get("providers") {
        None => None,
        Some(v) => match v.as_array() {
            Some(ids)
                if ids.len() <= 64
                    && ids
                        .iter()
                        .all(|id| id.as_str().is_some_and(|s| s.len() <= 128)) =>
            {
                Some(ids)
            }
            _ => return error(request, "invalid_request", "Invalid provider filter"),
        },
    };
    let since = match request.get("since") {
        None => (Utc::now() - Days::new(30)).timestamp_millis(),
        Some(v) => match v
            .as_str()
            .filter(|s| s.len() <= 64)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        {
            Some(t) => t.timestamp_millis(),
            None => return error(request, "invalid_since", "Invalid since timestamp"),
        },
    };
    if !available(h, principal.origin).await {
        return error(
            request,
            "project_suggestions_unconfigured",
            "No project suggestion source is configured",
        );
    }
    let response = |suggestions: Vec<Value>, errors: Vec<Value>| {
        session_frame(
            RESPONSE,
            json!({
                "requestId":request["requestId"], "suggestions":suggestions, "providerErrors":errors
            }),
        )
    };
    let includes = |id: &str| providers.is_none_or(|ids| ids.iter().any(|p| p == id));
    let codex = includes("codex") && codex_configured(&h.home).await;
    let claude = claude_dir().filter(|_| includes("claude"));
    if !codex && claude.is_none() {
        return response(vec![], vec![]);
    }
    let Ok(permit) = h.archive_queries.clone().try_acquire_owned() else {
        return error(request, "busy", "Project suggestions are busy");
    };
    let source = if codex {
        Some(source(&h.home).await)
    } else {
        None
    };
    let scan = tokio::task::spawn_blocking(move || {
        let mut rows = Vec::new();
        let mut errors = Vec::new();
        if let Some(source) = source {
            match source.and_then(|path| pilsner_storage::codex_thread_metadata(&path, since)) {
                Ok(items) => rows.extend(items.into_iter().map(|row| Row {
                    cwd: row.cwd,
                    updated_ms: row.updated_ms,
                    provider: "codex",
                })),
                Err(_) => errors.push(provider_error("codex")),
            }
        }
        #[cfg(unix)]
        if let Some(claude) = claude {
            match claude::metadata(&claude, since) {
                Ok(items) => rows.extend(items),
                Err(_) => errors.push(provider_error("claude")),
            }
        }
        (permit, rows, errors)
    });
    let Ok(Ok((_permit, rows, errors))) = tokio::time::timeout(Duration::from_secs(8), scan).await
    else {
        return error(
            request,
            "project_suggestions_failed",
            "Project suggestions could not be collected",
        );
    };
    let suggestions = tokio::time::timeout(Duration::from_secs(8), aggregate(h, rows, limit)).await;
    if principal.check(h.policy.as_ref(), KIND, request).is_err()
        || principal
            .check(h.policy.as_ref(), "project.list.request", &Value::Null)
            .is_err()
    {
        return error(
            request,
            "access_denied",
            "Project suggestions require local owner access",
        );
    }
    match suggestions {
        Ok(Ok(items)) => response(items, errors),
        _ => error(
            request,
            "project_suggestions_failed",
            "Project suggestions could not be collected",
        ),
    }
}

fn provider_error(provider: &str) -> Value {
    let message = if provider == "codex" {
        "Configured Codex thread snapshot could not be read"
    } else {
        "Configured Claude session metadata could not be read"
    };
    json!({"provider":provider,"message":message})
}

async fn source(home: &Path) -> Result<PathBuf> {
    let path = home.join(CONFIG);
    ensure!(
        tokio::fs::canonicalize(&path).await? == path,
        "Source manifest is redirected"
    );
    let mut file = tokio::fs::File::open(path).await?.take(MAX_CONFIG + 1);
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).await?;
    ensure!(
        bytes.len() as u64 <= MAX_CONFIG,
        "Source manifest is too large"
    );
    let sources: Sources = serde_json::from_slice(&bytes)?;
    ensure!(
        sources.version == 1 && sources.codex_threads_db.is_absolute(),
        "Invalid suggestion source"
    );
    Ok(sources.codex_threads_db)
}

async fn aggregate(h: &Host, rows: Vec<Row>, limit: usize) -> Result<Vec<Value>> {
    let home = std::env::home_dir().and_then(|path| path.canonicalize().ok());
    let private = h.home.canonicalize().context("Invalid host home")?;
    let allowed = |path: &Path| {
        path.parent().is_some()
            && home.as_deref() != Some(path)
            && !path.starts_with(&private)
            && !private.starts_with(path)
    };
    let mut unique = HashSet::new();
    let paths = rows
        .iter()
        .filter(|row| unique.insert(row.cwd.as_str()))
        .map(|row| row.cwd.clone())
        .collect::<Vec<_>>();
    let roots: HashMap<_, _> = stream::iter(paths)
        .map(|path| async {
            let cwd = Path::new(&path);
            if !cwd.is_absolute() || path.chars().any(char::is_control) || !allowed(cwd) {
                return None;
            }
            let cwd = tokio::fs::canonicalize(cwd).await.ok()?;
            if !allowed(&cwd) || !tokio::fs::metadata(&cwd).await.ok()?.is_dir() {
                return None;
            }
            let root = tokio::time::timeout(
                Duration::from_secs(2),
                pilsner_workspaces::suggestion_root(&cwd),
            )
            .await
            .ok()?
            .ok()?;
            if !allowed(&root) {
                return None;
            }
            Some((path, root.to_str()?.to_owned()))
        })
        .buffer_unordered(8)
        .filter_map(|root| async { root })
        .collect()
        .await;
    let mut groups =
        HashMap::<String, (usize, DateTime<Utc>, std::collections::BTreeSet<&str>)>::new();
    for row in &rows {
        if let Some(root) = roots.get(row.cwd.as_str())
            && let Some(updated) = DateTime::from_timestamp_millis(row.updated_ms)
        {
            let item = groups
                .entry(root.clone())
                .or_insert_with(|| (0, updated, Default::default()));
            item.0 += 1;
            item.1 = item.1.max(updated);
            item.2.insert(row.provider);
        }
    }
    let candidates = groups.keys().cloned().collect::<Vec<_>>();
    let registered =
        h.db.call(move |db| db.registered_suggestion_roots(&candidates))
            .await?;
    for root in registered {
        groups.remove(&root);
    }
    let mut groups = groups.into_iter().collect::<Vec<_>>();
    groups.sort_by(|a, b| b.1.1.cmp(&a.1.1).then_with(|| a.0.cmp(&b.0)));
    Ok(groups.into_iter().take(limit).map(|(root,(count,updated,providers))| {
        let display = Path::new(&root).file_name().and_then(|s| s.to_str()).unwrap_or(&root);
        json!({"rootPath":root, "displayName":display, "sessionCount":count, "providerIds":providers,
            "lastActivityAt":updated.to_rfc3339_opts(SecondsFormat::Millis,true)})
    }).collect())
}
