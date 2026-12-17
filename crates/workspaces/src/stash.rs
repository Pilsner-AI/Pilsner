//! Bounded stash commands for an authorized checkout.
use crate::git::{check_checkout, git_text, reject_external_filters};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const PREFIX: &str = "paseo-auto-stash:";
const MAX_ENTRIES: u64 = 256;
const MAX_LABEL: usize = 256;

#[derive(Clone, Copy)]
enum Error {
    Repo,
    Denied,
    Index,
    Conflict,
    Git,
}

impl Error {
    fn value(self) -> Value {
        let (code, message) = match self {
            Self::Repo => ("NOT_GIT_REPO", "A Git checkout root is required"),
            Self::Denied => (
                "NOT_ALLOWED",
                "Stash operations are unavailable for this checkout or request",
            ),
            Self::Index => ("NOT_ALLOWED", "The requested stash entry is unavailable"),
            Self::Conflict => (
                "MERGE_CONFLICT",
                "The stash could not be applied cleanly and was kept",
            ),
            Self::Git => ("UNKNOWN", "Git could not complete the stash operation"),
        };
        json!({"code": code,"message": message})
    }
}

#[derive(Clone, Copy)]
enum Operation {
    List { only: bool },
    Save,
    Pop,
}

/// Execute an inner stash request and return its response payload. The caller
/// owns checkout authorization and serialization with other workspace writes.
pub async fn execute(root: &Path, blocked: &[PathBuf], request: &Value) -> Result<Value> {
    let operation = match request["type"].as_str() {
        Some("stash_list_request") => Operation::List {
            only: request["paseoOnly"] != false,
        },
        Some("stash_save_request") => Operation::Save,
        Some("stash_pop_request") => Operation::Pop,
        _ => bail!("Unknown stash request"),
    };
    let cwd = request["cwd"].as_str().unwrap_or_default();
    let request_id = request["requestId"].as_str().unwrap_or_default();
    let outcome = if cwd.is_empty()
        || request_id.is_empty()
        || request_id.len() > 512
        || Path::new(cwd) != root
        || matches!(operation, Operation::List { .. })
            && request
                .get("paseoOnly")
                .is_some_and(|value| !value.is_boolean())
    {
        Err(Error::Denied)
    } else {
        perform(root, blocked, request, operation).await
    };
    let mut response = json!({"cwd":cwd,"requestId":request_id,
        "error":outcome.as_ref().err().map(|error| error.value())});
    match operation {
        Operation::List { .. } => response["entries"] = outcome.unwrap_or_else(|_| json!([])),
        _ => response["success"] = json!(outcome.is_ok()),
    }
    Ok(response)
}

async fn perform(
    root: &Path,
    blocked: &[PathBuf],
    request: &Value,
    operation: Operation,
) -> std::result::Result<Value, Error> {
    // Stash works on the entire checkout and its common metadata, including
    // untracked paths. Do not run it on a partially visible checkout.
    let blocked: Vec<_> = blocked.iter().map(|path| root.join(path)).collect();
    if blocked
        .iter()
        .any(|path| path.starts_with(root) || root.starts_with(path))
    {
        return Err(Error::Denied);
    }
    let top = git_text(root, &["rev-parse", "--show-toplevel"])
        .await
        .map_err(|_| Error::Repo)?;
    if Path::new(top.trim_end_matches(['\r', '\n'])) != root {
        return Err(Error::Repo);
    }
    check_checkout(root, &blocked)
        .await
        .map_err(|_| Error::Denied)?;
    match operation {
        Operation::List { only } => list(root, only).await,
        Operation::Save => {
            let label = match request.get("branch") {
                None => "",
                Some(value) => value
                    .as_str()
                    .map(str::trim)
                    .filter(|label| {
                        label.len() <= MAX_LABEL && !label.chars().any(char::is_control)
                    })
                    .ok_or(Error::Denied)?,
            };
            check_mutation(root).await?;
            let name = if label.is_empty() { "unnamed" } else { label };
            let message = format!("{PREFIX} {name}");
            command(
                root,
                "push",
                &["--include-untracked", "--message", &message],
            )
            .await
            .map_err(|_| Error::Git)?;
            Ok(Value::Null)
        }
        Operation::Pop => {
            let index = request["stashIndex"]
                .as_u64()
                .filter(|n| *n < MAX_ENTRIES)
                .ok_or(Error::Index)?;
            check_mutation(root).await?;
            if !unmerged(root).await? {
                let selector = format!("stash@{{{index}}}");
                git_text(
                    root,
                    &[
                        "rev-parse",
                        "--verify",
                        "--end-of-options",
                        &format!("{selector}^{{commit}}"),
                    ],
                )
                .await
                .map_err(|_| Error::Index)?;
                if command(root, "pop", &[&selector]).await.is_ok() {
                    return Ok(Value::Null);
                }
                if !unmerged(root).await? {
                    return Err(Error::Git);
                }
            }
            Err(Error::Conflict)
        }
    }
}

async fn list(root: &Path, only: bool) -> std::result::Result<Value, Error> {
    let limit = format!("--max-count={}", MAX_ENTRIES + 1);
    let raw = command(
        root,
        "list",
        &[&limit, "--format=%gd%x00%s", "--no-show-signature"],
    )
    .await
    .map_err(|_| Error::Git)?;
    let mut entries = Vec::new();
    for (offset, entry) in raw.lines().enumerate() {
        if offset as u64 >= MAX_ENTRIES {
            return Err(Error::Denied);
        }
        let (selector, message) = entry.split_once('\0').ok_or(Error::Git)?;
        let index = selector
            .strip_prefix("stash@{")
            .and_then(|value| value.strip_suffix('}'))
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|&index| index == offset as u64)
            .ok_or(Error::Git)?;
        let tagged = message.split_once(PREFIX).map(|(_, label)| label.trim());
        if only && tagged.is_none() {
            continue;
        }
        let branch = tagged.filter(|label| !label.is_empty()).map(display);
        entries.push(json!({"index":index,"message":display(message),"branch":branch,"isPaseo":tagged.is_some()}));
    }
    Ok(json!(entries))
}

fn display(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(2048)
        .collect()
}

async fn unmerged(root: &Path) -> std::result::Result<bool, Error> {
    let output = git_text(root, &["ls-files", "--unmerged", "-z"])
        .await
        .map_err(|_| Error::Git)?;
    Ok(!output.is_empty())
}

async fn check_mutation(root: &Path) -> std::result::Result<(), Error> {
    reject_external_filters(root)
        .await
        .map_err(|_| Error::Denied)?;
    let keys = git_text(root, &["config", "--null", "--name-only", "--list"])
        .await
        .map_err(|_| Error::Denied)?;
    if keys.split('\0').any(|key| {
        let key = key.to_ascii_lowercase();
        (key.starts_with("merge.") && key.ends_with(".driver"))
            || (key.starts_with("diff.")
                && (key.ends_with(".command") || key.ends_with(".textconv")))
            || (key.starts_with("submodule.") && key.ends_with(".update"))
            || matches!(
                key.as_str(),
                "diff.external"
                    | "core.alternaterefscommand"
                    | "core.sparsecheckout"
                    | "index.sparse"
            )
    }) {
        return Err(Error::Denied);
    }
    Ok(())
}

async fn command(root: &Path, operation: &str, args: &[&str]) -> Result<String> {
    // Stash cleanup passes its own Git pathspecs. No request field is a pathspec.
    let mut argv = vec![
        "--no-literal-pathspecs",
        "-c",
        "commit.gpgSign=false",
        "-c",
        "rerere.enabled=false",
        "-c",
        "stash.index=false",
        "stash",
        operation,
    ];
    argv.extend_from_slice(args);
    git_text(root, &argv).await
}
