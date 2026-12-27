//! Prepare a directory creation for host authorization, then create one child
//! relative to the retained parent capability.
use cap_fs_ext::{DirExt, MetadataExt};
#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
pub mod checkout;
use cap_std::{
    ambient_authority,
    fs::{Dir, Metadata},
};
use std::{
    fmt, io,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectoryError {
    InvalidName,
    ParentDirectoryNotFound,
    DirectoryExists,
    PermissionDenied,
    FilesystemError,
}

impl DirectoryError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidName => "invalid_name",
            Self::ParentDirectoryNotFound => "parent_directory_not_found",
            Self::DirectoryExists => "directory_exists",
            Self::PermissionDenied => "permission_denied",
            Self::FilesystemError => "filesystem_error",
        }
    }

    fn from_io(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Self::ParentDirectoryNotFound,
            io::ErrorKind::AlreadyExists => Self::DirectoryExists,
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                Self::PermissionDenied
            }
            _ => Self::FilesystemError,
        }
    }
}

impl fmt::Display for DirectoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidName => "Use one directory name without path separators.",
            Self::ParentDirectoryNotFound => {
                "The selected parent directory is missing or has changed."
            }
            Self::DirectoryExists => "An entry with that directory name already exists.",
            Self::PermissionDenied => "The selected directory cannot be accessed or written.",
            Self::FilesystemError => "Could not create the project directory.",
        })
    }
}
impl std::error::Error for DirectoryError {}

type Result<T> = std::result::Result<T, DirectoryError>;

#[derive(Debug)]
pub struct PreparedDirectory {
    parent: PathBuf,
    directory: PathBuf,
    name: String,
    capability: Dir,
    identity: (u64, u64),
}

#[derive(Debug)]
pub struct CreatedDirectory {
    path: PathBuf,
    handle: Dir,
}

impl CreatedDirectory {
    /// Keep the child inode pinned until the host publishes the registration.
    pub fn verify(&self) -> Result<()> {
        let (_, current) = open_parent(&self.path)?;
        let stamp = |dir: &Dir| {
            dir.dir_metadata()
                .map(|meta| identity(&meta))
                .map_err(DirectoryError::from_io)
        };
        if stamp(&current)? != stamp(&self.handle)? {
            return Err(DirectoryError::FilesystemError);
        }
        Ok(())
    }
}

impl PreparedDirectory {
    pub fn parent_path(&self) -> &Path {
        &self.parent
    }

    pub fn directory_path(&self) -> &Path {
        &self.directory
    }

    /// Create one missing child; never replace any existing entry.
    pub fn create(&self) -> Result<CreatedDirectory> {
        self.check_parent()?;
        // Using the retained descriptor prevents a rename after the check
        // from redirecting the operation into a replacement directory.
        self.capability
            .create_dir(&self.name)
            .map_err(DirectoryError::from_io)?;
        let handle = self
            .capability
            .open_dir_nofollow(&self.name)
            .map_err(DirectoryError::from_io)?;
        self.check_parent()?;
        Ok(CreatedDirectory {
            path: self.directory.clone(),
            handle,
        })
    }

    fn check_parent(&self) -> Result<()> {
        let (_, parent) = open_parent(&self.parent)?;
        let identity = identity(&parent.dir_metadata().map_err(DirectoryError::from_io)?);
        if identity == self.identity {
            Ok(())
        } else {
            Err(DirectoryError::ParentDirectoryNotFound)
        }
    }
}

/// Open an existing absolute parent without following links. The returned
/// paths can be checked by the host before doing any filesystem mutation.
pub fn prepare(parent: &Path, name: &str) -> Result<PreparedDirectory> {
    validate_name(name)?;
    let (parent, capability) = open_parent(parent)?;
    let identity = identity(&capability.dir_metadata().map_err(DirectoryError::from_io)?);
    Ok(PreparedDirectory {
        directory: parent.join(name),
        parent,
        name: name.to_owned(),
        capability,
        identity,
    })
}

fn identity(meta: &Metadata) -> (u64, u64) {
    (MetadataExt::dev(meta), MetadataExt::ino(meta))
}

fn validate_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 255
        || name != name.trim()
        || matches!(name, "." | "..")
        || name.trim_end_matches('.').eq_ignore_ascii_case(".git")
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
        || !matches!(Path::new(name).components().next(), Some(Component::Normal(part)) if part == name)
    {
        return Err(DirectoryError::InvalidName);
    }
    #[cfg(windows)]
    {
        let stem = name
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if name.ends_with('.')
            || name.contains(['<', '>', '"', '|', '?', '*'])
            || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ["COM", "LPT"].iter().any(|prefix| {
                stem.strip_prefix(prefix).is_some_and(|tail| {
                    matches!(tail, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
                })
            })
        {
            return Err(DirectoryError::InvalidName);
        }
    }
    Ok(())
}

fn open_parent(path: &Path) -> Result<(PathBuf, Dir)> {
    walk_parent(path, false)
}

fn walk_parent(path: &Path, create: bool) -> Result<(PathBuf, Dir)> {
    if !path.is_absolute() {
        return Err(DirectoryError::ParentDirectoryNotFound);
    }
    let mut canonical = PathBuf::new();
    let mut dir: Option<Dir> = None;
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir if dir.is_none() => canonical.push(part),
            Component::CurDir => (),
            Component::Normal(name) => {
                let base = match dir.take() {
                    Some(parent) => parent,
                    None => Dir::open_ambient_dir(&canonical, ambient_authority())
                        .map_err(DirectoryError::from_io)?,
                };
                // A link is not an eligible parent; a failed traversal never
                // consults the symlink destination.
                let mut child = base.open_dir_nofollow(name);
                if create
                    && child
                        .as_ref()
                        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                {
                    match base.create_dir(name) {
                        Ok(()) => {}
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(e) => return Err(DirectoryError::from_io(e)),
                    }
                    child = base.open_dir_nofollow(name);
                }
                dir = Some(child.map_err(|error| {
                    if base
                        .symlink_metadata(name)
                        .is_ok_and(|entry| entry.is_symlink())
                    {
                        DirectoryError::ParentDirectoryNotFound
                    } else {
                        DirectoryError::from_io(error)
                    }
                })?);
                canonical.push(name);
            }
            _ => return Err(DirectoryError::ParentDirectoryNotFound),
        }
    }
    let dir = match dir {
        Some(dir) => dir,
        None => Dir::open_ambient_dir(&canonical, ambient_authority())
            .map_err(DirectoryError::from_io)?,
    };
    Ok((canonical, dir))
}

mod search;
pub use search::suggest;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn one_child_is_prepared_without_writes_then_created_without_replacement() -> anyhow::Result<()>
    {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let request = prepare(&root.join("."), "my project")?;
        assert_eq!(request.parent_path(), root);
        assert_eq!(request.directory_path(), root.join("my project"));
        assert!(!request.directory_path().exists());
        request.create()?;
        fs::write(request.directory_path().join("marker"), "preserved")?;
        assert_eq!(
            request.create().unwrap_err(),
            DirectoryError::DirectoryExists
        );
        assert_eq!(
            fs::read_to_string(request.directory_path().join("marker"))?,
            "preserved"
        );
        Ok(())
    }

    #[test]
    fn invalid_names_and_absent_or_nondirectory_parents_do_not_create_anything()
    -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        for name in [
            "",
            " ",
            " leading",
            "trailing ",
            ".",
            "..",
            "nested/name",
            "nested\\name",
            "/absolute",
            "C:drive",
            "C:\\absolute",
            "a\0b",
            ".git",
            "a\nb",
        ] {
            assert_eq!(
                prepare(&root, name).unwrap_err(),
                DirectoryError::InvalidName,
                "{name:?}"
            );
        }
        for parent in [PathBuf::new(), root.join("missing"), root.join("../wrong")] {
            assert_eq!(
                prepare(&parent, "project").unwrap_err(),
                DirectoryError::ParentDirectoryNotFound
            );
        }
        let file = root.join("file");
        fs::write(&file, b"")?;
        assert_eq!(
            prepare(&file, "project").unwrap_err(),
            DirectoryError::ParentDirectoryNotFound
        );
        assert_eq!(fs::read_dir(&root)?.count(), 1);
        Ok(())
    }

    #[test]
    fn replacing_the_parent_between_preparation_and_creation_is_refused() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let parent = root.join("parent");
        let previous = root.join("previous");
        fs::create_dir(&parent)?;
        let request = prepare(&parent, "project")?;
        fs::rename(&parent, &previous)?;
        fs::create_dir(&parent)?;
        assert_eq!(
            request.create().unwrap_err(),
            DirectoryError::ParentDirectoryNotFound
        );
        assert!(!parent.join("project").exists() && !previous.join("project").exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_ancestors_and_child_collisions_are_not_followed() -> anyhow::Result<()> {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let outside = root.join("other");
        let parent = root.join("parent");
        fs::create_dir(&outside)?;
        fs::create_dir(&parent)?;
        let request = prepare(&parent, "project")?;
        symlink(outside.join("missing"), request.directory_path())?;
        assert_eq!(
            request.create().unwrap_err(),
            DirectoryError::DirectoryExists
        );
        fs::remove_file(request.directory_path())?;
        fs::remove_dir(&parent)?;
        symlink(&outside, &parent)?;
        assert_eq!(
            prepare(&parent, "project").unwrap_err(),
            DirectoryError::ParentDirectoryNotFound
        );
        assert_eq!(
            request.create().unwrap_err(),
            DirectoryError::ParentDirectoryNotFound
        );
        assert_eq!(fs::read_dir(outside)?.count(), 0);
        Ok(())
    }

    #[test]
    fn publication_rejects_a_different_child_at_the_same_path() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let request = prepare(&root, "project")?;
        let child = request.create()?;
        child.verify()?;
        fs::rename(request.directory_path(), root.join("moved"))?;
        fs::create_dir(request.directory_path())?;
        assert_eq!(child.verify(), Err(DirectoryError::FilesystemError));
        Ok(())
    }
}
