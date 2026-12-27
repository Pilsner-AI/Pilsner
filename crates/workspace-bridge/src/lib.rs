//! Workspace file and Git messages for the Paseo v0.21.3 session protocol.
mod diff;
pub mod download;
mod files;
pub use files::upload_preview;
mod git;
pub mod history;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
};

pub enum Frame {
    Json(Value),
    Binary(Vec<u8>),
}

#[derive(Default)]
pub struct Bridge {
    // All connections share the compare + replace critical section.
    writes: tokio::sync::Mutex<()>,
    trash_home: Option<PathBuf>,
}

#[derive(Default)]
pub struct Session {
    files: BTreeMap<String, files::Watch>,
    diffs: BTreeMap<String, diff::Watch>,
}

impl Session {
    pub fn diff_checkouts(&self) -> impl Iterator<Item = &str> {
        self.diffs.values().map(|watch| watch.cwd.as_str())
    }

    pub fn is_idle(&self) -> bool {
        self.files.is_empty() && self.diffs.is_empty()
    }
    pub fn release(&mut self, id: &str) {
        self.files.remove(id);
        self.diffs.remove(id);
    }
    /// Legacy clients may choose the same identifier for different watch types.
    pub fn release_typed(&mut self, kind: &str, id: &str) {
        match kind {
            "fs.file.unsubscribe.request" => {
                self.files.remove(id);
            }
            "diff.unsubscribe.request" | "unsubscribe_checkout_diff_request" => {
                self.diffs.remove(id);
            }
            "subscription.release.request" => self.release(id),
            _ => {}
        }
    }
}

const MAX_WATCHES: usize = 16;

impl Bridge {
    pub fn with_trash_home(home: PathBuf) -> Self {
        Self {
            trash_home: Some(home),
            ..Self::default()
        }
    }

    /// Serialize whole-checkout changes with commits, branch switches and editor writes.
    pub fn try_edit(&self) -> Result<tokio::sync::MutexGuard<'_, ()>> {
        self.writes.try_lock().context("Workspace edit in progress")
    }

    /// Handle an inner session message using explicitly granted, registered workspace roots.
    /// Excluded roots are hidden even when nested inside a granted workspace.
    pub async fn handle(
        &self,
        session: &mut Session,
        roots: &[PathBuf],
        blocked: &[PathBuf],
        message: &Value,
        accepts_binary: bool,
    ) -> Option<Vec<Frame>> {
        let kind = message["type"].as_str()?;
        if kind == "checkout_commit_request" {
            Some(vec![git::commit(self, roots, blocked, message).await])
        } else if matches!(
            kind,
            "branch_suggestions_request"
                | "validate_branch_request"
                | "checkout_switch_branch_request"
                | "checkout.worktrees.list.request"
        ) {
            Some(vec![
                git::branches(self, roots, blocked, message, kind).await,
            ])
        } else if matches!(
            kind,
            "file_explorer_request"
                | "fs.file.subscribe.request"
                | "fs.file.unsubscribe.request"
                | "fs.file.write.request"
                | "fs.entry.create.request"
                | "fs.entry.rename.request"
                | "fs.entry.duplicate.request"
                | "fs.entry.delete.request"
        ) {
            Some(files::handle(self, session, roots, blocked, message, kind, accepts_binary).await)
        } else if matches!(
            kind,
            "checkout.diff.get.request"
                | "subscribe_checkout_diff_request"
                | "unsubscribe_checkout_diff_request"
                | "diff.subscribe.request"
                | "diff.unsubscribe.request"
        ) {
            Some(diff::handle(session, roots, blocked, message, kind, accepts_binary).await)
        } else {
            None
        }
    }

    /// Poll this connection's existing subscriptions. Recheck the current grants each time.
    pub async fn refresh(
        &self,
        session: &mut Session,
        roots: &[PathBuf],
        blocked: &[PathBuf],
    ) -> Vec<Frame> {
        let mut frames = files::refresh(session, roots, blocked).await;
        frames.extend(diff::refresh(session, roots, blocked).await);
        frames
    }
}

fn string<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value[field]
        .as_str()
        .filter(|v| !v.contains('\0'))
        .with_context(|| format!("Invalid {field}"))
}

fn json_frame(kind: &str, payload: Value) -> Frame {
    Frame::Json(json!({"type":"session","message":{"type":kind,"payload":payload}}))
}

fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn client_path(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        ".".into()
    } else {
        path.components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    }
}

fn relative(value: &str) -> Result<PathBuf> {
    ensure!(
        value.len() <= 4096 && !value.contains(['\0', '\\']),
        "Invalid workspace path"
    );
    let mut result = PathBuf::new();
    for part in Path::new(value).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(segment) => {
                let segment = segment.to_str().context("Invalid workspace path")?;
                ensure!(
                    !pilsner_workspaces::reserved_entry(segment) && !segment.contains(':'),
                    "Workspace path uses reserved metadata"
                );
                result.push(segment);
            }
            _ => anyhow::bail!("Workspace paths must stay inside the granted root"),
        }
    }
    Ok(result)
}

/// A file read may spell its destination as an absolute path inside its already
/// granted root. Keep filenames literal and apply the same checks as a relative read.
fn read_path(root: &Path, value: &str) -> Result<PathBuf> {
    ensure!(value.len() <= 4096, "Invalid workspace path");
    let path = Path::new(value);
    let value = if path.is_absolute() {
        path.strip_prefix(root)
            .context("Workspace paths must stay inside the granted root")?
            .to_str()
            .context("Invalid workspace path")?
    } else {
        value
    };
    relative(value)
}

fn permit(root: &Path, path: &Path, blocked: &[PathBuf]) -> Result<()> {
    let target = root.join(path);
    ensure!(
        !blocked.iter().any(|base| target.starts_with(base)),
        "Workspace path is restricted"
    );
    Ok(())
}

async fn root(roots: &[PathBuf], blocked: &[PathBuf], cwd: &str) -> Result<PathBuf> {
    let wanted = Path::new(cwd);
    ensure!(
        wanted.is_absolute() && roots.iter().any(|path| path == wanted),
        "Workspace is not authorized"
    );
    let canonical = tokio::fs::canonicalize(wanted)
        .await
        .context("Workspace is unavailable")?;
    // Grants are canonical so a replaced root cannot redirect a session outside it.
    ensure!(
        canonical == wanted && tokio::fs::metadata(&canonical).await?.is_dir(),
        "Workspace root changed"
    );
    permit(&canonical, Path::new(""), blocked)?;
    Ok(canonical)
}
