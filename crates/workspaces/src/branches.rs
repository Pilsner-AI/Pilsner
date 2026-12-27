//! Local branch discovery and switching. No ref resolution performs a fetch.

use crate::git;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const HEADS: &str = "refs/heads/";
const REMOTES: &str = "refs/remotes/";

struct Ref {
    name: String,
    oid: String,
    date: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchDetail {
    pub name: String,
    committer_date: i64,
    has_local: bool,
    has_remote: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    local_ahead: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    local_behind: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BranchSource {
    Local,
    Remote,
}

pub struct ResolvedBranch {
    pub name: String,
    pub source: BranchSource,
    local_name: String,
    oid: String,
}

async fn refs(root: &Path) -> Result<Vec<Ref>> {
    let output = git::git_text(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%09%(objectname)%09%(committerdate:unix)%09%(symref)",
            "refs/heads",
            "refs/remotes",
        ],
    )
    .await?;
    Ok(output
        .lines()
        .filter_map(|row| {
            let mut fields = row.split('\t');
            let name = fields.next()?;
            let oid = fields.next()?;
            let date = fields.next()?.parse().unwrap_or(0);
            if !fields.next()?.is_empty() {
                return None;
            }
            Some(Ref {
                name: name.into(),
                oid: oid.into(),
                date,
            })
        })
        .collect())
}

pub async fn suggest(
    root: &Path,
    query: &str,
    limit: usize,
    exact: bool,
) -> Result<Vec<BranchDetail>> {
    ensure!(
        query.len() <= 512 && !query.chars().any(char::is_control) && (1..=200).contains(&limit),
        "Invalid branch search query or limit"
    );
    let query = query.trim().to_lowercase();
    let needle = if exact {
        query.as_str()
    } else {
        let short = query
            .strip_prefix(HEADS)
            .or_else(|| query.strip_prefix(REMOTES))
            .unwrap_or(&query);
        short.strip_prefix("origin/").unwrap_or(short)
    };
    let mut entries = BTreeMap::<String, (Option<Ref>, Option<Ref>)>::new();
    for reference in refs(root).await? {
        let local = reference.name.starts_with(HEADS);
        let name = if exact {
            reference.name.as_str()
        } else if let Some(name) = reference
            .name
            .strip_prefix(HEADS)
            .or_else(|| reference.name.strip_prefix("refs/remotes/origin/"))
        {
            name
        } else {
            continue;
        };
        if !name.to_lowercase().contains(needle) {
            continue;
        }
        let pair = entries.entry(name.to_owned()).or_default();
        if local {
            pair.0 = Some(reference);
        } else {
            pair.1 = Some(reference);
        }
    }
    let mut refs: Vec<_> = entries.into_iter().collect();
    let date = |pair: &(Option<Ref>, Option<Ref>)| {
        pair.0
            .iter()
            .chain(&pair.1)
            .map(|r| r.date)
            .max()
            .unwrap_or(0)
    };
    refs.sort_by(|(a, pair_a), (b, pair_b)| {
        let prefix = |name: &str| !exact && name.to_lowercase().starts_with(needle);
        prefix(b)
            .cmp(&prefix(a))
            .then_with(|| date(pair_b).cmp(&date(pair_a)))
            .then_with(|| a.cmp(b))
    });
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
    let mut matches = Vec::new();
    for (name, pair) in refs.into_iter().take(limit) {
        let divergence = match pair.0.as_ref().zip(pair.1.as_ref()) {
            Some((local, remote)) if local.oid == remote.oid => Some((0, 0)),
            Some((local, remote)) if tokio::time::Instant::now() < deadline => {
                let range = format!("{}...{}", local.oid, remote.oid);
                let args = ["rev-list", "--left-right", "--count", &range];
                tokio::time::timeout_at(deadline, git::git_text(root, &args))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .and_then(|output| {
                        let mut counts = output.split_whitespace();
                        Some((counts.next()?.parse().ok()?, counts.next()?.parse().ok()?))
                    })
            }
            _ => None,
        };
        matches.push(BranchDetail {
            name,
            committer_date: date(&pair),
            has_local: pair.0.is_some(),
            has_remote: pair.1.is_some(),
            local_ahead: divergence.map(|(ahead, _)| ahead),
            local_behind: divergence.map(|(_, behind)| behind),
        });
    }
    Ok(matches)
}

pub async fn resolve(root: &Path, requested: &str) -> Result<Option<ResolvedBranch>> {
    let requested = requested.trim();
    ensure!(
        !requested.is_empty() && requested.len() <= 512 && !requested.chars().any(char::is_control),
        "Invalid branch name"
    );
    let local = requested.strip_prefix(HEADS).unwrap_or(requested);
    let remote = requested.strip_prefix(REMOTES).unwrap_or(requested);
    git::check_branch(root, local)
        .await
        .context("Invalid branch name")?;
    let refs = refs(root).await?;
    if !requested.starts_with(REMOTES)
        && let Some(reference) = refs
            .iter()
            .find(|r| r.name.strip_prefix(HEADS) == Some(local))
    {
        return Ok(Some(ResolvedBranch {
            name: local.into(),
            local_name: local.into(),
            source: BranchSource::Local,
            oid: reference.oid.clone(),
        }));
    }
    if requested.starts_with(HEADS) {
        return Ok(None);
    }
    let fallback = format!("origin/{remote}");
    for candidate in [remote, &fallback] {
        let Some((_, branch)) = candidate.split_once('/') else {
            continue;
        };
        if let Some(reference) = refs
            .iter()
            .find(|r| r.name.strip_prefix(REMOTES) == Some(candidate))
        {
            git::check_branch(root, branch)
                .await
                .context("Invalid local branch name for cached ref")?;
            return Ok(Some(ResolvedBranch {
                name: candidate.into(),
                local_name: branch.into(),
                source: BranchSource::Remote,
                oid: reference.oid.clone(),
            }));
        }
        if requested.starts_with(REMOTES) {
            break;
        }
    }
    Ok(None)
}

pub async fn switch(root: &Path, blocked: &[PathBuf], name: &str) -> Result<BranchSource> {
    git::check_checkout(root, blocked).await?;
    git::reject_external_filters(root).await?;
    let branch = resolve(root, name)
        .await?
        .context("Branch is not available in local Git refs")?;
    let worktrees = git::list(root).await?;
    let occupied = worktrees["worktrees"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|entry| {
            entry["branch"]
                .as_str()
                .and_then(|value| value.strip_prefix(HEADS))
                == Some(&branch.local_name)
                && entry["worktree"]
                    .as_str()
                    .is_some_and(|path| Path::new(path) != root)
        });
    ensure!(!occupied, "Branch is checked out in another worktree");
    let mut args = vec![
        "switch",
        "--no-guess",
        "--no-recurse-submodules",
        "--no-overwrite-ignore",
    ];
    if branch.source == BranchSource::Remote {
        args.extend(["--no-track", "-c", &branch.local_name, "--", &branch.oid]);
    } else {
        args.extend(["--", &branch.local_name]);
    }
    // Git refuses to overwrite local edits or untracked files without force.
    git::git_text(root, &args).await?;
    Ok(branch.source)
}

/// Rename the current local branch without switching or rewriting the checkout.
/// The caller authorizes the workspace and serializes writes to the repository.
pub async fn rename_current(root: &Path, blocked: &[PathBuf], name: &str) -> Result<String> {
    ensure!(
        !name.is_empty()
            && name.len() <= 100
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'/'))
            && !name.starts_with('-')
            && !name.ends_with('-')
            && !name.contains("--"),
        "Invalid branch name"
    );
    let blocked: Vec<_> = blocked.iter().map(|path| root.join(path)).collect();
    git::check_checkout(root, &blocked)
        .await
        .map_err(|_| anyhow::anyhow!("Checkout or Git metadata is restricted or unavailable"))?;
    git::check_branch(root, name)
        .await
        .map_err(|_| anyhow::anyhow!("Invalid branch name"))?;
    git::reject_external_filters(root).await?;
    let keys = git::git_text(root, &["config", "--null", "--name-only", "--list"])
        .await
        .map_err(|_| anyhow::anyhow!("Git configuration is unavailable"))?;
    ensure!(
        !keys.split('\0').any(|key| {
            let key = key.to_ascii_lowercase();
            (key.starts_with("merge.") && key.ends_with(".driver"))
                || (key.starts_with("diff.")
                    && (key.ends_with(".command") || key.ends_with(".textconv")))
                || matches!(key.as_str(), "diff.external" | "core.alternaterefscommand")
        }),
        "Branch rename is unavailable with external Git commands configured"
    );
    let previous = current_branch(root).await?;
    let original_oid = current_oid(root).await?;
    let git_dir = git::git_text(root, &["rev-parse", "--absolute-git-dir"])
        .await
        .map_err(|_| anyhow::anyhow!("Git metadata is unavailable"))?;
    let git_dir = Path::new(git_dir.trim_end_matches(['\r', '\n']));
    for marker in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "BISECT_START",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
    ] {
        match tokio::fs::symlink_metadata(git_dir.join(marker)).await {
            Ok(_) => anyhow::bail!("Complete or abort the current Git operation before renaming"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => anyhow::bail!("Git operation state is unavailable"),
        }
    }
    if previous == name {
        return Ok(previous);
    }
    ensure!(
        current_branch(root).await? == previous && current_oid(root).await? == original_oid,
        "The current branch changed before it could be renamed"
    );
    // Name both refs so a concurrent checkout cannot select a different source.
    // The non-force form performs the destination check inside Git.
    git::git_text(root, &["branch", "--move", "--", &previous, name])
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "Git could not rename the current branch; the destination may already exist"
            )
        })?;
    let result = current_branch(root).await?;
    ensure!(
        result == name && current_oid(root).await? == original_oid,
        "Git did not confirm the renamed branch"
    );
    Ok(result)
}

async fn current_branch(root: &Path) -> Result<String> {
    let current = git::git_text(root, &["symbolic-ref", "--quiet", "HEAD"])
        .await
        .map_err(|_| anyhow::anyhow!("Cannot rename a branch in detached HEAD state"))?;
    Ok(current
        .trim_end_matches(['\r', '\n'])
        .strip_prefix(HEADS)
        .filter(|name| !name.is_empty())
        .context("Git HEAD does not name a local branch")?
        .to_owned())
}

async fn current_oid(root: &Path) -> Result<String> {
    git::git_text(root, &["rev-parse", "--verify", "HEAD^{commit}"])
        .await
        .map_err(|_| anyhow::anyhow!("Cannot rename a branch before its first commit"))
}

pub async fn worktrees(root: &Path) -> Result<serde_json::Value> {
    git::list(root).await
}
