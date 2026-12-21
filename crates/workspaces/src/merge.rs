//! Local merges from an exact, already available base branch.

use crate::git;
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

const HEADS: &str = "refs/heads/";
const REMOTES: &str = "refs/remotes/";
const ORIGIN: &str = "refs/remotes/origin/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeResult {
    Applied,
    Conflict,
}

/// Merge a local or cached base into the checked out branch. The caller
/// authorizes the workspace and serializes writes affecting the repository.
pub async fn from_base(
    root: &Path,
    blocked: &[PathBuf],
    stored: Option<&str>,
    requested: Option<&str>,
    require_clean: bool,
) -> Result<MergeResult> {
    let blocked: Vec<_> = blocked.iter().map(|path| root.join(path)).collect();
    git::check_checkout(root, &blocked)
        .await
        .map_err(|_| anyhow::anyhow!("Checkout or Git metadata is restricted or unavailable"))?;
    check_config(root).await?;
    let git_dir = git::git_text(root, &["rev-parse", "--absolute-git-dir"])
        .await
        .map_err(|_| anyhow::anyhow!("Git metadata is unavailable"))?;
    let git_dir = Path::new(git_dir.trim_end_matches(['\r', '\n']));
    check_operation(git_dir).await?;
    let (branch, head) = checkout(root).await?;
    ensure!(
        !unmerged(root).await?,
        "Resolve Git conflicts before merging"
    );
    let tracked = git::git_text(root, &["ls-files", "-v", "-z"])
        .await
        .map_err(|_| anyhow::anyhow!("Git index is unavailable"))?;
    ensure!(
        !tracked
            .split('\0')
            .filter_map(|row| row.as_bytes().first().copied())
            .any(|mode| mode == b'S' || mode.is_ascii_lowercase()),
        "Merge is unavailable with hidden index entries"
    );

    if require_clean {
        let status = git::git_text(
            root,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignore-submodules=none",
            ],
        )
        .await
        .map_err(|_| anyhow::anyhow!("Could not inspect checkout changes"))?;
        ensure!(
            status.is_empty(),
            "Working directory has uncommitted changes"
        );
    }
    let refs = refs(root).await?;
    let base = resolve_base(root, &refs, stored, requested).await?;
    if base.oid == head {
        return Ok(MergeResult::Applied);
    }
    protect_untracked(root, &head, &base.oid).await?;
    for identity in ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"] {
        git::git_text(root, &["var", identity]).await.map_err(|_| {
            anyhow::anyhow!("Configure a Git author and committer identity before merging")
        })?;
    }

    check_operation(git_dir).await?;
    ensure!(
        checkout(root).await? == (branch, head),
        "The current branch changed before merging"
    );
    let subject = format!("Merge {}", base.name);
    let result = git::git_text(
        root,
        &[
            "-c",
            "rerere.enabled=false",
            "-c",
            "merge.renormalize=false",
            "-c",
            "merge.directoryRenames=false",
            "merge",
            "--ff",
            "--no-edit",
            "--no-gpg-sign",
            "--no-verify-signatures",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--strategy=ort",
            "--message",
            &subject,
            "--",
            &base.oid,
        ],
    )
    .await;
    if result.is_ok() {
        return Ok(MergeResult::Applied);
    }
    // Identify the merge we started from Git's state, not from localized diagnostics.
    match tokio::fs::read_to_string(git_dir.join("MERGE_HEAD")).await {
        Ok(merging)
            if merging.trim_end_matches(['\r', '\n']) == base.oid && unmerged(root).await? =>
        {
            Ok(MergeResult::Conflict)
        }
        _ => bail!("Git could not merge the base into the current checkout"),
    }
}

pub(crate) async fn protect_untracked(root: &Path, head: &str, base: &str) -> Result<()> {
    // Without exclusion rules Git lists ignored paths along with untracked paths.
    // Ort does not honor --no-overwrite-ignore in every checkout path.
    let others = git::git_text(root, &["ls-files", "--others", "--directory", "-z"])
        .await
        .map_err(|_| anyhow::anyhow!("Could not inspect ignored and untracked paths"))?;
    if others.is_empty() {
        return Ok(());
    }
    let mut tracked = BTreeSet::new();
    for commit in [head, base] {
        let tree = git::git_text(root, &["ls-tree", "-r", "-z", "--name-only", commit])
            .await
            .map_err(|_| anyhow::anyhow!("Could not inspect merge tree paths"))?;
        tracked.extend(
            tree.split('\0')
                .filter(|path| !path.is_empty())
                .map(str::to_lowercase),
        );
    }
    for path in others.split('\0').filter(|path| !path.is_empty()) {
        let path = path.trim_end_matches('/').to_lowercase();
        ensure!(
            !path_overlap(&tracked, &path),
            "Merging would overwrite an ignored or untracked path"
        );
        // A file/directory conflict can create a relocated name such as name~HEAD.
        for (index, component) in path.split('/').enumerate() {
            if let Some((stem, _)) = component
                .split_once('~')
                .filter(|(stem, _)| !stem.is_empty())
            {
                let mut location: Vec<_> = path.split('/').take(index).collect();
                location.push(stem);
                ensure!(
                    !path_overlap(&tracked, &location.join("/")),
                    "Merging could overwrite an ignored or untracked conflict path"
                );
            }
        }
    }
    Ok(())
}

fn path_overlap(paths: &BTreeSet<String>, path: &str) -> bool {
    if paths.contains(path)
        || path
            .match_indices('/')
            .any(|(index, _)| paths.contains(&path[..index]))
    {
        return true;
    }
    let prefix = format!("{path}/");
    paths
        .range(prefix.clone()..)
        .next()
        .is_some_and(|candidate| candidate.starts_with(&prefix))
}

async fn check_config(root: &Path) -> Result<()> {
    git::reject_external_filters(root)
        .await
        .map_err(|_| anyhow::anyhow!("Merge is unavailable with external Git content filters"))?;
    let config = git::git_text(root, &["config", "--null", "--name-only", "--list"])
        .await
        .map_err(|_| anyhow::anyhow!("Git configuration is unavailable"))?;
    ensure!(
        !config.split('\0').map(str::to_ascii_lowercase).any(|key| {
            (key.starts_with("branch.") && key.ends_with(".mergeoptions"))
                || (key.starts_with("merge.") && key.ends_with(".driver"))
                || (key.starts_with("diff.")
                    && (key.ends_with(".command") || key.ends_with(".textconv")))
                || (key.starts_with("submodule.") && key.ends_with(".update"))
                || matches!(
                    key.as_str(),
                    "core.alternaterefscommand"
                        | "diff.external"
                        | "core.sparsecheckout"
                        | "index.sparse"
                )
        }),
        "Merge is unavailable with external Git commands or checkout overrides configured"
    );
    Ok(())
}

async fn check_operation(dir: &Path) -> Result<()> {
    for marker in [
        "MERGE_HEAD",
        "MERGE_AUTOSTASH",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "BISECT_START",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
    ] {
        match tokio::fs::symlink_metadata(dir.join(marker)).await {
            Ok(_) => bail!("Complete or abort the current Git operation before merging"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => bail!("Git operation state is unavailable"),
        }
    }
    Ok(())
}

async fn unmerged(root: &Path) -> Result<bool> {
    git::git_text(root, &["ls-files", "--unmerged", "-z"])
        .await
        .map(|output| !output.is_empty())
        .map_err(|_| anyhow::anyhow!("Git index is unavailable"))
}

async fn checkout(root: &Path) -> Result<(String, String)> {
    let branch = git::git_text(root, &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"])
        .await
        .map_err(|_| anyhow::anyhow!("A checked out local branch is required"))?;
    let branch = branch.trim_end_matches(['\r', '\n']);
    let name = branch
        .strip_prefix(HEADS)
        .context("Git HEAD does not name a local branch")?;
    ensure!(valid_name(name), "Git HEAD has an invalid branch name");
    let oid = git::git_text(root, &["rev-parse", "--verify", "HEAD^{commit}"])
        .await
        .map_err(|_| anyhow::anyhow!("The current branch needs a Git commit"))?;
    let oid = oid.trim_end_matches(['\r', '\n']);
    ensure!(valid_oid(oid), "Git HEAD has an invalid commit ID");
    Ok((branch.to_owned(), oid.to_owned()))
}

struct Ref {
    name: String,
    oid: String,
    kind: String,
    symref: String,
    upstream: String,
}

impl Ref {
    fn exact_commit(&self) -> bool {
        self.symref.is_empty() && self.kind == "commit"
    }
}

async fn refs(root: &Path) -> Result<BTreeMap<String, Ref>> {
    let output = git::git_text(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%09%(objectname)%09%(objecttype)%09%(symref)%09%(upstream)",
            "refs/heads",
            "refs/remotes",
        ],
    )
    .await
    .map_err(|_| anyhow::anyhow!("Git branch references are unavailable"))?;
    output
        .lines()
        .map(|line| {
            let mut columns = line.split('\t');
            let reference = Ref {
                name: columns.next().unwrap_or_default().to_owned(),
                oid: columns.next().unwrap_or_default().to_owned(),
                kind: columns.next().unwrap_or_default().to_owned(),
                symref: columns.next().unwrap_or_default().to_owned(),
                upstream: columns.next().unwrap_or_default().to_owned(),
            };
            ensure!(
                columns.next().is_none() && valid_oid(&reference.oid) && !reference.name.is_empty(),
                "Invalid Git reference listing"
            );
            Ok((reference.name.clone(), reference))
        })
        .collect()
}

async fn resolve_base<'a>(
    root: &Path,
    refs: &'a BTreeMap<String, Ref>,
    stored: Option<&str>,
    requested: Option<&str>,
) -> Result<&'a Ref> {
    if let Some(name) = requested {
        validate_selector(name)?;
    }
    let exact = |name: &str| refs.get(name).filter(|reference| reference.exact_commit());
    let origin_default = || {
        let alias = refs.get("refs/remotes/origin/HEAD")?;
        let name = alias.symref.strip_prefix(ORIGIN)?;
        if valid_name(name) && name != "HEAD" {
            exact(&alias.symref)
        } else {
            None
        }
    };
    // Managed workspace creation records the origin default marker. Resolve
    // that trusted marker into a concrete commit; never resolve a requested alias.
    if stored == Some("refs/remotes/origin/HEAD") {
        let concrete =
            origin_default().context("The stored origin default branch is unavailable locally")?;
        ensure!(
            requested
                .is_none_or(|name| name == concrete.name || name == display_name(&concrete.name)),
            "Requested base does not match the stored workspace base"
        );
        return Ok(concrete);
    }
    if let Some(name) = stored {
        validate_selector(name)?;
    }
    if let (Some(stored), Some(requested)) = (stored, requested) {
        ensure!(
            stored == requested || display_name(stored) == requested,
            "Requested base does not match the stored workspace base"
        );
    }
    let Some(name) = stored.or(requested) else {
        if let Some(default) = origin_default() {
            return choose_bare(root, refs, display_name(&default.name)).await;
        }
        return exact("refs/heads/main")
            .or_else(|| exact("refs/heads/master"))
            .context("No default Git base branch is available locally");
    };
    if name.starts_with("refs/") {
        return exact(name).context("The exact base branch is unavailable locally");
    }
    if name.contains('/')
        && let Some(remote) = exact(&format!("{REMOTES}{name}"))
    {
        ensure!(
            exact(&format!("{HEADS}{name}")).is_none(),
            "Base branch is ambiguous; provide a full Git ref"
        );
        return Ok(remote);
    }
    choose_bare(root, refs, name).await
}

async fn choose_bare<'a>(
    root: &Path,
    refs: &'a BTreeMap<String, Ref>,
    name: &str,
) -> Result<&'a Ref> {
    let exact = |name: &str| refs.get(name).filter(|reference| reference.exact_commit());
    let local = exact(&format!("{HEADS}{name}"));
    let origin = exact(&format!("{ORIGIN}{name}"));
    if let Some(tracked) = local
        .and_then(|local| exact(&local.upstream))
        .filter(|tracked| tracked.name.starts_with(REMOTES) && !tracked.name.starts_with(ORIGIN))
    {
        return Ok(tracked);
    }
    match (local, origin) {
        (Some(local), Some(origin)) => {
            let range = format!("{}...{}", local.oid, origin.oid);
            let counts = git::git_text(root, &["rev-list", "--left-right", "--count", &range])
                .await
                .map_err(|_| {
                    anyhow::anyhow!("Could not compare the local and cached base branches")
                })?;
            let mut counts = counts.split_ascii_whitespace();
            let local_count = counts.next().and_then(|value| value.parse::<u64>().ok());
            let origin_count = counts.next().and_then(|value| value.parse::<u64>().ok());
            match (local_count, origin_count, counts.next()) {
                (Some(local_count), Some(origin_count), None) => {
                    Ok(if origin_count > local_count {
                        origin
                    } else {
                        local
                    })
                }
                _ => bail!("Git did not return valid base branch comparison counts"),
            }
        }
        (Some(reference), None) | (None, Some(reference)) => Ok(reference),
        (None, None) => {
            let mut candidates = refs.values().filter(|reference| {
                reference.exact_commit()
                    && reference.name.starts_with(REMOTES)
                    && display_name(&reference.name) == name
            });
            let only = candidates
                .next()
                .context("The base branch is unavailable locally")?;
            ensure!(
                candidates.next().is_none(),
                "Base branch is ambiguous; provide a full Git ref"
            );
            Ok(only)
        }
    }
}

fn display_name(name: &str) -> &str {
    name.strip_prefix(HEADS)
        .or_else(|| {
            name.strip_prefix(REMOTES)
                .and_then(|rest| rest.split_once('/').map(|(_, branch)| branch))
        })
        .unwrap_or(name)
}

fn validate_selector(name: &str) -> Result<()> {
    let branch = if let Some(rest) = name.strip_prefix(REMOTES) {
        let (remote, branch) = rest
            .split_once('/')
            .context("Invalid cached base branch name")?;
        ensure!(valid_name(remote), "Invalid cached base branch name");
        branch
    } else {
        let branch = name.strip_prefix(HEADS).unwrap_or(name);
        ensure!(
            !name.starts_with("refs/") || name.starts_with(HEADS),
            "Select a local or cached branch"
        );
        branch
    };
    ensure!(
        name.len() <= 512
            && valid_name(branch)
            && branch != "HEAD"
            && (!name.starts_with(REMOTES) || valid_name(name))
            && !name.ends_with("/HEAD"),
        "Invalid base branch name"
    );
    Ok(())
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '@'])
        && !valid_oid(name)
        && !name.contains("..")
        && !name.contains("@{")
        && !name.ends_with('.')
        && !name
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace() || "~^:?*[\\".contains(ch))
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

fn valid_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit())
}
