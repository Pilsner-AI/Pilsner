//! Recoverable discard for exact files in an authorized checkout.

use crate::{git, reserved_entry};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::ErrorKind,
    path::{Path, PathBuf},
};

const MAX_PATHS: usize = 128;
const MAX_PATH_BYTES: usize = 4096;
const MAX_BATCH_BYTES: usize = 24 * 1024;
const RECOVERY_ERROR: &str =
    "Could not verify the discard; keep the recovery stash and inspect Git status";

/// Discard explicitly named files into one kept recovery stash. Callers
/// authorize the workspace and serialize writes sharing its Git metadata.
pub async fn discard(root: &Path, blocked: &[PathBuf], paths: &[String]) -> Result<()> {
    let selected = selections(paths)?;
    let blocked: Vec<_> = blocked.iter().map(|path| root.join(path)).collect();
    git::check_checkout(root, &blocked)
        .await
        .map_err(|_| anyhow::anyhow!("Checkout or Git metadata is restricted or unavailable"))?;
    check_config(root).await?;
    let git_dir = fact(
        root,
        &["rev-parse", "--absolute-git-dir"],
        "Git metadata is unavailable",
    )
    .await?;
    let git_dir = Path::new(git_dir.trim_end_matches(['\r', '\n']));
    check_operation(git_dir).await?;
    check_metadata(root, git_dir).await?;
    let head = fact(
        root,
        &["rev-parse", "--verify", "HEAD^{commit}"],
        "A Git commit is required before discarding changes",
    )
    .await?;
    let head = head.trim_end_matches(['\r', '\n']);
    ensure!(valid_oid(head), "Git HEAD is invalid");
    for path in &selected {
        file_path(root, path)?;
    }

    check_index(root, &selected).await?;
    check_attributes(root, &selected).await?;
    let before = statuses(root).await?;
    for path in &selected {
        let status = before
            .get(*path)
            .context("Selected path is ignored, clean, or unavailable")?;
        ensure!(
            supported(status),
            "Selected file has an unsupported Git state"
        );
        let exists = file_path(root, path)?;
        ensure!(
            exists != matches!(status.code.as_str(), ".D" | "D."),
            "Selected file state changed before discard"
        );
    }
    let has_staged_deletion = selected.iter().any(|path| before[*path].code == "D.");
    ensure!(
        !has_staged_deletion || selected.iter().all(|path| before[*path].code != "??"),
        "Discard staged deletions and untracked files separately"
    );
    // Even with a pathspec, stash's index parent includes unrelated staged data.
    let staged = fact(
        root,
        &[
            "diff",
            "--cached",
            "--name-only",
            "--no-renames",
            "-z",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "HEAD",
            "--",
        ],
        "Could not inspect staged changes",
    )
    .await?;
    ensure!(
        nul_fields(&staged).all(|path| selected.contains(path)),
        "Unstage unrelated files before discarding the selected changes"
    );

    for identity in ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"] {
        fact(
            root,
            &["var", identity],
            "Configure a Git author and committer identity before discarding",
        )
        .await?;
    }
    let previous = stash_tip(root).await?;
    check_operation(git_dir).await?;
    let message = format!("pilsner-discard: selected files {}", uuid::Uuid::new_v4());
    let mut args = vec![
        "-c",
        "commit.gpgSign=false",
        "-c",
        "rerere.enabled=false",
        "-c",
        "diff.ignoreSubmodules=all",
        "stash",
        "push",
        "--include-untracked",
        "--message",
        &message,
        "--",
    ];
    args.extend(selected.iter().copied());
    let saved = fact(root, &args, RECOVERY_ERROR).await;
    let needs_restore = saved.is_err();
    if !has_staged_deletion {
        saved?;
    }
    let stash = verify_recovery_stash(root, head, &selected, previous, &message)
        .await
        .map_err(|_| anyhow::anyhow!(RECOVERY_ERROR))?;
    if needs_restore {
        restore_staged_deletion(root, git_dir, head, &selected, &before, &stash)
            .await
            .map_err(|_| anyhow::anyhow!(RECOVERY_ERROR))?;
    }
    let mut before = before;
    before.retain(|path, _| !selected.contains(path.as_str()));
    ensure!(statuses(root).await? == before, RECOVERY_ERROR);
    Ok(())
}

async fn restore_staged_deletion(
    root: &Path,
    git_dir: &Path,
    head: &str,
    selected: &BTreeSet<&str>,
    before: &BTreeMap<String, Status>,
    stash: &str,
) -> Result<()> {
    // Some Git versions create the stash but fail to reset a path already
    // deleted from the index. Restore only while the verified backup still
    // matches the files and the failed command left the checkout untouched.
    check_operation(git_dir).await?;
    ensure!(
        fact(
            root,
            &["rev-parse", "--verify", "HEAD^{commit}"],
            RECOVERY_ERROR
        )
        .await?
        .trim_end_matches(['\r', '\n'])
            == head
            && &statuses(root).await? == before,
        RECOVERY_ERROR
    );
    for path in selected {
        if file_path(root, path)? {
            let saved = format!("{stash}:{path}");
            let blob = fact(root, &["rev-parse", "--verify", &saved], RECOVERY_ERROR).await?;
            let live = fact(
                root,
                &["hash-object", "--no-filters", "--", path],
                RECOVERY_ERROR,
            )
            .await?;
            ensure!(blob == live, RECOVERY_ERROR);
        } else {
            ensure!(
                matches!(before[*path].code.as_str(), "D." | ".D"),
                RECOVERY_ERROR
            );
        }
    }
    let source = format!("--source={head}");
    let mut args = vec!["restore", &source, "--staged", "--worktree", "--"];
    args.extend(selected.iter().copied());
    fact(root, &args, RECOVERY_ERROR).await?;
    Ok(())
}

fn selections(paths: &[String]) -> Result<BTreeSet<&str>> {
    ensure!(
        !paths.is_empty() && paths.len() <= MAX_PATHS,
        "Select between 1 and 128 files to discard"
    );
    let mut selected = BTreeSet::new();
    let mut folded = BTreeSet::new();
    let mut size = 0;
    for path in paths {
        size += path.len().min(MAX_BATCH_BYTES + 1);
        ensure!(
            size <= MAX_BATCH_BYTES
                && (1..=MAX_PATH_BYTES).contains(&path.len())
                && !path.chars().any(char::is_control)
                && !path.contains('\\')
                && path.split('/').all(|part| {
                    !matches!(part, "" | "." | "..")
                        && !reserved_entry(part)
                        && !part.eq_ignore_ascii_case("git~1")
                        && !matches!(part, ".gitignore" | ".gitattributes" | ".gitmodules")
                        && !(cfg!(windows) && (part.contains(':') || part.ends_with(['.', ' '])))
                }),
            "Discard requires exact checkout-relative file paths"
        );
        ensure!(
            selected.insert(path.as_str()) && folded.insert(path.to_lowercase()),
            "Discard paths must be distinct"
        );
    }
    Ok(selected)
}

/// Verify all ancestors, including directories that may be separate Git checkouts.
fn file_path(root: &Path, path: &str) -> Result<bool> {
    let mut current = root.to_path_buf();
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if parts.peek().is_none() => {
                ensure!(
                    metadata.is_file() && !metadata.is_symlink(),
                    "Only regular files can be discarded"
                );
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    ensure!(
                        metadata.nlink() == 1,
                        "Files with multiple hard links cannot be discarded"
                    );
                }
                return Ok(true);
            }
            Ok(metadata) => {
                ensure!(
                    metadata.is_dir() && !metadata.is_symlink(),
                    "Discard path crosses a non-directory or symlink"
                );
                match std::fs::symlink_metadata(current.join(".git")) {
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    _ => bail!("Discard path crosses a nested Git checkout"),
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(_) => bail!("Selected file is unavailable"),
        }
    }
    Ok(false)
}

async fn check_config(root: &Path) -> Result<()> {
    git::reject_external_filters(root)
        .await
        .map_err(|_| anyhow::anyhow!("Discard is unavailable with external Git content filters"))?;
    let keys = fact(
        root,
        &["config", "--null", "--name-only", "--list"],
        "Git configuration is unavailable",
    )
    .await?;
    ensure!(
        !nul_fields(&keys).map(str::to_ascii_lowercase).any(|key| {
            (key.starts_with("merge.") && key.ends_with(".driver"))
                || (key.starts_with("diff.")
                    && (key.ends_with(".command") || key.ends_with(".textconv")))
                || (key.starts_with("submodule.") && key.ends_with(".update"))
                || matches!(
                    key.as_str(),
                    "core.alternaterefscommand"
                        | "diff.external"
                        | "core.sparsecheckout"
                        | "index.sparse"
                        | "extensions.refstorage"
                )
        }),
        "Discard is unavailable with external Git commands or checkout overrides configured"
    );
    let config = fact(
        root,
        &["config", "--null", "--list"],
        "Git configuration is unavailable",
    )
    .await?;
    ensure!(
        !nul_fields(&config).any(|entry| {
            entry.split_once('\n').is_some_and(|(key, value)| {
                key.eq_ignore_ascii_case("core.autocrlf")
                    && !matches!(
                        value.to_ascii_lowercase().as_str(),
                        "false" | "no" | "off" | "0"
                    )
            }) || entry.eq_ignore_ascii_case("core.autocrlf")
        }),
        "Discard cannot verify recovery with automatic line-ending conversion enabled"
    );
    Ok(())
}

async fn check_metadata(root: &Path, git_dir: &Path) -> Result<()> {
    let common = fact(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        "Git metadata is unavailable",
    )
    .await?;
    let common = Path::new(common.trim_end_matches(['\r', '\n']));
    for directory in ["refs", "logs", "logs/refs", "objects"] {
        check_metadata_entry(&common.join(directory), true).await?;
    }
    for file in [
        common.join("refs/stash"),
        common.join("logs/refs/stash"),
        git_dir.join("index"),
    ] {
        check_metadata_entry(&file, false).await?;
    }
    // A symbolic stash ref can redirect Git's normal publication into a different ref.
    let stash = common.join("refs/stash");
    match tokio::fs::read_to_string(stash).await {
        Ok(value) => ensure!(
            valid_oid(value.trim_end_matches(['\r', '\n'])),
            "Symbolic or invalid stash references are not supported",
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(_) => bail!("The Git stash reference is unavailable"),
    }
    Ok(())
}

async fn check_metadata_entry(path: &Path, directory: bool) -> Result<()> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(entry) if (directory && entry.is_dir()) || (!directory && entry.is_file()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        _ => bail!("Git metadata is redirected or unavailable"),
    }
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
            Ok(_) => bail!("Complete or abort the current Git operation before discarding"),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => bail!("Git operation state is unavailable"),
        }
    }
    Ok(())
}

async fn check_index(root: &Path, selected: &BTreeSet<&str>) -> Result<()> {
    let index = fact(
        root,
        &["ls-files", "-v", "--stage", "-z"],
        "Git index is unavailable",
    )
    .await?;
    for row in nul_fields(&index) {
        let (header, path) = row.split_once('\t').context("Git index entry is invalid")?;
        let mut header = header.split(' ');
        let tag = header.next().context("Git index entry is invalid")?;
        let mode = header.next().context("Git index entry is invalid")?;
        let oid = header.next().context("Git index entry is invalid")?;
        ensure!(
            tag == "H" && valid_oid(oid) && header.next() == Some("0") && header.next().is_none(),
            "Resolve unmerged or hidden index entries before discarding"
        );
        if mode == "160000" {
            ensure!(
                !selected
                    .iter()
                    .any(|selection| paths_overlap(selection, path)),
                "Submodule files cannot be discarded"
            );
        }
    }
    Ok(())
}

async fn check_attributes(root: &Path, selected: &BTreeSet<&str>) -> Result<()> {
    // A recovery stash stores Git blobs; reject selected paths whose conversion
    // can change working-tree bytes before they reach that stash.
    let mut args = vec![
        "check-attr",
        "-z",
        "text",
        "eol",
        "working-tree-encoding",
        "ident",
        "filter",
        "--",
    ];
    args.extend(selected.iter().copied());
    let result = fact(root, &args, "Could not verify file conversion attributes").await?;
    let fields: Vec<_> = nul_fields(&result).collect();
    ensure!(
        fields.len() == selected.len() * 15
            && fields
                .as_chunks::<3>()
                .0
                .iter()
                .all(|field| matches!(field[2], "unspecified" | "unset")),
        "Discard cannot verify recovery for files with Git conversion attributes"
    );
    Ok(())
}

#[derive(PartialEq, Eq)]
struct Status {
    code: String,
    submodule: String,
    before_mode: String,
    index_mode: String,
    working_mode: String,
    before_oid: String,
    index_oid: String,
}

async fn statuses(root: &Path) -> Result<BTreeMap<String, Status>> {
    let output = fact(
        root,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=all",
            "--no-renames",
        ],
        "Could not inspect selected file changes",
    )
    .await?;
    let mut result = BTreeMap::new();
    for row in nul_fields(&output) {
        let (path, status) = if let Some(path) = row.strip_prefix("? ") {
            (
                path,
                Status {
                    code: "??".into(),
                    submodule: String::new(),
                    before_mode: String::new(),
                    index_mode: String::new(),
                    working_mode: String::new(),
                    before_oid: String::new(),
                    index_oid: String::new(),
                },
            )
        } else if row.starts_with("1 ") {
            let cols: Vec<_> = row.splitn(9, ' ').collect();
            ensure!(
                cols.len() == 9 && cols[1].len() == 2,
                "Git status entry is invalid"
            );
            (
                cols[8],
                Status {
                    code: cols[1].into(),
                    submodule: cols[2].into(),
                    before_mode: cols[3].into(),
                    index_mode: cols[4].into(),
                    working_mode: cols[5].into(),
                    before_oid: cols[6].into(),
                    index_oid: cols[7].into(),
                },
            )
        } else {
            bail!("Git returned an unsupported status entry");
        };
        ensure!(
            !path.is_empty() && result.insert(path.into(), status).is_none(),
            "Git returned an ambiguous file state"
        );
    }
    Ok(result)
}

fn supported(status: &Status) -> bool {
    status.code == "??"
        || (matches!(
            status.code.as_str(),
            "M." | ".M" | "MM" | ".D" | "D." | "A." | "AM"
        ) && status.submodule == "N..."
            && [
                &status.before_mode,
                &status.index_mode,
                &status.working_mode,
            ]
            .into_iter()
            .all(|mode| matches!(mode.as_str(), "000000" | "100644" | "100755")))
}

async fn stash_tip(root: &Path) -> Result<Option<(String, String)>> {
    let text = fact(
        root,
        &[
            "stash",
            "list",
            "-1",
            "--no-show-signature",
            "--format=%H%x00%gs",
        ],
        "Could not inspect the Git recovery stash",
    )
    .await?;
    if text.is_empty() {
        return Ok(None);
    }
    let (oid, subject) = text
        .trim_end_matches(['\r', '\n'])
        .split_once('\0')
        .context("Git recovery stash entry is invalid")?;
    ensure!(valid_oid(oid), "Git recovery stash ID is invalid");
    Ok(Some((oid.into(), subject.into())))
}

async fn verify_recovery_stash(
    root: &Path,
    head: &str,
    selected: &BTreeSet<&str>,
    previous: Option<(String, String)>,
    message: &str,
) -> Result<String> {
    let (stash, subject) = stash_tip(root)
        .await?
        .context("Git did not keep a recovery stash")?;
    ensure!(
        previous.is_none_or(|(oid, _)| oid != stash) && subject.ends_with(message),
        "Git did not confirm a new recovery stash"
    );
    let parents = fact(
        root,
        &[
            "show",
            "--no-patch",
            "--no-show-signature",
            "--format=%P",
            &stash,
        ],
        RECOVERY_ERROR,
    )
    .await?;
    let parents: Vec<_> = parents.split_ascii_whitespace().collect();
    ensure!(
        parents.len() == 3 && parents[0] == head && parents.iter().all(|oid| valid_oid(oid)),
        "Recovery stash has unexpected parents"
    );
    let mut backed_up = BTreeSet::new();
    for tip in [&stash, parents[1]] {
        let changes = fact(
            root,
            &[
                "diff-tree",
                "--no-commit-id",
                "--name-only",
                "--no-renames",
                "-r",
                "-z",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=none",
                head,
                tip,
            ],
            RECOVERY_ERROR,
        )
        .await?;
        backed_up.extend(nul_fields(&changes).map(str::to_owned));
    }
    let others = fact(
        root,
        &["ls-tree", "-r", "-z", "--name-only", parents[2]],
        RECOVERY_ERROR,
    )
    .await?;
    backed_up.extend(nul_fields(&others).map(str::to_owned));
    ensure!(
        backed_up
            .iter()
            .map(String::as_str)
            .eq(selected.iter().copied()),
        "Recovery stash does not match the selection"
    );
    Ok(stash)
}

fn paths_overlap(a: &str, b: &str) -> bool {
    a == b
        || a.strip_prefix(b).is_some_and(|tail| tail.starts_with('/'))
        || b.strip_prefix(a).is_some_and(|tail| tail.starts_with('/'))
}

fn nul_fields(output: &str) -> impl Iterator<Item = &str> {
    output.split('\0').filter(|field| !field.is_empty())
}

fn valid_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
}

async fn fact(root: &Path, args: &[&str], error: &'static str) -> Result<String> {
    git::git_text(root, args)
        .await
        .map_err(|_| anyhow::anyhow!(error))
}
