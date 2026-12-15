use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitSnapshot {
    pub is_repository: bool,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub changes: Vec<GitChange>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitChange {
    pub path: String,
    pub old_path: Option<String>,
    pub status: String,
}

pub(crate) fn discover(root: &Path) -> Result<Option<PathBuf>> {
    let (code, top) = run(root, &["rev-parse", "--show-toplevel"])?;
    if code != Some(0) || Path::new(top.trim_end_matches(['\n', '\r'])) != root {
        return Ok(None);
    }
    let (code, dir) = run(root, &["rev-parse", "--path-format=absolute", "--git-dir"])?;
    ensure!(
        code == Some(0),
        "Git did not identify a repository directory"
    );
    Ok(Some(PathBuf::from(dir.trim_end_matches(['\n', '\r']))))
}

pub(crate) fn read(root: &Path, allows: impl Fn(&Path) -> bool) -> Result<GitSnapshot> {
    if discover(root)?.is_none() {
        return Ok(GitSnapshot::default());
    }
    let (filters, _) = run(
        root,
        &[
            "config",
            "--name-only",
            "--get-regexp",
            "^filter\\..*\\.(clean|process)$",
        ],
    )?;
    ensure!(
        filters == Some(1),
        "Git status is unavailable with configured content filters"
    );
    let (status, raw) = run(
        root,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ],
    )?;
    ensure!(status == Some(0), "Git status failed");
    let mut output = GitSnapshot {
        is_repository: true,
        ..Default::default()
    };
    let mut fields = raw.split('\0');
    while let Some(field) = fields.next().filter(|field| !field.is_empty()) {
        if let Some(value) = field.strip_prefix("# branch.head ") {
            output.branch = (value != "(detached)").then(|| value.to_owned());
        } else if let Some(value) = field.strip_prefix("# branch.oid ") {
            output.head = (value != "(initial)").then(|| value.to_owned());
        } else if let Some(value) = field.strip_prefix("# branch.upstream ") {
            output.upstream = Some(value.into());
        } else if let Some(value) = field.strip_prefix("# branch.ab ")
            && let Some((ahead, behind)) = value.split_once(' ')
        {
            output.ahead = ahead.trim_start_matches('+').parse().unwrap_or(0);
            output.behind = behind.trim_start_matches('-').parse().unwrap_or(0);
        } else {
            let change = match field.as_bytes().first() {
                Some(b'?') if field.starts_with("? ") => Some(GitChange {
                    path: field[2..].into(),
                    old_path: None,
                    status: "??".into(),
                }),
                Some(kind @ (b'1' | b'2' | b'u')) => {
                    let count = match kind {
                        b'1' => 9,
                        b'2' => 10,
                        _ => 11,
                    };
                    let parts = field.splitn(count, ' ').collect::<Vec<_>>();
                    let old_path =
                        (*kind == b'2').then(|| fields.next().unwrap_or_default().to_owned());
                    (parts.len() == count).then(|| GitChange {
                        path: parts[count - 1].into(),
                        old_path,
                        status: parts[1].into(),
                    })
                }
                _ => None,
            };
            if let Some(change) = change
                && allows(Path::new(&change.path))
                && change
                    .old_path
                    .as_ref()
                    .is_none_or(|old| allows(Path::new(old)))
            {
                output.changes.push(change);
            }
        }
    }
    Ok(output)
}

fn run(root: &Path, args: &[&str]) -> Result<(Option<i32>, String)> {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    command
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped());
    let mut child = command.spawn().context("Start workspace Git query")?;
    let mut stdout = child
        .stdout
        .take()
        .context("Missing Git output")?
        .take(8 * 1024 * 1024 + 1);
    let read = std::thread::spawn(move || {
        let mut output = Vec::new();
        stdout.read_to_end(&mut output).map(|_| output)
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("Git query timed out");
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let bytes = read
        .join()
        .map_err(|_| anyhow::anyhow!("Git reader failed"))??;
    ensure!(
        bytes.len() <= 8 * 1024 * 1024,
        "Git metadata exceeds the output limit"
    );
    Ok((status.code(), String::from_utf8_lossy(&bytes).into_owned()))
}
