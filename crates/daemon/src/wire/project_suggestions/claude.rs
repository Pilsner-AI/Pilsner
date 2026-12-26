//! Bounded metadata extraction from the explicitly selected Claude profile.
use super::Row;
use anyhow::{Result, ensure};
use rustix::fs::{self, Dir, FileType, Mode, OFlags};
use serde::Deserialize;
use std::{
    collections::HashMap,
    ffi::CStr,
    fs::File,
    io::{BufRead, BufReader, Read},
    os::{fd::OwnedFd, unix::fs::MetadataExt},
    path::{Component, Path},
    time::UNIX_EPOCH,
};

const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);
const DIRECTORY: OFlags = READ.union(OFlags::DIRECTORY);
const MAX_ENTRIES: usize = 4096;
const MAX_SESSIONS: usize = 500;
const MAX_SESSION_BYTES: u64 = 64 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fields {
    cwd: String,
    session_id: String,
}

pub(super) fn metadata(config_dir: &Path, since: i64) -> Result<Vec<Row>> {
    let root = open_directory(config_dir)?;
    let root_stat = fs::fstat(&root)?;
    ensure!(
        root_stat.st_mode & 0o022 == 0,
        "Unsafe Claude profile permissions"
    );
    let project_root = match fs::openat(&root, "projects", DIRECTORY, Mode::empty()) {
        Ok(dir) => dir,
        Err(rustix::io::Errno::NOENT) => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        private_dir(&project_root, root_stat.st_uid)?,
        "Unsafe Claude projects directory"
    );
    let mut candidates = Vec::new();
    let mut entries = 0usize;
    'projects: for entry in Dir::read_from(&project_root)? {
        let entry = entry?;
        entries += 1;
        if entries > MAX_ENTRIES {
            break;
        }
        let name = entry.file_name();
        if special(name) || entry.file_type() != FileType::Directory {
            continue;
        }
        let Ok(project) = fs::openat(&project_root, name, DIRECTORY, Mode::empty()) else {
            continue;
        };
        if !private_dir(&project, root_stat.st_uid)? {
            continue;
        }
        for entry in Dir::read_from(&project)? {
            let entry = entry?;
            entries += 1;
            if entries > MAX_ENTRIES {
                break 'projects;
            }
            if entry.file_type() != FileType::RegularFile
                || !entry.file_name().to_bytes().ends_with(b".jsonl")
            {
                continue;
            }
            let Ok(fd) = fs::openat(&project, entry.file_name(), READ, Mode::empty()) else {
                continue;
            };
            let session = File::from(fd);
            let Ok(metadata) = session.metadata() else {
                continue;
            };
            if !metadata.is_file()
                || metadata.nlink() != 1
                || metadata.uid() != root_stat.st_uid
                || metadata.mode() & 0o022 != 0
            {
                continue;
            }
            let Some(updated) = metadata
                .modified()
                .ok()
                .and_then(|stamp| stamp.duration_since(UNIX_EPOCH).ok())
                .and_then(|stamp| i64::try_from(stamp.as_millis()).ok())
                .filter(|stamp| *stamp >= since)
            else {
                continue;
            };
            candidates.push((updated, entry.file_name().to_owned(), session));
            if candidates.len() >= MAX_SESSIONS + 32 {
                candidates.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                candidates.truncate(MAX_SESSIONS);
            }
        }
    }
    candidates.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut newest = HashMap::new();
    for (updated_ms, _, session) in candidates.into_iter().take(MAX_SESSIONS) {
        let Some(record) = first_metadata(session) else {
            continue;
        };
        newest.entry(record.session_id).or_insert(Row {
            cwd: record.cwd,
            updated_ms,
            provider: "claude",
        });
    }
    Ok(newest.into_values().collect())
}

fn first_metadata(file: File) -> Option<Fields> {
    let mut reader = BufReader::new(file.take(MAX_SESSION_BYTES));
    let mut line = Vec::new();
    for _ in 0..24 {
        line.clear();
        if reader.read_until(b'\n', &mut line).ok()? == 0 {
            break;
        }
        // Deserialize only directory and session identity; never expose the message data.
        if let Ok(fields) = serde_json::from_slice::<Fields>(&line)
            && !fields.session_id.is_empty()
            && fields.session_id.len() <= 128
            && !fields.session_id.chars().any(char::is_control)
            && fields.cwd.len() <= 4096
            && Path::new(&fields.cwd).is_absolute()
        {
            return Some(fields);
        }
    }
    None
}

fn open_directory(path: &Path) -> Result<OwnedFd> {
    let mut root = fs::open("/", DIRECTORY, Mode::empty())?;
    for part in path.components() {
        match part {
            Component::RootDir => {}
            Component::Normal(name) => root = fs::openat(&root, name, DIRECTORY, Mode::empty())?,
            _ => anyhow::bail!("Invalid Claude profile directory"),
        }
    }
    Ok(root)
}

fn private_dir(dir: &OwnedFd, uid: u32) -> Result<bool> {
    let metadata = fs::fstat(dir)?;
    Ok(metadata.st_uid == uid && metadata.st_mode & 0o022 == 0)
}

fn special(name: &CStr) -> bool {
    matches!(name.to_bytes(), b"." | b"..")
}
