//! Read-only checkout commit history and branch facts.

#[path = "checkout_facts.rs"]
mod checkout_facts;
use crate::{
    diff::{git, git_result, resolve},
    permit, relative,
};
use anyhow::{Context, Result, bail, ensure};
pub use checkout_facts::nested_checkout_status;
pub async fn require_checkout_root(root: &std::path::Path) -> anyhow::Result<()> {
    super::diff::require_checkout(root).await
}
pub use checkout_facts::{checkout_facts, checkout_snapshot, matches_clean_head};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};

const BASE_LIMIT: usize = 10;
const WORK_LIMIT: usize = 512;
const CONVENTIONAL: [&str; 4] = ["main", "master", "trunk", "develop"];
const HEADS: &str = "refs/heads/";
const REMOTES: &str = "refs/remotes/";

/// Resolve a base selection to a stable branch or tag spelling, or a full
/// commit ID, using local Git data only. The caller authorizes the checkout.
pub async fn resolve_base(root: &Path, requested: &str) -> Result<String> {
    let requested = requested.trim();
    ensure!(
        valid_ref(requested) && requested != "@",
        "Invalid checkout base reference"
    );
    tokio::time::timeout(Duration::from_secs(15), select_base(root, requested))
        .await
        .context("Git base selection took too long")?
}

async fn select_base(root: &Path, requested: &str) -> Result<String> {
    crate::diff::require_checkout(root).await?;
    let refs = Refs::read(root).await?;
    if requested.starts_with(HEADS) || requested.starts_with(REMOTES) {
        ensure!(
            refs.find(requested).is_some(),
            "Checkout base reference is unavailable"
        );
        return Ok(requested.into());
    }
    if requested.starts_with("refs/tags/") {
        resolve(root, requested)
            .await
            .context("Checkout base reference is unavailable")?;
        return Ok(requested.into());
    }
    ensure!(
        !requested.starts_with("refs/"),
        "Invalid checkout base reference"
    );
    let remote = format!("{REMOTES}{requested}");
    if refs.remotes.iter().any(|name| {
        requested
            .strip_prefix(name.as_str())
            .is_some_and(|suffix| suffix.starts_with('/'))
    }) && refs.find(&remote).is_some()
    {
        return Ok(remote);
    }
    if let Some(reference) = refs
        .tracked(requested)
        .or_else(|| refs.any_remote(requested).map(|(reference, _)| reference))
    {
        return Ok(reference.into());
    }
    let local = format!("{HEADS}{requested}");
    if refs.find(&local).is_some() {
        return Ok(local);
    }
    let tag = format!("refs/tags/{requested}");
    if resolve(root, &tag).await.is_ok() {
        return Ok(tag);
    }
    if (4..=64).contains(&requested.len()) && requested.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        // Resolve an object prefix separately from Git's symbolic rev parser.
        let prefix = format!("--disambiguate={}", requested.to_ascii_lowercase());
        let objects = git(root, &["rev-parse", &prefix]).await?;
        let mut candidates = objects.lines();
        if let Some(oid) = candidates.next()
            && is_oid(oid)
            && candidates.next().is_none()
            && let Ok(commit) = resolve(root, oid).await
        {
            return Ok(commit);
        }
    }
    bail!("Checkout base reference is unavailable")
}

/// Read history from an already authorized checkout. Only the saved workspace
/// descriptor supplies a base; the wire request cannot choose another root.
pub async fn read(
    checkout: &Path,
    blocked: &[PathBuf],
    base_hint: Option<&str>,
    file: Option<(&str, &str)>,
) -> Result<Value> {
    let cwd = checkout.to_str().context("Invalid checkout path")?;
    let root = crate::root(std::slice::from_ref(&checkout.to_owned()), blocked, cwd).await?;
    crate::diff::require_checkout(&root).await?;
    match file {
        Some((sha, path)) => Ok(json!({"file":file_diff(&root, blocked, sha, path).await?})),
        None => list(&root, blocked, base_hint).await,
    }
}

async fn file_diff(root: &Path, blocked: &[PathBuf], reference: &str, path: &str) -> Result<Value> {
    ensure!(allowed(root, blocked, path), "Unavailable commit path");
    ensure!(
        reference == "HEAD" || valid_ref(reference),
        "Invalid commit reference"
    );
    let sha = resolve(root, reference).await?;
    let mut command = vec![
        "show",
        "--root",
        "--format=",
        "--no-show-signature",
        "--no-notes",
        "--diff-merges=first-parent",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-relative",
        "--ignore-submodules=all",
        "-M",
        "-l500",
        &sha,
    ];
    // Identify renames before restricting the patch. Otherwise Git reports
    // the destination as a new file and loses its first-parent context.
    let mut scan = command.clone();
    scan.extend(["--name-status", "--diff-filter=R", "-z", "--"]);
    let renames = git(root, &scan).await?;
    let mut parts = renames.split_terminator('\0');
    let mut source = None;
    while let Some(status) = parts.next() {
        ensure!(status.starts_with('R'), "Invalid Git rename");
        let old = parts.next().context("Missing rename source")?;
        let new = parts.next().context("Missing rename target")?;
        if new == path {
            ensure!(allowed(root, blocked, old), "Unavailable rename source");
            source = Some(format!(":(literal){old}"));
            break;
        }
    }
    let target = format!(":(literal){path}");
    command.extend([
        "--patch",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--",
        &target,
    ]);
    if let Some(old) = &source {
        command.push(old);
    }
    crate::diff::commit_file(&git(root, &command).await?, path)
}

pub(crate) async fn list(
    root: &Path,
    blocked: &[PathBuf],
    base_hint: Option<&str>,
) -> Result<Value> {
    permit(root, Path::new(""), blocked)?;
    tokio::time::timeout(Duration::from_secs(25), collect(root, blocked, base_hint))
        .await
        .context("Git commit history took too long")?
}

async fn collect(root: &Path, blocked: &[PathBuf], base_hint: Option<&str>) -> Result<Value> {
    let (status, branch) = git_result(root, &["symbolic-ref", "--quiet", "HEAD"]).await?;
    if status == Some(1) {
        return Ok(json!({"baseRef":null,"commits":[]}));
    }
    ensure!(status == Some(0), "Git checkout branch is unavailable");
    let branch = branch
        .trim()
        .strip_prefix(HEADS)
        .context("Git checkout branch is invalid")?;
    let refs = Refs::read(root).await?;
    let Some(head) = refs.find(&format!("{HEADS}{branch}")) else {
        return Ok(json!({"baseRef":null,"commits":[]}));
    };
    let default = refs.default_branch(branch);
    let mut comparison = None;
    if let Some(hint) = base_hint {
        ensure!(valid_ref(hint), "Invalid checkout base reference");
        comparison = refs.compare(root, hint, branch).await?;
    }
    if comparison.is_none()
        && base_hint != Some(branch)
        && let Some(default) = default
    {
        comparison = refs.compare(root, default, branch).await?;
    }
    let (workspace, base, base_ref) = if let Some((label, sha)) = comparison {
        let range = format!("{sha}..{head}");
        let fork_args = ["merge-base", head, &sha];
        let (work, fork) = tokio::try_join!(
            records(root, blocked, &range, WORK_LIMIT + 1, false),
            git_result(root, &fork_args)
        )?;
        ensure!(
            work.len() <= WORK_LIMIT,
            "Checkout history exceeds the commit limit"
        );
        let base = match fork {
            (Some(0), sha) if is_oid(sha.trim()) => {
                records(root, blocked, sha.trim(), BASE_LIMIT, true).await?
            }
            (Some(1), _) => Vec::new(),
            _ => bail!("Git could not determine the checkout merge base"),
        };
        (work, base, Some(label))
    } else {
        (
            Vec::new(),
            records(root, blocked, head, BASE_LIMIT, true).await?,
            None,
        )
    };
    let mut commits = workspace;
    commits.extend(base);
    if !commits.is_empty() && refs.entries.keys().any(|name| name.starts_with(REMOTES)) {
        let local = git(root, &["rev-list", head, "--not", "--remotes"]).await?;
        let local: HashSet<_> = local.lines().collect();
        ensure!(
            local.iter().all(|sha| is_oid(sha)),
            "Invalid Git remote history"
        );
        for commit in &mut commits {
            commit.is_on_remote = !local.contains(commit.sha.as_str());
        }
    }
    Ok(json!({"baseRef":base_ref,"commits":commits}))
}

struct Ref {
    sha: String,
    upstream: Option<String>,
    actual_upstream: Option<String>,
}

struct Refs {
    entries: BTreeMap<String, Ref>,
    remote_heads: BTreeMap<String, String>,
    remotes: BTreeSet<String>,
}

impl Refs {
    async fn read(root: &Path) -> Result<Self> {
        let (refs, remotes) = tokio::try_join!(
            git(
                root,
                &[
                    "for-each-ref",
                    "--format=%(refname)%00%(objectname)%00%(symref)%00%(upstream)%00%(upstream:remoteref)",
                    HEADS,
                    REMOTES
                ]
            ),
            git(root, &["remote"])
        )?;
        let mut output = Self {
            entries: BTreeMap::new(),
            remote_heads: BTreeMap::new(),
            remotes: remotes
                .lines()
                .filter(|name| valid_ref(name))
                .map(str::to_owned)
                .collect(),
        };
        for line in refs.lines() {
            let fields: Vec<_> = line.split('\0').collect();
            let [name, sha, sym, upstream, source] = fields.as_slice() else {
                bail!("Malformed Git references");
            };
            ensure!(is_oid(sha), "Malformed Git reference identity");
            if let Some(remote) = name
                .strip_prefix(REMOTES)
                .and_then(|name| name.strip_suffix("/HEAD"))
                && !remote.starts_with("paseo-pr-")
                && sym.starts_with(REMOTES)
            {
                output.remote_heads.insert((*remote).into(), (*sym).into());
            }
            output.entries.insert(
                (*name).into(),
                Ref {
                    sha: (*sha).into(),
                    upstream: (!upstream.is_empty() && source == name).then(|| (*upstream).into()),
                    actual_upstream: upstream.starts_with("refs/").then(|| (*upstream).into()),
                },
            );
        }
        output
            .remote_heads
            .retain(|_, target| output.entries.contains_key(target));
        Ok(output)
    }

    fn find(&self, name: &str) -> Option<&str> {
        self.entries.get(name).map(|entry| entry.sha.as_str())
    }

    fn tracked(&self, name: &str) -> Option<&str> {
        let upstream = self
            .entries
            .get(&format!("{HEADS}{name}"))?
            .upstream
            .as_deref()?;
        (upstream.starts_with(REMOTES) && self.find(upstream).is_some()).then_some(upstream)
    }

    fn remote_branch<'a>(&'a self, reference: &'a str) -> Option<&'a str> {
        let reference = reference.strip_prefix(REMOTES)?;
        let remote = self
            .remotes
            .iter()
            .filter(|remote| {
                reference
                    .strip_prefix(remote.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
            })
            .max_by_key(|remote| remote.len());
        if let Some(remote) = remote {
            return reference.get(remote.len() + 1..);
        }
        reference.split_once('/').map(|(_, name)| name)
    }

    fn track_ref(&self, remote: &str, branch: &str) -> Option<(&str, &str)> {
        self.entries
            .get_key_value(&format!("{REMOTES}{remote}/{branch}"))
            .map(|(reference, entry)| (reference.as_str(), entry.sha.as_str()))
    }

    fn any_remote(&self, branch: &str) -> Option<(&str, &str)> {
        if let Some(origin) = self.track_ref("origin", branch) {
            return Some(origin);
        }
        let mut candidates = self
            .remotes
            .iter()
            .filter(|remote| !remote.starts_with("paseo-pr-"))
            .filter_map(|remote| self.track_ref(remote, branch));
        let one = candidates.next()?;
        candidates.next().is_none().then_some(one)
    }

    fn default_branch<'a>(&'a self, current: &'a str) -> Option<&'a str> {
        if let Some(head) = self.remote_heads.get("origin") {
            return self.remote_branch(head);
        }
        if self.remote_heads.len() > 1 {
            let mut preferred = BTreeSet::new();
            for branch in CONVENTIONAL.into_iter().chain([current]) {
                if let Some(upstream) = self.tracked(branch)
                    && let Some((_, head)) = self
                        .remote_heads
                        .iter()
                        .filter(|(remote, _)| upstream.starts_with(&format!("{REMOTES}{remote}/")))
                        .max_by_key(|(remote, _)| remote.len())
                {
                    preferred.insert(head);
                }
            }
            if preferred.len() == 1 {
                return self.remote_branch(preferred.first().unwrap());
            }
        }
        if let Some(head) = self
            .remote_heads
            .get("upstream")
            .or_else(|| self.remote_heads.values().next())
        {
            return self.remote_branch(head);
        }
        for branch in CONVENTIONAL {
            if self.tracked(branch).is_some() || self.any_remote(branch).is_some() {
                return Some(branch);
            }
        }
        CONVENTIONAL
            .into_iter()
            .find(|branch| self.find(&format!("{HEADS}{branch}")).is_some())
            .or(Some(current))
    }

    async fn compare(
        &self,
        root: &Path,
        hint: &str,
        current: &str,
    ) -> Result<Option<(String, String)>> {
        if hint == current {
            return Ok(None);
        }
        if hint.starts_with("refs/") || is_oid(hint) {
            ensure!(
                hint.starts_with(HEADS)
                    || hint.starts_with(REMOTES)
                    || hint.starts_with("refs/tags/")
                    || is_oid(hint),
                "Invalid checkout base reference"
            );
            return Ok(Some((
                hint.into(),
                resolve(root, hint)
                    .await
                    .context("Checkout base reference is unavailable")?,
            )));
        }
        if let Some(tracked) = self.tracked(hint)
            && tracked != format!("{REMOTES}origin/{hint}")
            && let Some(sha) = self.find(tracked)
        {
            return Ok(Some((tracked.into(), sha.into())));
        }
        let local = self.find(&format!("{HEADS}{hint}")).map(|sha| (hint, sha));
        let origin_name = format!("origin/{hint}");
        let origin = self
            .track_ref("origin", hint)
            .map(|(_, sha)| (origin_name.as_str(), sha));
        let selected = match (local, origin) {
            (Some(local), Some(origin)) => {
                let range = format!("{}...{}", local.1, origin.1);
                let counts = git(
                    root,
                    &[
                        "--no-replace-objects",
                        "rev-list",
                        "--left-right",
                        "--count",
                        &range,
                    ],
                )
                .await?;
                let mut counts = counts.split_whitespace().map(str::parse::<u64>);
                match (counts.next(), counts.next()) {
                    (Some(Ok(left)), Some(Ok(right))) if right > left => Some(origin),
                    _ => Some(local),
                }
            }
            (local @ Some(_), None) => local,
            (None, origin @ Some(_)) => origin,
            (None, None) => {
                let short_remote = format!("{REMOTES}{hint}");
                if self.remotes.iter().any(|remote| {
                    hint.strip_prefix(remote)
                        .is_some_and(|tail| tail.starts_with('/'))
                }) && let Some(sha) = self.find(&short_remote)
                {
                    return Ok(Some((short_remote, sha.into())));
                }
                self.any_remote(hint)
            }
        };
        Ok(selected.map(|(label, sha)| (label.into(), sha.into())))
    }
}

fn is_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn valid_ref(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 512
        && !s.starts_with('-')
        && s != "HEAD"
        && !s.ends_with("/HEAD")
        && !s.contains("..")
        && !s
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace() || "^~:@?*[\\\u{fffd}".contains(ch))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Commit {
    sha: String,
    short_sha: String,
    author_name: String,
    author_date: String,
    subject: String,
    is_on_remote: bool,
    is_on_base: bool,
    files: Vec<CommitFile>,
}

#[derive(Serialize)]
struct CommitFile {
    path: String,
    additions: u64,
    deletions: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<&'static str>,
}

async fn records(
    root: &Path,
    blocked: &[PathBuf],
    revision: &str,
    count: usize,
    base: bool,
) -> Result<Vec<Commit>> {
    let limit = format!("--max-count={count}");
    let output = git(
        root,
        &[
            "log",
            &limit,
            "--root",
            "--diff-merges=first-parent",
            "--no-ext-diff",
            "--no-textconv",
            "--no-show-signature",
            "--no-use-mailmap",
            "-z",
            "--format=%x1e%H%x00%h%x00%an%x00%aI%x00%s",
            "--raw",
            "--numstat",
            "-M",
            "-l500",
            revision,
            "--",
        ],
    )
    .await?;
    parse(root, blocked, &output, base)
}

fn allowed(root: &Path, blocked: &[PathBuf], path: &str) -> bool {
    !path.contains('\u{fffd}')
        && relative(path).is_ok_and(|path| {
            !path.as_os_str().is_empty()
                && permit(root, &path, blocked).is_ok()
                && !blocked
                    .iter()
                    .any(|item| item.is_relative() && path.starts_with(item))
        })
}

fn parse(root: &Path, blocked: &[PathBuf], output: &str, base: bool) -> Result<Vec<Commit>> {
    let mut fields = output.split('\0');
    let mut commits: Vec<Commit> = Vec::new();
    let mut statuses: HashMap<&str, Option<&'static str>> = HashMap::new();
    while let Some(field) = fields.next() {
        if field.is_empty() {
            continue;
        }
        if let Some(sha) = field.strip_prefix('\x1e') {
            ensure!(is_oid(sha), "Malformed Git commit header");
            let mut read = || {
                fields
                    .next()
                    .map(str::to_owned)
                    .context("Incomplete Git commit header")
            };
            commits.push(Commit {
                sha: sha.into(),
                short_sha: read()?,
                author_name: read()?,
                author_date: read()?,
                subject: read()?,
                is_on_remote: false,
                is_on_base: base,
                files: Vec::new(),
            });
            statuses.clear();
        } else if field.starts_with(':') || field.starts_with("\n:") {
            let status = field
                .rsplit_once(' ')
                .and_then(|(_, status)| status.as_bytes().first().copied())
                .context("Missing Git file change status")?;
            if matches!(status, b'R' | b'C') {
                fields.next().context("Missing Git rename source")?;
            }
            let path = fields.next().context("Missing Git change path")?;
            statuses.insert(
                path,
                match status {
                    b'A' | b'C' => Some("added"),
                    b'M' | b'T' => Some("modified"),
                    b'D' => Some("deleted"),
                    b'R' => Some("renamed"),
                    _ => None,
                },
            );
        } else {
            let mut parts = field.trim_start_matches('\n').splitn(3, '\t');
            let (Some(additions), Some(deletions), Some(path)) =
                (parts.next(), parts.next(), parts.next())
            else {
                bail!("Malformed Git file statistics");
            };
            let (old, path) = if path.is_empty() {
                let old = fields.next().context("Missing Git rename source")?;
                let new = fields.next().context("Missing Git rename destination")?;
                (Some(old), new)
            } else {
                (None, path)
            };
            if !allowed(root, blocked, path) || old.is_some_and(|old| !allowed(root, blocked, old))
            {
                continue;
            }
            let (additions, deletions) = if additions == "-" && deletions == "-" {
                (0, 0)
            } else {
                (additions.parse()?, deletions.parse()?)
            };
            ensure!(
                additions < (1 << 53) && deletions < (1 << 53),
                "Git file counts exceed the limit"
            );
            commits
                .last_mut()
                .context("Missing Git commit header")?
                .files
                .push(CommitFile {
                    path: path.into(),
                    additions,
                    deletions,
                    status: statuses.get(path).copied().flatten(),
                });
        }
    }
    Ok(commits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    fn run(root: &Path, args: &[&str]) -> Result<String> {
        let mut git = Command::new("git");
        for key in std::env::vars_os().map(|(key, _)| key) {
            if key.to_string_lossy().starts_with("GIT_") {
                git.env_remove(key);
            }
        }
        let output = git
            .current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()?;
        ensure!(
            output.status.success(),
            "Git fixture failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }

    fn init(root: &Path) -> Result<()> {
        run(root, &["init", "--quiet", "--initial-branch=main"])?;
        commit(root, "base.txt", b"base\n", "Initial")?;
        Ok(())
    }

    fn commit(root: &Path, path: &str, body: &[u8], subject: &str) -> Result<String> {
        fs::write(root.join(path), body)?;
        run(root, &["add", "--", path])?;
        run(root, &["commit", "--quiet", "-m", subject])?;
        run(root, &["rev-parse", "HEAD"])
    }

    #[tokio::test]
    async fn shows_initial_commit_files_when_git_config_hides_root_diffs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        init(root)?;
        run(root, &["config", "log.showRoot", "false"])?;
        let initial = run(root, &["rev-parse", "HEAD"])?;
        commit(root, "second.txt", b"later\n", "Second")?;

        let result = list(root, &[], None).await?;
        assert_eq!(result["commits"][1]["sha"], initial);
        assert_eq!(
            result["commits"][1]["files"],
            json!([{"path":"base.txt","additions":1,"deletions":0,"status":"added"}])
        );
        let initial_file = file_diff(root, &[], &initial, "base.txt").await?;
        assert_eq!(
            initial_file["hunks"][0]["lines"][1],
            json!({"type":"add","content":"base"})
        );
        Ok(())
    }

    #[tokio::test]
    async fn preserves_empty_context_in_a_commit_file() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        init(root)?;
        commit(root, "notes.txt", b"before\n\nold\nafter\n", "Before")?;
        let revised = commit(root, "notes.txt", b"before\n\nnew\nafter\n", "Revised")?;
        run(root, &["config", "diff.suppressBlankEmpty", "true"])?;

        let file = file_diff(root, &[], &revised, "notes.txt").await?;
        assert_eq!(
            file["hunks"][0]["lines"][2],
            json!({"type":"context","content":""})
        );
        Ok(())
    }

    #[tokio::test]
    async fn separates_workspace_fork_history_and_cached_remote_reachability() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        init(root)?;
        run(root, &["switch", "-c", "feature"])?;
        let pushed = commit(root, "peer.txt", b"seen\n", "Pushed")?;
        run(
            root,
            &["update-ref", "refs/remotes/origin/feature", &pushed],
        )?;
        let tip = commit(root, "local.txt", b"first\nsecond\n", "Unpushed")?;
        run(root, &["switch", "main"])?;
        commit(root, "new-base.txt", b"advance\n", "New base")?;
        run(root, &["switch", "feature"])?;

        let result = list(root, &[], Some("deleted-base")).await?;
        assert_eq!(result["baseRef"], "main");
        let commits = result["commits"].as_array().unwrap();
        assert_eq!(commits.len(), 3);
        for (commit, subject, remote, base) in [
            (&commits[0], "Unpushed", false, false),
            (&commits[1], "Pushed", true, false),
            (&commits[2], "Initial", true, true),
        ] {
            assert_eq!(commit["subject"], subject);
            assert_eq!(commit["isOnRemote"], remote);
            assert_eq!(commit["isOnBase"], base);
            assert_eq!(commit["authorName"], "Fixture");
        }
        assert_eq!(commits[0]["sha"], tip);
        assert_eq!(
            commits[0]["files"],
            json!([{"path":"local.txt","additions":2,"deletions":0,"status":"added"}])
        );
        run(root, &["switch", "--detach", "HEAD"])?;
        assert_eq!(
            list(root, &[], None).await?,
            json!({"baseRef":null,"commits":[]})
        );
        Ok(())
    }

    #[tokio::test]
    async fn preserves_rename_paths_and_reports_merges_relative_to_first_parent() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        init(root)?;
        run(root, &["switch", "-c", "feature"])?;
        commit(root, "one => two.txt", b"feature\n", "Feature")?;
        run(root, &["switch", "main"])?;
        commit(root, "main.txt", b"main\n", "Main advance")?;
        run(
            root,
            &["merge", "--no-ff", "feature", "-m", "Merge fixture"],
        )?;
        let name = if cfg!(windows) {
            "renamed => literally.txt"
        } else {
            "renamed\t=>\nliterally.txt"
        };
        run(root, &["mv", "--", "one => two.txt", name])?;
        run(root, &["commit", "--quiet", "-m", "Rename fixture"])?;
        let result = list(root, &[], None).await?;
        assert!(result["baseRef"].is_null());
        assert_eq!(
            result["commits"][0]["files"],
            json!([{"path":name,"additions":0,"deletions":0,"status":"renamed"}])
        );
        assert_eq!(result["commits"][1]["subject"], "Merge fixture");
        assert_eq!(
            result["commits"][1]["files"],
            json!([{"path":"one => two.txt","additions":1,"deletions":0,"status":"added"}])
        );
        let result = list(root, &[root.join("one => two.txt")], None).await?;
        assert_eq!(result["commits"][0]["files"], json!([]));
        assert_eq!(result["commits"][1]["files"], json!([]));
        Ok(())
    }

    #[tokio::test]
    async fn limits_base_context_and_respects_exact_base_refs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        init(root)?;
        let base = run(root, &["rev-parse", "HEAD"])?;
        run(root, &["tag", "anchor", &base])?;
        for _ in 0..11 {
            run(
                root,
                &["commit", "--quiet", "--allow-empty", "-m", "Base history"],
            )?;
        }
        let result = list(root, &[], None).await?;
        assert_eq!(result["commits"].as_array().unwrap().len(), BASE_LIMIT);
        assert!(
            result["commits"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["isOnBase"] == true)
        );
        let exact = list(root, &[], Some("refs/tags/anchor")).await?;
        assert_eq!(exact["baseRef"], "refs/tags/anchor");
        assert_eq!(exact["commits"].as_array().unwrap().len(), 12);
        assert_eq!(exact["commits"][11]["sha"], base);
        assert!(list(root, &[], Some("refs/heads/unknown")).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn resolves_saved_base_inputs_with_remote_and_qualified_precedence() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        init(&root)?;
        let initial = run(&root, &["rev-parse", "HEAD"])?;
        for name in ["origin", "upstream", "paseo-pr-fixture"] {
            run(&root, &["remote", "add", name, "/missing-fixture-remote"])?;
            run(
                &root,
                &["update-ref", &format!("refs/remotes/{name}/main"), &initial],
            )?;
        }
        let local = commit(&root, "another", b"later\n", "Later local change")?;
        run(&root, &["branch", "origin/main", &local])?;
        run(&root, &["tag", "release", &initial])?;
        assert_eq!(
            resolve_base(&root, " main ").await?,
            "refs/remotes/origin/main"
        );
        assert_eq!(
            resolve_base(&root, "refs/heads/main").await?,
            "refs/heads/main"
        );
        assert_eq!(
            resolve_base(&root, "origin/main").await?,
            "refs/remotes/origin/main"
        );
        assert_eq!(
            resolve_base(&root, "refs/heads/origin/main").await?,
            "refs/heads/origin/main"
        );
        assert_eq!(
            resolve_base(&root, "refs/remotes/upstream/main").await?,
            "refs/remotes/upstream/main"
        );
        assert_eq!(
            resolve_base(&root, "paseo-pr-fixture/main").await?,
            "refs/remotes/paseo-pr-fixture/main"
        );

        run(
            &root,
            &["branch", "--set-upstream-to=upstream/main", "main"],
        )?;
        assert_eq!(
            resolve_base(&root, "main").await?,
            "refs/remotes/upstream/main"
        );
        assert_eq!(resolve_base(&root, "release").await?, "refs/tags/release");
        assert_eq!(
            resolve_base(&root, "refs/tags/release").await?,
            "refs/tags/release"
        );
        assert_eq!(resolve_base(&root, &local).await?, local);
        assert_eq!(resolve_base(&root, &initial[..16]).await?, initial);
        for input in [
            "",
            "@",
            "HEAD",
            "origin",
            "origin/HEAD",
            "main~1",
            "main^",
            "main..release",
            "main@{1}",
            "refs/heads/missing",
            "refs/remotes/origin/missing",
            "refs/tags/missing",
            "missing",
            "--help",
            "00",
        ] {
            assert!(resolve_base(&root, input).await.is_err(), "{input}");
        }
        Ok(())
    }
}
