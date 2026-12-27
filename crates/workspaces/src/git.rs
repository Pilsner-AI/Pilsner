use anyhow::{Context, Result, bail, ensure};
use ignore::gitignore::GitignoreBuilder;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

const GIT_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Deserialize, Default)]
struct Diff {
    #[serde(default)]
    staged: bool,
    path: Option<PathBuf>,
}
#[derive(Deserialize)]
struct Paths {
    paths: Vec<PathBuf>,
}
#[derive(Deserialize)]
struct Message {
    message: String,
}
#[derive(Deserialize)]
struct Branch {
    branch: String,
}
#[derive(Deserialize)]
struct Worktree {
    path: PathBuf,
    branch: Option<String>,
    reference: Option<String>,
    #[serde(default)]
    detach: bool,
    #[serde(default)]
    trusted: bool,
    #[serde(default)]
    copy_include: bool,
}
#[derive(Deserialize)]
struct RemoveWorktree {
    path: PathBuf,
    #[serde(default)]
    force: bool,
}
#[derive(Deserialize)]
struct Include {
    path: PathBuf,
    #[serde(default)]
    trusted: bool,
}

pub async fn execute(root: &Path, action: &str, args: Value) -> Result<Value> {
    match action {
        "git.status" => {
            let output = checked(
                root,
                [
                    "status",
                    "--porcelain=v1",
                    "-b",
                    "-z",
                    "--untracked-files=all",
                ],
            )
            .await?;
            let mut fields = output.stdout.split(|b| *b == 0);
            let first = fields
                .next()
                .context("git status did not return a branch header")?;
            let branch = String::from_utf8_lossy(first)
                .trim_start_matches("## ")
                .to_owned();
            let mut status = Vec::new();
            while let Some(field) = fields.next().filter(|s| !s.is_empty()) {
                if field.len() < 3 || field[2] != b' ' {
                    bail!("invalid porcelain status entry");
                }
                let code = String::from_utf8_lossy(&field[..2]);
                let path = String::from_utf8_lossy(&field[3..]);
                let from = if code.contains(['R', 'C']) {
                    Some(String::from_utf8_lossy(
                        fields.next().context("git rename has no source")?,
                    ))
                } else {
                    None
                };
                status.push(json!({"code": code, "path": path, "from": from}));
            }
            Ok(json!({"branch": branch, "entries": status}))
        }
        "git.diff" => {
            let diff: Diff = if args.is_null() {
                Diff::default()
            } else {
                super::decode(args)?
            };
            let mut args = strings(["diff", "--no-ext-diff", "--no-textconv"]);
            if diff.staged {
                args.push("--cached".into());
            }
            if let Some(path) = diff.path {
                args.push("--".into());
                args.push(super::relative(&path, false)?.into_os_string());
            }
            let output = checked(root, args).await?;
            Ok(json!({"diff":String::from_utf8_lossy(&output.stdout)}))
        }
        "git.branches" => {
            let output = checked(
                root,
                [
                    "for-each-ref",
                    "--format=%(refname:short)%00%(objectname)%00%(HEAD)",
                    "refs/heads",
                    "refs/remotes",
                ],
            )
            .await?;
            let branches = String::from_utf8_lossy(&output.stdout).lines().filter_map(|l| {
                let mut fields = l.split('\0');
                Some(json!({"name":fields.next()?, "commit":fields.next()?, "current":fields.next()? == "*"}))
            }).collect::<Vec<_>>();
            Ok(json!({"branches":branches}))
        }
        "git.stage" | "git.unstage" => {
            let paths: Paths = super::decode(args)?;
            if paths.paths.is_empty() {
                bail!("provide at least one path");
            }
            let stage = action == "git.stage";
            check_checkout(root, &[]).await?;
            if stage {
                reject_external_filters(root).await?;
            }
            let mut argv = if action == "git.stage" {
                strings(["add", "--no-ignore-errors", "--"])
            } else {
                let mut argv = strings(["restore", "--staged"]);
                if !mutation(root, ["rev-parse", "--verify", "HEAD"])
                    .await?
                    .status
                    .success()
                {
                    let empty = mutate(root, ["hash-object", "-t", "tree", "--stdin"]).await?;
                    argv.push(
                        format!("--source={}", std::str::from_utf8(&empty.stdout)?.trim()).into(),
                    );
                }
                argv.push("--".into());
                argv
            };
            for path in paths.paths {
                let path = super::relative(&path, false)?;
                if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                    super::files::validate_existing_ancestors(root, parent, false)?;
                }
                argv.push(path.into_os_string());
            }
            mutate(root, argv).await?;
            Ok(json!({"ok":true}))
        }
        "git.commit" => {
            let arg: Message = super::decode(args)?;
            let commit = commit_checkout(root, &[], Some(&arg.message), false).await?;
            Ok(json!({"commit":commit}))
        }
        "git.switch" => {
            let arg: Branch = super::decode(args)?;
            super::branches::switch(root, &[], &arg.branch).await?;
            Ok(json!({"ok":true}))
        }
        "worktree.list" => list(root).await,
        "worktree.create" => {
            let arg: Worktree = super::decode(args)?;
            if arg.copy_include && !arg.trusted {
                bail!("worktree file copy requires a trusted source");
            }
            let path = super::relative(&arg.path, false)?;
            super::files::validate_existing_ancestors(root, &path, false)?;
            if arg.detach && arg.branch.is_some() {
                bail!("a detached worktree cannot create a branch");
            }
            if let Some(branch) = &arg.branch {
                check_branch(root, branch).await?;
            }
            let destination = root.join(&path);
            if tokio::fs::symlink_metadata(&destination).await.is_ok() {
                bail!("worktree destination already exists");
            }
            let reference = arg
                .reference
                .as_deref()
                .or(arg.branch.as_ref().map(|_| "HEAD"))
                .or(arg.detach.then_some("HEAD"));
            add_worktree(
                root,
                &destination,
                arg.branch.as_deref(),
                reference,
                arg.detach,
                false,
            )
            .await?;
            let includes = if arg.copy_include {
                Some(copy_included(root, &destination).await?)
            } else {
                None
            };
            Ok(json!({"path":path, "includes":includes}))
        }
        "worktree.remove" => {
            let arg: RemoveWorktree = super::decode(args)?;
            let path = super::relative(&arg.path, false)?;
            super::files::validate_existing_ancestors(root, &path, true)?;
            let mut argv = strings(["worktree", "remove"]);
            if arg.force {
                argv.push("--force".into());
            }
            argv.extend(["--".into(), root.join(path).into_os_string()]);
            checked(root, argv).await?;
            Ok(json!({"ok":true}))
        }
        "worktree.copy_include" => {
            let arg: Include = super::decode(args)?;
            if !arg.trusted {
                bail!("worktree file copy requires a trusted source");
            }
            let path = super::relative(&arg.path, false)?;
            super::files::validate_existing_ancestors(root, &path, true)?;
            copy_included(root, &root.join(path)).await
        }
        _ => bail!("unknown workspace action: {action}"),
    }
}

/// Commit a registered checkout using Git's normal index and configured identity.
/// Callers authorize the checkout and supply the protected roots for this session.
pub async fn commit_checkout(
    root: &Path,
    blocked: &[PathBuf],
    message: Option<&str>,
    add_all: bool,
) -> Result<String> {
    check_checkout(root, blocked).await?;
    let message = match message {
        Some(value)
            if value.trim().is_empty() || value.len() > 256 * 1024 || value.contains('\0') =>
        {
            bail!("Commit message is empty, too long, or contains a NUL byte")
        }
        value => value,
    };
    // Git commit can refresh the index even without `--all`.
    reject_external_filters(root).await?;
    // Verify identity before changing the index in an all-files commit.
    mutate(root, ["var", "GIT_AUTHOR_IDENT"]).await?;
    mutate(root, ["var", "GIT_COMMITTER_IDENT"]).await?;
    ensure!(
        mutate(root, ["ls-files", "--unmerged", "-z"])
            .await?
            .stdout
            .is_empty(),
        "Resolve Git conflicts before committing"
    );
    if add_all {
        mutate(root, ["add", "--all", "--no-ignore-errors"]).await?;
    }
    let changes = mutate(
        root,
        [
            "diff",
            "--cached",
            "--name-only",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
        ],
    )
    .await?;
    let mut paths = changes
        .stdout
        .split(|&byte| byte == 0)
        .filter(|path| !path.is_empty());
    let first = paths.next().context("No staged changes to commit")?;
    let generated;
    let subject = if let Some(message) = message {
        message
    } else {
        let count = paths.count();
        let change = String::from_utf8_lossy(first);
        let name: String = change
            .chars()
            .filter(|ch| !ch.is_control())
            .take(60)
            .collect();
        generated = match (name.is_empty(), count) {
            (true, 0) => "Update 1 file".to_owned(),
            (true, count) => format!("Update {} files", count + 1),
            (false, 0) => format!("Update {name}"),
            (false, count) => format!("Update {name} and {count} more"),
        };
        &generated
    };
    mutate(
        root,
        [
            "commit",
            "--no-gpg-sign",
            "--no-status",
            "--no-verbose",
            "--cleanup=verbatim",
            "--message",
            subject,
        ],
    )
    .await?;
    let output = mutate(root, ["rev-parse", "--verify", "HEAD"]).await?;
    Ok(std::str::from_utf8(&output.stdout)?.trim().to_owned())
}

pub(crate) async fn check_checkout(root: &Path, blocked: &[PathBuf]) -> Result<()> {
    // The index and commit operate on a whole checkout, including staged files
    // outside any one selected path. Do not use a partially visible checkout.
    let protected = |path: &Path| {
        blocked
            .iter()
            .any(|base| path.starts_with(base) || base.starts_with(path))
    };
    ensure!(
        !protected(root),
        "The checkout contains restricted workspace paths"
    );
    let top = mutate(root, ["rev-parse", "--show-toplevel"]).await?;
    ensure!(
        Path::new(std::str::from_utf8(&top.stdout)?.trim_end_matches(['\r', '\n'])) == root,
        "Not a Git checkout root"
    );
    let mut dirs = Vec::new();
    for flag in ["--absolute-git-dir", "--git-common-dir"] {
        let output = mutate(root, ["rev-parse", "--path-format=absolute", flag]).await?;
        let path = Path::new(std::str::from_utf8(&output.stdout)?.trim_end_matches(['\r', '\n']));
        let metadata = tokio::fs::canonicalize(path)
            .await
            .context("Resolve Git metadata")?;
        ensure!(
            metadata == path && !protected(&metadata),
            "Git metadata is restricted or redirected"
        );
        dirs.push(metadata);
    }
    let gitfile = root.join(".git");
    let marker = tokio::fs::symlink_metadata(&gitfile).await?.file_type();
    if marker.is_dir() {
        ensure!(
            dirs.iter().all(|dir| *dir == gitfile),
            "Git metadata is redirected"
        );
    } else {
        // Linked worktrees put their index under the common repo's
        // worktrees directory. Verify Git's backlink before writing there.
        ensure!(
            marker.is_file() && dirs[0].parent() == Some(dirs[1].join("worktrees").as_path()),
            "Git metadata is not registered to this worktree"
        );
        let backlink = dirs[0].join("gitdir");
        let metadata = tokio::fs::symlink_metadata(&backlink).await?;
        ensure!(
            metadata.is_file() && metadata.len() <= 4096,
            "Invalid Git worktree backlink"
        );
        let target = tokio::fs::read_to_string(backlink).await?;
        let target = dirs[0].join(target.trim_end_matches(['\r', '\n']));
        ensure!(
            tokio::fs::canonicalize(target).await? == gitfile,
            "Git metadata is not registered to this worktree"
        );
    }
    Ok(())
}

pub(crate) async fn reject_external_filters(root: &Path) -> Result<()> {
    let filters = mutation(
        root,
        [
            "config",
            "--name-only",
            "--get-regexp",
            "^filter\\..*\\.(clean|process|smudge)$",
        ],
    )
    .await?;
    ensure!(
        filters.status.code() == Some(1),
        "Git mutation is unavailable for repositories with external content filters"
    );
    Ok(())
}

pub(crate) async fn check_branch(root: &Path, name: &str) -> Result<()> {
    if name.starts_with('-') || name.starts_with('@') {
        bail!("invalid local branch name");
    }
    mutate(root, ["check-ref-format", "--branch", name]).await?;
    Ok(())
}

pub(crate) async fn add_worktree(
    root: &Path,
    destination: &Path,
    branch: Option<&str>,
    reference: Option<&str>,
    detach: bool,
    guarded: bool,
) -> Result<()> {
    let mut argv = strings(["worktree", "add"]);
    if guarded {
        // Config scopes can match the new Git directory but not the source.
        argv.push("--no-checkout".into());
    }
    if let Some(branch) = branch {
        argv.extend(strings(["-b", branch]));
    }
    if detach {
        argv.push("--detach".into());
    }
    argv.extend(["--".into(), destination.as_os_str().to_owned()]);
    if let Some(reference) = reference {
        ensure!(!reference.starts_with('-'), "Invalid worktree reference");
        argv.push(reference.into());
    }
    if guarded {
        mutate(root, argv).await?;
        check_checkout(destination, &[]).await?;
        reject_external_filters(destination).await?;
        mutate(destination, ["read-tree", "HEAD"]).await?;
        mutate(destination, ["checkout-index", "--all"]).await?;
    } else {
        checked(root, argv).await?;
    }
    Ok(())
}

pub(crate) async fn git_text(root: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(mutate(root, args).await?.stdout)?)
}

pub(crate) async fn origin_url(root: &Path) -> Result<String> {
    let origin = git_text(root, &["remote", "get-url", "--all", "origin"])
        .await
        .map_err(|_| anyhow::anyhow!("The registered repository needs an origin"))?;
    let origin = origin.strip_suffix('\n').unwrap_or(&origin);
    let origin = origin.strip_suffix('\r').unwrap_or(origin);
    ensure!(
        !origin.is_empty() && !origin.chars().any(char::is_control),
        "The registered repository must have exactly one origin URL"
    );
    Ok(origin.into())
}

pub(crate) async fn fetch_change_head(
    root: &Path,
    protocol: &str,
    reference: &str,
    approved: Option<&str>,
) -> Result<String> {
    // Identify the exact advertised head. Fetch by object ID so a change
    // between discovery and fetch cannot resolve to a different commit.
    let remote = approved.unwrap_or("origin");
    let listed = fetch_change_command(
        root,
        protocol,
        approved,
        &[
            "ls-remote",
            "--exit-code",
            "--refs",
            "--upload-pack=git-upload-pack",
            "--",
            remote,
            reference,
        ],
    )
    .await
    .map_err(|_| anyhow::anyhow!("Could not read the change request head from origin"))?;
    ensure!(
        listed.status.success(),
        "Could not read the change request head from origin"
    );
    let (commit, remote_ref) = std::str::from_utf8(&listed.stdout)?
        .trim_end_matches(['\r', '\n'])
        .split_once('\t')
        .context("Origin did not return the requested change request head")?;
    ensure!(
        remote_ref == reference
            && matches!(commit.len(), 40 | 64)
            && commit.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Origin did not return the requested change request head"
    );

    // Ignore the configured fetch refmap; no local ref or FETCH_HEAD is needed.
    let fetched = fetch_change_command(
        root,
        protocol,
        approved,
        &[
            "fetch",
            "--no-write-fetch-head",
            "--no-tags",
            "--no-prune",
            "--no-recurse-submodules",
            "--no-auto-maintenance",
            "--no-write-commit-graph",
            "--upload-pack=git-upload-pack",
            "--refmap=",
            "--",
            remote,
            commit,
        ],
    )
    .await
    .map_err(|_| anyhow::anyhow!("Could not fetch the exact change request head from origin"))?;
    ensure!(
        fetched.status.success(),
        "Could not fetch the exact change request head from origin"
    );
    ensure!(
        git_text(root, &["cat-file", "-t", commit]).await?.trim() == "commit",
        "Change request head is not a commit"
    );
    Ok(commit.into())
}

async fn fetch_change_command(
    root: &Path,
    protocol: &str,
    approved: Option<&str>,
    args: &[&str],
) -> Result<Output> {
    if let Some(url) = approved {
        ensure!(
            origin_url(root).await? == url,
            "Approved repository origin changed"
        );
        let config_args: &[&str] = if std::env::var_os("PILSNER_E2E_ISOLATED_GIT_CONFIG").is_some()
        {
            &["config", "--local", "--null", "--name-only", "--list"]
        } else {
            &["config", "--null", "--name-only", "--list"]
        };
        let keys = git_text(root, config_args).await?;
        ensure!(
            !keys.split('\0').any(|key| {
                let key = key.to_ascii_lowercase();
                key.starts_with("url.")
                    || key.starts_with("http.")
                    || key.starts_with("credential.")
                    || key.starts_with("include.")
                    || key.starts_with("includeif.")
            }),
            "Unsafe change-request transport configuration"
        );
        git_transport(root, args, "https").await
    } else {
        run_git(root, args, None, Some(protocol)).await
    }
}

pub(crate) async fn list(root: &Path) -> Result<Value> {
    let output = mutate(root, ["worktree", "list", "--porcelain", "-z"]).await?;
    let mut worktrees = Vec::new();
    let mut item = serde_json::Map::new();
    for field in output.stdout.split(|b| *b == 0) {
        if field.is_empty() {
            if !item.is_empty() {
                worktrees.push(Value::Object(std::mem::take(&mut item)));
            }
            continue;
        }
        let value = String::from_utf8_lossy(field);
        if let Some((key, value)) = value.split_once(' ') {
            item.insert(key.into(), json!(value));
        } else {
            item.insert(value.into_owned(), Value::Bool(true));
        }
    }
    if !item.is_empty() {
        worktrees.push(Value::Object(item));
    }
    Ok(json!({"worktrees":worktrees}))
}

pub(crate) async fn copy_included(root: &Path, destination: &Path) -> Result<Value> {
    let worktrees = list(root).await?;
    if !worktrees["worktrees"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["worktree"]
                .as_str()
                .is_some_and(|path| Path::new(path) == destination)
        })
    }) {
        bail!("include destination is not a linked worktree");
    }

    let source = super::files::open_dir(root)?;
    let target = super::files::open_dir(destination)?;
    let Some(patterns) = super::files::read_include(&source)? else {
        return Ok(json!({"kind":"no-include-file","copied":[],"skipped":[]}));
    };
    let nested: Vec<_> = worktrees["worktrees"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["worktree"].as_str())
        .filter_map(|path| Path::new(path).strip_prefix(root).ok())
        .filter(|path| !path.as_os_str().is_empty())
        .collect();
    let mut builder = GitignoreBuilder::new("");
    for line in patterns.trim_start_matches('\u{feff}').lines() {
        builder.add_line(None, line)?;
    }
    let matches = builder.build()?;
    let listed = checked(
        root,
        [
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
        ],
    )
    .await?;
    let mut candidates = Vec::new();
    let mut input = Vec::new();
    for bytes in listed.stdout.split(|b| *b == 0).filter(|b| !b.is_empty()) {
        #[cfg(unix)]
        let name = {
            use std::os::unix::ffi::OsStrExt;
            OsStr::from_bytes(bytes)
        };
        #[cfg(not(unix))]
        let name = OsStr::new(std::str::from_utf8(bytes)?);
        let path = super::relative(Path::new(name), false)?;
        if !nested.iter().any(|checkout| path.starts_with(checkout))
            && matches
                .matched_path_or_any_parents(&path, false)
                .is_ignore()
        {
            candidates.push((path, bytes));
            input.extend_from_slice(b"./");
            input.extend_from_slice(bytes);
            input.push(0);
        }
    }
    if candidates.is_empty() {
        return Ok(json!({"kind":"copied","copied":[],"skipped":[]}));
    }
    let ignored = run(destination, ["check-ignore", "-z", "--stdin"], Some(input)).await?;
    let ignored = if ignored.status.code() == Some(1) {
        ignored
    } else {
        check(ignored)?
    };
    let allowed: std::collections::HashSet<_> = ignored
        .stdout
        .split(|b| *b == 0)
        .map(|path| path.strip_prefix(b"./").unwrap_or(path))
        .collect();
    let selected: Vec<_> = candidates
        .into_iter()
        .map(|(path, bytes)| (path, allowed.contains(bytes)))
        .collect();
    tokio::task::spawn_blocking(move || {
        let mut copied = Vec::new();
        let mut skipped = Vec::new();
        for (path, allowed) in selected {
            if allowed && super::files::copy_file(&source, &target, &path)? {
                copied.push(path.to_string_lossy().to_string());
            } else {
                skipped.push(path.to_string_lossy().to_string());
            }
        }
        Ok(json!({"kind":"copied","copied":copied,"skipped":skipped}))
    })
    .await?
}

pub(crate) struct Output {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn strings<const N: usize>(args: [&str; N]) -> Vec<OsString> {
    args.into_iter().map(Into::into).collect()
}

fn check(result: Output) -> Result<Output> {
    if !result.status.success() {
        bail!(
            "git exited {}: {}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        );
    }
    Ok(result)
}

async fn checked(
    args_root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<Output> {
    check(run(args_root, args, None).await?)
}

async fn run(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    stdin: Option<Vec<u8>>,
) -> Result<Output> {
    run_git(root, args, stdin, None).await
}

async fn mutate(root: &Path, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<Output> {
    check(mutation(root, args).await?)
}

async fn mutation(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<Output> {
    run_git(root, args, None, Some("")).await
}

/// Use Git to update both the checkout path and its administrative backlink.
pub async fn move_worktree(root: &Path, source: &Path, destination: &Path) -> Result<()> {
    let result = mutation(
        root,
        [
            OsStr::new("worktree"),
            OsStr::new("move"),
            OsStr::new("--"),
            source.as_os_str(),
            destination.as_os_str(),
        ],
    )
    .await?;
    ensure!(
        result.status.success(),
        "Git refused to move the managed checkout; files were retained"
    );
    Ok(())
}

pub(crate) async fn git_transport(root: &Path, args: &[&str], protocol: &str) -> Result<Output> {
    git_transport_with(root, args, protocol, None).await
}

/// Run a restricted transport with an explicitly selected Git executable.
/// Forge configuration validates this path before it reaches the workspace layer.
pub(crate) async fn git_transport_with(
    root: &Path,
    args: &[&str],
    protocol: &str,
    executable: Option<&Path>,
) -> Result<Output> {
    ensure!(
        matches!(protocol, "https" | "ssh") || (cfg!(test) && protocol == "file"),
        "Unsupported Git transport"
    );
    run_git_mode(root, args, None, Some(protocol), true, executable).await
}

async fn run_git(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    stdin: Option<Vec<u8>>,
    protocols: Option<&str>,
) -> Result<Output> {
    run_git_mode(root, args, stdin, protocols, false, None).await
}

async fn run_git_mode(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    stdin: Option<Vec<u8>>,
    protocols: Option<&str>,
    restricted_transport: bool,
    executable: Option<&Path>,
) -> Result<Output> {
    let mut command = executable.map_or_else(|| Command::new("git"), Command::new);
    if let Some(protocols) = protocols {
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        command
            .args([
                "--no-pager",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "submodule.recurse=false",
                "-c",
                "gc.auto=0",
                "-c",
                "maintenance.auto=false",
            ])
            .env("LC_ALL", "C")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ALLOW_PROTOCOL", protocols);
        if !protocols.is_empty() {
            command.args([
                "-c",
                "http.followRedirects=false",
                "-c",
                "core.sshCommand=ssh -oBatchMode=yes",
                "-c",
                "core.askPass=",
                "-c",
                "credential.interactive=false",
            ]);
        }
    }
    // A unit-test checkout must not inherit the developer's redirects, helpers
    // or filters. The daemon's preflight still inspects effective Git settings.
    if restricted_transport || cfg!(test) {
        command.env("GIT_CONFIG_NOSYSTEM", "1").env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        );
    }
    if restricted_transport {
        command.args([
            "-c", "credential.helper=",
            "-c", "http.proxy=",
            "-c", "http.sslVerify=true",
            "-c", if cfg!(windows) {
                "core.sshCommand=ssh -F NUL -oBatchMode=yes -oStrictHostKeyChecking=yes -oClearAllForwardings=yes"
            } else {
                "core.sshCommand=ssh -F /dev/null -oBatchMode=yes -oStrictHostKeyChecking=yes -oClearAllForwardings=yes"
            },
        ]);
        for name in [
            "SSH_ASKPASS",
            "SSH_ASKPASS_REQUIRE",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "no_proxy",
            "CURL_CA_BUNDLE",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
        ] {
            command.env_remove(name);
        }
    }
    command
        .args([
            "-c",
            "core.quotepath=false",
            "-c",
            if cfg!(windows) {
                "core.hooksPath=NUL"
            } else {
                "core.hooksPath=/dev/null"
            },
        ])
        .args(args)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env(
            "GIT_LITERAL_PATHSPECS",
            if stdin.is_some() { "0" } else { "1" },
        )
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().context("start git")?;
    let mut out = child
        .stdout
        .take()
        .context("open Git stdout")?
        .take((GIT_LIMIT + 1) as u64);
    let mut errors = child
        .stderr
        .take()
        .context("open Git stderr")?
        .take((GIT_LIMIT + 1) as u64);
    let mut pipe = child.stdin.take();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let status = tokio::time::timeout(Duration::from_secs(60), async {
        let (_, _, status, _) = tokio::try_join!(
            async {
                out.read_to_end(&mut stdout).await?;
                if stdout.len() > GIT_LIMIT {
                    return Err(std::io::Error::other("Git stdout exceeded limit"));
                }
                Ok(())
            },
            async {
                errors.read_to_end(&mut stderr).await?;
                if stderr.len() > GIT_LIMIT {
                    return Err(std::io::Error::other("Git stderr exceeded limit"));
                }
                Ok(())
            },
            child.wait(),
            async {
                if let (Some(mut pipe), Some(stdin)) = (pipe.take(), stdin) {
                    pipe.write_all(&stdin).await?;
                    pipe.shutdown().await?;
                }
                Ok::<_, std::io::Error>(())
            },
        )?;
        Ok::<_, std::io::Error>(status)
    })
    .await
    .context("git deadline exceeded")??;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// Resolve an existing session directory to the main Git checkout where possible.
pub async fn suggestion_root(cwd: &Path) -> Result<PathBuf> {
    let top = mutation(cwd, ["rev-parse", "--show-toplevel"]).await?;
    if !top.status.success() {
        return Ok(cwd.to_owned());
    }
    let root = PathBuf::from(std::str::from_utf8(&top.stdout)?.trim_end_matches(['\r', '\n']));
    let root = tokio::fs::canonicalize(root).await?;
    ensure!(cwd.starts_with(&root), "Git returned an unrelated checkout");
    check_checkout(&root, &[]).await?;
    if tokio::fs::symlink_metadata(root.join(".git"))
        .await?
        .is_dir()
    {
        return Ok(root);
    }
    let common = git_text(
        &root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    let common = Path::new(common.trim_end_matches(['\r', '\n']));
    if common.file_name().is_some_and(|name| name == ".git")
        && let Some(main) = common.parent()
        && check_checkout(main, &[]).await.is_ok()
    {
        return Ok(main.to_owned());
    }
    Ok(root)
}
