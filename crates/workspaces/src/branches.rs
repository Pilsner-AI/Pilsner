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
    let mut matches: Vec<_> = entries
        .into_iter()
        .map(|(name, (local, remote))| {
            let equal = local
                .as_ref()
                .zip(remote.as_ref())
                .is_some_and(|(local, remote)| local.oid == remote.oid);
            let date = local
                .iter()
                .chain(&remote)
                .map(|r| r.date)
                .max()
                .unwrap_or(0);
            BranchDetail {
                name,
                committer_date: date,
                has_local: local.is_some(),
                has_remote: remote.is_some(),
                local_ahead: equal.then_some(0),
                local_behind: equal.then_some(0),
            }
        })
        .collect();
    matches.sort_by(|a, b| {
        let prefix = |name: &str| !exact && name.to_lowercase().starts_with(needle);
        prefix(&b.name)
            .cmp(&prefix(&a.name))
            .then_with(|| b.committer_date.cmp(&a.committer_date))
            .then_with(|| a.name.cmp(&b.name))
    });
    matches.truncate(limit);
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

pub async fn worktrees(root: &Path) -> Result<serde_json::Value> {
    git::list(root).await
}
