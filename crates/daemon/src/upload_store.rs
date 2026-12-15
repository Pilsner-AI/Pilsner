//! Private storage for already-validated prompt images.
use anyhow::Result;
use serde_json::Value;
use std::path::Path;

#[cfg(unix)]
use unix as platform;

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

#[cfg(not(unix))]
mod platform {
    use super::*;

    pub(super) fn publish(_: &Path, _: &str, _: &str, _: &str, _: &[u8]) -> Result<Value> {
        anyhow::bail!("private image uploads are unavailable on this platform")
    }

    pub(super) fn resolve(_: &Path, _: &str, _: &Value) -> Result<Vec<u8>> {
        anyhow::bail!("private image uploads are unavailable on this platform")
    }

    pub(super) fn preview(_: &Path, _: &str, _: &str, _: u64) -> Result<Preview> {
        anyhow::bail!("private image uploads are unavailable on this platform")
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
        time::SystemTime,
    };
    use uuid::Uuid;

    const MAX_FILE: u64 = 5 * 1024 * 1024;
    const MAX_TOTAL: u64 = 256 * 1024 * 1024;
    const MAX_UPLOADS: usize = 1024;
    const MAX_METADATA: u64 = 32 * 1024;
    const META: &str = ".upload.json";

    #[derive(Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    struct Receipt {
        owner: String,
        sha256: String,
        descriptor: Value,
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
        ensure!(
            matches!(
                mime,
                "image/png" | "image/jpeg" | "image/gif" | "image/webp"
            ),
            "unsupported upload MIME type"
        );
        let size = bytes.len() as u64;
        ensure!(
            size > 0 && size <= MAX_FILE,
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
            .context("invalid uploaded image descriptor")?;
        let role_known = match supplied.get("role") {
            Some(role) if role.as_str() == Some("image") => true,
            Some(_) => anyhow::bail!("invalid uploaded image descriptor"),
            None => false,
        };
        ensure!(
            supplied.len() == 6 + usize::from(role_known),
            "invalid uploaded image descriptor"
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
                && expected
                    .iter()
                    .all(|(key, value)| supplied.get(key) == Some(value)),
            "uploaded image metadata does not match"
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
            "uploaded image is unavailable"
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
        ensure!(receipt.owner == owner, "uploaded image is unavailable");
        Ok((dir, receipt))
    }

    fn read_payload(
        home: &Path,
        id: &str,
        dir: &OwnedFd,
        receipt: Receipt,
        limit: u64,
    ) -> Result<Preview> {
        let name = receipt.descriptor["fileName"]
            .as_str()
            .context("invalid upload metadata")?;
        validate_file_name(name)?;
        let path = home.join("uploads").join(id).join(name);
        let mime = receipt.descriptor["mimeType"]
            .as_str()
            .filter(|m| matches!(*m, "image/png" | "image/jpeg" | "image/gif" | "image/webp"))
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
            .filter(|s| *s > 0 && *s <= MAX_FILE)
            .context("invalid upload metadata")?;
        ensure!(size <= limit, "upload file exceeds its byte limit");
        let (bytes, modified) = read_private_file(dir, name, size)?;
        let revision = digest(&bytes);
        ensure!(
            bytes.len() as u64 == size && revision == receipt.sha256,
            "uploaded image integrity check failed"
        );
        let modified: DateTime<Utc> = modified.into();
        Ok(Preview {
            bytes,
            mime: mime.to_owned(),
            modified: modified.to_rfc3339_opts(SecondsFormat::AutoSi, true),
            revision,
        })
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
