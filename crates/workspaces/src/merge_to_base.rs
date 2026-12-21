//! Merge a branch into an existing base checkout without switching either worktree.
use crate::git::{check_branch, check_checkout, git_text, list, reject_external_filters};
use anyhow::{Context, Result, bail, ensure};
use std::path::{Path, PathBuf};

const HEADS: &str = "refs/heads/";
const ORIGIN: &str = "refs/remotes/origin/";

pub struct Prepared {
    source: PathBuf,
    target: PathBuf,
    common_dir: PathBuf,
    source_dir: PathBuf,
    source_ref: String,
    source_oid: String,
    base_ref: String,
    base_oid: String,
}

impl Prepared {
    pub fn target(&self) -> &Path {
        &self.target
    }
}

pub use crate::merge::MergeResult;

/// Inspect only the source repository. The caller must authorize the discovered
/// target before executing any command in it.
pub async fn prepare(
    root: &Path,
    stored: Option<&str>,
    requested: Option<&str>,
) -> Result<Prepared> {
    ensure!(root.is_absolute(), "An absolute checkout root is required");
    check_checkout(root, &[]).await?;
    let source_ref = current_ref(root).await?;
    let source_oid = commit_at(root, &source_ref).await?;
    let base = select_base(root, stored, requested).await?;
    let base_ref = format!("{HEADS}{base}");
    ensure!(source_ref != base_ref, "Cannot merge a branch into itself");
    let base_oid = commit_at(root, &base_ref).await?;
    let target = base_worktree(root, &base_ref, &base_oid).await?;
    ensure!(target != root, "The base must have a separate Git checkout");
    Ok(Prepared {
        source: root.into(),
        target,
        common_dir: git_path(root, "--git-common-dir").await?,
        source_dir: git_path(root, "--absolute-git-dir").await?,
        source_ref,
        source_oid,
        base_ref,
        base_oid,
    })
}

fn local_base(value: &str) -> Option<&str> {
    let local = value
        .strip_prefix(HEADS)
        .or_else(|| value.strip_prefix(ORIGIN));
    if value.starts_with("refs/") {
        return local;
    }
    if (40..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(value)
}

async fn select_base(root: &Path, stored: Option<&str>, requested: Option<&str>) -> Result<String> {
    let resolved;
    let stored = if stored == Some("refs/remotes/origin/HEAD") {
        resolved = git_text(
            root,
            &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
        )
        .await?;
        let name = resolved.trim_end_matches(['\r', '\n']);
        ensure!(
            name.starts_with(ORIGIN) && name != "refs/remotes/origin/HEAD",
            "Missing default branch"
        );
        Some(name)
    } else {
        stored
    };
    if let (Some(stored), Some(requested)) = (stored, requested) {
        ensure!(
            stored == requested || local_base(stored) == Some(requested),
            "The requested base differs from the stored base"
        );
    }
    let inferred = match stored.or(requested) {
        Some(value) => value.to_owned(),
        None => match git_text(
            root,
            &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
        )
        .await
        {
            Ok(value) => value.trim_end_matches(['\r', '\n']).to_owned(),
            Err(_) => {
                let mut found = None;
                for branch in ["main", "master"] {
                    if commit_at(root, &format!("{HEADS}{branch}")).await.is_ok() {
                        found = Some(branch.to_owned());
                        break;
                    }
                }
                found.context("No local base branch is available")?
            }
        },
    };
    let branch = local_base(&inferred).context("The base does not name a local branch")?;
    ensure!(
        !branch.is_empty() && branch.len() <= 512 && !branch.chars().any(char::is_control),
        "Invalid base branch"
    );
    check_branch(root, branch)
        .await
        .map_err(|_| anyhow::anyhow!("Invalid base branch"))?;
    Ok(branch.to_owned())
}

async fn current_ref(root: &Path) -> Result<String> {
    let raw = git_text(root, &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"])
        .await
        .map_err(|_| anyhow::anyhow!("The checkout is not on a local branch"))?;
    let reference = raw.trim_end_matches(['\r', '\n']);
    ensure!(
        reference.starts_with(HEADS),
        "The checkout is not on a local branch"
    );
    Ok(reference.to_owned())
}

async fn commit_at(root: &Path, reference: &str) -> Result<String> {
    let raw = git_text(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(objectname)%00%(symref)",
            reference,
        ],
    )
    .await?;
    let oid = raw
        .lines()
        .find_map(|line| {
            let mut fields = line.split('\0');
            let name = fields.next()?;
            let oid = fields.next()?;
            let symbolic = fields.next()?;
            (name == reference && symbolic.is_empty()).then_some(oid)
        })
        .context("Local branch is unavailable or symbolic")?;
    ensure!(
        matches!(oid.len(), 40 | 64)
            && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
            && git_text(root, &["cat-file", "-t", oid]).await?.trim() == "commit",
        "Local branch does not name a commit"
    );
    Ok(oid.to_owned())
}

async fn base_worktree(root: &Path, reference: &str, expected: &str) -> Result<PathBuf> {
    let rows = list(root).await?;
    let mut matches = rows["worktrees"]
        .as_array()
        .context("Git worktree inventory is unavailable")?
        .iter()
        .filter(|entry| entry["branch"] == reference);
    let row = matches
        .next()
        .context("The local base is not checked out in a worktree")?;
    ensure!(
        matches.next().is_none()
            && row.get("locked").is_none()
            && row.get("prunable").is_none()
            && row["HEAD"] == expected,
        "The base worktree is unavailable or ambiguous"
    );
    let target = PathBuf::from(
        row["worktree"]
            .as_str()
            .context("Missing base checkout path")?,
    );
    ensure!(target.is_absolute(), "Invalid base checkout path");
    Ok(target)
}

async fn git_path(root: &Path, flag: &str) -> Result<PathBuf> {
    let output = git_text(root, &["rev-parse", "--path-format=absolute", flag]).await?;
    let path = PathBuf::from(output.trim_end_matches(['\r', '\n']));
    ensure!(path.is_absolute(), "Invalid Git metadata path");
    Ok(path)
}

async fn guard_target(target: &Path, git_dir: &Path, require_clean: bool) -> Result<()> {
    reject_external_filters(target).await?;
    let keys = git_text(target, &["config", "--null", "--name-only", "--list"]).await?;
    ensure!(
        !keys.split('\0').any(|key| {
            let key = key.to_ascii_lowercase();
            (key.starts_with("merge.") && key.ends_with(".driver"))
                || (key.starts_with("branch.") && key.ends_with(".mergeoptions"))
                || (key.starts_with("diff.")
                    && (key.ends_with(".command") || key.ends_with(".textconv")))
                || matches!(
                    key.as_str(),
                    "diff.external"
                        | "core.alternaterefscommand"
                        | "core.sparsecheckout"
                        | "core.ignorestat"
                        | "index.sparse"
                        | "extensions.partialclone"
                )
        }),
        "The base checkout uses unsupported Git settings"
    );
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
            Ok(_) => bail!("Finish the existing operation in the base checkout first"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("Read base checkout state"),
        }
    }
    let index = git_text(target, &["ls-files", "-v", "--stage", "-z"]).await?;
    ensure!(
        !index.split('\0').any(|line| {
            line.as_bytes()
                .first()
                .is_some_and(|flag| flag.is_ascii_lowercase() || *flag == b'S')
                || line
                    .get(2..)
                    .is_some_and(|entry| entry.starts_with("160000 "))
        }),
        "The base index contains submodules or paths hidden from its status check"
    );
    let status = git_text(
        target,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            if require_clean {
                "--untracked-files=all"
            } else {
                "--untracked-files=no"
            },
            "--ignore-submodules=all",
            "--no-renames",
        ],
    )
    .await?;
    ensure!(
        status.is_empty(),
        "The base checkout has uncommitted or local files"
    );
    Ok(())
}

/// Revalidate both worktrees immediately before the merge. The caller must
/// serialize host writes to both worktrees and authorize their full paths.
pub async fn execute(
    prepared: &Prepared,
    source_blocked: &[PathBuf],
    target_blocked: &[PathBuf],
    squash: bool,
    require_clean: bool,
) -> Result<MergeResult> {
    let source = &prepared.source;
    let target = &prepared.target;
    let source_blocked: Vec<_> = source_blocked
        .iter()
        .map(|path| source.join(path))
        .collect();
    let target_blocked: Vec<_> = target_blocked
        .iter()
        .map(|path| target.join(path))
        .collect();
    check_checkout(source, &source_blocked).await?;
    check_checkout(target, &target_blocked).await?;
    let target_dir = git_path(target, "--absolute-git-dir").await?;
    guard_target(target, &target_dir, require_clean).await?;
    crate::merge::protect_untracked(target, &prepared.base_oid, &prepared.source_oid).await?;
    ensure!(
        git_path(source, "--absolute-git-dir").await? == prepared.source_dir
            && git_path(source, "--git-common-dir").await? == prepared.common_dir
            && git_path(target, "--git-common-dir").await? == prepared.common_dir
            && current_ref(source).await? == prepared.source_ref
            && current_ref(target).await? == prepared.base_ref
            && commit_at(source, &prepared.source_ref).await? == prepared.source_oid
            && commit_at(target, &prepared.base_ref).await? == prepared.base_oid
            && &base_worktree(source, &prepared.base_ref, &prepared.base_oid).await? == target,
        "The source or base checkout changed"
    );
    // A squash must leave one commit, rather than just staging its result.
    // Check identity before merging so an unavailable identity leaves no edits.
    for identity in ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"] {
        git_text(target, &["var", identity])
            .await
            .map_err(|_| anyhow::anyhow!("Git author or committer identity is unavailable"))?;
    }
    let message = format!(
        "{} {} into {}",
        if squash { "Squash merge" } else { "Merge" },
        prepared.source_ref.trim_start_matches(HEADS),
        prepared.base_ref.trim_start_matches(HEADS),
    );
    let mode = if squash { "--squash" } else { "--no-squash" };
    if git_text(
        target,
        &[
            "-c",
            "rerere.enabled=false",
            "-c",
            "merge.directoryRenames=false",
            "merge",
            "-s",
            "ort",
            "--ff",
            "--no-edit",
            "--no-log",
            "--no-verify",
            "--no-gpg-sign",
            "--no-verify-signatures",
            "--no-autostash",
            "--no-overwrite-ignore",
            mode,
            "--message",
            &message,
            "--",
            &prepared.source_oid,
        ],
    )
    .await
    .is_err()
    {
        let unmerged = git_text(target, &["ls-files", "--unmerged", "-z"]).await?;
        if !unmerged.is_empty() {
            return Ok(MergeResult::Conflict);
        }
        bail!("Git could not merge into the base checkout");
    }
    if squash
        && !git_text(
            target,
            &[
                "diff",
                "--cached",
                "--name-only",
                "--no-ext-diff",
                "--no-textconv",
                "-z",
            ],
        )
        .await?
        .is_empty()
    {
        ensure!(
            current_ref(target).await? == prepared.base_ref
                && commit_at(target, &prepared.base_ref).await? == prepared.base_oid,
            "The base changed before the squash commit"
        );
        git_text(
            target,
            &[
                "commit",
                "--no-gpg-sign",
                "--no-verify",
                "--no-status",
                "--no-verbose",
                "--cleanup=verbatim",
                "--message",
                &message,
            ],
        )
        .await
        .map_err(|_| anyhow::anyhow!("Git left the squash staged because it could not commit"))?;
    }
    Ok(MergeResult::Applied)
}
