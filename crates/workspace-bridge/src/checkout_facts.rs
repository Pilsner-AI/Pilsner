use super::{CONVENTIONAL, HEADS, REMOTES, Refs, git, git_result, is_oid, resolve, valid_ref};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{Instant, timeout_at};

pub async fn nested_checkout_status(root: &Path, blocked: &[PathBuf]) -> Option<Value> {
    let dirty = super::super::diff::nested_dirty(root, blocked)
        .await
        .ok()??;
    Some(json!({"isGit":true,"isDirty":dirty,"comparisonBaseRef":"HEAD","baseRef":"HEAD"}))
}

#[path = "checkout_diff_stat.rs"]
mod checkout_diff_stat;

/// Obtain branch and cached remote facts for a registered checkout. No fetch
/// runs, and the remote URL itself never enters the response.
pub async fn checkout_facts(
    root: &Path,
    blocked: &[PathBuf],
    stored: Option<&str>,
) -> Result<Value> {
    Ok(checkout_snapshot(root, blocked, stored).await?.0)
}

/// Confirm the named branch and exact head still have no local modifications.
pub async fn matches_clean_head(
    root: &Path,
    blocked: &[PathBuf],
    branch: &str,
    head: &str,
) -> Result<bool> {
    let snapshot = checkout_snapshot(root, blocked, None).await?.0;
    if (!snapshot["currentBranch"].is_null() && snapshot["currentBranch"] != branch)
        || snapshot["isDirty"] != false
    {
        return Ok(false);
    }
    let (actual, dirty) = tokio::try_join!(
        git(root, &["rev-parse", "--verify", "HEAD"]),
        git(
            root,
            &[
                "status",
                "--porcelain=v1",
                "--untracked-files=all",
                "--ignore-submodules=none",
                "--no-renames"
            ]
        )
    )?;
    Ok(actual.trim_end() == head && dirty.is_empty())
}

/// The optional validated remote is for local forge resolution only. It is
/// kept separate so a transport cannot serialize a configured SSH username.
pub async fn checkout_snapshot(
    root: &Path,
    blocked: &[PathBuf],
    stored: Option<&str>,
) -> Result<(Value, Option<String>)> {
    let root = crate::root(
        &[root.to_owned()],
        blocked,
        root.to_str().context("Invalid checkout path")?,
    )
    .await?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut snapshot = timeout_at(deadline, collect(&root, blocked, stored))
        .await
        .context("Git checkout facts took too long")??;
    let stat = if let Some((head, base)) = snapshot.diff_comparison {
        let deadline = deadline.min(Instant::now() + Duration::from_secs(5));
        timeout_at(
            deadline,
            checkout_diff_stat::read(&root, blocked, &head, &base, deadline),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .flatten()
    } else {
        None
    };
    snapshot.facts["diffStat"] = json!(stat);
    Ok((snapshot.facts, snapshot.remote))
}

struct Snapshot {
    facts: Value,
    remote: Option<String>,
    diff_comparison: Option<(String, String)>,
}

async fn collect(root: &Path, blocked: &[PathBuf], stored: Option<&str>) -> Result<Snapshot> {
    let protected = |dir: &Path| {
        blocked
            .iter()
            .map(|path| root.join(path))
            .any(|path| dir.starts_with(&path) || path.starts_with(dir))
    };
    let marker = root.join(".git");
    ensure!(!protected(&marker), "Git metadata is restricted");
    let kind = tokio::fs::symlink_metadata(&marker).await?.file_type();
    ensure!(
        kind.is_dir() || kind.is_file(),
        "Git metadata is redirected"
    );
    let mut dirs = Vec::new();
    for flag in ["--absolute-git-dir", "--git-common-dir"] {
        let dir = git(root, &["rev-parse", "--path-format=absolute", flag]).await?;
        let dir = Path::new(dir.trim_end_matches(['\r', '\n']));
        ensure!(
            dir.is_absolute() && !protected(dir) && tokio::fs::canonicalize(dir).await? == dir,
            "Git metadata is restricted or redirected"
        );
        dirs.push(dir.to_owned());
    }
    if kind.is_dir() {
        ensure!(
            dirs.iter().all(|dir| *dir == marker),
            "Git metadata is redirected"
        );
    } else {
        ensure!(
            dirs[0].parent() == Some(dirs[1].join("worktrees").as_path()),
            "Git metadata does not match the linked checkout"
        );
        let backlink = dirs[0].join("gitdir");
        let metadata = tokio::fs::symlink_metadata(&backlink).await?;
        ensure!(
            metadata.is_file() && metadata.len() <= 4096,
            "Invalid linked Git checkout"
        );
        let backlink = tokio::fs::read_to_string(backlink).await?;
        ensure!(
            tokio::fs::canonicalize(dirs[0].join(backlink.trim_end_matches(['\r', '\n']))).await?
                == marker,
            "Git metadata does not match the linked checkout"
        );
    }
    crate::diff::require_checkout(root).await?;
    let config = git(root, &["config", "--no-includes", "--null", "--list"]).await?;
    let configs: Vec<_> = config
        .split('\0')
        .filter(|line| !line.is_empty())
        .map(|line| line.split_once('\n').unwrap_or((line, "")))
        .collect();
    ensure!(
        !configs
            .iter()
            .any(|(key, _)| key.starts_with("include.") || key.starts_with("includeif.")),
        "Checkout facts are unavailable with indirect Git configuration"
    );
    ensure!(
        !configs.iter().any(|(key, _)| key.starts_with("filter.")
            && (key.ends_with(".clean") || key.ends_with(".process"))),
        "Unsupported checkout filter"
    );
    let ((status, name), refs, changes) = tokio::try_join!(
        git_result(root, &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"]),
        Refs::read(root),
        git(
            root,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=normal",
                "--ignore-submodules=all",
                "--no-renames"
            ]
        ),
    )?;
    let name = name.trim_end_matches(['\r', '\n']);
    let branch = match status {
        Some(0) => Some(
            name.strip_prefix(HEADS)
                .filter(|name| valid_ref(name))
                .context("Invalid checkout branch")?,
        ),
        Some(1) => None,
        _ => anyhow::bail!("Git checkout branch is unavailable"),
    };
    let head = branch.and_then(|_| refs.find(name));
    let upstream = upstream(root, &refs, head, name, branch, &configs).await;

    let default = default_ref(&refs, branch);
    let default_name = default.and_then(|name| display_name(&refs, name));
    let stored = match stored {
        Some("refs/remotes/origin/HEAD") => refs
            .remote_heads
            .get("origin")
            .map(String::as_str)
            .or(Some("refs/remotes/origin/HEAD")),
        Some(name) => {
            ensure!(
                valid_ref(name) && name != "@",
                "Invalid stored checkout base ref"
            );
            Some(name)
        }
        None => None,
    };
    let exact = stored.or(default_name);
    let display = exact.and_then(|name| display_name(&refs, name));
    let base_branch = exact.and_then(|base| branch_fact(&refs, base, branch));
    let comparison = match (exact, stored, default) {
        (_, None, Some(default)) => resolve_comparison(root, &refs, default).await,
        (Some(base), _, _) if base.starts_with("refs/") || is_oid(base) => {
            resolve_comparison(root, &refs, base).await
        }
        (Some(base), _, _) => {
            // Legacy metadata names a branch bare; preserve the history
            // selection heuristic, including tracked fork and local/origin tips.
            if let Ok(Some((label, oid))) = refs.compare(root, base, "").await {
                let reference = qualified_label(&refs, &label, &oid);
                Some((reference, oid))
            } else {
                resolve_comparison(root, &refs, &format!("refs/tags/{base}")).await
            }
        }
        (None, _, _) => None,
    };
    let ahead_behind = match (&comparison, head, &base_branch) {
        (Some((_, base)), Some(head), Some(branch)) if branch["isCurrent"] == false => {
            counts(root, head, base).await
        }
        (Some((_, base)), Some(head), None) => counts(root, head, base).await,
        _ => None,
    };
    let origins = config_values(&configs, "remote.origin.url");
    let candidate = if !origins.is_empty() {
        Some("origin")
    } else {
        let names = configs
            .iter()
            .filter_map(|(key, _)| {
                key.strip_prefix("remote.")?
                    .rsplit_once('.')
                    .map(|(name, _)| name)
            })
            .collect::<BTreeSet<_>>();
        names
            .first()
            .filter(|_| names.len() == 1)
            .copied()
            .filter(|name| pilsner_workspaces::remote_sync::valid_remote_name(name))
    };
    let urls = candidate
        .map(|remote| config_values(&configs, &format!("remote.{remote}.url")))
        .unwrap_or_default();
    let usable_remote = matches!(urls.as_slice(), [url] if usable_url(url));
    let has_remote =
        usable_remote || matches!(urls.as_slice(), [url] if Path::new(url).is_absolute());
    let (push_remote, pull_remote) = transfer_remotes(
        &configs,
        branch,
        candidate.filter(|_| usable_remote),
        &upstream,
    );
    let remote = usable_remote.then(|| urls[0].to_owned());
    let diff_comparison = branch.zip(head).and_then(|(branch, head)| {
        let base = diff_comparison(&refs, branch, display, comparison.as_ref())?;
        Some((head.to_owned(), base.to_owned()))
    });
    Ok(Snapshot {
        facts: json!({
            "currentBranch": branch,
            "isDirty": !changes.is_empty(),
            "worktreeRelativeCwd": "",
            "upstreamState": upstream.state,
            "upstreamRef": upstream.reference,
            "aheadOfOrigin": upstream.counts.map(|value| value.ahead),
            "behindOfOrigin": upstream.counts.map(|value| value.behind),
            "defaultBaseRef": default,
            "baseRef": display,
            "baseRefExact": exact,
            "comparisonBaseRef": comparison.as_ref().map(|(label, _)| label),
            "baseRefBranch": base_branch,
            "aheadBehind": ahead_behind.map(|value| json!({"ahead":value.ahead,"behind":value.behind})),
            "hasRemote": has_remote,
            "pushRemote": push_remote,
            "firstPushRemote": push_remote,
            "pullRemote": pull_remote,
        }),
        remote,
        diff_comparison,
    })
}

fn diff_comparison<'a>(
    refs: &'a Refs,
    branch: &str,
    base: Option<&str>,
    comparison: Option<&'a (String, String)>,
) -> Option<&'a str> {
    if base.is_some_and(|base| base != branch) {
        return comparison.map(|(_, oid)| oid.as_str());
    }
    // A local base branch compares against its cached remote tip, when available.
    comparison
        .filter(|(label, _)| refs.remote_branch(label) == Some(branch))
        .map(|(_, oid)| oid.as_str())
        .or_else(|| refs.find(&format!("{REMOTES}origin/{branch}")))
}

#[derive(Clone, Copy)]
struct Counts {
    ahead: u64,
    behind: u64,
}

async fn counts(root: &Path, head: &str, other: &str) -> Option<Counts> {
    if !is_oid(head) || !is_oid(other) {
        return None;
    }
    let range = format!("{head}...{other}");
    let read = git(
        root,
        &[
            "--no-replace-objects",
            "rev-list",
            "--left-right",
            "--count",
            &range,
        ],
    )
    .await
    .ok()?;
    let mut parts = read.split_ascii_whitespace();
    let result = Counts {
        ahead: parts.next()?.parse().ok()?,
        behind: parts.next()?.parse().ok()?,
    };
    parts.next().is_none().then_some(result)
}

struct Upstream<'a> {
    state: &'static str,
    reference: Option<&'a str>,
    counts: Option<Counts>,
}

impl Upstream<'_> {
    fn empty(state: &'static str) -> Self {
        Self {
            state,
            reference: None,
            counts: None,
        }
    }
}

async fn upstream<'a>(
    root: &Path,
    refs: &'a Refs,
    head: Option<&str>,
    head_ref: &str,
    branch: Option<&str>,
    config: &[(&str, &str)],
) -> Upstream<'a> {
    let Some(branch) = branch else {
        return Upstream::empty("none");
    };
    let merges = config_values(config, &format!("branch.{branch}.merge"));
    if merges.is_empty() {
        return Upstream::empty("none");
    }
    if merges.len() != 1 {
        return Upstream::empty("unknown");
    }
    let Some(reference) = refs
        .entries
        .get(head_ref)
        .and_then(|entry| entry.actual_upstream.as_deref())
        .filter(|reference| valid_ref(reference))
    else {
        return Upstream::empty("unknown");
    };
    let other = if let Some(oid) = refs.find(reference) {
        oid.to_owned()
    } else {
        match git_result(root, &["show-ref", "--verify", "--quiet", reference]).await {
            Ok((Some(1), _)) => return Upstream::empty("gone"),
            Ok((Some(0), _)) => match resolve(root, reference).await {
                Ok(oid) => oid,
                Err(_) => return Upstream::empty("unknown"),
            },
            _ => return Upstream::empty("unknown"),
        }
    };
    let Some(head) = head else {
        return Upstream::empty("unknown");
    };
    let Some(counts) = counts(root, head, &other).await else {
        return Upstream::empty("unknown");
    };
    Upstream {
        state: "tracked",
        reference: Some(reference),
        counts: Some(counts),
    }
}

fn default_ref<'a>(refs: &'a Refs, current: Option<&str>) -> Option<&'a str> {
    if let Some(origin) = refs.remote_heads.get("origin") {
        return Some(
            refs.remote_branch(origin)
                .and_then(|name| refs.tracked(name))
                .unwrap_or(origin),
        );
    }
    if refs.remote_heads.len() == 1 {
        return refs.remote_heads.values().next().map(String::as_str);
    }
    if refs.remote_heads.len() > 1 {
        let preferred: BTreeSet<_> = CONVENTIONAL
            .into_iter()
            .chain(current)
            .filter_map(|name| refs.tracked(name))
            .filter_map(|upstream| {
                refs.remote_heads
                    .iter()
                    .filter(|(remote, _)| upstream.starts_with(&format!("{REMOTES}{remote}/")))
                    .max_by_key(|(remote, _)| remote.len())
                    .map(|(_, target)| target)
            })
            .collect();
        if preferred.len() == 1 {
            return preferred.first().map(|name| name.as_str());
        }
        return refs
            .remote_heads
            .get("upstream")
            .or_else(|| refs.remote_heads.values().next())
            .map(String::as_str);
    }
    for branch in CONVENTIONAL {
        if let Some(reference) = refs
            .tracked(branch)
            .or_else(|| refs.any_remote(branch).map(|(reference, _)| reference))
        {
            return Some(reference);
        }
    }
    for name in CONVENTIONAL.into_iter().chain(current) {
        if let Some((full, _)) = refs.entries.get_key_value(&format!("{HEADS}{name}")) {
            return Some(refs.tracked(name).unwrap_or(full));
        }
    }
    let mut locals = refs.entries.keys().filter(|name| name.starts_with(HEADS));
    let reference = locals.next()?;
    locals.next().is_none().then_some(reference)
}

fn display_name<'a>(refs: &'a Refs, name: &'a str) -> Option<&'a str> {
    let short = if name.starts_with(REMOTES) {
        refs.remote_branch(name)?
    } else {
        name.strip_prefix(HEADS).unwrap_or(name)
    };
    Some(short)
}

fn base_remote<'a>(refs: &'a Refs, name: &str) -> Option<&'a str> {
    let short = name.strip_prefix(REMOTES)?;
    refs.remotes
        .iter()
        .filter(|remote| {
            short
                .strip_prefix(remote.as_str())
                .is_some_and(|suffix| suffix.starts_with('/'))
        })
        .max_by_key(|remote| remote.len())
        .map(String::as_str)
}

fn branch_fact(refs: &Refs, base: &str, current: Option<&str>) -> Option<Value> {
    if is_oid(base) || base.starts_with("refs/tags/") {
        return None;
    }
    if base.starts_with(REMOTES) {
        let remote = base_remote(refs, base)?;
        let branch = refs.remote_branch(base)?;
        let is_current = current.and_then(|branch| refs.tracked(branch)) == Some(base);
        return Some(json!({"branch":branch,"remote":remote,"isCurrent":is_current}));
    }
    let branch = base.strip_prefix(HEADS).unwrap_or(base);
    (!base.starts_with("refs/") || base.starts_with(HEADS))
        .then(|| json!({"branch":branch,"remote":null,"isCurrent":current == Some(branch)}))
}

async fn resolve_comparison(root: &Path, refs: &Refs, name: &str) -> Option<(String, String)> {
    if name.starts_with(HEADS) || name.starts_with(REMOTES) {
        return refs.find(name).map(|oid| (name.to_owned(), oid.to_owned()));
    }
    if name.starts_with("refs/tags/") || is_oid(name) {
        return resolve(root, name)
            .await
            .ok()
            .map(|oid| (name.to_owned(), oid));
    }
    None
}

fn qualified_label(refs: &Refs, label: &str, oid: &str) -> String {
    if label.starts_with("refs/") || is_oid(label) {
        return label.into();
    }
    let qualified = format!("{REMOTES}{label}");
    if refs.find(&qualified) == Some(oid) {
        qualified
    } else {
        format!("{HEADS}{label}")
    }
}

fn config_values<'a>(config: &[(&'a str, &'a str)], key: &str) -> Vec<&'a str> {
    config
        .iter()
        .filter(|(name, _)| *name == key)
        .map(|(_, value)| *value)
        .collect()
}

fn usable_url(url: &str) -> bool {
    if !url.is_ascii()
        || url.len() > 2048
        || url.contains(['?', '#', '%', '\\'])
        || url
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return false;
    }
    let (authority, path, ssh) = if let Some(url) = url.strip_prefix("https://") {
        let Some((authority, path)) = url.split_once('/') else {
            return false;
        };
        (authority, path, false)
    } else if let Some(url) = url.strip_prefix("ssh://") {
        let Some((authority, path)) = url.split_once('/') else {
            return false;
        };
        (authority, path, true)
    } else if let Some((authority, path)) = url.split_once(':') {
        if !authority.contains('@') {
            return false;
        }
        (authority, path, true)
    } else {
        return false;
    };
    let authority = match authority.split_once('@') {
        Some((user, host)) if ssh && safe_piece(user) => host,
        Some(_) => return false,
        None => authority,
    };
    let (host, port) = authority
        .split_once(':')
        .map_or((authority, None), |(host, port)| (host, Some(port)));
    let path = path.trim_end_matches('/');
    !host.is_empty()
        && host.split('.').all(safe_piece)
        && port.is_none_or(|port| port.parse::<u16>().is_ok_and(|port| port > 0))
        && path.contains('/')
        && path.split('/').all(safe_piece)
}

fn safe_piece(value: &str) -> bool {
    !value.is_empty()
        && !matches!(value, "." | "..")
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

fn transfer_remotes<'a>(
    configs: &[(&str, &str)],
    branch: Option<&str>,
    remote: Option<&'a str>,
    upstream: &Upstream<'_>,
) -> (Option<&'a str>, Option<&'a str>) {
    let (Some(branch), Some(remote)) = (branch, remote) else {
        return (None, None);
    };
    let prefix = format!("remote.{remote}.");
    let fetch_key = format!("{prefix}fetch");
    let url_key = format!("{prefix}url");
    let fetch = config_values(configs, &fetch_key);
    let refspec = format!("refs/heads/*:refs/remotes/{remote}/*");
    if configs.iter().any(|(key, _)| {
        key.starts_with("url.")
            || key.starts_with("http.")
            || key.starts_with("credential.")
            || (key.to_ascii_lowercase().starts_with(&prefix)
                && *key != url_key
                && *key != fetch_key)
            || matches!(*key, "remote.pushdefault" | "push.pushoption")
            || *key == format!("branch.{branch}.pushremote")
    }) || !(fetch.is_empty() || fetch == [format!("+{refspec}")] || fetch == [refspec])
    {
        return (None, None);
    }
    let remotes = config_values(configs, &format!("branch.{branch}.remote"));
    let merges = config_values(configs, &format!("branch.{branch}.merge"));
    let first = remotes.is_empty() && merges.is_empty();
    let same = remotes == [remote] && merges == [format!("{HEADS}{branch}")];
    (
        (first || same).then_some(remote),
        (same && upstream.state == "tracked").then_some(remote),
    )
}
