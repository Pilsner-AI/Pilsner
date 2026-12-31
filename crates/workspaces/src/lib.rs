//! Transport-independent workspace commands. Callers own request authorization
//! and the trust decision for running workspace scripts and copying local files.
pub mod branches;
mod change_request;
pub mod config;
pub mod config_edit;
pub mod creation;
pub mod discard;
pub mod duplicate;
mod files;
mod git;
pub mod merge;
pub mod merge_to_base;
pub mod project_directory;
pub mod project_icons;
pub mod project_origin;
pub mod remote_sync;
pub mod remove_tree;
mod scripts;
pub mod setup_status;
pub mod stash;

pub use git::{commit_checkout, move_worktree, suggestion_root};

pub fn read_projectless(root: std::fs::File, action: &str, args: Value) -> Result<Value> {
    files::read_projectless(root, action, args)
}

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

pub async fn execute(root: &Path, action: &str, args: Value) -> Result<Value> {
    // Verify the caller's workspace root once. Never infer a workspace from a
    // user-provided file path or recurse above the explicit root.
    let root = tokio::fs::canonicalize(root)
        .await
        .context("resolve workspace root")?;
    if !tokio::fs::metadata(&root).await?.is_dir() {
        bail!("workspace root must be a directory");
    }
    match action {
        action if action.starts_with("git.") || action.starts_with("worktree.") => {
            git::execute(&root, action, args).await
        }
        action if action.starts_with("file.") => {
            let action = action.to_owned();
            tokio::task::spawn_blocking(move || files::execute(&root, &action, args)).await?
        }
        action if action.starts_with("script.") || action.starts_with("service.") => {
            scripts::execute(&root, action, args).await
        }
        _ => bail!("unknown workspace action: {action}"),
    }
}

fn decode<T: DeserializeOwned>(args: Value) -> Result<T> {
    serde_json::from_value(args).context("invalid workspace arguments")
}

/// Live and interrupted folder operations have private staging directories.
pub fn reserved_entry(name: &str) -> bool {
    name.trim_end_matches(['.', ' '])
        .eq_ignore_ascii_case(".git")
        || name.starts_with(".pilsner-copy-")
        || name.starts_with(".pilsner-remove-")
}

fn relative(path: &Path, allow_root: bool) -> Result<PathBuf> {
    let mut relative = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(segment) => {
                let text = segment.to_string_lossy();
                if reserved_entry(&text) || (cfg!(windows) && text.contains(':')) {
                    bail!("workspace path addresses reserved metadata");
                }
                relative.push(segment);
            }
            Component::CurDir => {}
            _ => bail!("workspace path must stay relative to its root"),
        }
    }
    if relative.as_os_str().is_empty() {
        if allow_root {
            relative.push(".");
        } else {
            bail!("workspace path must name a file or directory");
        }
    }
    Ok(relative)
}
