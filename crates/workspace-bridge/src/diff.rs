use crate::{
    Frame, MAX_WATCHES, Session, client_path, files, id, json_frame, permit, relative, root,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};

const MAX_PATCH: usize = 4 * 1024 * 1024;
const MAX_FILES: usize = 2048;

#[derive(Clone)]
enum Compare {
    Legacy {
        mode: String,
        base: Option<String>,
        whitespace: bool,
    },
    Modern {
        base: Endpoint,
        head: Endpoint,
        merge: bool,
        whitespace: bool,
    },
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Endpoint {
    Rev { rev: String },
    Index,
    Worktree,
    Empty,
}

pub(crate) struct Watch {
    pub(crate) cwd: String,
    compare: Compare,
    slot: Option<u8>,
    revision: usize,
    last: Snapshot,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Snapshot {
    base: String,
    head: String,
    merge: String,
    files: Vec<File>,
    too_large: bool,
    error: Option<(&'static str, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct File {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    old_path: Option<String>,
    is_new: bool,
    is_deleted: bool,
    additions: usize,
    deletions: usize,
    hunks: Vec<Hunk>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<&'static str>,
    #[serde(skip)]
    link_or_submodule: bool,
}

impl File {
    fn sends_body(&self) -> bool {
        // A full revision needs a body for every text entry, even an empty one.
        !matches!(self.status, Some("binary" | "too_large"))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Hunk {
    old_start: usize,
    old_count: usize,
    new_start: usize,
    new_count: usize,
    lines: Vec<Line>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Line {
    #[serde(rename = "type")]
    kind: &'static str,
    content: String,
}

pub(crate) async fn handle(
    session: &mut Session,
    roots: &[PathBuf],
    blocked: &[PathBuf],
    m: &Value,
    kind: &str,
    binary: bool,
) -> Vec<Frame> {
    let request = m["requestId"].as_str().unwrap_or("");
    let cwd = m["cwd"].as_str().unwrap_or("");
    let modern = kind == "diff.subscribe.request";
    if matches!(
        kind,
        "unsubscribe_checkout_diff_request" | "diff.unsubscribe.request"
    ) {
        if let Some(sub) = m["subscriptionId"].as_str() {
            session.release_typed(kind, sub);
        }
        return vec![];
    }
    let compare = if modern {
        match (
            serde_json::from_value(m["base"].clone()),
            serde_json::from_value(m["head"].clone()),
        ) {
            (Ok(base), Ok(head)) => Compare::Modern {
                base,
                head,
                merge: m["mergeBase"] == true,
                whitespace: m["ignoreWhitespace"] == true,
            },
            _ => {
                return vec![modern_result(
                    request,
                    "",
                    0,
                    Some(("INVALID_COMPARE", "Invalid comparison endpoint".into())),
                )];
            }
        }
    } else {
        Compare::Legacy {
            mode: m["compare"]["mode"]
                .as_str()
                .unwrap_or("uncommitted")
                .into(),
            base: m["compare"]["baseRef"].as_str().map(str::to_owned),
            whitespace: m["compare"]["ignoreWhitespace"] == true,
        }
    };
    let subscribe = kind != "checkout.diff.get.request";
    let identifier = (!modern)
        .then(|| m["subscriptionId"].as_str())
        .flatten()
        .filter(|id| !id.is_empty() && id.len() <= 255)
        .map(str::to_owned)
        .unwrap_or_else(id);
    let at_limit = session.diffs.len() >= MAX_WATCHES && !session.diffs.contains_key(&identifier);
    let snapshot = if modern && !binary {
        Snapshot::error("INVALID_COMPARE", "Binary diff transport is unavailable")
    } else if subscribe && at_limit {
        Snapshot::error("TOO_MANY_SUBSCRIPTIONS", "Too many diff subscriptions")
    } else {
        snapshot(roots, blocked, cwd, &compare).await
    };
    if modern {
        if snapshot.error.is_some() {
            return vec![modern_result(request, "", 0, snapshot.error)];
        }
        let slot = (0..=u8::MAX)
            .find(|slot| {
                !session
                    .diffs
                    .values()
                    .any(|watch| watch.slot == Some(*slot))
            })
            .unwrap();
        let mut output = vec![modern_result(request, &identifier, slot, None)];
        output.extend(snapshot.binary(slot, 1, None));
        session.diffs.insert(
            identifier,
            Watch {
                cwd: cwd.into(),
                compare,
                slot: Some(slot),
                revision: 1,
                last: snapshot,
            },
        );
        output
    } else {
        let response = if subscribe {
            "subscribe_checkout_diff_response"
        } else {
            "checkout.diff.get.response"
        };
        let mut payload = snapshot.json(cwd);
        payload["requestId"] = json!(request);
        if subscribe {
            payload["subscriptionId"] = json!(identifier);
            if !at_limit {
                session.diffs.insert(
                    identifier,
                    Watch {
                        cwd: cwd.into(),
                        compare,
                        slot: None,
                        revision: 1,
                        last: snapshot,
                    },
                );
            }
        }
        vec![json_frame(response, payload)]
    }
}

fn modern_result(request: &str, id: &str, slot: u8, error: Option<(&str, String)>) -> Frame {
    json_frame(
        "diff.subscribe.response",
        json!({"requestId":request,"subscriptionId":id,"slot":slot,
        "error":error.map(|(code,message)|json!({"code":code,"message":message}))}),
    )
}

pub(crate) async fn refresh(
    session: &mut Session,
    roots: &[PathBuf],
    blocked: &[PathBuf],
) -> Vec<Frame> {
    let mut updates = Vec::new();
    for (id, watch) in &mut session.diffs {
        let next = snapshot(roots, blocked, &watch.cwd, &watch.compare).await;
        if next == watch.last {
            continue;
        }
        watch.revision += 1;
        if let Some(slot) = watch.slot {
            let previous = watch.last.error.is_none().then_some(&watch.last);
            updates.extend(next.binary(slot, watch.revision, previous));
        } else {
            let mut payload = next.json(&watch.cwd);
            payload["subscriptionId"] = json!(id);
            updates.push(json_frame("checkout_diff_update", payload));
        }
        watch.last = next;
    }
    updates
}

impl Snapshot {
    fn error(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            error: Some((code, message.into())),
            ..Default::default()
        }
    }

    fn json(&self, cwd: &str) -> Value {
        json!({"cwd":cwd,"files":self.files,"diffTooLarge":self.too_large,
        "error":self.error.as_ref().map(|(code,message)|json!({
            "code":match *code {"NOT_GIT_REPO"=>"NOT_GIT_REPO","INVALID_COMPARE"=>"NOT_ALLOWED",_=>"UNKNOWN"},
            "message":message
        }))})
    }

    fn binary(&self, slot: u8, revision: usize, previous: Option<&Self>) -> Vec<Frame> {
        let last: std::collections::HashMap<_, _> = previous
            .into_iter()
            .flat_map(|snapshot| &snapshot.files)
            .map(|file| (file.path.as_str(), file))
            .collect();
        let sends_body = |file: &File| {
            file.sends_body()
                && last
                    .get(file.path.as_str())
                    .is_none_or(|old| !old.sends_body() || old.hunks != file.hunks)
        };
        let mut begin = Writer::new(0x40, slot, revision);
        begin.uint(if previous.is_some() { revision - 1 } else { 0 });
        for sha in [&self.base, &self.head, &self.merge] {
            begin.string(sha);
        }
        begin.uint(self.files.len());
        for f in &self.files {
            begin.string(&f.path);
            begin.string(f.old_path.as_deref().unwrap_or(""));
            begin.byte(if f.old_path.is_some() {
                3
            } else if f.is_new {
                0
            } else if f.is_deleted {
                2
            } else {
                1
            });
            begin.byte(u8::from(f.status == Some("binary")));
            begin.uint(f.additions);
            begin.uint(f.deletions);
            begin.byte(u8::from(sends_body(f)));
        }
        let mut frames = vec![Frame::Binary(begin.0)];
        for f in self.files.iter().filter(|f| sends_body(f)) {
            let mut body = Writer::new(0x41, slot, revision);
            body.uint(1);
            body.string(&f.path);
            body.uint(f.hunks.len());
            for h in &f.hunks {
                for n in [
                    h.old_start,
                    h.old_count,
                    h.new_start,
                    h.new_count,
                    h.lines.len(),
                ] {
                    body.uint(n);
                }
                for line in &h.lines {
                    body.byte(match line.kind {
                        "context" => 0,
                        "add" => 1,
                        "remove" => 2,
                        _ => 3,
                    });
                    body.string(&line.content);
                    body.uint(0);
                }
            }
            frames.push(Frame::Binary(body.0));
        }
        let mut end = Writer::new(0x42, slot, revision);
        end.byte(u8::from(self.too_large));
        let omitted: Vec<_> = self
            .files
            .iter()
            .filter(|f| f.status == Some("too_large"))
            .collect();
        end.uint(omitted.len());
        for f in omitted {
            end.string(&f.path);
        }
        if let Some((code, message)) = &self.error {
            end.byte(match *code {
                "NOT_GIT_REPO" => 1,
                "REF_NOT_FOUND" => 2,
                "INVALID_COMPARE" => 3,
                "TOO_MANY_SUBSCRIPTIONS" => 4,
                _ => 5,
            });
            end.string(message);
        } else {
            end.byte(0);
            end.string("");
        }
        frames.push(Frame::Binary(end.0));
        frames
    }
}

struct Writer(Vec<u8>);

impl Writer {
    fn new(op: u8, slot: u8, revision: usize) -> Self {
        let mut result = Self(vec![op, slot, 1]);
        result.uint(revision);
        result
    }
    fn byte(&mut self, byte: u8) {
        self.0.push(byte);
    }
    fn uint(&mut self, mut n: usize) {
        while n >= 128 {
            self.byte((n as u8 & 0x7f) | 0x80);
            n >>= 7;
        }
        self.byte(n as u8);
    }
    fn string(&mut self, value: &str) {
        self.uint(value.len());
        self.0.extend_from_slice(value.as_bytes());
    }
}

#[derive(Debug, thiserror::Error)]
enum GitError {
    #[error("Not a registered Git checkout")]
    Repo,
    #[error("Revision not found")]
    Ref,
    #[error("Invalid comparison")]
    Compare,
    #[error("Git output exceeded the diff limit")]
    TooLarge,
}

async fn snapshot(
    roots: &[PathBuf],
    blocked: &[PathBuf],
    cwd: &str,
    compare: &Compare,
) -> Snapshot {
    let work = async {
        let root = root(roots, blocked, cwd)
            .await
            .map_err(|_| GitError::Repo)?;
        collect(&root, blocked, compare).await
    }
    .await;
    match work {
        Ok(snapshot) => snapshot,
        Err(error) => match error.downcast_ref::<GitError>() {
            Some(GitError::TooLarge) => Snapshot {
                too_large: true,
                ..Default::default()
            },
            Some(GitError::Repo) => Snapshot::error("NOT_GIT_REPO", error.to_string()),
            Some(GitError::Ref) => Snapshot::error("REF_NOT_FOUND", error.to_string()),
            Some(GitError::Compare) => Snapshot::error("INVALID_COMPARE", error.to_string()),
            None => Snapshot::error("UNKNOWN", error.to_string()),
        },
    }
}

async fn collect(root: &Path, blocked: &[PathBuf], compare: &Compare) -> Result<Snapshot> {
    let nested = nested_checkout(root, blocked).await?;
    if nested {
        // Only the current checkout's staged and pending edits are visible.
        // Arbitrary revisions can expose history outside this workspace.
        ensure!(
            matches!(compare,
                Compare::Legacy { mode, base, .. } if mode == "uncommitted"
                    || (mode == "all" && base.as_deref().is_none_or(|rev| rev == "HEAD")))
                || matches!(compare, Compare::Modern { base: Endpoint::Rev { rev },
                head: Endpoint::Worktree | Endpoint::Index, .. } if rev == "HEAD")
                || matches!(
                    compare,
                    Compare::Modern {
                        base: Endpoint::Index,
                        head: Endpoint::Worktree,
                        ..
                    }
                ),
            GitError::Compare
        );
    }
    let head_rev = resolve(root, "HEAD").await.ok();
    let (base, head, merge, whitespace) = match compare {
        Compare::Legacy {
            mode,
            base,
            whitespace,
        } => match mode.as_str() {
            "uncommitted" => (rev("HEAD"), Endpoint::Worktree, false, *whitespace),
            "base" | "all" => {
                let base = if let Some(base) = base {
                    base.clone()
                } else if nested {
                    "HEAD".into()
                } else {
                    default_base(root).await?
                };
                (
                    rev(&base),
                    if mode == "base" {
                        rev("HEAD")
                    } else {
                        Endpoint::Worktree
                    },
                    true,
                    *whitespace,
                )
            }
            _ => return Err(GitError::Compare.into()),
        },
        Compare::Modern {
            base,
            head,
            merge,
            whitespace,
        } => (base.clone(), head.clone(), *merge, *whitespace),
    };
    ensure!(
        head != Endpoint::Empty
            && base != Endpoint::Worktree
            && (base != Endpoint::Index || head == Endpoint::Worktree)
            && (!merge || matches!(base, Endpoint::Rev { .. })),
        GitError::Compare
    );
    let empty = git(root, &["hash-object", "-t", "tree", "--stdin"])
        .await?
        .trim()
        .to_owned();
    let known = |head: &Option<String>| head.clone().unwrap_or_else(|| empty.clone());
    let mut result = Snapshot {
        base: match &base {
            Endpoint::Empty => empty.clone(),
            Endpoint::Rev { rev } if rev == "HEAD" => known(&head_rev),
            Endpoint::Rev { rev } => resolve(root, rev).await?,
            _ => String::new(),
        },
        head: match &head {
            Endpoint::Rev { rev } if rev == "HEAD" => known(&head_rev),
            Endpoint::Rev { rev } => resolve(root, rev).await?,
            Endpoint::Worktree => known(&head_rev),
            _ => String::new(),
        },
        ..Default::default()
    };
    if merge && head_rev.is_some() && result.base != empty {
        let against = if head == Endpoint::Index {
            known(&head_rev)
        } else {
            result.head.clone()
        };
        result.merge = git(root, &["merge-base", &result.base, &against])
            .await
            .map(|value| value.trim().to_owned())
            .unwrap_or_default();
    }
    let based = if result.merge.is_empty() {
        &result.base
    } else {
        &result.merge
    };
    if head == Endpoint::Worktree {
        // Git's worktree diff can run configured clean/process filters. Refuse those
        // checkouts instead of invoking programs from repository configuration.
        let (status, _) = git_result(
            root,
            &[
                "config",
                "--name-only",
                "--get-regexp",
                "^filter\\..*\\.(clean|process)$",
            ],
        )
        .await?;
        ensure!(
            status == Some(1),
            "Worktree diff is unavailable for repositories with external content filters"
        );
    }
    let mut options = vec![
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--ignore-submodules=all",
        if nested {
            "--relative"
        } else {
            "--no-relative"
        },
        if nested { "--no-renames" } else { "-M" },
    ];
    if whitespace {
        options.push("-w");
    }
    match head {
        Endpoint::Index => options.extend(["--cached", based]),
        Endpoint::Rev { .. } => options.extend([based.as_str(), result.head.as_str()]),
        Endpoint::Worktree if base != Endpoint::Index => options.push(based),
        _ => {}
    }
    let excluded = exclusions(root, blocked);
    options.push("--");
    if nested {
        options.push(".");
    }
    options.extend(excluded.iter().map(String::as_str));
    let patch = git(root, &options).await?;
    result.files = parse(&patch);
    if head == Endpoint::Worktree {
        let mut options = vec!["ls-files", "--others", "--exclude-standard", "-z", "--"];
        if nested {
            options.push(".");
        }
        options.extend(excluded.iter().map(String::as_str));
        let names = git(root, &options).await?;
        let mut remaining = MAX_PATCH.saturating_sub(patch.len());
        for name in names.split('\0').filter(|s| !s.is_empty()) {
            if result.files.len() >= MAX_FILES {
                result.too_large = true;
                break;
            }
            if result.files.iter().any(|file| file.path == name) {
                continue;
            }
            let Ok(path) = relative(name) else {
                continue;
            };
            if permit(root, &path, blocked).is_err() {
                continue;
            }
            let Ok(data) = files::untracked(root, &path).await else {
                continue;
            };
            let mut file = File {
                path: client_path(&path),
                is_new: true,
                ..Default::default()
            };
            if data.len() > remaining || data.len() > 256 * 1024 {
                file.status = Some("too_large");
                result.too_large = true;
            } else if let Ok(text) = std::str::from_utf8(&data)
                && !data.contains(&0)
            {
                remaining -= data.len();
                let mut lines = text
                    .lines()
                    .map(|line| Line {
                        kind: "add",
                        content: line.into(),
                    })
                    .collect::<Vec<_>>();
                if !lines.is_empty() {
                    file.additions = lines.len();
                    let new_range = if file.additions == 1 {
                        "1".to_owned()
                    } else {
                        format!("1,{}", file.additions)
                    };
                    lines.insert(
                        0,
                        Line {
                            kind: "header",
                            content: format!("@@ -0,0 +{new_range} @@"),
                        },
                    );
                    file.hunks.push(Hunk {
                        new_start: 1,
                        new_count: file.additions,
                        lines,
                        ..Default::default()
                    });
                }
            } else {
                file.status = Some("binary");
            }
            result.files.push(file);
        }
    }
    result.files.retain(|f| {
        (!nested || !f.link_or_submodule)
            && relative(&f.path).is_ok_and(|path| {
                permit(root, &path, blocked).is_ok() && (!nested || no_symlink(root, &path))
            })
            && f.old_path
                .as_ref()
                .is_none_or(|old| relative(old).is_ok_and(|path| permits_old(root, &path, blocked)))
    });
    if result.files.len() > MAX_FILES {
        result.files.truncate(MAX_FILES);
        result.too_large = true;
    }
    for file in &mut result.files {
        if file
            .hunks
            .iter()
            .flat_map(|h| &h.lines)
            .map(|l| l.content.len() + 1)
            .sum::<usize>()
            > 256 * 1024
        {
            file.hunks.clear();
            file.status = Some("too_large");
            result.too_large = true;
        }
    }
    if nested {
        result.base.clear();
        result.head.clear();
        result.merge.clear();
    }
    Ok(result)
}

fn no_symlink(root: &Path, path: &Path) -> bool {
    let mut current = root.to_owned();
    for component in path.components() {
        current.push(component);
        match std::fs::symlink_metadata(&current) {
            Ok(info) if !info.file_type().is_symlink() => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
            _ => return false,
        }
    }
    true
}

/// Git may read an ordinary containing repository's metadata, but only git
/// commands using the nested checkout's relative pathspec may use this result.
pub(crate) async fn nested_checkout(root: &Path, blocked: &[PathBuf]) -> Result<bool> {
    let text = git(root, &["rev-parse", "--show-toplevel"])
        .await
        .map_err(|_| GitError::Repo)?;
    let top = Path::new(text.trim_end_matches(['\r', '\n']));
    if top == root {
        return Ok(false);
    }
    let marker = top.join(".git");
    ensure!(
        top.is_absolute()
            && root.starts_with(top)
            && !blocked
                .iter()
                .any(|path| marker.starts_with(path) || path.starts_with(&marker))
            && tokio::fs::symlink_metadata(&marker)
                .await
                .is_ok_and(|m| m.is_dir())
            && tokio::fs::canonicalize(&marker)
                .await
                .is_ok_and(|path| path == marker),
        GitError::Repo
    );
    let git_dir = git(root, &["rev-parse", "--absolute-git-dir"]).await?;
    ensure!(
        Path::new(git_dir.trim_end_matches(['\r', '\n'])) == marker,
        GitError::Repo
    );
    let config = git(root, &["config", "--no-includes", "--name-only", "--list"]).await?;
    ensure!(
        !config.lines().any(|key| key.starts_with("include.")
            || key.starts_with("includeif.")
            || key.starts_with("filter.")
            || matches!(key, "core.worktree" | "extensions.worktreeconfig")),
        GitError::Repo
    );
    Ok(true)
}

pub(crate) async fn nested_dirty(root: &Path, blocked: &[PathBuf]) -> Result<Option<bool>> {
    if !nested_checkout(root, blocked).await? {
        return Ok(None);
    }
    let snapshot = collect(
        root,
        blocked,
        &Compare::Legacy {
            mode: "uncommitted".into(),
            base: None,
            whitespace: false,
        },
    )
    .await?;
    Ok(Some(!snapshot.files.is_empty() || snapshot.too_large))
}

pub(crate) async fn require_checkout(root: &Path) -> Result<()> {
    let top = git(root, &["rev-parse", "--show-toplevel"])
        .await
        .map_err(|_| GitError::Repo)?;
    ensure!(
        Path::new(top.trim_end_matches(['\r', '\n'])) == root,
        GitError::Repo
    );
    Ok(())
}

fn permits_old(root: &Path, path: &Path, blocked: &[PathBuf]) -> bool {
    permit(root, path, blocked).is_ok()
}

pub(crate) fn exclusions(root: &Path, blocked: &[PathBuf]) -> Vec<String> {
    blocked
        .iter()
        .filter_map(|candidate| candidate.strip_prefix(root).ok())
        .filter(|path| !path.as_os_str().is_empty())
        .map(|path| format!(":(exclude,literal){}", client_path(path)))
        .collect()
}

fn rev(rev: &str) -> Endpoint {
    Endpoint::Rev { rev: rev.into() }
}

async fn default_base(root: &Path) -> Result<String> {
    for target in [
        "@{upstream}",
        "refs/remotes/origin/HEAD",
        "refs/heads/main",
        "refs/heads/master",
    ] {
        if resolve(root, target).await.is_ok() {
            return Ok(target.into());
        }
    }
    Err(GitError::Ref.into())
}

pub(crate) async fn resolve(root: &Path, reference: &str) -> Result<String> {
    ensure!(
        !reference.is_empty() && reference.len() <= 512 && !reference.contains('\0'),
        GitError::Ref
    );
    let value = git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ],
    )
    .await
    .map_err(|_| GitError::Ref)?;
    let sha = value.trim();
    ensure!(
        matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit()),
        GitError::Ref
    );
    Ok(sha.into())
}

pub(crate) async fn git(root: &Path, args: &[&str]) -> Result<String> {
    let (status, output) = git_result(root, args).await?;
    ensure!(status == Some(0), "Git could not complete the comparison");
    Ok(output)
}

pub(crate) async fn git_result(root: &Path, args: &[&str]) -> Result<(Option<i32>, String)> {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    command
        .current_dir(root)
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.quotepath=true",
            // The patch reader requires a context marker even on an empty line.
            "-c",
            "diff.suppressBlankEmpty=false",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().context("Git is unavailable")?;
    let mut stdout = child
        .stdout
        .take()
        .context("Git output unavailable")?
        .take(MAX_PATCH as u64 + 1);
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut output = Vec::new();
        stdout.read_to_end(&mut output).await?;
        ensure!(output.len() <= MAX_PATCH, GitError::TooLarge);
        let status = child.wait().await?.code();
        Ok::<_, anyhow::Error>((status, String::from_utf8_lossy(&output).into_owned()))
    })
    .await
    .context("Git comparison took too long")?
}

pub(crate) fn commit_file(patch: &str, name: &str) -> Result<Value> {
    ensure!(
        patch.len() <= 256 * 1024,
        "Commit file diff exceeds display limit"
    );
    let Some(mut file) = parse(patch).into_iter().find(|file| file.path == name) else {
        return Ok(Value::Null);
    };
    if file.status == Some("binary") {
        return Ok(Value::Null);
    }
    file.status = Some("ok");
    Ok(serde_json::to_value(file)?)
}

fn parse(patch: &str) -> Vec<File> {
    let mut files = Vec::new();
    let mut current: Option<File> = None;
    for line in patch.lines() {
        if let Some(header) = line.strip_prefix("diff --git ") {
            if let Some(file) = current.take()
                && !file.path.is_empty()
            {
                files.push(file);
            }
            let candidate = if header.starts_with('"') {
                header.rsplit_once("\" ").map(|(_, name)| name)
            } else {
                header.rsplit_once(" b/").map(|(_, name)| name)
            };
            let path = candidate.map(decode_path).unwrap_or_default();
            current = Some(File {
                path: path.strip_prefix("b/").unwrap_or(&path).into(),
                ..Default::default()
            });
        } else if let Some(file) = current.as_mut() {
            if [
                "old mode ",
                "new mode ",
                "new file mode ",
                "deleted file mode ",
                "index ",
            ]
            .iter()
            .any(|prefix| line.starts_with(prefix))
                && matches!(
                    line.split_ascii_whitespace().last(),
                    Some("120000" | "160000")
                )
                && file.hunks.is_empty()
            {
                file.link_or_submodule = true;
            }
            if let Some(hunk) = hunk(line) {
                file.hunks.push(hunk);
            } else if let Some(h) = file.hunks.last_mut() {
                let line_kind = match line.as_bytes().first() {
                    Some(b'+') => {
                        file.additions += 1;
                        "add"
                    }
                    Some(b'-') => {
                        file.deletions += 1;
                        "remove"
                    }
                    Some(b' ') => "context",
                    _ => continue,
                };
                h.lines.push(Line {
                    kind: line_kind,
                    content: line[1..].into(),
                });
            } else if let Some(path) = line.strip_prefix("rename from ") {
                file.old_path = Some(decode_path(path));
            } else if let Some(path) = line.strip_prefix("rename to ") {
                file.path = decode_path(path);
            } else if let Some(path) = line.strip_prefix("+++ ").filter(|s| *s != "/dev/null") {
                let path = decode_path(path.strip_suffix('\t').unwrap_or(path));
                file.path = path.strip_prefix("b/").unwrap_or(&path).into();
            } else if line.starts_with("new file mode ") {
                file.is_new = true;
            } else if line.starts_with("deleted file mode ") {
                file.is_deleted = true;
            } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
                file.status = Some("binary");
            }
        }
    }
    if let Some(file) = current
        && !file.path.is_empty()
    {
        files.push(file);
    }
    files
}

fn hunk(line: &str) -> Option<Hunk> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let range = |s: &str| -> Option<(usize, usize)> {
        let (start, count) = s.split_once(',').unwrap_or((s, "1"));
        Some((start.parse().ok()?, count.parse().ok()?))
    };
    let (old_start, old_count) = range(old)?;
    let (new_start, new_count) = range(new)?;
    Some(Hunk {
        old_start,
        old_count,
        new_start,
        new_count,
        lines: vec![Line {
            kind: "header",
            content: format!("@@ -{old} +{new} @@"),
        }],
    })
}

fn decode_path(path: &str) -> String {
    let Some(quoted) = path.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return path.into();
    };
    let mut bytes = quoted.bytes().peekable();
    let mut output = Vec::new();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            output.push(byte);
            continue;
        }
        match bytes.next() {
            Some(first @ b'0'..=b'3') => {
                let mut value = first - b'0';
                for _ in 0..2 {
                    if let Some(b'0'..=b'7') = bytes.peek() {
                        value = value * 8 + bytes.next().unwrap() - b'0';
                    }
                }
                output.push(value);
            }
            Some(b't') => output.push(b'\t'),
            Some(b'n') => output.push(b'\n'),
            Some(b'r') => output.push(b'\r'),
            Some(other) => output.push(other),
            None => break,
        }
    }
    String::from_utf8_lossy(&output).into_owned()
}
