//! Each physical socket polls one frame at a time. A slow receiver cannot
//! queue the file in memory or block ping processing behind the whole read.
use super::{Frame, Host, session_frame};
use crate::{access::Principal, checkout_scope::Scope};
use anyhow::{Context, Result, ensure};
use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use pilsner_workspace_bridge::download::{self, Transfer};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, sync::Arc};
use tokio::{io::AsyncReadExt, sync::OwnedSemaphorePermit};

const CHUNK: usize = 64 * 1024;
const DEFAULT_MAX: u64 = 50 * 1024 * 1024;
const SIZE_ERROR: &str = "File is too large to display";

pub(super) fn requested(m: &Value) -> bool {
    cfg!(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )) && m["mode"] == "file"
        && m["acceptBinary"] == true
        && m["maxBytes"]
            .as_u64()
            .is_none_or(|max| max > 8 * 1024 * 1024)
}

type Next = BoxFuture<'static, (Read, Frame, bool)>;

#[derive(Default)]
pub(super) struct Transfers {
    ids: HashSet<String>,
    pending: FuturesUnordered<Next>,
}

impl Transfers {
    pub(super) fn idle(&self) -> bool {
        self.pending.is_empty()
    }

    pub(super) fn start(
        &mut self,
        host: &Arc<Host>,
        actor: &Principal,
        m: &Value,
        bytes: usize,
    ) -> Option<Value> {
        let id = &m["requestId"];
        let Some(id) = id.as_str().filter(|s| !s.is_empty() && s.len() <= 255) else {
            return Some(super::protocol_error(
                &Value::Null,
                "Invalid file request ID",
            ));
        };
        if bytes > 32 * 1024 || self.ids.contains(id) {
            return Some(super::protocol_error(
                &json!(id),
                "Invalid or duplicate file read",
            ));
        }
        let permit = host.downloads.readers.clone().try_acquire_owned();
        let Ok(permit) = permit else {
            return Some(failure(m, "File transfer is busy"));
        };
        if self.ids.len() >= 2 {
            return Some(failure(m, "Too many active file reads"));
        }
        self.ids.insert(id.into());
        self.pending.push(
            Read {
                host: host.clone(),
                actor: actor.clone(),
                request: m.clone(),
                id: id.to_owned(),
                source: None,
                _permit: permit,
            }
            .next()
            .boxed(),
        );
        None
    }

    pub(super) async fn next(&mut self) -> Option<Frame> {
        let (read, frame, finished) = self.pending.next().await?;
        if finished {
            self.ids.remove(&read.id);
        } else {
            self.pending.push(read.next().boxed());
        }
        Some(frame)
    }
}

struct Source {
    file: Transfer,
    scope: Scope,
    remaining: u64,
    delivered: Sha256,
}

struct Read {
    host: Arc<Host>,
    actor: Principal,
    request: Value,
    id: String,
    source: Option<Source>,
    _permit: OwnedSemaphorePermit,
}

fn failure(m: &Value, message: &str) -> Value {
    session_frame(
        "file_explorer_response",
        json!({"cwd":m["cwd"], "path":m["path"], "mode":"file",
        "requestId":m["requestId"], "error":message, "directory":null, "file":null}),
    )
}

impl Read {
    async fn next(mut self) -> (Self, Frame, bool) {
        match self.pull().await {
            Ok((frame, end)) => (self, frame, end),
            Err(error) => {
                let reason = if error.to_string() == SIZE_ERROR {
                    SIZE_ERROR
                } else if error.chain().any(|cause| {
                    cause
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
                }) {
                    "File not found"
                } else {
                    "File transfer unavailable"
                };
                let frame = Frame::Json(failure(&self.request, reason));
                (self, frame, true)
            }
        }
    }

    fn authorize(&self) -> Result<()> {
        ensure!(!*self.host.stop.borrow(), "Host stopping");
        let policy = self.host.policy.as_ref();
        self.actor.check(policy, "connect", &Value::Null)?;
        self.actor
            .check(policy, "file_explorer_request", &self.request)
    }

    async fn open(&mut self) -> Result<(Frame, bool)> {
        let cwd = self.request["cwd"]
            .as_str()
            .context("Missing checkout")?
            .to_owned();
        ensure!(cwd.len() <= 4096, "Invalid checkout");
        let scope = Scope::resolve(&self.host, cwd.clone(), None).await?;
        self.request["workspaceId"] = json!(scope.id);
        self.authorize()?;
        let path = self.request["path"].as_str().context("Missing path")?;
        let max = self.request["maxBytes"].as_u64().unwrap_or(DEFAULT_MAX);
        let file = download::open_transfer(
            std::slice::from_ref(&scope.root),
            &scope.blocked,
            &cwd,
            path,
            max,
        )
        .await?;
        let current = Scope::resolve(&self.host, cwd, Some(scope.id.clone())).await?;
        ensure!(scope == current, "Checkout changed");
        self.request["path"] = json!(file.path);
        self.authorize()?;
        if self.request["ifRevision"] == file.revision {
            let kind = if file.mime_type.starts_with("image/") {
                "image"
            } else if file.is_text {
                "text"
            } else {
                "binary"
            };
            let mut reply = failure(&self.request, "");
            let payload = &mut reply["message"]["payload"];
            payload["error"] = Value::Null;
            payload["notModified"] = json!(true);
            payload["revision"] = json!(file.revision);
            payload["modifiedAt"] = json!(file.modified_at);
            payload["size"] = json!(file.size);
            payload["mimeType"] = json!(file.mime_type);
            payload["kind"] = json!(kind);
            return Ok((Frame::Json(reply), true));
        }
        let encoding = if file.is_text { "utf-8" } else { "binary" };
        let metadata = serde_json::to_vec(&json!({
            "size":file.size,"fileName":file.file_name,"mime":file.mime_type,
            "encoding":encoding,"revision":file.revision,"modifiedAt":file.modified_at
        }))?;
        let mut begin = header(0x10, &self.id, metadata.len() + 2);
        begin.extend(u16::try_from(metadata.len())?.to_be_bytes());
        begin.extend(metadata);
        self.source = Some(Source {
            remaining: file.size,
            file,
            scope,
            delivered: Sha256::new(),
        });
        Ok((Frame::Binary(begin), false))
    }

    async fn pull(&mut self) -> Result<(Frame, bool)> {
        if self.source.is_none() {
            return self.open().await;
        }
        self.authorize()?;
        let source = self.source.as_mut().unwrap();
        if source.remaining == 0 {
            let digest = std::mem::take(&mut source.delivered).finalize();
            ensure!(
                source.file.revision
                    == format!("sha256:{}", base16ct::lower::encode_string(&digest)),
                "File changed"
            );
            let current = Scope::resolve(
                &self.host,
                self.request["cwd"].as_str().unwrap().into(),
                Some(source.scope.id.clone()),
            )
            .await?;
            ensure!(source.scope == current, "Checkout changed");
            self.authorize()?;
            return Ok((Frame::Binary(header(0x12, &self.id, 0)), true));
        }
        let n = source.remaining.min(CHUNK as u64) as usize;
        let mut bytes = header(0x11, &self.id, n);
        let start = bytes.len();
        bytes.resize(start + n, 0);
        source.file.file.read_exact(&mut bytes[start..]).await?;
        source.delivered.update(&bytes[start..]);
        source.remaining -= n as u64;
        Ok((Frame::Binary(bytes), false))
    }
}

fn header(opcode: u8, id: &str, extra: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(extra + id.len() + 2);
    bytes.extend([opcode, id.len() as u8]);
    bytes.extend(id.as_bytes());
    bytes
}
