//! File metadata for a download ticket. The ticket does not retain file handles.
//!
//! Linux x86_64 and aarch64 use an O_PATH handle to classify the entry before
//! reopening it for data. Other targets fail closed.
use anyhow::Result;
use std::path::PathBuf;

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub use linux::{inspect, open_transfer};

#[cfg(not(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
pub async fn inspect(
    _roots: &[PathBuf],
    _blocked: &[PathBuf],
    _cwd: &str,
    _path: &str,
) -> Result<Download> {
    anyhow::bail!("Workspace downloads are unavailable on this platform")
}

#[cfg(not(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
pub async fn open_transfer(
    _roots: &[PathBuf],
    _blocked: &[PathBuf],
    _cwd: &str,
    _path: &str,
    _max: u64,
) -> Result<Transfer> {
    anyhow::bail!("Workspace file streaming is unavailable on this platform")
}

/// Checked metadata and a reader positioned at the first byte. Stream at
/// most size bytes, and compare a digest of the delivered bytes to revision.
pub struct Transfer {
    pub file: tokio::fs::File,
    pub size: u64,
    pub mime_type: String,
    pub modified_at: String,
    pub revision: String,
    pub is_text: bool,
    pub file_name: String,
    pub path: String,
}

#[derive(Clone)]
pub struct Download {
    pub path: String,
    pub file_name: String,
    pub mime_type: String,
    pub size: u64,
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    source: linux::Source,
}

impl Download {
    /// Recheck the grant and the inspected file before returning a fresh pinned
    /// reader. The caller should limit the stream to the advertised size; this
    /// guard does not prevent edits to an open file during the response.
    pub async fn reopen(&self, roots: &[PathBuf], blocked: &[PathBuf]) -> Result<tokio::fs::File> {
        #[cfg(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        {
            self.source.reopen(roots, blocked).await
        }
        #[cfg(not(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )))]
        {
            let _ = (roots, blocked);
            anyhow::bail!("Workspace downloads are unavailable on this platform")
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod linux {
    use super::{Download, Transfer};
    use anyhow::{Context, Result, bail, ensure};
    use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
    use cap_std::{
        ambient_authority,
        fs::{Dir, OpenOptions, OpenOptionsExt},
    };
    use chrono::{DateTime, SecondsFormat, Utc};
    use sha2::{Digest, Sha256};
    use std::{
        fs::{File, Metadata},
        io::{ErrorKind, Read, Seek},
        os::{fd::AsRawFd, unix::fs::MetadataExt},
        path::{Component, Path, PathBuf},
    };

    const MAX_COMPONENTS: usize = 128;
    const MIME_SAMPLE: u64 = 8192;
    // Linux UAPI flag for the two architectures gated above. A path-only
    // descriptor can be inspected without invoking a device or FIFO driver.
    const O_PATH: i32 = 0o10000000;

    #[derive(Clone)]
    pub(super) struct Source {
        cwd: PathBuf,
        path: PathBuf,
        stamp: Stamp,
        digest: [u8; 32],
    }

    #[derive(Clone, PartialEq, Eq)]
    struct Stamp {
        directories: Vec<(u64, u64)>,
        file: FileStamp,
    }

    #[derive(Clone, PartialEq, Eq)]
    struct FileStamp {
        device: u64,
        inode: u64,
        size: u64,
        modified: (i64, i64),
        changed: (i64, i64),
    }

    impl FileStamp {
        fn of(meta: &Metadata) -> Result<Self> {
            ensure!(
                meta.is_file() && meta.nlink() == 1,
                "Workspace download requires a regular file without links"
            );
            Ok(Self {
                device: meta.dev(),
                inode: meta.ino(),
                size: meta.size(),
                modified: (meta.mtime(), meta.mtime_nsec()),
                changed: (meta.ctime(), meta.ctime_nsec()),
            })
        }
    }

    impl Source {
        pub(super) async fn reopen(
            &self,
            roots: &[PathBuf],
            blocked: &[PathBuf],
        ) -> Result<tokio::fs::File> {
            authorize(roots, blocked, &self.cwd, &self.path)?;
            let source = self.clone();
            let file = tokio::task::spawn_blocking(move || {
                let (mut file, current) = open(&source.cwd, &source.path)?;
                ensure!(current == source.stamp, "Workspace download file changed");
                ensure!(
                    content_digest(&mut file, &current.file)? == source.digest,
                    "Workspace download contents changed"
                );
                Ok::<_, anyhow::Error>(file)
            })
            .await??;
            Ok(tokio::fs::File::from_std(file))
        }
    }

    pub async fn inspect(
        roots: &[PathBuf],
        blocked: &[PathBuf],
        cwd: &str,
        path: &str,
    ) -> Result<Download> {
        let cwd = canonical_grant(cwd)?;
        let path = crate::relative(path)?;
        ensure!(
            path.components().count() <= MAX_COMPONENTS && !path.as_os_str().is_empty(),
            "Workspace download path is invalid"
        );
        authorize(roots, blocked, &cwd, &path)?;
        tokio::task::spawn_blocking(move || {
            let (mut file, stamp) = open(&cwd, &path)?;
            let digest = content_digest(&mut file, &stamp.file)?;
            let mime_type = mime(&path, &mut file)?;
            ensure!(
                FileStamp::of(&file.metadata()?)? == stamp.file,
                "Workspace download file changed"
            );
            let file_name = path
                .file_name()
                .and_then(|leaf| leaf.to_str())
                .context("Missing download file name")?;
            Ok(Download {
                path: crate::client_path(&path),
                file_name: file_name.into(),
                mime_type: mime_type.into(),
                size: stamp.file.size,
                source: Source {
                    cwd,
                    path,
                    stamp,
                    digest,
                },
            })
        })
        .await?
    }

    pub async fn open_transfer(
        roots: &[PathBuf],
        blocked: &[PathBuf],
        cwd: &str,
        path: &str,
        max: u64,
    ) -> Result<Transfer> {
        let cwd = canonical_grant(cwd)?;
        let path = crate::read_path(&cwd, path)?;
        ensure!(
            path.components().count() <= MAX_COMPONENTS && !path.as_os_str().is_empty(),
            "Workspace transfer path is invalid"
        );
        authorize(roots, blocked, &cwd, &path)?;
        tokio::task::spawn_blocking(move || {
            let (mut file, stamp) = open(&cwd, &path)?;
            ensure!(
                stamp.file.size <= max.min(64 * 1024 * 1024),
                "File is too large to display"
            );
            let (digest, is_text) = transfer_metadata(&mut file, &stamp.file)?;
            let (_, current) = open(&cwd, &path)?;
            ensure!(
                current == stamp,
                "Workspace file changed while preparing the transfer"
            );
            let mime_type = match mime_guess::from_path(&path).first_raw() {
                None | Some("application/octet-stream") if is_text => "text/plain",
                Some(mime) => mime,
                None => "application/octet-stream",
            };
            let (seconds, nanos) = stamp.file.modified;
            let modified_at = DateTime::<Utc>::from_timestamp(seconds, nanos.try_into()?)
                .context("Invalid workspace file timestamp")?
                .to_rfc3339_opts(SecondsFormat::Nanos, true);
            let file_name = path
                .file_name()
                .and_then(|leaf| leaf.to_str())
                .context("Missing workspace transfer file name")?;
            Ok(Transfer {
                file: tokio::fs::File::from_std(file),
                size: stamp.file.size,
                mime_type: mime_type.into(),
                modified_at,
                revision: format!("sha256:{}", base16ct::lower::encode_string(&digest)),
                is_text,
                file_name: file_name.into(),
                path: crate::client_path(&path),
            })
        })
        .await?
    }

    fn transfer_metadata(file: &mut File, expected: &FileStamp) -> Result<([u8; 32], bool)> {
        const CHUNK: usize = 64 * 1024;
        let start = std::time::Instant::now();
        let mut hash = Sha256::new();
        let mut left = expected.size;
        let mut block = [0; CHUNK + 3];
        let mut carry = 0;
        let mut text = true;
        while left > 0 {
            ensure!(
                start.elapsed().as_secs() < 30,
                "Workspace file inspection timed out"
            );
            let n = left.min(CHUNK as u64) as usize;
            let end = carry + n;
            file.read_exact(&mut block[carry..end])?;
            hash.update(&block[carry..end]);
            left -= n as u64;

            if text && !block[..end].contains(&0) {
                carry = match std::str::from_utf8(&block[..end]) {
                    Ok(_) => 0,
                    Err(error) if error.error_len().is_none() => {
                        // Keep only the unfinished character for the next read.
                        let start = error.valid_up_to();
                        block.copy_within(start..end, 0);
                        end - start
                    }
                    Err(_) => {
                        text = false;
                        0
                    }
                };
            } else {
                text = false;
                carry = 0;
            }
        }
        ensure!(
            FileStamp::of(&file.metadata()?)? == *expected,
            "Workspace file changed while preparing the transfer"
        );
        file.rewind()?;
        Ok((hash.finalize().into(), text && carry == 0))
    }

    // A same-size edit can share both timestamps on a coarse filesystem.
    // Bind the grant to all bytes, without caching the file or reading past EOF
    // if another process appends to it during inspection.
    fn content_digest(file: &mut File, expected: &FileStamp) -> Result<[u8; 32]> {
        let mut digest = Sha256::new();
        let mut left = expected.size;
        let mut block = [0; 64 * 1024];
        let start = std::time::Instant::now();
        while left != 0 {
            ensure!(
                start.elapsed().as_secs() < 30,
                "Download inspection timed out"
            );
            let n = left.min(block.len() as u64) as usize;
            file.read_exact(&mut block[..n])?;
            digest.update(&block[..n]);
            left -= n as u64;
        }
        ensure!(
            FileStamp::of(&file.metadata()?)? == *expected,
            "Workspace download file changed"
        );
        file.rewind()?;
        Ok(digest.finalize().into())
    }

    fn canonical_grant(cwd: &str) -> Result<PathBuf> {
        ensure!(
            cwd.len() <= 4096 && !cwd.contains('\0'),
            "Invalid workspace root"
        );
        let mut normalized = PathBuf::from("/");
        let mut components = Path::new(cwd).components();
        ensure!(
            matches!(components.next(), Some(Component::RootDir)),
            "Workspace root must be absolute"
        );
        for (i, component) in components.enumerate() {
            let Component::Normal(component) = component else {
                bail!("Workspace root must be canonical");
            };
            ensure!(i < MAX_COMPONENTS, "Workspace root has too many components");
            ensure!(
                !component
                    .to_str()
                    .is_some_and(pilsner_workspaces::reserved_entry),
                "Workspace root uses reserved metadata"
            );
            normalized.push(component);
        }
        Ok(normalized)
    }

    #[tokio::test]
    async fn equal_timestamps_and_size_do_not_hide_edits_beyond_the_mime_sample() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let roots = std::slice::from_ref(&root);
        let target = root.join("file.bin");
        let mut contents = vec![1; 128 * 1024];
        std::fs::write(&target, &contents)?;
        let mut ticket = inspect(roots, &[], root.to_str().unwrap(), "file.bin").await?;
        *contents.last_mut().unwrap() = 2;
        std::fs::write(&target, &contents)?;
        // Model a low-resolution filesystem deterministically, even on hosts
        // that expose distinct nanosecond timestamps for the two writes.
        ticket.source.stamp.file = FileStamp::of(&target.metadata()?)?;
        assert!(ticket.reopen(roots, &[]).await.is_err());
        Ok(())
    }

    fn authorize(roots: &[PathBuf], blocked: &[PathBuf], cwd: &Path, path: &Path) -> Result<()> {
        ensure!(
            roots.iter().any(|root| root == cwd),
            "Workspace is not authorized"
        );
        crate::permit(cwd, path, blocked)?;
        ensure!(
            !blocked
                .iter()
                .any(|base| base.is_relative() && path.starts_with(base)),
            "Workspace path is restricted"
        );
        Ok(())
    }

    fn open(cwd: &Path, path: &Path) -> Result<(File, Stamp)> {
        let leaf = path
            .file_name()
            .context("Missing workspace download file name")?;
        let parent = path.parent().context("Missing workspace download parent")?;
        let (dir, directories) = open_parent(cwd, parent)?;

        let mut options = OpenOptions::new();
        options
            .read(true)
            .follow(FollowSymlinks::No)
            .custom_flags(O_PATH);
        let pinned = dir.open_with(leaf, &options)?.into_std();
        let stamp = FileStamp::of(&pinned.metadata()?)?;

        // The proc link is generated from our own live descriptor, never an
        // input path. The path-only descriptor prevents a leaf swap from
        // turning this read into an open of a special file.
        let file = File::open(format!("/proc/self/fd/{}", pinned.as_raw_fd()))?;
        ensure!(
            FileStamp::of(&file.metadata()?)? == stamp,
            "Workspace download file changed"
        );
        let (live_parent, live_dirs) = open_parent(cwd, parent)?;
        let live = live_parent.open_with(leaf, &options)?.into_std();
        ensure!(
            live_dirs == directories && FileStamp::of(&live.metadata()?)? == stamp,
            "Workspace download path changed"
        );
        Ok((
            file,
            Stamp {
                directories,
                file: stamp,
            },
        ))
    }

    fn open_parent(cwd: &Path, parent: &Path) -> Result<(Dir, Vec<(u64, u64)>)> {
        let mut dir = Dir::open_ambient_dir("/", ambient_authority())?;
        let mut identities = Vec::new();
        for name in cwd
            .components()
            .filter_map(|part| match part {
                Component::Normal(name) => Some(name),
                _ => None,
            })
            .chain(parent.iter())
        {
            dir = dir
                .open_dir_nofollow(name)
                .context("Workspace download directory is unavailable")?;
            let meta = dir.dir_metadata()?;
            use cap_fs_ext::MetadataExt as _;
            identities.push((meta.dev(), meta.ino()));
        }
        Ok((dir, identities))
    }

    fn mime(path: &Path, file: &mut File) -> Result<&'static str> {
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let mime = match extension.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "svg" => "image/svg+xml",
            "pdf" => "application/pdf",
            "zip" => "application/zip",
            "gz" => "application/gzip",
            "mp3" => "audio/mpeg",
            "mp4" => "video/mp4",
            "woff2" => "font/woff2",
            _ => {
                let mut sample = Vec::new();
                match file.take(MIME_SAMPLE).read_to_end(&mut sample) {
                    Ok(_) => {}
                    Err(e) if e.kind() == ErrorKind::Interrupted => {
                        bail!("Download file changed while reading metadata")
                    }
                    Err(e) => return Err(e.into()),
                }
                let controls = sample
                    .iter()
                    .filter(|&&b| b == 127 || (b < 32 && !matches!(b, 9 | 10 | 13)))
                    .count();
                let invalid_text = sample.contains(&0)
                    || controls * 10 > sample.len() * 3
                    || std::str::from_utf8(&sample).is_err_and(|e| e.error_len().is_some());
                if invalid_text {
                    "application/octet-stream"
                } else if extension == "json" {
                    "application/json"
                } else {
                    "text/plain"
                }
            }
        };
        Ok(mime)
    }
}
