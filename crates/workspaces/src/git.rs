use anyhow::{Context, Result, bail};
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
            let mut argv = if action == "git.stage" {
                strings(["add", "--"])
            } else {
                strings(["restore", "--staged", "--"])
            };
            for path in paths.paths {
                argv.push(super::relative(&path, false)?.into_os_string());
            }
            checked(root, argv).await?;
            Ok(json!({"ok":true}))
        }
        "git.commit" => {
            let arg: Message = super::decode(args)?;
            if arg.message.trim().is_empty() || arg.message.len() > 256 * 1024 {
                bail!("commit message is empty or too long");
            }
            checked(root, ["commit", "-m", arg.message.as_str()]).await?;
            let output = checked(root, ["rev-parse", "HEAD"]).await?;
            Ok(json!({"commit":String::from_utf8_lossy(&output.stdout).trim()}))
        }
        "git.switch" => {
            let arg: Branch = super::decode(args)?;
            check_branch(root, &arg.branch).await?;
            checked(root, ["switch", "--", &arg.branch]).await?;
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
            let mut argv = strings(["worktree", "add"]);
            if arg.detach && arg.branch.is_some() {
                bail!("a detached worktree cannot create a branch");
            }
            if let Some(branch) = &arg.branch {
                check_branch(root, branch).await?;
                argv.extend(strings(["-b", branch]));
            }
            if arg.detach {
                argv.push("--detach".into());
            }
            let destination = root.join(&path);
            if tokio::fs::symlink_metadata(&destination).await.is_ok() {
                bail!("worktree destination already exists");
            }
            argv.extend(["--".into(), destination.clone().into_os_string()]);
            let reference = arg.reference.as_deref().unwrap_or("HEAD");
            if reference.starts_with('-') {
                bail!("invalid worktree reference");
            }
            if arg.branch.is_none() && !arg.detach && arg.reference.is_none() {
                // Match Git's default to create a branch named from the path.
            } else {
                argv.push(reference.into());
            }
            checked(root, argv).await?;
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

async fn check_branch(root: &Path, name: &str) -> Result<()> {
    if name.starts_with('-') || name.starts_with('@') {
        bail!("invalid local branch name");
    }
    checked(root, ["check-ref-format", "--branch", name]).await?;
    Ok(())
}

async fn list(root: &Path) -> Result<Value> {
    let output = checked(root, ["worktree", "list", "--porcelain", "-z"]).await?;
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

async fn copy_included(root: &Path, destination: &Path) -> Result<Value> {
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

struct Output {
    status: ExitStatus,
    stdout: Vec<u8>,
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
    let mut command = Command::new("git");
    command
        .args([
            "-c",
            "core.quotepath=false",
            "-c",
            "core.hooksPath=/dev/null",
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
