//! Guarded branch transfers for an explicitly trusted, registered remote.

use crate::git;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fmt,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Push,
    Pull,
}

#[derive(Debug)]
pub struct TransferOutcomeUnknown;

impl fmt::Display for TransferOutcomeUnknown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Git transfer outcome is unknown; verify the branch and origin before retrying")
    }
}

impl std::error::Error for TransferOutcomeUnknown {}

#[derive(PartialEq, Eq)]
struct Facts {
    branch: String,
    head: String,
    cached: Option<String>,
    set_upstream: bool,
}

pub struct PreparedTransfer {
    root: PathBuf,
    blocked: Vec<PathBuf>,
    git: Option<PathBuf>,
    url: String,
    remote: String,
    protocol: &'static str,
    host: String,
    repository: String,
    facts: Facts,
    direction: Direction,
    attempted: AtomicBool,
}

impl PreparedTransfer {
    pub fn identity(&self) -> Value {
        let mut target = json!({
            "operation": match self.direction { Direction::Push => "push", Direction::Pull => "pull" },
            "host":self.host,
            "repository":self.repository,
            "branch":self.facts.branch,
            "headSha":self.facts.head,
        });
        if self.remote != "origin" {
            target["remote"] = json!(self.remote);
        }
        if let Some(cached) = &self.facts.cached {
            target["trackingSha"] = json!(cached);
        }
        target
    }
}

/// The caller supplies the sole raw origin from trusted checkout and forge
/// discovery, authorizes the workspace, and serializes its Git mutations.
pub async fn prepare(
    root: &Path,
    blocked: &[PathBuf],
    expected_url: &str,
    expected_host: &str,
    expected_repository: &str,
    direction: Direction,
) -> Result<PreparedTransfer> {
    prepare_remote(
        root,
        blocked,
        "origin",
        expected_url,
        expected_host,
        expected_repository,
        direction,
    )
    .await
}

pub fn valid_remote_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
}

pub async fn prepare_remote(
    root: &Path,
    blocked: &[PathBuf],
    remote: &str,
    expected_url: &str,
    expected_host: &str,
    expected_repository: &str,
    direction: Direction,
) -> Result<PreparedTransfer> {
    prepare_remote_with_git(
        root,
        blocked,
        remote,
        expected_url,
        expected_host,
        expected_repository,
        None,
        direction,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn prepare_remote_with_git(
    root: &Path,
    blocked: &[PathBuf],
    remote: &str,
    expected_url: &str,
    expected_host: &str,
    expected_repository: &str,
    git: Option<&Path>,
    direction: Direction,
) -> Result<PreparedTransfer> {
    ensure!(valid_remote_name(remote), "Invalid Git remote name");
    if let Some(git) = git {
        ensure!(git.is_absolute(), "Git executable must be an absolute path");
    }
    let protocol = validate_url(expected_url, expected_host, expected_repository)?;
    let blocked: Vec<_> = blocked.iter().map(|path| root.join(path)).collect();
    let facts = inspect(root, &blocked, remote, expected_url, direction).await?;
    Ok(PreparedTransfer {
        root: root.to_owned(),
        blocked,
        git: git.map(Path::to_owned),
        url: expected_url.into(),
        remote: remote.into(),
        protocol,
        host: expected_host.into(),
        repository: expected_repository.into(),
        facts,
        direction,
        attempted: AtomicBool::new(false),
    })
}

/// Refresh local facts before the caller's final authorization check.
pub async fn recheck(transfer: &PreparedTransfer) -> Result<()> {
    ensure!(
        !transfer.attempted.load(Ordering::Acquire),
        "Git transfer has already been attempted"
    );
    verify_facts(transfer).await
}

async fn verify_facts(transfer: &PreparedTransfer) -> Result<()> {
    let current = inspect(
        &transfer.root,
        &transfer.blocked,
        &transfer.remote,
        &transfer.url,
        transfer.direction,
    )
    .await?;
    ensure!(
        current == transfer.facts,
        "Git checkout or tracking changed after transfer preparation"
    );
    Ok(())
}

/// Perform the authorized transfer at most once. Only the exact prepared
/// URL and branch are passed to the transport.
pub async fn execute(transfer: &PreparedTransfer) -> Result<()> {
    execute_with(transfer, Transport(None)).await
}

// A fixture endpoint is reachable only by module tests; the production API
// constructs this with no replacement and the runner forbids file transport.
struct Transport<'a>(Option<&'a str>);

impl Transport<'_> {
    async fn run(&self, transfer: &PreparedTransfer, mut args: Vec<&str>) -> Result<git::Output> {
        let protocol = if let Some(path) = self.0 {
            for arg in &mut args {
                if *arg == transfer.url {
                    *arg = path;
                }
            }
            "file"
        } else {
            transfer.protocol
        };
        git::git_transport_with(&transfer.root, &args, protocol, transfer.git.as_deref()).await
    }
}

async fn execute_with(transfer: &PreparedTransfer, transport: Transport<'_>) -> Result<()> {
    ensure!(
        !transfer.attempted.swap(true, Ordering::AcqRel),
        "Git transfer has already been attempted"
    );
    let head_ref = format!("refs/heads/{}", transfer.facts.branch);
    match transfer.direction {
        Direction::Push => push(transfer, &transport, &head_ref).await,
        Direction::Pull => pull(transfer, &transport, &head_ref).await,
    }
}

async fn push(
    transfer: &PreparedTransfer,
    transport: &Transport<'_>,
    head_ref: &str,
) -> Result<()> {
    let refspec = format!("{}:{head_ref}", transfer.facts.head);
    let pushed = transport
        .run(
            transfer,
            vec![
                "push",
                "--porcelain",
                "--no-mirror",
                "--no-force",
                "--no-follow-tags",
                "--no-signed",
                "--recurse-submodules=no",
                "--receive-pack=git-receive-pack",
                "--",
                &transfer.url,
                &refspec,
            ],
        )
        .await
        .map_err(|_| TransferOutcomeUnknown)?;
    let output = std::str::from_utf8(&pushed.stdout).map_err(|_| TransferOutcomeUnknown)?;
    let mut records = output.lines().filter_map(|line| {
        let (flag, rest) = line.split_once('\t')?;
        let (pair, _) = rest.split_once('\t')?;
        let (_, target) = pair.split_once(':')?;
        Some((flag, target))
    });
    let record = records.next();
    ensure!(records.next().is_none(), TransferOutcomeUnknown);
    if record == Some(("!", head_ref)) && !pushed.status.success() {
        bail!("Origin rejected the branch push");
    }
    ensure!(
        pushed.status.success()
            && matches!(record, Some((" " | "=" | "*", target)) if target == head_ref),
        TransferOutcomeUnknown
    );
    verify_facts(transfer)
        .await
        .map_err(|_| TransferOutcomeUnknown)?;
    record_tracking(transfer, &transfer.facts.head)
        .await
        .map_err(|_| TransferOutcomeUnknown.into())
}

async fn pull(
    transfer: &PreparedTransfer,
    transport: &Transport<'_>,
    head_ref: &str,
) -> Result<()> {
    let remote = transport
        .run(
            transfer,
            vec![
                "ls-remote",
                "--exit-code",
                "--refs",
                "--upload-pack=git-upload-pack",
                "--",
                &transfer.url,
                head_ref,
            ],
        )
        .await
        .map_err(|_| anyhow::anyhow!("Could not read the current branch on origin"))?;
    ensure!(
        remote.status.success(),
        "Could not read the current branch on origin"
    );
    let read = std::str::from_utf8(&remote.stdout)
        .map_err(|_| anyhow::anyhow!("Invalid origin branch identity"))?;
    let (target, reference) = read
        .trim_end_matches(['\r', '\n'])
        .split_once('\t')
        .context("Origin did not return the current branch")?;
    ensure!(
        reference == head_ref && valid_oid(target),
        "Invalid origin branch identity"
    );
    if target != transfer.facts.head {
        let fetch = transport
            .run(
                transfer,
                vec![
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
                    &transfer.url,
                    target,
                ],
            )
            .await
            .map_err(|_| anyhow::anyhow!("Could not fetch the exact origin branch commit"))?;
        ensure!(
            fetch.status.success(),
            "Could not fetch the exact origin branch commit"
        );
    }
    ensure!(
        fact(&transfer.root, &["cat-file", "-t", target])
            .await?
            .trim()
            == "commit",
        "Origin branch is not a commit"
    );
    verify_facts(transfer).await?;
    if target != transfer.facts.head {
        fact(
            &transfer.root,
            &["merge-base", "--is-ancestor", &transfer.facts.head, target],
        )
        .await
        .map_err(|_| anyhow::anyhow!("Pull would not fast-forward the current branch"))?;
        let entries = fact(&transfer.root, &["ls-tree", "-r", "-z", target]).await?;
        ensure!(
            !entries
                .split('\0')
                .any(|entry| entry.starts_with("160000 ")),
            "Pull would introduce unsupported submodule entries"
        );
        protect_ignored(&transfer.root, target).await?;
        fact(
            &transfer.root,
            &[
                "-c",
                "rerere.enabled=false",
                "merge",
                "--ff-only",
                "--no-edit",
                "--no-autostash",
                "--no-overwrite-ignore",
                "--no-gpg-sign",
                "--no-verify-signatures",
                "--",
                target,
            ],
        )
        .await
        .map_err(|_| TransferOutcomeUnknown)?;
        let branch = fact(&transfer.root, &["symbolic-ref", "--quiet", "HEAD"])
            .await
            .map_err(|_| TransferOutcomeUnknown)?;
        let head = fact(&transfer.root, &["rev-parse", "--verify", "HEAD"])
            .await
            .map_err(|_| TransferOutcomeUnknown)?;
        ensure!(
            branch.trim() == head_ref && head.trim() == target,
            TransferOutcomeUnknown
        );
    }
    record_tracking(transfer, target)
        .await
        .map_err(|_| TransferOutcomeUnknown.into())
}

async fn record_tracking(transfer: &PreparedTransfer, target: &str) -> Result<()> {
    let tracking = format!("refs/remotes/{}/{}", transfer.remote, transfer.facts.branch);
    let zero = "0".repeat(target.len());
    let old = transfer.facts.cached.as_deref().unwrap_or(&zero);
    fact(
        &transfer.root,
        &["update-ref", "--no-deref", &tracking, target, old],
    )
    .await?;
    if transfer.facts.set_upstream {
        let upstream = format!(
            "--set-upstream-to={}/{}",
            transfer.remote, transfer.facts.branch
        );
        fact(
            &transfer.root,
            &["branch", &upstream, "--", &transfer.facts.branch],
        )
        .await?;
    }
    Ok(())
}

async fn inspect(
    root: &Path,
    blocked: &[PathBuf],
    remote: &str,
    url: &str,
    direction: Direction,
) -> Result<Facts> {
    git::check_checkout(root, blocked)
        .await
        .map_err(|_| anyhow::anyhow!("Checkout or Git metadata is restricted or unavailable"))?;
    // The browser fixture opts into local-only inspection because its Git
    // wrapper runs alongside the developer's configured global Git profile.
    let isolated_git_config = cfg!(debug_assertions)
        && std::env::var_os("PILSNER_E2E_ISOLATED_GIT_CONFIG").as_deref()
            == Some(std::ffi::OsStr::new("1"));
    let entries = if isolated_git_config {
        fact(root, &["config", "--local", "--null", "--list"]).await?
    } else {
        fact(root, &["config", "--null", "--list"]).await?
    };
    let configs = entries
        .split('\0')
        .filter(|entry| !entry.is_empty())
        .map(|entry| entry.split_once('\n').unwrap_or((entry, "")))
        .collect::<Vec<_>>();
    if remote != "origin" {
        ensure!(
            fact(root, &["remote"])
                .await?
                .trim_end_matches(['\r', '\n'])
                == remote,
            "A named transfer requires exactly one configured Git remote"
        );
    }
    let remote_prefix = format!("remote.{remote}.");
    let url_key = format!("{remote_prefix}url");
    let fetch_key = format!("{remote_prefix}fetch");
    ensure!(
        !configs.iter().any(|(key, _)| unsafe_transfer_key(
            key,
            &remote_prefix,
            &url_key,
            &fetch_key
        )),
        "Git transfer is unavailable with unsafe Git configuration"
    );
    for args in [
        &["config", "--local", "--get-all", &url_key][..],
        &["remote", "get-url", "--all", remote][..],
        &["remote", "get-url", "--push", "--all", remote][..],
    ] {
        let read = fact(root, args).await?;
        ensure!(
            read.trim_end_matches(['\r', '\n']) == url,
            "Configured origin changed or is ambiguous"
        );
    }

    let head_ref = fact(root, &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"]).await?;
    let head_ref = head_ref.trim_end_matches(['\r', '\n']);
    let branch = head_ref
        .strip_prefix("refs/heads/")
        .filter(|name| valid_branch(name))
        .context("A valid checked out local branch is required")?;
    git::check_branch(root, branch)
        .await
        .map_err(|_| anyhow::anyhow!("Invalid checkout branch"))?;
    let head = fact(root, &["rev-parse", "--verify", "HEAD^{commit}"]).await?;
    let head = head.trim_end_matches(['\r', '\n']);
    ensure!(valid_oid(head), "Invalid checkout HEAD");
    let branch_remotes = config_values(&configs, &format!("branch.{branch}.remote"));
    let branch_merges = config_values(&configs, &format!("branch.{branch}.merge"));
    let no_upstream = branch_remotes.is_empty() && branch_merges.is_empty();
    ensure!(
        no_upstream || (branch_remotes == [remote] && branch_merges == [head_ref]),
        "Current branch tracks a different or ambiguous origin branch"
    );
    let fetch = config_values(&configs, &fetch_key);
    let refspec = format!("refs/heads/*:refs/remotes/{remote}/*");
    let default_fetch = fetch == [format!("+{refspec}")] || fetch == [refspec];
    ensure!(
        fetch.is_empty() || default_fetch,
        "Origin uses a nonstandard fetch refspec"
    );
    let tracking = format!("refs/remotes/{remote}/{branch}");
    let cached = exact_tracking(root, &tracking).await?;
    check_git_state(root, remote, branch).await?;
    if direction == Direction::Pull {
        let index = fact(root, &["ls-files", "-v", "--stage", "-z"]).await?;
        ensure!(
            index
                .split('\0')
                .filter(|row| !row.is_empty())
                .all(|row| row.split_once('\t').is_some_and(|(index, _)| {
                    index.starts_with("H ")
                        && !index.starts_with("H 160000 ")
                        && index.ends_with(" 0")
                })),
            "Pull is unavailable with submodules or hidden or unmerged index entries"
        );
        let status = fact(
            root,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=no",
                "--ignore-submodules=all",
            ],
        )
        .await?;
        ensure!(
            status.is_empty(),
            "Commit or stash tracked changes before pulling"
        );
    }
    Ok(Facts {
        branch: branch.into(),
        head: head.into(),
        cached,
        set_upstream: no_upstream && default_fetch,
    })
}

fn config_values<'a>(configs: &[(&'a str, &'a str)], requested: &str) -> Vec<&'a str> {
    configs
        .iter()
        .filter(|(key, _)| *key == requested)
        .map(|(_, value)| *value)
        .collect()
}

fn unsafe_transfer_key(key: &str, remote_prefix: &str, url_key: &str, fetch_key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key.starts_with("url.")
        || key.starts_with("http.")
        || key.starts_with("credential.")
        || (key.starts_with(remote_prefix) && key != url_key && key != fetch_key)
        || (key.starts_with("branch.")
            && (key.ends_with(".mergeoptions") || key.ends_with(".pushremote")))
        || (key.starts_with("merge.") && key.ends_with(".driver"))
        || (key.starts_with("diff.") && (key.ends_with(".command") || key.ends_with(".textconv")))
        || key.starts_with("filter.")
        || (key.starts_with("submodule.") && key.ends_with(".update"))
        || matches!(
            key.as_str(),
            "push.pushoption"
                | "remote.pushdefault"
                | "core.alternaterefscommand"
                | "core.sparsecheckout"
                | "index.sparse"
                | "diff.external"
                | "extensions.partialclone"
                | "extensions.refstorage"
        )
}

async fn exact_tracking(root: &Path, name: &str) -> Result<Option<String>> {
    let read = fact(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%09%(objectname)%09%(symref)",
            name,
        ],
    )
    .await?;
    let mut exact = None;
    for line in read.lines() {
        let row: Vec<_> = line.split('\t').collect();
        ensure!(row.len() == 3, "Invalid Git tracking reference");
        if row[0] == name {
            ensure!(
                row[2].is_empty() && valid_oid(row[1]) && exact.is_none(),
                "Invalid or symbolic Git tracking reference"
            );
            exact = Some(row[1].into());
        }
    }
    Ok(exact)
}

async fn check_git_state(root: &Path, remote: &str, branch: &str) -> Result<()> {
    let dir = fact(root, &["rev-parse", "--absolute-git-dir"]).await?;
    let dir = Path::new(dir.trim_end_matches(['\r', '\n']));
    let common = fact(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    let common = Path::new(common.trim_end_matches(['\r', '\n']));
    for path in [
        "refs".into(),
        "logs".into(),
        "objects".into(),
        "packed-refs".into(),
        "config".into(),
        format!("refs/heads/{branch}"),
        format!("refs/remotes/{remote}/{branch}"),
        format!("logs/refs/heads/{branch}"),
        format!("logs/refs/remotes/{remote}/{branch}"),
    ] {
        no_symlink_metadata(common, &path).await?;
    }
    no_symlink_metadata(dir, "index").await?;
    no_symlink_metadata(dir, "HEAD").await?;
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
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            _ => bail!("Complete or abort the current Git operation before transferring"),
        }
    }
    Ok(())
}

async fn no_symlink_metadata(root: &Path, relative: &str) -> Result<()> {
    let mut path = root.to_owned();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let metadata = match tokio::fs::symlink_metadata(&path).await {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(_) => bail!("Git metadata is unavailable"),
        };
        ensure!(
            !metadata.is_symlink()
                && (parts.peek().is_none() || metadata.is_dir())
                && (metadata.is_file() || metadata.is_dir()),
            "Git metadata is redirected or unavailable"
        );
    }
    Ok(())
}

async fn protect_ignored(root: &Path, target: &str) -> Result<()> {
    let others = fact(root, &["ls-files", "--others", "--directory", "-z"]).await?;
    if others.is_empty() {
        return Ok(());
    }
    let files = fact(root, &["ls-tree", "-r", "-z", "--name-only", target]).await?;
    let tracked: BTreeSet<_> = files
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_lowercase)
        .collect();
    for path in others.split('\0').filter(|path| !path.is_empty()) {
        let path = path.trim_end_matches('/').to_lowercase();
        let prefix = format!("{path}/");
        ensure!(
            !tracked.contains(&path)
                && !path
                    .match_indices('/')
                    .any(|(index, _)| tracked.contains(&path[..index]))
                && !tracked
                    .range(prefix.clone()..)
                    .next()
                    .is_some_and(|entry| entry.starts_with(&prefix)),
            "Pull would overwrite an ignored or untracked path",
        );
    }
    Ok(())
}

fn validate_url(url: &str, expected_host: &str, expected_repo: &str) -> Result<&'static str> {
    ensure!(
        (1..=2048).contains(&url.len())
            && url.is_ascii()
            && !url
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
            && !url.contains(['\\', '?', '#', '%']),
        "Unsafe origin URL"
    );
    let (protocol, authority, path) = if let Some(rest) = url.strip_prefix("https://") {
        let (authority, path) = rest.split_once('/').context("Invalid HTTPS origin")?;
        ensure!(
            !authority.contains('@'),
            "Credential-bearing origin URLs are not supported"
        );
        ("https", authority, path)
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        let (authority, path) = rest.split_once('/').context("Invalid SSH origin")?;
        ("ssh", ssh_host(authority)?, path)
    } else {
        let (authority, path) = url
            .split_once(':')
            .context("Use HTTPS or SSH for the configured origin")?;
        ensure!(
            authority.contains('@') && !path.starts_with('/'),
            "Invalid SSH origin"
        );
        ("ssh", ssh_host(authority)?, path)
    };
    let path = path.trim_end_matches('/');
    let project = path.strip_suffix(".git").unwrap_or(path);
    ensure!(
        project.contains('/')
            && project.len() <= 512
            && project.split('/').all(valid_piece)
            && project == expected_repo,
        "Origin project does not match the configured forge"
    );
    let (host, port) = authority
        .split_once(':')
        .map_or((authority, None), |(host, port)| (host, Some(port)));
    ensure!(
        host.len() <= 253
            && host.split('.').all(valid_piece)
            && port.is_none_or(|port| port.parse::<u16>().is_ok_and(|number| number > 0)),
        "Origin authority is invalid"
    );
    let default_port = if protocol == "https" { "443" } else { "22" };
    ensure!(
        authority.eq_ignore_ascii_case(expected_host)
            || (host.eq_ignore_ascii_case(expected_host) && port == Some(default_port))
            || (protocol == "ssh"
                && expected_host == "github.com"
                && host.eq_ignore_ascii_case("ssh.github.com")
                && matches!(port, None | Some("443"))),
        "Origin host does not match the configured forge"
    );
    Ok(protocol)
}

fn ssh_host(authority: &str) -> Result<&str> {
    match authority.split_once('@') {
        Some((user, host)) if valid_piece(user) => Ok(host),
        Some(_) => bail!("Invalid SSH origin user"),
        None => Ok(authority),
    }
}

fn valid_piece(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn valid_branch(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with(['-', '@'])
        && name != "HEAD"
        && !name.chars().any(|ch| ch.is_whitespace() || ch.is_control())
}

fn valid_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64)
        && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
        && oid.bytes().any(|byte| byte != b'0')
}

async fn fact(root: &Path, args: &[&str]) -> Result<String> {
    git::git_text(root, args)
        .await
        .map_err(|_| anyhow::anyhow!("Could not verify Git checkout state"))
}

#[cfg(test)]
#[path = "remote_sync_fixture.rs"]
mod tests;
