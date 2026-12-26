//! Private storage for authenticated prompt uploads.
use anyhow::Result;
use serde_json::Value;
use std::{collections::BTreeSet, path::Path, time::SystemTime};

#[cfg(unix)]
use unix as platform;

pub(crate) const MAX_DOCUMENT: u64 = 512 * 1024;

pub(crate) fn is_image(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

pub(crate) fn is_document(mime: &str) -> bool {
    matches!(mime, "application/json" | "text/markdown" | "text/plain")
}

pub(crate) fn supported(mime: &str) -> bool {
    is_image(mime) || is_document(mime)
}

pub(crate) fn publish(
    home: &Path,
    owner: &str,
    file_name: &str,
    mime: &str,
    bytes: &[u8],
) -> Result<Value> {
    platform::publish(home, owner, file_name, mime, bytes)
}

pub(crate) fn resolve(home: &Path, owner: &str, descriptor: &Value) -> Result<Vec<u8>> {
    platform::resolve(home, owner, descriptor)
}

pub(crate) struct Preview {
    pub bytes: Vec<u8>,
    pub mime: String,
    pub modified: String,
    pub revision: String,
}

pub(crate) fn preview(home: &Path, owner: &str, path: &str, max_bytes: u64) -> Result<Preview> {
    platform::preview(home, owner, path, max_bytes)
}

/// The caller must hold the host's exclusive lock while checking references and here.
pub(crate) fn maintain(
    home: &Path,
    protected: &BTreeSet<String>,
    cutoff: SystemTime,
    prune: bool,
) -> Result<Value> {
    platform::maintain(home, protected, cutoff, prune)
}

#[cfg(not(unix))]
mod platform {
    use super::*;

    pub(super) fn maintain(
        _: &Path,
        _: &BTreeSet<String>,
        _: SystemTime,
        _: bool,
    ) -> Result<Value> {
        anyhow::bail!("upload maintenance is unavailable on this platform")
    }

    pub(super) fn publish(_: &Path, _: &str, _: &str, _: &str, _: &[u8]) -> Result<Value> {
        anyhow::bail!("private uploads are unavailable on this platform")
    }

    pub(super) fn resolve(_: &Path, _: &str, _: &Value) -> Result<Vec<u8>> {
        anyhow::bail!("private uploads are unavailable on this platform")
    }

    pub(super) fn preview(_: &Path, _: &str, _: &str, _: u64) -> Result<Preview> {
        anyhow::bail!("private uploads are unavailable on this platform")
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use anyhow::{Context, ensure};
    use chrono::{DateTime, SecondsFormat, Utc};
    use rustix::{
        fd::OwnedFd,
        fs::{self, AtFlags, Dir, Mode, OFlags},
        io::Errno,
    };
    use serde::{Deserialize, Serialize};
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::{
        fs::File,
        io::{Read, Write},
        os::unix::fs::MetadataExt,
        path::Component,
    };
    use uuid::Uuid;

    const MAX_FILE: u64 = 5 * 1024 * 1024;
    const MAX_TOTAL: u64 = 256 * 1024 * 1024;
    const MAX_UPLOADS: usize = 1024;
    const MAX_METADATA: u64 = 32 * 1024;
    const META: &str = ".upload.json";

    mod retention {
        use super::*;

        const STAGING: &str = "upload-prune";

        struct Entry {
            id: String,
            name: String,
            size: u64,
            older: bool,
            metadata_digest: String,
            receipt_mtime: SystemTime,
            payload_mtime: SystemTime,
            stamp: fs::Stat,
        }

        pub(in crate::upload_store) fn maintain(
            home: &Path,
            protected: &BTreeSet<String>,
            cutoff: SystemTime,
            prune: bool,
        ) -> Result<Value> {
            let home_fd = open_home(home)?;
            ensure!(
                missing(&home_fd, STAGING)?,
                "an interrupted upload prune needs inspection"
            );
            let mut total_count = 0;
            let mut total_bytes = 0;
            let mut protected_count = 0;
            let mut eligible_bytes = 0;
            let mut eligible = Vec::new();
            let mut removed_count = 0;
            let mut removed_bytes = 0;
            if !missing(&home_fd, "uploads")? {
                let uploads = private_dir(&home_fd, "uploads")?;
                for id in names(&uploads, MAX_UPLOADS)? {
                    ensure!(valid_id(&id), "unexpected entry in upload store");
                    total_count += 1;
                    let dir = private_dir(&uploads, &id)?;
                    let entry = verify(home, &dir, id, cutoff, MAX_TOTAL - total_bytes)?;
                    total_bytes += entry.size;
                    if protected.contains(&entry.id) {
                        protected_count += 1;
                    } else if entry.older {
                        eligible_bytes += entry.size;
                        eligible.push(entry);
                    }
                }
                if prune && !eligible.is_empty() {
                    fs::mkdirat(&home_fd, STAGING, Mode::RWXU)
                        .context("could not create private upload prune staging")?;
                    fs::fsync(&home_fd).context("could not sync private upload prune staging")?;
                    let staging = private_dir(&home_fd, STAGING)?;
                    for entry in &eligible {
                        prune_entry(home, &uploads, &staging, entry, cutoff)?;
                        removed_count += 1;
                        removed_bytes += entry.size;
                    }
                    fs::unlinkat(&home_fd, STAGING, AtFlags::REMOVEDIR)
                        .context("could not remove empty upload prune staging")?;
                    fs::fsync(&home_fd).context("could not finish private upload prune")?;
                }
            }
            Ok(json!({
                "totalCount":total_count, "totalBytes":total_bytes, "protectedCount":protected_count,
                "eligibleCount":eligible.len(), "eligibleBytes":eligible_bytes,
                "removedCount":removed_count, "removedBytes":removed_bytes,
            }))
        }

        fn missing(parent: &OwnedFd, name: &str) -> Result<bool> {
            match fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(_) => Ok(false),
                Err(Errno::NOENT) => Ok(true),
                Err(err) => Err(err).context("could not inspect private upload storage"),
            }
        }

        fn names(dir: &OwnedFd, limit: usize) -> Result<Vec<String>> {
            let mut names = Vec::new();
            for entry in Dir::read_from(dir).context("could not list private upload storage")? {
                let entry = entry.context("could not list private upload storage")?;
                let name = entry
                    .file_name()
                    .to_str()
                    .context("unexpected entry in upload store")?;
                if !matches!(name, "." | "..") {
                    ensure!(names.len() < limit, "too many entries in upload storage");
                    names.push(name.to_owned());
                }
            }
            Ok(names)
        }

        fn verify(
            home: &Path,
            dir: &OwnedFd,
            id: String,
            cutoff: SystemTime,
            budget: u64,
        ) -> Result<Entry> {
            let candidates = names(dir, 2)?;
            ensure!(candidates.len() == 2, "upload is incomplete");
            let (metadata, receipt_mtime) = read_private_file(dir, META, MAX_METADATA)?;
            let receipt: Receipt = serde_json::from_slice(&metadata)
                .map_err(|_| anyhow::anyhow!("invalid upload metadata"))?;
            validate_owner(&receipt.owner)?;
            ensure!(
                receipt
                    .descriptor
                    .as_object()
                    .is_some_and(|fields| fields.len() == 6),
                "invalid upload metadata"
            );
            let payload = payload_descriptor(home, &id, &receipt)?;
            ensure!(
                candidates.iter().any(|name| name == payload.name),
                "invalid upload contents"
            );
            ensure!(payload.size <= budget, "host upload byte limit exceeded");
            let (_, payload_mtime) = verified_payload(dir, &payload, &receipt.sha256)?;
            Ok(Entry {
                id,
                name: payload.name.to_owned(),
                size: payload.size,
                older: receipt_mtime < cutoff && payload_mtime < cutoff,
                metadata_digest: digest(&metadata),
                receipt_mtime,
                payload_mtime,
                stamp: fs::fstat(dir).context("could not inspect upload directory")?,
            })
        }

        fn same_inode(left: &fs::Stat, right: &fs::Stat) -> bool {
            left.st_dev == right.st_dev && left.st_ino == right.st_ino
        }

        fn prune_entry(
            home: &Path,
            uploads: &OwnedFd,
            staging: &OwnedFd,
            entry: &Entry,
            cutoff: SystemTime,
        ) -> Result<()> {
            let check = |root| -> Result<OwnedFd> {
                let dir = private_dir(root, &entry.id)?;
                let live = verify(home, &dir, entry.id.clone(), cutoff, entry.size)?;
                ensure!(
                    same_inode(&live.stamp, &entry.stamp)
                        && live.older
                        && live.name == entry.name
                        && live.size == entry.size
                        && live.metadata_digest == entry.metadata_digest
                        && live.receipt_mtime == entry.receipt_mtime
                        && live.payload_mtime == entry.payload_mtime,
                    "upload changed during retention"
                );
                Ok(dir)
            };
            check(uploads)?;
            // Publish no partial directories: a crash leaves only a private staging remnant.
            #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
            fs::renameat_with(
                uploads,
                entry.id.as_str(),
                staging,
                entry.id.as_str(),
                fs::RenameFlags::NOREPLACE,
            )
            .context("could not stage expired upload")?;
            #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
            {
                ensure!(
                    missing(staging, &entry.id)?,
                    "unexpected upload pruning entry"
                );
                fs::renameat(uploads, entry.id.as_str(), staging, entry.id.as_str())
                    .context("could not stage expired upload")?;
            }
            let dir = check(staging)?;
            fs::fsync(staging).context("could not sync staged expired upload")?;
            fs::fsync(uploads).context("could not sync upload storage")?;
            fs::unlinkat(&dir, entry.name.as_str(), AtFlags::empty())
                .context("could not remove expired upload payload")?;
            fs::unlinkat(&dir, META, AtFlags::empty())
                .context("could not remove expired upload receipt")?;
            fs::fsync(&dir).context("could not sync removed upload files")?;
            fs::unlinkat(staging, entry.id.as_str(), AtFlags::REMOVEDIR)
                .context("could not remove expired upload directory")?;
            fs::fsync(staging).context("could not sync removed upload directory")?;
            Ok(())
        }
    }
    pub(super) use retention::maintain;

    #[derive(Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    struct Receipt {
        owner: String,
        sha256: String,
        #[serde(deserialize_with = "unique_descriptor")]
        descriptor: Value,
    }

    fn unique_descriptor<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Value, D::Error> {
        struct Descriptor;
        impl<'de> serde::de::Visitor<'de> for Descriptor {
            type Value = Value;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an upload descriptor with unique fields")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Value, A::Error> {
                let mut fields = serde_json::Map::new();
                while let Some((key, value)) = map.next_entry()? {
                    if fields.insert(key, value).is_some() {
                        return Err(serde::de::Error::custom(
                            "duplicate upload descriptor field",
                        ));
                    }
                }
                Ok(Value::Object(fields))
            }
        }
        deserializer.deserialize_map(Descriptor)
    }

    pub(crate) fn publish(
        home: &Path,
        owner: &str,
        file_name: &str,
        mime: &str,
        bytes: &[u8],
    ) -> Result<Value> {
        validate_owner(owner)?;
        validate_file_name(file_name)?;
        ensure!(supported(mime), "unsupported upload MIME type");
        let size = bytes.len() as u64;
        ensure!(
            size > 0 && size <= MAX_FILE && (!is_document(mime) || size <= MAX_DOCUMENT),
            "upload exceeds its byte limit"
        );
        let home_fd = open_home(home)?;
        match fs::mkdirat(&home_fd, "uploads", Mode::RWXU) {
            Ok(()) => fs::fsync(&home_fd).context("could not sync the upload root")?,
            Err(Errno::EXIST) => {}
            Err(_) => anyhow::bail!("could not create the upload root"),
        }
        let uploads = private_dir(&home_fd, "uploads")?;
        check_quota(&uploads, size)?;

        let id = format!("upload_{}", Uuid::new_v4());
        let path = home.join("uploads").join(&id).join(file_name);
        let path = path.to_str().context("upload path is not valid UTF-8")?;
        ensure!(path.len() <= 4096, "upload path exceeds its length limit");
        let descriptor = json!({
            "type":"uploaded_file","id":id,"fileName":file_name,
            "mimeType":mime,"size":size,"path":path,
        });
        let receipt = Receipt {
            owner: owner.to_owned(),
            sha256: digest(bytes),
            descriptor: descriptor.clone(),
        };
        let metadata = serde_json::to_vec(&receipt).context("could not encode upload metadata")?;
        ensure!(
            metadata.len() as u64 <= MAX_METADATA,
            "upload metadata exceeds its byte limit"
        );
        let staged = format!(".{id}.pending");
        fs::mkdirat(&uploads, staged.as_str(), Mode::RWXU).context("could not stage the upload")?;
        let result = (|| -> Result<()> {
            let dir = private_dir(&uploads, &staged)?;
            write_private_file(&dir, file_name, bytes)?;
            write_private_file(&dir, META, &metadata)?;
            fs::fsync(&dir).context("could not sync staged upload")?;
            rename(&uploads, &staged, &id)?;
            fs::fsync(&uploads).context("could not sync published upload")?;
            Ok(())
        })();
        if result.is_err() {
            // A failed sync after rename leaves a complete publication, never a partial one.
            if let Ok(dir) = private_dir(&uploads, &staged) {
                let _ = fs::unlinkat(&dir, file_name, AtFlags::empty());
                let _ = fs::unlinkat(&dir, META, AtFlags::empty());
            }
            let _ = fs::unlinkat(&uploads, staged.as_str(), AtFlags::REMOVEDIR);
        }
        result?;
        Ok(descriptor)
    }

    pub(crate) fn resolve(home: &Path, owner: &str, descriptor: &Value) -> Result<Vec<u8>> {
        validate_owner(owner)?;
        let supplied = descriptor
            .as_object()
            .context("invalid uploaded file descriptor")?;
        let role_known = match supplied.get("role") {
            Some(role) if role.as_str() == Some("image") => true,
            Some(_) => anyhow::bail!("invalid uploaded file descriptor"),
            None => false,
        };
        ensure!(
            supplied.len() == 6 + usize::from(role_known),
            "invalid uploaded file descriptor"
        );
        let id = descriptor["id"].as_str().context("invalid upload ID")?;
        ensure!(valid_id(id), "invalid upload ID");
        let (dir, receipt) = read_receipt(home, owner, id)?;
        let expected = receipt
            .descriptor
            .as_object()
            .context("invalid upload metadata")?;
        ensure!(
            expected.len() == 6
                && expected.get("id").and_then(Value::as_str) == Some(id)
                && (!role_known || descriptor["mimeType"].as_str().is_some_and(is_image))
                && expected
                    .iter()
                    .all(|(key, value)| supplied.get(key) == Some(value)),
            "uploaded file metadata does not match"
        );
        Ok(read_payload(home, id, &dir, receipt, MAX_FILE)?.bytes)
    }

    pub(super) fn preview(home: &Path, owner: &str, path: &str, max_bytes: u64) -> Result<Preview> {
        validate_owner(owner)?;
        ensure!(path.len() <= 4096, "invalid upload path");
        let prefix = home.join("uploads");
        let relative = path
            .strip_prefix(prefix.to_str().context("invalid upload home")?)
            .and_then(|suffix| suffix.strip_prefix('/'))
            .context("invalid upload path")?;
        let (id, name) = relative.split_once('/').context("invalid upload path")?;
        ensure!(valid_id(id), "invalid upload ID");
        validate_file_name(name)?;
        let (dir, receipt) = read_receipt(home, owner, id)?;
        ensure!(
            receipt.descriptor["path"].as_str() == Some(path),
            "uploaded file is unavailable"
        );
        read_payload(home, id, &dir, receipt, max_bytes.min(MAX_FILE))
    }

    fn read_receipt(home: &Path, owner: &str, id: &str) -> Result<(OwnedFd, Receipt)> {
        let home_fd = open_home(home)?;
        let uploads = private_dir(&home_fd, "uploads")?;
        let dir = private_dir(&uploads, id)?;
        let (metadata, _) = read_private_file(&dir, META, MAX_METADATA)?;
        let receipt: Receipt = serde_json::from_slice(&metadata)
            .map_err(|_| anyhow::anyhow!("invalid upload metadata"))?;
        ensure!(receipt.owner == owner, "uploaded file is unavailable");
        Ok((dir, receipt))
    }

    fn read_payload(
        home: &Path,
        id: &str,
        dir: &OwnedFd,
        receipt: Receipt,
        limit: u64,
    ) -> Result<Preview> {
        let payload = payload_descriptor(home, id, &receipt)?;
        ensure!(payload.size <= limit, "upload file exceeds its byte limit");
        let (bytes, modified) = verified_payload(dir, &payload, &receipt.sha256)?;
        let revision = receipt.sha256.clone();
        let modified: DateTime<Utc> = modified.into();
        Ok(Preview {
            bytes,
            mime: payload.mime.to_owned(),
            modified: modified.to_rfc3339_opts(SecondsFormat::AutoSi, true),
            revision,
        })
    }

    struct Payload<'a> {
        name: &'a str,
        mime: &'a str,
        size: u64,
    }

    fn payload_descriptor<'a>(home: &Path, id: &str, receipt: &'a Receipt) -> Result<Payload<'a>> {
        let name = receipt.descriptor["fileName"]
            .as_str()
            .context("invalid upload metadata")?;
        validate_file_name(name)?;
        let path = home.join("uploads").join(id).join(name);
        let mime = receipt.descriptor["mimeType"]
            .as_str()
            .filter(|m| supported(m))
            .context("invalid upload metadata")?;
        ensure!(
            receipt.descriptor["type"] == "uploaded_file"
                && receipt.descriptor["id"].as_str() == Some(id)
                && receipt.descriptor["path"].as_str()
                    == Some(path.to_str().context("invalid upload path")?),
            "invalid upload metadata"
        );
        let size = receipt.descriptor["size"]
            .as_u64()
            .filter(|s| *s > 0 && *s <= MAX_FILE && (!is_document(mime) || *s <= MAX_DOCUMENT))
            .context("invalid upload metadata")?;
        Ok(Payload { name, mime, size })
    }

    fn verified_payload(
        dir: &OwnedFd,
        payload: &Payload<'_>,
        sha256: &str,
    ) -> Result<(Vec<u8>, SystemTime)> {
        let (bytes, modified) = read_private_file(dir, payload.name, payload.size)?;
        ensure!(
            bytes.len() as u64 == payload.size && digest(&bytes) == sha256,
            "uploaded file integrity check failed"
        );
        Ok((bytes, modified))
    }

    fn validate_owner(owner: &str) -> Result<()> {
        ensure!(
            !owner.is_empty() && owner.len() <= 256 && !owner.contains('\0'),
            "invalid upload owner"
        );
        Ok(())
    }

    fn validate_file_name(name: &str) -> Result<()> {
        ensure!(
            !name.is_empty()
                && name.len() <= 255
                && !matches!(name, "." | ".." | META)
                && !name.contains(['/', '\\'])
                && !name.chars().any(char::is_control),
            "invalid upload file name"
        );
        Ok(())
    }

    fn valid_id(id: &str) -> bool {
        let Some(uuid) = id.strip_prefix("upload_").filter(|s| s.len() == 36) else {
            return false;
        };
        Uuid::parse_str(uuid)
            .is_ok_and(|parsed| parsed.get_version_num() == 4 && parsed.to_string() == uuid)
    }

    fn digest(bytes: &[u8]) -> String {
        base16ct::lower::encode_string(&Sha256::digest(bytes))
    }

    fn open_home(home: &Path) -> Result<OwnedFd> {
        ensure!(
            home.is_absolute()
                && home.parent().is_some()
                && !home
                    .components()
                    .any(|part| matches!(part, Component::ParentDir)),
            "invalid upload home"
        );
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut dir = fs::open("/", flags, Mode::empty()).context("could not open upload home")?;
        for part in home.components() {
            if let Component::Normal(part) = part {
                dir = fs::openat(&dir, part, flags, Mode::empty())
                    .context("could not open upload home")?;
            }
        }
        ensure_private(&dir)?;
        Ok(dir)
    }

    fn private_dir(parent: &OwnedFd, name: &str) -> Result<OwnedFd> {
        let dir = fs::openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .context("could not open private upload directory")?;
        ensure_private(&dir)?;
        Ok(dir)
    }

    fn ensure_private(dir: &OwnedFd) -> Result<()> {
        let meta = fs::fstat(dir).context("could not inspect upload directory")?;
        ensure!(meta.st_mode & 0o077 == 0, "upload directory is not private");
        Ok(())
    }

    fn write_private_file(dir: &OwnedFd, name: &str, bytes: &[u8]) -> Result<()> {
        let mut file = File::from(
            fs::openat(
                dir,
                name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .context("could not create private upload file")?,
        );
        file.write_all(bytes)
            .context("could not write private upload file")?;
        file.sync_all()
            .context("could not sync private upload file")?;
        Ok(())
    }

    fn regular_file_size(dir: &OwnedFd, name: &str) -> Result<u64> {
        let stat = fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)
            .context("could not inspect private upload file")?;
        ensure!(
            fs::FileType::from_raw_mode(stat.st_mode) == fs::FileType::RegularFile
                && stat.st_nlink == 1
                && stat.st_mode & 0o077 == 0,
            "upload file is not a private regular file"
        );
        u64::try_from(stat.st_size).context("invalid upload file size")
    }

    fn read_private_file(dir: &OwnedFd, name: &str, limit: u64) -> Result<(Vec<u8>, SystemTime)> {
        let size = regular_file_size(dir, name)?;
        ensure!(size <= limit, "upload file exceeds its byte limit");
        let file = File::from(
            fs::openat(
                dir,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                Mode::empty(),
            )
            .context("could not open private upload file")?,
        );
        let meta = file.metadata().context("could not inspect upload file")?;
        ensure!(
            meta.is_file() && meta.nlink() == 1 && meta.mode() & 0o077 == 0 && meta.len() == size,
            "upload file changed before reading"
        );
        let modified = meta
            .modified()
            .context("could not read upload modification time")?;
        let mut bytes = Vec::with_capacity(size as usize);
        file.take(limit + 1)
            .read_to_end(&mut bytes)
            .context("could not read private upload file")?;
        ensure!(
            bytes.len() as u64 == size,
            "upload file changed while reading"
        );
        Ok((bytes, modified))
    }

    fn check_quota(root: &OwnedFd, incoming: u64) -> Result<()> {
        let mut count = 0;
        let mut total = incoming;
        for entry in Dir::read_from(root).context("could not list private uploads")? {
            let entry = entry.context("could not list private uploads")?;
            let name = entry
                .file_name()
                .to_str()
                .context("unexpected entry in upload store")?;
            if name == "." || name == ".." {
                continue;
            }
            let pending = name
                .strip_prefix('.')
                .and_then(|name| name.strip_suffix(".pending"));
            ensure!(
                valid_id(pending.unwrap_or(name)),
                "unexpected entry in upload store"
            );
            count += 1;
            ensure!(count < MAX_UPLOADS, "host upload count limit reached");
            // Count staged entries too, including any left behind by a crash.
            let dir = private_dir(root, name)?;
            let mut files = 0;
            for file in Dir::read_from(&dir).context("could not list private upload files")? {
                let file = file.context("could not list private upload files")?;
                let file = file
                    .file_name()
                    .to_str()
                    .context("unexpected private upload file")?;
                if file == "." || file == ".." {
                    continue;
                }
                files += 1;
                ensure!(files <= 2, "unexpected files in upload store");
                let length = regular_file_size(&dir, file)?;
                if file == META {
                    ensure!(
                        length <= MAX_METADATA,
                        "upload metadata exceeds its byte limit"
                    );
                } else {
                    ensure!(length <= MAX_FILE, "upload file exceeds its byte limit");
                    total += length;
                    ensure!(total <= MAX_TOTAL, "host upload byte limit reached");
                }
            }
        }
        Ok(())
    }

    fn rename(root: &OwnedFd, staged: &str, id: &str) -> Result<()> {
        #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
        fs::renameat_with(root, staged, root, id, fs::RenameFlags::NOREPLACE)
            .context("could not publish private upload")?;
        #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
        {
            // The private directory and caller's publication lock serialize host writers.
            ensure!(
                matches!(
                    fs::statat(root, id, AtFlags::SYMLINK_NOFOLLOW),
                    Err(Errno::NOENT)
                ),
                "upload ID already exists"
            );
            fs::renameat(root, staged, root, id).context("could not publish private upload")?;
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        fs, io,
        os::unix::fs::{PermissionsExt, symlink},
        path::PathBuf,
    };
    use tempfile::TempDir;
    use uuid::Uuid;

    const IMAGE: &[u8] = b"synthetic bytes validated by ingress";
    const OWNER: &str = "owner-hash";

    fn home() -> (TempDir, PathBuf) {
        let temp = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        (temp, root)
    }

    fn store(home: &Path) -> Value {
        publish(home, OWNER, "sample.png", "image/png", IMAGE).unwrap()
    }

    fn path(value: &Value) -> &Path {
        Path::new(value["path"].as_str().unwrap())
    }

    #[test]
    fn publication_survives_fresh_resolution_and_is_private() {
        let (_temp, home) = home();
        let mut saved = store(&home);
        let bytes = serde_json::to_vec(&saved).unwrap();
        saved = serde_json::from_slice(&bytes).unwrap();
        for (path, mode) in [
            (path(&saved).to_path_buf(), 0o600),
            (path(&saved).parent().unwrap().join(".upload.json"), 0o600),
            (path(&saved).parent().unwrap().to_path_buf(), 0o700),
            (home.join("uploads"), 0o700),
        ] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                mode
            );
        }
        assert_eq!(fs::read_dir(home.join("uploads")).unwrap().count(), 1);
        assert_eq!(resolve(&home, OWNER, &saved).unwrap(), IMAGE);
        saved["role"] = "image".into();
        assert_eq!(resolve(&home, OWNER, &saved).unwrap(), IMAGE);
    }

    #[test]
    fn owner_and_every_descriptor_field_must_match() {
        let (_temp, home) = home();
        let saved = store(&home);
        let other = store(&home);
        assert!(resolve(&home, "different-owner", &saved).is_err());
        for (field, value) in [
            ("id", other["id"].clone()),
            ("id", json!("../sample.png")),
            ("path", other["path"].clone()),
            ("path", json!("/outside/sample.png")),
            ("fileName", json!("../sample.png")),
            ("mimeType", json!("image/jpeg")),
            ("size", json!(1)),
            ("type", json!("text")),
            ("role", json!("document")),
            ("extra", json!(true)),
        ] {
            let mut forged = saved.clone();
            forged[field] = value;
            assert!(resolve(&home, OWNER, &forged).is_err(), "{field}");
        }
        assert!(publish(&home, OWNER, "../escape.png", "image/png", IMAGE).is_err());
        assert!(publish(&home, OWNER, ".upload.json", "image/png", IMAGE).is_err());
    }

    #[test]
    fn rejects_altered_bytes_and_metadata() {
        let (_temp, home) = home();
        let saved = store(&home);
        fs::write(path(&saved), vec![b'x'; IMAGE.len()]).unwrap();
        assert!(resolve(&home, OWNER, &saved).is_err());
        fs::write(path(&saved), IMAGE).unwrap();
        fs::write(path(&saved).parent().unwrap().join(".upload.json"), b"{}").unwrap();
        assert!(resolve(&home, OWNER, &saved).is_err());
    }

    #[test]
    fn rejects_symlinks_and_hard_links_at_storage_boundaries() {
        let (_temp, home) = home();
        let saved = store(&home);
        let outside = home.join("outside");
        fs::create_dir(&outside).unwrap();
        let copy = outside.join("copy");
        fs::copy(path(&saved), &copy).unwrap();
        let linked_home = outside.join("linked_home");
        symlink(&home, &linked_home).unwrap();
        assert!(resolve(&linked_home, OWNER, &saved).is_err());
        assert!(publish(&linked_home, OWNER, "sample.png", "image/png", IMAGE).is_err());

        fs::remove_file(path(&saved)).unwrap();
        symlink(&copy, path(&saved)).unwrap();
        assert!(resolve(&home, OWNER, &saved).is_err());
        fs::remove_file(path(&saved)).unwrap();
        fs::hard_link(&copy, path(&saved)).unwrap();
        assert!(resolve(&home, OWNER, &saved).is_err());

        let dir = path(&saved).parent().unwrap();
        let moved = outside.join("moved_upload");
        fs::rename(dir, &moved).unwrap();
        symlink(&moved, dir).unwrap();
        assert!(resolve(&home, OWNER, &saved).is_err());

        fs::rename(home.join("uploads"), outside.join("moved_root")).unwrap();
        symlink(outside.join("moved_root"), home.join("uploads")).unwrap();
        assert!(resolve(&home, OWNER, &saved).is_err());
        assert!(publish(&home, OWNER, "sample.png", "image/png", IMAGE).is_err());
    }

    #[test]
    fn enforces_size_count_and_total_quotas_without_reading_existing_payloads() {
        let (_temp, home) = home();
        assert!(
            publish(
                &home,
                OWNER,
                "large.png",
                "image/png",
                &vec![0; 5 * 1024 * 1024 + 1]
            )
            .is_err()
        );
        let uploads = home.join("uploads");
        private_dir(&uploads);
        // Sparse staged files model an interrupted batch without allocating 255 MiB on disk.
        for _ in 0..51 {
            let staged = uploads.join(format!(".upload_{}.pending", Uuid::new_v4()));
            private_dir(&staged);
            let payload = staged.join("payload.png");
            fs::File::create(&payload)
                .unwrap()
                .set_len(5 * 1024 * 1024)
                .unwrap();
            fs::set_permissions(payload, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let room = 1024 * 1024;
        assert!(publish(&home, OWNER, "full.png", "image/png", &vec![0; room]).is_ok());
        assert!(
            publish(&home, OWNER, "overflow.png", "image/png", IMAGE)
                .unwrap_err()
                .to_string()
                .contains("host upload byte limit")
        );

        for entry in fs::read_dir(&uploads).unwrap() {
            fs::remove_dir_all(entry.unwrap().path()).unwrap();
        }
        for _ in 0..1023 {
            private_dir(&uploads.join(format!(".upload_{}.pending", Uuid::new_v4())));
        }
        assert!(publish(&home, OWNER, "last.png", "image/png", IMAGE).is_ok());
        assert!(
            publish(&home, OWNER, "overflow.png", "image/png", IMAGE)
                .unwrap_err()
                .to_string()
                .contains("host upload count limit")
        );
    }

    #[test]
    fn preview_reports_open_file_metadata_and_stable_revision() {
        let (_temp, home) = home();
        let saved = store(&home);
        let file_path = path(&saved);
        let modified = fs::metadata(file_path).unwrap().modified().unwrap();
        let data = preview(
            &home,
            OWNER,
            file_path.to_str().unwrap(),
            IMAGE.len() as u64,
        )
        .unwrap();
        assert_eq!(data.bytes, IMAGE);
        assert_eq!(data.mime, "image/png");
        assert_eq!(
            chrono::DateTime::parse_from_rfc3339(&data.modified).unwrap(),
            chrono::DateTime::<chrono::Utc>::from(modified)
        );
        assert_eq!(
            data.revision,
            "84aa9d75fbe65a47c04a3bc92644bdada6f88a12390d181f0d9c5f503c4b2384"
        );
        assert!(
            preview(
                &home,
                OWNER,
                file_path.to_str().unwrap(),
                IMAGE.len() as u64 - 1
            )
            .is_err()
        );
        fs::write(file_path, vec![b'x'; IMAGE.len()]).unwrap();
        assert!(preview(&home, OWNER, file_path.to_str().unwrap(), u64::MAX).is_err());
    }

    #[test]
    fn preview_requires_the_exact_saved_path_and_owner() {
        let (_temp, home) = home();
        let saved = store(&home);
        let exact = saved["path"].as_str().unwrap();
        let dir = path(&saved).parent().unwrap().to_str().unwrap();
        assert!(preview(&home, "wrong-owner", exact, u64::MAX).is_err());
        for alternate in [
            format!("{dir}//sample.png"),
            format!("{dir}/./sample.png"),
            format!("{dir}/../{}/sample.png", saved["id"].as_str().unwrap()),
            format!("{dir}/.upload.json"),
            format!("{dir}/elsewhere.png"),
            format!("{exact}/"),
            path(&saved)
                .strip_prefix(&home)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned(),
        ] {
            assert!(preview(&home, OWNER, &alternate, u64::MAX).is_err());
        }
        let private = home.join("private.png");
        fs::write(&private, IMAGE).unwrap();
        assert!(preview(&home, OWNER, private.to_str().unwrap(), u64::MAX).is_err());
        fs::remove_file(exact).unwrap();
        symlink(private, exact).unwrap();
        assert!(preview(&home, OWNER, exact, u64::MAX).is_err());
    }

    fn age(file: &Path, time: SystemTime) {
        fs::OpenOptions::new()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    fn receipt_path(upload: &Value) -> PathBuf {
        path(upload).parent().unwrap().join(".upload.json")
    }

    #[test]
    fn retention_counts_payload_bytes_and_requires_both_timestamps_older() {
        let (_temp, home) = home();
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(100);
        let cutoff = old + std::time::Duration::from_secs(100);
        let expired = store(&home);
        let protected = store(&home);
        let recent_receipt = store(&home);
        let recent_payload = store(&home);
        for upload in [&expired, &protected, &recent_receipt, &recent_payload] {
            age(path(upload), old);
            age(&receipt_path(upload), old);
        }
        age(&receipt_path(&recent_receipt), cutoff);
        age(path(&recent_payload), cutoff);
        let protected_ids = BTreeSet::from([
            protected["id"].as_str().unwrap().into(),
            "../outside".into(),
        ]);
        let read_only = maintain(&home, &protected_ids, cutoff, false).unwrap();
        assert_eq!(
            read_only,
            json!({"totalCount":4,"totalBytes":4*IMAGE.len(),"protectedCount":1,
                "eligibleCount":1,"eligibleBytes":IMAGE.len(),"removedCount":0,"removedBytes":0})
        );
        assert!(path(&expired).exists() && !home.join("upload-prune").exists());
        let pruned = maintain(&home, &protected_ids, cutoff, true).unwrap();
        assert_eq!(pruned["totalCount"], 4);
        assert_eq!(pruned["removedCount"], 1);
        assert_eq!(pruned["removedBytes"], IMAGE.len());
        assert!(!path(&expired).parent().unwrap().exists() && !home.join("upload-prune").exists());
        for upload in [protected, recent_receipt, recent_payload] {
            assert_eq!(resolve(&home, OWNER, &upload).unwrap(), IMAGE);
        }
        assert_eq!(
            maintain(&home, &protected_ids, cutoff, true).unwrap()["removedCount"],
            0
        );
    }

    #[test]
    fn malformed_inventory_preflight_leaves_every_entry_untouched() {
        for issue in [
            "extra",
            "wrong-path",
            "bad-hash",
            "duplicate-field",
            "incomplete",
            "symlink",
            "hardlink",
            "pending",
        ] {
            let (_temp, home) = home();
            let good = store(&home);
            let bad = store(&home);
            let outside = home.join("outside");
            fs::write(&outside, IMAGE).unwrap();
            match issue {
                "extra" => fs::write(path(&bad).with_file_name("unexpected"), b"extra").unwrap(),
                "wrong-path" | "bad-hash" => {
                    let file = receipt_path(&bad);
                    let mut receipt: Value =
                        serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
                    if issue == "wrong-path" {
                        receipt["descriptor"]["path"] = json!(outside.to_str().unwrap());
                    } else {
                        receipt["sha256"] = json!("bad");
                    }
                    fs::write(file, receipt.to_string()).unwrap();
                }
                "duplicate-field" => {
                    let file = receipt_path(&bad);
                    let text = fs::read_to_string(&file)
                        .unwrap()
                        .replace("\"descriptor\":{", "\"descriptor\":{\"size\":1,");
                    fs::write(file, text).unwrap();
                }
                "incomplete" => fs::remove_file(receipt_path(&bad)).unwrap(),
                "symlink" | "hardlink" => {
                    fs::remove_file(path(&bad)).unwrap();
                    if issue == "symlink" {
                        symlink(&outside, path(&bad)).unwrap();
                    } else {
                        fs::set_permissions(&outside, fs::Permissions::from_mode(0o600)).unwrap();
                        fs::hard_link(&outside, path(&bad)).unwrap();
                    }
                }
                "pending" => private_dir(
                    &home
                        .join("uploads")
                        .join(format!(".upload_{}.pending", Uuid::new_v4())),
                ),
                _ => unreachable!(),
            }
            let cutoff = SystemTime::now() + std::time::Duration::from_secs(60);
            assert!(
                maintain(&home, &BTreeSet::new(), cutoff, false).is_err(),
                "{issue}"
            );
            assert!(
                maintain(&home, &BTreeSet::new(), cutoff, true).is_err(),
                "{issue}"
            );
            assert!(
                path(&good).exists() && !home.join("upload-prune").exists(),
                "{issue}"
            );
            assert_eq!(fs::read(outside).unwrap(), IMAGE, "{issue}");
        }
    }

    #[test]
    fn missing_store_is_read_only_and_tombstones_are_not_reaped() {
        let (_temp, home) = home();
        let cutoff = SystemTime::now();
        let protected = BTreeSet::new();
        assert_eq!(
            maintain(&home, &protected, cutoff, true).unwrap()["totalCount"],
            0
        );
        assert!(!home.join("uploads").exists() && !home.join("upload-prune").exists());
        let upload = store(&home);
        let staging = home.join("upload-prune");
        private_dir(&staging);
        let remnant = staging.join("unclassified");
        fs::write(&remnant, b"unknown interrupted prune remnant").unwrap();
        assert!(maintain(&home, &protected, cutoff, true).is_err());
        assert!(path(&upload).exists() && remnant.exists());
    }

    fn private_dir(path: &Path) {
        fs::create_dir(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn refuses_existing_nonprivate_directories() -> io::Result<()> {
        let (_temp, home) = home();
        let uploads = home.join("uploads");
        fs::create_dir(&uploads)?;
        fs::set_permissions(&uploads, fs::Permissions::from_mode(0o755))?;
        assert!(publish(&home, OWNER, "sample.png", "image/png", IMAGE).is_err());
        assert_eq!(fs::read_dir(uploads)?.count(), 0);
        Ok(())
    }
}
