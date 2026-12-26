use super::super::{allowed, is_oid};
use crate::diff::{exclusions, git};
use anyhow::{Context, Result, ensure};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt, OpenOptionsSyncExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde::Serialize;
use std::{
    io::Read,
    path::{Path, PathBuf},
};
use tokio::{sync::Semaphore, time::Instant};

const MAX_UNTRACKED_FILES: usize = 500;
const MAX_UNTRACKED_FILE_BYTES: u64 = 1024 * 1024;
const MAX_UNTRACKED_BYTES: u64 = 16 * 1024 * 1024;
static STAT_READERS: Semaphore = Semaphore::const_new(4);

#[derive(Default, Serialize)]
pub(super) struct DiffStat {
    additions: u64,
    deletions: u64,
}

pub(super) async fn read(
    root: &Path,
    blocked: &[PathBuf],
    head: &str,
    base: &str,
    deadline: Instant,
) -> Result<Option<DiffStat>> {
    let permit = STAT_READERS.acquire().await?;
    ensure!(is_oid(head) && is_oid(base), "Invalid checkout comparison");
    let merge_base = git(root, &["--no-replace-objects", "merge-base", head, base]).await?;
    let merge_base = merge_base.trim();
    ensure!(is_oid(merge_base), "Invalid checkout merge base");

    let mut excluded = exclusions(root, blocked);
    excluded.extend(
        blocked
            .iter()
            .filter(|path| path.is_relative() && !path.as_os_str().is_empty())
            .map(|path| format!(":(exclude,literal){}", crate::client_path(path))),
    );
    let pathspecs = excluded.iter().map(String::as_str).chain([
        ":(exclude,glob,icase)**/.git",
        ":(exclude,glob,icase)**/.git/**",
        ":(exclude,glob)**/.pilsner-copy-*",
        ":(exclude,glob)**/.pilsner-copy-*/**",
        ":(exclude,glob)**/.pilsner-remove-*",
        ":(exclude,glob)**/.pilsner-remove-*/**",
    ]);
    let mut tracked = vec![
        "--no-replace-objects",
        "diff",
        "--numstat",
        "-z",
        "--no-ext-diff",
        "--no-textconv",
        "--no-relative",
        "--ignore-submodules=all",
        "--find-renames",
        "-l500",
        merge_base,
        "--",
    ];
    tracked.extend(pathspecs.clone());
    let mut untracked = vec!["ls-files", "-z", "--others", "--exclude-standard", "--"];
    untracked.extend(pathspecs);
    let (tracked, untracked) = tokio::try_join!(git(root, &tracked), git(root, &untracked))?;
    let mut stat = tracked_stat(root, blocked, &tracked)?;

    let paths: Vec<_> = untracked
        .split_terminator('\0')
        .take(MAX_UNTRACKED_FILES)
        .filter(|path| allowed(root, blocked, path))
        .map(PathBuf::from)
        .collect();
    if !paths.is_empty() {
        let root = root.to_owned();
        stat.additions = stat
            .additions
            .checked_add(
                tokio::task::spawn_blocking(move || {
                    // Hold the permit until file reads finish, even if the caller times out.
                    let _permit = permit;
                    untracked_additions(&root, &paths, deadline)
                })
                .await??,
            )
            .context("Git change counts exceed the limit")?;
    }
    Ok((stat.additions != 0 || stat.deletions != 0).then_some(stat))
}

fn tracked_stat(root: &Path, blocked: &[PathBuf], output: &str) -> Result<DiffStat> {
    let mut stat = DiffStat::default();
    let mut fields = output.split_terminator('\0');
    while let Some(field) = fields.next() {
        let mut parts = field.splitn(3, '\t');
        let (Some(additions), Some(deletions), Some(path)) =
            (parts.next(), parts.next(), parts.next())
        else {
            anyhow::bail!("Malformed Git file statistics");
        };
        let path = if path.is_empty() {
            let old = fields.next().context("Missing Git rename source")?;
            let new = fields.next().context("Missing Git rename destination")?;
            if !allowed(root, blocked, old) {
                continue;
            }
            new
        } else {
            path
        };
        if !allowed(root, blocked, path) || (additions == "-" && deletions == "-") {
            continue;
        }
        stat.additions = stat
            .additions
            .checked_add(additions.parse()?)
            .context("Git addition count exceeds the limit")?;
        stat.deletions = stat
            .deletions
            .checked_add(deletions.parse()?)
            .context("Git deletion count exceeds the limit")?;
    }
    Ok(stat)
}

fn untracked_additions(root: &Path, paths: &[PathBuf], deadline: Instant) -> Result<u64> {
    let root = Dir::open_ambient_dir(root, ambient_authority())?;
    let mut remaining = MAX_UNTRACKED_BYTES;
    let mut additions = 0;
    for path in paths {
        ensure!(
            Instant::now() < deadline,
            "Untracked file counting timed out"
        );
        let Ok((file, size)) = open_untracked(&root, path) else {
            continue;
        };
        ensure!(size <= remaining, "Untracked files exceed the read budget");
        let mut bytes = Vec::new();
        let result = file.take(size + 1).read_to_end(&mut bytes);
        remaining = remaining
            .checked_sub(bytes.len() as u64)
            .context("Untracked files exceed the read budget")?;
        if result.is_err()
            || bytes.len() as u64 != size
            || bytes.is_empty()
            || likely_binary(&bytes)
        {
            continue;
        }
        additions += bytes.iter().filter(|&&b| b == b'\n').count() as u64
            + u64::from(bytes.last() != Some(&b'\n'));
    }
    Ok(additions)
}

fn open_untracked(root: &Dir, path: &Path) -> Result<(cap_std::fs::File, u64)> {
    let name = path.file_name().context("Missing untracked filename")?;
    let mut dir = root.try_clone()?;
    for component in path
        .parent()
        .context("Missing untracked parent")?
        .components()
    {
        dir = dir.open_dir_nofollow(component)?;
    }
    let metadata = dir.symlink_metadata(name)?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_UNTRACKED_FILE_BYTES,
        "Untracked path is not a small regular file"
    );
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No).nonblock(true);
    let file = dir.open_with(name, &options)?;
    let opened = file.metadata()?;
    ensure!(
        opened.is_file() && opened.len() == metadata.len(),
        "Untracked file changed while being opened"
    );
    Ok((file, opened.len()))
}

fn likely_binary(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(16 * 1024)];
    let mut controls = 0;
    for &byte in sample {
        if byte == 0 {
            return true;
        }
        if byte < 7 || (15..32).contains(&byte) || byte == 127 {
            controls += 1;
        }
    }
    controls * 10 > sample.len() * 3
}
