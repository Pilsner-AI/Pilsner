use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
const MAX_LIST_ENTRIES: usize = 20_000;

#[derive(Deserialize)]
struct PathArg {
    path: PathBuf,
}
#[derive(Deserialize)]
struct ListArg {
    #[serde(default = "dot")]
    path: PathBuf,
}
#[derive(Deserialize)]
struct WriteArg {
    path: PathBuf,
    text: Option<String>,
    base64: Option<String>,
    #[serde(default)]
    replace: bool,
}
#[derive(Deserialize)]
struct RemoveArg {
    path: PathBuf,
    #[serde(default)]
    regular_only: bool,
}
#[derive(Deserialize)]
struct RenameArg {
    from: PathBuf,
    to: PathBuf,
}
#[derive(Deserialize)]
struct MkdirArg {
    path: PathBuf,
    #[serde(default)]
    parents: bool,
}

fn dot() -> PathBuf {
    PathBuf::from(".")
}

pub fn open_dir(root: &Path) -> Result<Dir> {
    Dir::open_ambient_dir(root, ambient_authority()).context("open workspace")
}

fn go(root: &Dir, path: &Path, create: bool) -> io::Result<Dir> {
    let mut dir = root.try_clone()?;
    for segment in path.components() {
        if let std::path::Component::Normal(name) = segment {
            match dir.open_dir_nofollow(name) {
                Ok(child) => dir = child,
                Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                    match dir.create_dir(name) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(error),
                    }
                    dir = dir.open_dir_nofollow(name)?;
                }
                Err(error) => return Err(error),
            }
        }
    }
    Ok(dir)
}

fn parent(root: &Dir, path: &Path, create: bool) -> Result<(Dir, std::ffi::OsString)> {
    let leaf = path
        .file_name()
        .context("workspace path requires a file name")?
        .to_owned();
    let parent = path.parent().context("workspace path requires a parent")?;
    Ok((go(root, parent, create)?, leaf))
}

fn nofollow(read: bool, write: bool) -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(read).write(write).follow(FollowSymlinks::No);
    options
}

pub(crate) fn bounded_text(root: &Dir, name: &str, limit: usize) -> Result<String> {
    let mut options = nofollow(true, false);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = root.open_with(name, &options)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(metadata.is_file(), "Configuration must be a regular file");
    anyhow::ensure!(
        metadata.len() <= limit as u64,
        "Configuration exceeds {limit} bytes"
    );
    let mut text = String::new();
    file.take(limit as u64 + 1).read_to_string(&mut text)?;
    anyhow::ensure!(text.len() <= limit, "Configuration exceeds {limit} bytes");
    Ok(text)
}

fn stat(metadata: cap_std::fs::Metadata) -> Value {
    let kind = if metadata.is_symlink() {
        "symlink"
    } else if metadata.is_dir() {
        "directory"
    } else if metadata.is_file() {
        "file"
    } else {
        "other"
    };
    json!({"kind":kind, "bytes":metadata.len(), "readonly":metadata.permissions().readonly()})
}

pub fn execute(root: &Path, action: &str, args: Value) -> Result<Value> {
    let dir = open_dir(root)?;
    execute_at(dir, action, args)
}

pub(super) fn read_projectless(root: fs::File, action: &str, args: Value) -> Result<Value> {
    anyhow::ensure!(
        matches!(action, "file.list" | "file.read"),
        "read-only workspace"
    );
    let dir = Dir::from_std_file(root);
    if action == "file.list" {
        return execute_at(dir, action, args);
    }
    let path = super::relative(&super::decode::<PathArg>(args)?.path, false)?;
    let (parent, leaf) = parent(&dir, &path, false)?;
    anyhow::ensure!(
        parent.symlink_metadata(&leaf)?.is_file(),
        "workspace path is not a regular file"
    );
    let mut options = nofollow(true, false);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = parent.open_with(leaf, &options)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(metadata.is_file(), "workspace path is not a regular file");
    if metadata.len() > 65_536 {
        return Ok(json!({"text":null}));
    }
    let mut bytes = Vec::new();
    file.take(65_537).read_to_end(&mut bytes)?;
    let text = std::str::from_utf8(&bytes)
        .ok()
        .filter(|text| bytes.len() <= 65_536 && !text.contains('\0'));
    Ok(json!({"text":text}))
}

fn execute_at(dir: Dir, action: &str, args: Value) -> Result<Value> {
    match action {
        "file.list" => {
            let args: ListArg = super::decode(args)?;
            let path = super::relative(&args.path, true)?;
            let target = go(&dir, &path, false)?;
            let mut entries = Vec::new();
            for entry in target.entries()? {
                let entry = entry?;
                let name = entry.file_name();
                if super::relative(Path::new(&name), false).is_err() {
                    continue;
                }
                if entries.len() >= MAX_LIST_ENTRIES {
                    bail!("workspace directory has too many entries");
                }
                let mut info = stat(target.symlink_metadata(&name)?);
                info["name"] = json!(name.to_string_lossy());
                entries.push(info);
            }
            entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            Ok(json!({"entries":entries}))
        }
        "file.stat" => {
            let arg: PathArg = super::decode(args)?;
            let path = super::relative(&arg.path, false)?;
            let (parent, leaf) = parent(&dir, &path, false)?;
            Ok(stat(parent.symlink_metadata(leaf)?))
        }
        "file.read" => {
            let arg: PathArg = super::decode(args)?;
            let path = super::relative(&arg.path, false)?;
            let (parent, leaf) = parent(&dir, &path, false)?;
            if !parent.symlink_metadata(&leaf)?.is_file() {
                bail!("workspace path is not a regular file");
            }
            let mut data = Vec::new();
            let mut options = nofollow(true, false);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NONBLOCK);
            }
            let opened = parent.open_with(leaf, &options)?;
            anyhow::ensure!(
                opened.metadata()?.is_file(),
                "workspace path is not a regular file"
            );
            opened
                .take(MAX_FILE_BYTES as u64 + 1)
                .read_to_end(&mut data)?;
            if data.len() > MAX_FILE_BYTES {
                bail!("workspace file exceeds the read limit");
            }
            let text = std::str::from_utf8(&data).ok();
            Ok(json!({"text":text, "base64":STANDARD.encode(data.as_slice()), "bytes":data.len()}))
        }
        "file.write" => {
            let arg: WriteArg = super::decode(args)?;
            let path = super::relative(&arg.path, false)?;
            let data = match (arg.text, arg.base64) {
                (Some(text), None) => text.into_bytes(),
                (None, Some(base64)) => {
                    STANDARD.decode(base64).context("decode workspace bytes")?
                }
                _ => bail!("supply exactly one of text or base64"),
            };
            if data.len() > MAX_FILE_BYTES {
                bail!("workspace file exceeds the write limit");
            }
            let (parent, leaf) = parent(&dir, &path, false)?;
            if !arg.replace {
                let mut options = nofollow(false, true);
                options.create_new(true);
                let mut file = parent.open_with(&leaf, &options)?;
                file.write_all(&data)?;
                return Ok(json!({"bytes":data.len()}));
            }
            let old = match parent.symlink_metadata(&leaf) {
                Ok(old) if old.is_file() => Some(old),
                Ok(_) => bail!("workspace path is not a regular file"),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            };
            let temporary = format!(".pilsner-{}.tmp", uuid::Uuid::new_v4().simple());
            let mut options = nofollow(false, true);
            options.create_new(true);
            let result = (|| -> Result<()> {
                let mut file = parent.open_with(&temporary, &options)?;
                file.write_all(&data)?;
                if let Some(metadata) = old {
                    file.set_permissions(metadata.permissions())?;
                }
                file.sync_all()?;
                // A final symlink inserted concurrently is replaced, not followed.
                parent.rename(&temporary, &parent, &leaf)?;
                Ok(())
            })();
            if result.is_err() {
                let _ = parent.remove_file(&temporary);
            }
            result?;
            Ok(json!({"bytes":data.len()}))
        }
        "file.mkdir" => {
            let arg: MkdirArg = super::decode(args)?;
            let path = super::relative(&arg.path, false)?;
            if arg.parents {
                go(&dir, &path, true)?;
            } else {
                let (parent, leaf) = parent(&dir, &path, false)?;
                parent.create_dir(leaf)?;
            }
            Ok(json!({"ok":true}))
        }
        "file.rename" => {
            let arg: RenameArg = super::decode(args)?;
            let from = super::relative(&arg.from, false)?;
            let to = super::relative(&arg.to, false)?;
            let (source, source_leaf) = parent(&dir, &from, false)?;
            let (target, destination_leaf) = parent(&dir, &to, false)?;
            match target.symlink_metadata(&destination_leaf) {
                Ok(_) => {
                    return Err(io::Error::from(io::ErrorKind::AlreadyExists))
                        .context("workspace rename target already exists");
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            // If another writer creates a destination after the preflight,
            // the final rename must leave it intact.
            #[cfg(target_os = "linux")]
            rustix::fs::renameat_with(
                &source,
                &source_leaf,
                &target,
                &destination_leaf,
                rustix::fs::RenameFlags::NOREPLACE,
            )?;
            #[cfg(not(target_os = "linux"))]
            source.rename(source_leaf, &target, destination_leaf)?;
            Ok(json!({"ok":true}))
        }
        "file.remove" => {
            let arg: RemoveArg = super::decode(args)?;
            let path = super::relative(&arg.path, false)?;
            let (parent, leaf) = parent(&dir, &path, false)?;
            let metadata = parent.symlink_metadata(&leaf)?;
            anyhow::ensure!(
                !arg.regular_only || metadata.is_file(),
                "Selected file changed before deletion"
            );
            if !arg.regular_only && metadata.is_dir() {
                parent.remove_dir(leaf)?;
            } else {
                parent.remove_file(leaf)?;
            }
            Ok(json!({"ok":true}))
        }
        _ => bail!("unknown workspace action: {action}"),
    }
}

pub fn copy_file(source: &Dir, target: &Dir, path: &Path) -> Result<bool> {
    let (from, source_name) = parent(source, path, false)?;
    let meta = from.symlink_metadata(&source_name)?;
    if !meta.is_file() {
        return Ok(false);
    }
    let mut read = from.open_with(source_name, &nofollow(true, false))?;
    let (to, name) = parent(target, path, true)?;
    let mut options = nofollow(false, true);
    options.create_new(true);
    let mut output = match to.open_with(&name, &options) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let result = (|| -> io::Result<()> {
        output.set_permissions(meta.permissions())?;
        io::copy(&mut read, &mut output)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = to.remove_file(&name);
    }
    result?;
    Ok(true)
}

pub fn read_include(root: &Dir) -> Result<Option<String>> {
    let name = Path::new(".worktreeinclude");
    match root.symlink_metadata(name) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => bail!(".worktreeinclude must be a regular file"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut content = String::new();
    root.open_with(name, &nofollow(true, false))?
        .take(64 * 1024 + 1)
        .read_to_string(&mut content)?;
    if content.len() > 64 * 1024 {
        bail!(".worktreeinclude exceeds the read limit");
    }
    Ok(Some(content))
}

pub fn validate_existing_ancestors(root: &Path, path: &Path, include_last: bool) -> Result<()> {
    let mut target = root.to_owned();
    let mut components = path.components().peekable();
    while let Some(component) = components.next() {
        target.push(component);
        if components.peek().is_none() && !include_last {
            break;
        }
        match fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.is_dir() && !metadata.is_symlink() => {}
            Ok(_) => bail!(
                "worktree path component is not a real directory: {}",
                target.display()
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}
