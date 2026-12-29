use crate::{
    Bridge, Frame, MAX_WATCHES, Session, client_path, id, json_frame, permit, relative, root,
    string,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cap_fs_ext::DirExt;
use cap_std::{ambient_authority, fs::Dir};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Path, PathBuf},
};

const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_OBSERVED_TRANSFER: u64 = 64 * 1024 * 1024;

pub(crate) struct Watch {
    cwd: String,
    path: String,
    last: Value,
    large_stamp: Option<LargeStamp>,
}

#[derive(PartialEq, Eq)]
struct LargeStamp {
    size: u64,
    modified: String,
    #[cfg(unix)]
    changed: (i64, i64),
    #[cfg(unix)]
    inode: (u64, u64),
}

impl LargeStamp {
    fn of(metadata: &cap_std::fs::Metadata) -> Result<Self> {
        #[cfg(unix)]
        use cap_std::fs::MetadataExt;
        Ok(Self {
            size: metadata.len(),
            modified: timestamp(metadata)?,
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            #[cfg(unix)]
            inode: (metadata.dev(), metadata.ino()),
        })
    }
}

struct Data {
    bytes: Vec<u8>,
    text: bool,
    mime: String,
    kind: &'static str,
    revision: String,
    modified: String,
}

fn stat(root: &Path, path: &Path) -> Result<cap_std::fs::Metadata> {
    let mut dir = Dir::open_ambient_dir(root, ambient_authority())?;
    let leaf = path.file_name().context("File path is required")?;
    for component in path
        .parent()
        .context("No workspace file parent")?
        .components()
    {
        dir = dir.open_dir_nofollow(component)?;
    }
    Ok(dir.symlink_metadata(leaf)?)
}

fn timestamp(metadata: &cap_std::fs::Metadata) -> Result<String> {
    Ok(DateTime::<Utc>::from(metadata.modified()?.into_std())
        .to_rfc3339_opts(SecondsFormat::Nanos, true))
}

async fn read(root: &Path, path: &Path, max: u64) -> Result<Data> {
    let initial = stat(root, path)?;
    ensure!(initial.is_file(), "Workspace path is not a regular file");
    ensure!(initial.len() <= max, "File is too large to display");
    let read = pilsner_workspaces::execute(root, "file.read", json!({"path":path})).await?;
    let bytes = STANDARD.decode(read["base64"].as_str().context("Missing file data")?)?;
    let after = stat(root, path)?;
    ensure!(
        after.is_file()
            && initial.modified()? == after.modified()?
            && initial.len() == after.len()
            && bytes.len() as u64 == initial.len(),
        "File changed while being read"
    );
    let mut mime = mime_guess::from_path(path)
        .first_raw()
        .unwrap_or("application/octet-stream");
    let text = std::str::from_utf8(&bytes).is_ok() && !bytes.contains(&0);
    let kind = if mime.starts_with("image/") {
        "image"
    } else if text {
        "text"
    } else {
        "binary"
    };
    if text && mime == "application/octet-stream" {
        mime = "text/plain";
    }
    Ok(Data {
        revision: format!(
            "sha256:{}",
            base16ct::lower::encode_string(&Sha256::digest(&bytes))
        ),
        bytes,
        text,
        mime: mime.into(),
        kind,
        modified: timestamp(&after)?,
    })
}

fn version(cwd: &str, path: &str, data: &Data) -> Value {
    json!({"status":"ready","cwd":cwd,"path":path,"size":data.bytes.len(),"modifiedAt":data.modified,
        "revision":data.revision,"kind":data.kind,"mimeType":data.mime})
}

async fn watch_version(
    roots: &[PathBuf],
    blocked: &[PathBuf],
    cwd: &str,
    path: &str,
    previous: Option<&Watch>,
) -> (Value, Option<LargeStamp>) {
    let result = async {
        let root = root(roots, blocked, cwd).await?;
        let relative = relative(path)?;
        permit(&root, &relative, blocked)?;
        let mut metadata = stat(&root, &relative)?;
        ensure!(metadata.is_file(), "Workspace path is not a regular file");
        // Both create and truncate can expose a zero-length file before the
        // first write. Delay only transitions, never a stable empty file.
        if metadata.len() == 0
            && previous.is_some_and(|watch| {
                watch.last["status"] == "missing"
                    || watch.last["size"].as_u64().is_some_and(|size| size > 0)
            })
        {
            for _ in 0..3 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                metadata = stat(&root, &relative)?;
                if metadata.len() > 0 {
                    break;
                }
            }
        }
        if metadata.len() <= MAX_BYTES {
            let data = match read(&root, &relative, MAX_BYTES).await {
                Err(_) if previous.is_some() && LargeStamp::of(&stat(&root, &relative)?)? != LargeStamp::of(&metadata)? => {
                    // If the file changed during the read, take one fresh
                    // snapshot instead of broadcasting a transient error.
                    read(&root, &relative, MAX_BYTES).await?
                }
                result => result?,
            };
            return Ok((version(cwd, path, &data), None));
        }
        let stamp = LargeStamp::of(&metadata)?;
        if let Some(previous) = previous
            && previous.large_stamp.as_ref() == Some(&stamp)
        {
            return Ok((previous.last.clone(), Some(stamp)));
        }
        let file = crate::download::open_transfer(roots, blocked, cwd, path, MAX_OBSERVED_TRANSFER).await?;
        ensure!(LargeStamp::of(&stat(&root, &relative)?)? == stamp, "File changed while being read");
        let kind = if file.mime_type.starts_with("image/") {
            "image"
        } else if file.is_text {
            "text"
        } else {
            "binary"
        };
        Ok((json!({"status":"ready","cwd":cwd,"path":path,"size":file.size,
            "modifiedAt":file.modified_at,"revision":file.revision,"kind":kind,"mimeType":file.mime_type}), Some(stamp)))
    }.await;
    match result {
        Ok(version) => version,
        Err(e)
            if e.chain().any(|source| {
                source
                    .downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::NotFound)
            }) =>
        {
            (json!({"status":"missing","cwd":cwd,"path":path}), None)
        }
        Err(e) => (
            json!({"status":"error","cwd":cwd,"path":path,"error":e.to_string()}),
            None,
        ),
    }
}

pub(crate) async fn refresh(
    session: &mut Session,
    roots: &[PathBuf],
    blocked: &[PathBuf],
) -> Vec<Frame> {
    let mut output = Vec::new();
    for (id, watch) in &mut session.files {
        let (next, stamp) =
            watch_version(roots, blocked, &watch.cwd, &watch.path, Some(watch)).await;
        watch.large_stamp = stamp;
        if next != watch.last {
            output.push(json_frame(
                "fs.file.update",
                json!({"subscriptionId":id,"version":next}),
            ));
            watch.last = next;
        }
    }
    output
}

pub(crate) async fn handle(
    bridge: &Bridge,
    session: &mut Session,
    roots: &[PathBuf],
    blocked: &[PathBuf],
    m: &Value,
    kind: &str,
    binary: bool,
) -> Vec<Frame> {
    let cwd = m["cwd"].as_str().unwrap_or("");
    let request = m["requestId"].as_str().unwrap_or("");
    let path = m["path"].as_str().unwrap_or(".");
    let one = |kind, payload| vec![json_frame(kind, payload)];
    match kind {
        "file_explorer_request" => {
            let mode = if m["mode"] == "list" { "list" } else { "file" };
            let mut payload = json!({"requestId":request,"cwd":cwd,"path":path,"mode":mode,"directory":null,"file":null,"error":null});
            match explorer(roots, blocked, m, cwd, path, mode, binary, &mut payload).await {
                Ok(Some(frames)) => frames,
                Ok(None) => one("file_explorer_response", payload),
                Err(e) => {
                    payload["error"] = json!(e.to_string());
                    one("file_explorer_response", payload)
                }
            }
        }
        "fs.file.subscribe.request" => {
            let identifier = m["subscriptionId"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 255)
                .map(str::to_owned)
                .unwrap_or_else(id);
            let initial = if session.files.len() >= MAX_WATCHES
                && !session.files.contains_key(&identifier)
            {
                json!({"status":"error","cwd":cwd,"path":path,"error":"Too many file subscriptions"})
            } else {
                let (initial, large_stamp) = watch_version(roots, blocked, cwd, path, None).await;
                if initial["status"] != "error" {
                    session.files.insert(
                        identifier.clone(),
                        Watch {
                            cwd: cwd.into(),
                            path: path.into(),
                            last: initial.clone(),
                            large_stamp,
                        },
                    );
                }
                initial
            };
            one(
                "fs.file.subscribe.response",
                json!({"requestId":request,"subscriptionId":identifier,"initial":initial}),
            )
        }
        "fs.file.unsubscribe.request" => {
            let sub = m["subscriptionId"].as_str().unwrap_or("");
            session.release_typed(kind, sub);
            one(
                "fs.file.unsubscribe.response",
                json!({"requestId":request,"subscriptionId":sub}),
            )
        }
        "fs.file.write.request" => {
            let _lock = bridge.writes.lock().await;
            let result = write(roots, blocked, m, cwd, path)
                .await
                .unwrap_or_else(|e| json!({"status":"error","error":e.to_string()}));
            one(
                "fs.file.write.response",
                json!({"requestId":request,"result":result}),
            )
        }
        _ => {
            let _lock = bridge.writes.lock().await;
            let result = entry(bridge, roots, blocked, m, cwd, path, kind).await;
            let mut body = json!({"requestId":request,"cwd":cwd,"path":path,"success":result.is_ok(),
                "error":result.as_ref().err().map(ToString::to_string)});
            let target = result.ok().flatten();
            let response = match kind {
                "fs.entry.create.request" => {
                    body["parentPath"] = m["parentPath"].as_str().unwrap_or(".").into();
                    body["path"] = json!(target);
                    "fs.entry.create.response"
                }
                "fs.entry.rename.request" => {
                    body["renamedPath"] = json!(target);
                    "fs.entry.rename.response"
                }
                "fs.entry.duplicate.request" => {
                    body["duplicatedPath"] = json!(target);
                    "fs.entry.duplicate.response"
                }
                _ => "fs.entry.delete.response",
            };
            one(response, body)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn explorer(
    roots: &[PathBuf],
    blocked: &[PathBuf],
    m: &Value,
    cwd: &str,
    path: &str,
    mode: &str,
    binary: bool,
    payload: &mut Value,
) -> Result<Option<Vec<Frame>>> {
    let root = root(roots, blocked, cwd).await?;
    let path = if mode == "file" {
        crate::read_path(&root, path)?
    } else {
        relative(path)?
    };
    let display = client_path(&path);
    permit(&root, &path, blocked)?;
    payload["path"] = json!(display);
    if mode == "list" {
        let list = pilsner_workspaces::execute(&root, "file.list", json!({"path":display})).await?;
        let mut mapped = Vec::new();
        for entry in list["entries"]
            .as_array()
            .context("Missing directory entries")?
        {
            let name = string(entry, "name")?;
            let kind = entry["kind"].as_str().unwrap_or("");
            if !matches!(kind, "directory" | "file") {
                continue;
            }
            let relative = path.join(name);
            if permit(&root, &relative, blocked).is_err() {
                continue;
            }
            let Ok(metadata) = stat(&root, &relative) else {
                continue;
            };
            let Ok(modified) = timestamp(&metadata) else {
                continue;
            };
            mapped.push(json!({"name":name,"path":client_path(&relative),"kind":kind,"size":metadata.len(),"modifiedAt":modified}));
        }
        // The explorer expects directories before files.
        mapped.sort_by_key(|entry| entry["kind"] != "directory");
        payload["directory"] = json!({"path":display,"entries":mapped});
        return Ok(None);
    }
    let max = m["maxBytes"].as_u64().unwrap_or(MAX_BYTES).min(MAX_BYTES);
    ensure!(max > 0, "Invalid file size limit");
    let data = read(&root, &path, max).await?;
    file_response(m, binary, &display, data, payload)
}

/// Encode bytes which the host has already authorized and verified. This
/// path grants no workspace root or directory capability to the recipient.
pub fn upload_preview(
    m: &Value,
    binary: bool,
    bytes: Vec<u8>,
    mime: String,
    modified: String,
    revision: String,
) -> Result<Vec<Frame>> {
    let path = string(m, "path")?;
    let mut payload = json!({"requestId":m["requestId"],"cwd":m["cwd"],"path":path,"mode":"file",
        "directory":null,"file":null,"error":null});
    let text = !mime.starts_with("image/");
    let data = Data {
        bytes,
        text,
        mime,
        kind: if text { "text" } else { "image" },
        revision,
        modified,
    };
    Ok(file_response(m, binary, path, data, &mut payload)?
        .unwrap_or_else(|| vec![json_frame("file_explorer_response", payload)]))
}

fn file_response(
    m: &Value,
    binary: bool,
    display: &str,
    data: Data,
    payload: &mut Value,
) -> Result<Option<Vec<Frame>>> {
    let cwd = m["cwd"].as_str().unwrap_or("");
    let request = m["requestId"].as_str().unwrap_or("");
    if m["ifRevision"].as_str() == Some(&data.revision) {
        for (name, item) in version(cwd, display, &data).as_object().unwrap() {
            if name != "status" {
                payload[name] = item.clone();
            }
        }
        payload["notModified"] = json!(true);
        return Ok(None);
    }
    if binary && m["acceptBinary"] == true && !request.is_empty() && request.len() <= 255 {
        let encoding = if data.text { "utf-8" } else { "binary" };
        let mut metadata = json!({"mime":data.mime,"size":data.bytes.len(),"encoding":encoding,
            "modifiedAt":data.modified,"revision":data.revision});
        if let Some(name) = Path::new(display).file_name().and_then(|s| s.to_str()) {
            metadata["fileName"] = json!(name);
        }
        let metadata = serde_json::to_vec(&metadata)?;
        ensure!(
            metadata.len() <= u16::MAX as usize,
            "File metadata exceeds frame limit"
        );
        let mut begin = chunk(0x10, request, &(metadata.len() as u16).to_be_bytes());
        begin.extend(metadata);
        let mut frames = vec![Frame::Binary(begin)];
        frames.extend(
            data.bytes
                .chunks(64 * 1024)
                .map(|b| Frame::Binary(chunk(0x11, request, b))),
        );
        frames.push(Frame::Binary(chunk(0x12, request, &[])));
        return Ok(Some(frames));
    }
    let (encoding, content) = if data.text {
        ("utf-8", Some(String::from_utf8(data.bytes.clone())?))
    } else if data.kind == "image" {
        ("base64", Some(STANDARD.encode(&data.bytes)))
    } else {
        ("none", None)
    };
    let mut file = json!({"path":display,"kind":data.kind,"encoding":encoding,"mimeType":data.mime,
        "size":data.bytes.len(),"modifiedAt":data.modified,"revision":data.revision});
    if let Some(content) = content {
        file["content"] = json!(content);
    }
    payload["file"] = file;
    Ok(None)
}

fn chunk(opcode: u8, request: &str, bytes: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(2 + request.len() + bytes.len());
    output.extend([opcode, request.len() as u8]);
    output.extend(request.as_bytes());
    output.extend(bytes);
    output
}

async fn write(
    roots: &[PathBuf],
    blocked: &[PathBuf],
    m: &Value,
    cwd: &str,
    path: &str,
) -> Result<Value> {
    ensure!(!string(m, "requestId")?.is_empty(), "Missing request ID");
    let original_modified = string(m, "expectedModifiedAt")?;
    let root = root(roots, blocked, cwd).await?;
    let target = relative(path)?;
    permit(&root, &target, blocked)?;
    let metadata = stat(&root, &target);
    if let Ok(metadata) = metadata {
        ensure!(metadata.len() <= MAX_BYTES, "File is too large to edit");
    }
    let (before, _) = watch_version(roots, blocked, cwd, path, None).await;
    if before["status"] == "error" {
        anyhow::bail!(
            "{}",
            before["error"].as_str().unwrap_or("File is unavailable")
        );
    }
    let matches = if let Some(revision) = m["expectedRevision"].as_str() {
        before["revision"].as_str() == Some(revision)
    } else {
        before["modifiedAt"].as_str() == Some(original_modified)
    };
    if before["status"] != "ready" || !matches {
        return Ok(json!({"status":"conflict","version":before}));
    }
    ensure!(
        before["size"]
            .as_u64()
            .is_some_and(|size| size <= MAX_BYTES),
        "File is too large to edit"
    );
    let content = m["content"].as_str().context("File content is required")?;
    let arg = match m["contentEncoding"].as_str().unwrap_or("utf-8") {
        "utf-8" => {
            ensure!(
                before["kind"] != "binary",
                "Binary files require base64 content"
            );
            json!({"path":target,"replace":true,"text":content})
        }
        "base64" => json!({"path":target,"replace":true,"base64":content}),
        _ => anyhow::bail!("Unsupported file encoding"),
    };
    pilsner_workspaces::execute(&root, "file.write", arg).await?;
    let data = read(&root, &target, MAX_BYTES).await?;
    Ok(
        json!({"status":"written","modifiedAt":data.modified,"size":data.bytes.len(),"revision":data.revision}),
    )
}

fn name(value: &str) -> Result<PathBuf> {
    let name = relative(value)?;
    ensure!(
        name.components().count() == 1 && name.as_os_str() == value,
        "Enter a single file or directory name"
    );
    Ok(name)
}

fn entry_collision(error: anyhow::Error, name: &Path) -> anyhow::Error {
    if error
        .downcast_ref::<io::Error>()
        .is_some_and(|io| io.kind() == io::ErrorKind::AlreadyExists)
    {
        anyhow::anyhow!("{name:?} already exists")
    } else {
        error
    }
}

async fn entry(
    bridge: &Bridge,
    roots: &[PathBuf],
    blocked: &[PathBuf],
    m: &Value,
    cwd: &str,
    path: &str,
    kind: &str,
) -> Result<Option<String>> {
    ensure!(!string(m, "requestId")?.is_empty(), "Missing request ID");
    let root = root(roots, blocked, cwd).await?;
    let target = relative(path)?;
    permit(&root, &target, blocked)?;
    let directory = if kind == "fs.entry.create.request" {
        false
    } else {
        ensure!(
            !target.as_os_str().is_empty(),
            "Cannot change the workspace root"
        );
        let meta = stat(&root, &target)?;
        ensure!(
            meta.is_file() || meta.is_dir(),
            "Unsupported workspace entry"
        );
        ensure!(
            !blocked
                .iter()
                .any(|base| base.starts_with(root.join(&target))),
            "Entry contains a protected directory"
        );
        meta.is_dir()
    };
    match kind {
        "fs.entry.create.request" => {
            let basename = name(string(m, "name")?)?;
            let created = relative(string(m, "parentPath")?)?.join(&basename);
            permit(&root, &created, blocked)?;
            let (method, args) = match string(m, "kind")? {
                "file" => ("file.write", json!({"path":created,"text":""})),
                "directory" => ("file.mkdir", json!({"path":created})),
                _ => anyhow::bail!("Invalid entry type"),
            };
            pilsner_workspaces::execute(&root, method, args)
                .await
                .map_err(|error| entry_collision(error, &basename))?;
            Ok(Some(client_path(&created)))
        }
        "fs.entry.rename.request" => {
            let basename = name(string(m, "name")?)?;
            let renamed = target
                .parent()
                .context("Cannot rename the workspace root")?
                .join(&basename);
            permit(&root, &renamed, blocked)?;
            ensure!(
                !blocked
                    .iter()
                    .any(|base| base.starts_with(root.join(&renamed))),
                "Destination contains a protected directory"
            );
            pilsner_workspaces::execute(&root, "file.rename", json!({"from":target,"to":renamed}))
                .await
                .map_err(|error| entry_collision(error, &basename))?;
            Ok(Some(client_path(&renamed)))
        }
        "fs.entry.duplicate.request" => {
            if directory {
                let copied =
                    pilsner_workspaces::duplicate::duplicate_directory(&root, &target, blocked)
                        .await?;
                return Ok(Some(client_path(&copied)));
            }
            let data = read(&root, &target, MAX_BYTES).await?;
            let stem = target
                .file_stem()
                .and_then(|s| s.to_str())
                .context("Invalid file name")?;
            let extension = target
                .extension()
                .and_then(|s| s.to_str())
                .map(|ext| format!(".{ext}"))
                .unwrap_or_default();
            let parent = target
                .parent()
                .context("Cannot duplicate the workspace root")?;
            for number in 1..=100 {
                let suffix = if number == 1 {
                    " copy".into()
                } else {
                    format!(" copy {number}")
                };
                let duplicate = parent.join(format!("{stem}{suffix}{extension}"));
                permit(&root, &duplicate, blocked)?;
                match pilsner_workspaces::execute(
                    &root,
                    "file.write",
                    json!({"path":duplicate,"base64":STANDARD.encode(&data.bytes)}),
                )
                .await
                {
                    Ok(_) => return Ok(Some(client_path(&duplicate))),
                    Err(err)
                        if err
                            .downcast_ref::<io::Error>()
                            .is_some_and(|e| e.kind() == io::ErrorKind::AlreadyExists) => {}
                    Err(err) => return Err(err),
                }
            }
            anyhow::bail!("No available file name")
        }
        "fs.entry.delete.request" => {
            if directory {
                ensure!(
                    m["confirmedDirectory"] == true,
                    "Folder deletion requires explicit confirmation"
                );
                let trash_home = bridge
                    .trash_home
                    .as_deref()
                    .context("Workspace trash is unavailable")?;
                pilsner_workspaces::remove_tree::trash_directory(
                    &root, &target, blocked, trash_home,
                )
                .await?;
                return Ok(None);
            }
            ensure!(
                m["confirmedDirectory"] != true,
                "Selected folder changed before deletion"
            );
            pilsner_workspaces::execute(
                &root,
                "file.remove",
                json!({"path":target,"regular_only":true}),
            )
            .await?;
            Ok(None)
        }
        _ => anyhow::bail!("Unknown entry operation"),
    }
}

pub(crate) async fn untracked(root: &Path, path: &Path) -> Result<Vec<u8>> {
    Ok(read(root, path, MAX_BYTES).await?.bytes)
}
