//! Short-lived download grants. Only the authenticated WebSocket can issue one.
use crate::{Host, access::Principal, password, wire};
use anyhow::{Context, Result, ensure};
use axum::{
    Json,
    body::Body,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::stream;
use pilsner_workspace_bridge::download::{self, Download};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fmt::Write,
    io,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{io::AsyncReadExt, sync::Semaphore};
use uuid::Uuid;

pub(super) const REQUEST: &str = "file_download_token_request";
const RESPONSE: &str = "file_download_token_response";
const TTL: Duration = Duration::from_secs(60);
const LIMIT: usize = 64;
const CHUNK: usize = 64 * 1024;

struct Ticket {
    principal: Principal,
    lease: Option<password::Lease>,
    origin: Option<HeaderValue>,
    workspace: String,
    cwd: String,
    file: Download,
}

struct Pending<T>(HashMap<[u8; 32], (Instant, T)>);

impl<T> Pending<T> {
    fn issue(&mut self, value: T, now: Instant) -> Option<String> {
        self.0.retain(|_, (deadline, _)| *deadline > now);
        if self.0.len() >= LIMIT {
            return None;
        }
        let token = Uuid::new_v4().to_string();
        self.0
            .insert(Sha256::digest(token.as_bytes()).into(), (now + TTL, value));
        Some(token)
    }

    fn consume(&mut self, token: &str, now: Instant) -> Option<T> {
        if token.len() != 36 {
            return None;
        }
        let key: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let (deadline, value) = self.0.remove(&key)?;
        (deadline > now).then_some(value)
    }
}

pub(super) struct Downloads {
    pending: Mutex<Pending<Ticket>>,
    readers: Arc<Semaphore>,
}

impl Default for Downloads {
    fn default() -> Self {
        Self {
            pending: Mutex::new(Pending(HashMap::new())),
            readers: Arc::new(Semaphore::new(8)),
        }
    }
}

fn permitted(
    host: &Host,
    actor: &Principal,
    lease: Option<&password::Lease>,
    input: &Value,
) -> Result<()> {
    ensure!(!*host.stop.borrow(), "Host is stopping");
    if let Some(lease) = lease {
        ensure!(matches!(lease.has_changed(), Ok(false)), "Access changed");
    }
    actor.check(host.policy.as_ref(), "connect", &Value::Null)?;
    actor.check(host.policy.as_ref(), REQUEST, input)
}

struct Scope {
    id: String,
    root: PathBuf,
    blocked: Vec<PathBuf>,
}

impl Scope {
    async fn resolve(host: &Host, cwd: String, workspace: Option<String>) -> Result<Self> {
        let home = host.home.clone();
        host.db
            .call(move |db| {
                let selected = match workspace {
                    Some(id) => db.workspace(&id)?,
                    None => db
                        .index_scopes(Some(&cwd), 1)?
                        .pop()
                        .context("No active checkout")?,
                };
                ensure!(
                    !selected.archived && selected.cwd == cwd,
                    "Workspace changed"
                );
                let root = PathBuf::from(&cwd);
                let mut blocked = db.nested_checkout_roots(&root)?;
                if !wire::managed::is_managed(&home, &selected) {
                    blocked.push(home);
                }
                Ok(Self {
                    id: selected.id,
                    root,
                    blocked,
                })
            })
            .await
    }

    fn input(&self, path: &str) -> Value {
        json!({"type":REQUEST,"cwd":self.root,"path":path,"workspaceId":self.id})
    }
}

pub(super) async fn reply(
    host: Arc<Host>,
    actor: Principal,
    lease: Option<password::Lease>,
    origin: Option<HeaderValue>,
    request: Value,
) -> Value {
    let request_id = &request["requestId"];
    let cwd = request["cwd"].as_str().unwrap_or_default();
    let path = request["path"].as_str().unwrap_or_default();
    let result = async {
        ensure!(
            !cwd.is_empty() && cwd.len() <= 4096 && !path.is_empty() && path.len() <= 4096,
            "Invalid download request"
        );
        let _permit = host.downloads.readers.try_acquire()?;
        let scope = Scope::resolve(&host, cwd.into(), None).await?;
        permitted(&host, &actor, lease.as_ref(), &scope.input(path))?;
        let file =
            download::inspect(std::slice::from_ref(&scope.root), &scope.blocked, cwd, path).await?;
        permitted(&host, &actor, lease.as_ref(), &scope.input(&file.path))?;
        let mut payload = json!({"requestId":request_id,"cwd":cwd,"path":file.path,
            "fileName":file.file_name,"mimeType":file.mime_type,"size":file.size,"error":null});
        let ticket = Ticket {
            principal: actor,
            lease,
            origin,
            workspace: scope.id,
            cwd: cwd.into(),
            file,
        };
        let token = host
            .downloads
            .pending
            .lock()
            .ok()
            .and_then(|mut pending| pending.issue(ticket, Instant::now()))
            .context("Too many pending downloads")?;
        payload["token"] = json!(token);
        Ok::<_, anyhow::Error>(payload)
    }
    .await;
    wire::session_frame(
        RESPONSE,
        result.unwrap_or_else(|_| {
            json!({
                "requestId":request_id,"cwd":cwd,"path":path,"token":null,"fileName":null,
                "mimeType":null,"size":null,"error":"Workspace file unavailable"
            })
        }),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Params {
    token: Option<String>,
}

pub(super) async fn serve(
    State(host): State<Arc<Host>>,
    method: Method,
    headers: HeaderMap,
    query: Result<Query<Params>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let mut response = if method != Method::GET {
        StatusCode::METHOD_NOT_ALLOWED.into_response()
    } else if let Some(token) = query
        .ok()
        .and_then(|q| q.0.token)
        .filter(|s| !s.trim().is_empty())
    {
        match redeem(&host, &token, headers.get(header::ORIGIN)).await {
            Ok(response) => response,
            Err(status) => {
                let message = match status {
                    StatusCode::NOT_FOUND => "File not found",
                    StatusCode::TOO_MANY_REQUESTS => "Download service is busy",
                    _ => "Invalid or expired token",
                };
                (status, Json(json!({"error":message}))).into_response()
            }
        }
    } else {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Missing download token"})),
        )
            .into_response()
    };
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::VARY, HeaderValue::from_static("Origin"));
    response
}

async fn redeem(
    host: &Host,
    token: &str,
    origin: Option<&HeaderValue>,
) -> Result<Response, StatusCode> {
    let permit = Arc::clone(&host.downloads.readers)
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    // Spend the grant before doing any asynchronous work, even on an invalidated path.
    let ticket = host
        .downloads
        .pending
        .lock()
        .ok()
        .and_then(|mut pending| pending.consume(token, Instant::now()))
        .ok_or(StatusCode::FORBIDDEN)?;
    if origin.is_some() && origin != ticket.origin.as_ref() {
        return Err(StatusCode::FORBIDDEN);
    }
    let scope = Scope::resolve(host, ticket.cwd, Some(ticket.workspace))
        .await
        .map_err(|_| StatusCode::FORBIDDEN)?;
    let input = scope.input(&ticket.file.path);
    let authorize = || {
        permitted(host, &ticket.principal, ticket.lease.as_ref(), &input)
            .map_err(|_| StatusCode::FORBIDDEN)
    };
    authorize()?;
    let file = ticket
        .file
        .reopen(std::slice::from_ref(&scope.root), &scope.blocked)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    authorize()?;

    let size = ticket.file.size;
    let state = (file, size, permit, ticket.lease, host.stop.subscribe());
    let bytes = stream::try_unfold(state, |(mut file, left, permit, lease, stop)| async move {
        if left == 0 {
            return Ok(None);
        }
        if *stop.borrow()
            || lease
                .as_ref()
                .is_some_and(|lease| lease.has_changed().unwrap_or(true))
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let mut buffer = vec![0; left.min(CHUNK as u64) as usize];
        file.read_exact(&mut buffer).await?;
        let left = left - buffer.len() as u64;
        Ok(Some((buffer, (file, left, permit, lease, stop))))
    });
    let mut builder = Response::builder()
        .header(header::CONTENT_TYPE, ticket.file.mime_type)
        .header(header::CONTENT_LENGTH, size)
        .header(
            header::CONTENT_DISPOSITION,
            disposition(&ticket.file.file_name),
        )
        .header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; sandbox",
        );
    if let Some(origin) = origin {
        builder = builder
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin)
            .header(header::ACCESS_CONTROL_ALLOW_CREDENTIALS, "true");
    }
    builder
        .body(Body::from_stream(bytes))
        .map_err(|_| StatusCode::NOT_FOUND)
}

fn disposition(name: &str) -> String {
    let fallback: String = name
        .chars()
        .map(|c| match c {
            '"' | '\\' | '/' | '%' => '_',
            c if c.is_ascii_graphic() || c == ' ' => c,
            _ => '_',
        })
        .collect();
    let mut header = format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''");
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            header.push(b as char);
        } else {
            write!(header, "%{b:02X}").expect("write to String");
        }
    }
    header
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tickets_expire_at_the_boundary_and_do_not_evict_live_grants() {
        let mut pending = Pending(HashMap::new());
        let now = Instant::now();
        let tokens: Vec<_> = (0..LIMIT).map(|n| pending.issue(n, now).unwrap()).collect();
        assert!(pending.issue(LIMIT, now).is_none());
        let early = now + TTL - Duration::from_nanos(1);
        assert_eq!(pending.consume(&tokens[0], early), Some(0));
        assert_eq!(pending.consume(&tokens[0], early), None);
        assert_eq!(pending.consume(&tokens[1], now + TTL), None);
        assert!(pending.issue(LIMIT, now + TTL).is_some());
        assert_eq!(pending.0.len(), 1);
    }

    #[test]
    fn attachment_names_do_not_introduce_headers_or_parameters() {
        let value = disposition("x\"\r\nX-Header: 1;%20");
        assert!(HeaderValue::from_str(&value).is_ok());
        assert_eq!(value.matches('"').count(), 2);
        assert!(value.ends_with("x%22%0D%0AX-Header%3A%201%3B%2520"));
    }
}
