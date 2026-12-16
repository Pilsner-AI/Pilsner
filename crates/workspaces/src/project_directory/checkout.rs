//! Stage a clone beside the checkout. Keep both directory handles until publication.
use super::{
    CreatedDirectory, DirectoryError, PreparedDirectory, identity, validate_name, walk_parent,
};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use rustix::{
    fs::{self, Mode, RenameFlags},
    io::Errno,
    process::{self, Pid, Signal},
};
use std::{io, path::Path, process::Stdio, time::Duration};
use tokio::process::Command;

pub struct Stage {
    target: PreparedDirectory,
    leaf: String,
    handle: Option<Dir>,
}

impl Stage {
    pub fn new(parent: &Path, name: &str) -> Result<Self, DirectoryError> {
        validate_name(name)?;
        let (parent, capability) = walk_parent(parent, true)?;
        let target = PreparedDirectory {
            identity: identity(&capability.dir_metadata().map_err(DirectoryError::from_io)?),
            directory: parent.join(name),
            parent,
            name: name.to_owned(),
            capability,
        };
        match target.capability.symlink_metadata(name) {
            Ok(_) => return Err(DirectoryError::DirectoryExists),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(DirectoryError::from_io(e)),
        }
        let leaf = format!(".pilsner-clone-{}", uuid::Uuid::new_v4());
        fs::mkdirat(&target.capability, leaf.as_str(), Mode::RWXU)
            .map_err(|e| DirectoryError::from_io(e.into()))?;
        let handle = target
            .capability
            .open_dir_nofollow(&leaf)
            .map_err(DirectoryError::from_io)?;
        let stage = Self {
            target,
            leaf,
            handle: Some(handle),
        };
        stage.target.check_parent()?;
        Ok(stage)
    }

    fn check_stage(&self) -> Result<(), DirectoryError> {
        self.target.check_parent()?;
        let entry = self
            .target
            .capability
            .symlink_metadata(&self.leaf)
            .map_err(DirectoryError::from_io)?;
        let pinned = self
            .handle
            .as_ref()
            .expect("unpublished stage")
            .dir_metadata()
            .map_err(DirectoryError::from_io)?;
        if !entry.is_dir() || identity(&entry) != identity(&pinned) {
            return Err(DirectoryError::FilesystemError);
        }
        Ok(())
    }

    pub async fn clone_git(
        &self,
        url: &str,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) -> Result<(), &'static str> {
        let failed = "clone_failed";
        let directory = self
            .handle
            .as_ref()
            .expect("unpublished stage")
            .try_clone()
            .map_err(|_| failed)?;
        let mut git = Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                git.env_remove(key);
            }
        }
        git.args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "submodule.recurse=false",
            "-c",
            "http.followRedirects=false",
            "-c",
            "core.sshCommand=ssh -oBatchMode=yes",
            "-c",
            "credential.interactive=false",
            "-c",
            "core.askPass=",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "clone",
            "--",
            url,
            ".",
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env(
            "GIT_ALLOW_PROTOCOL",
            if url.starts_with("https://") {
                "https"
            } else {
                "ssh"
            },
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .process_group(0);
        // SAFETY: fchdir is async-signal-safe and the closure owns the directory
        // descriptor. No path lookup, allocation or locking after fork.
        unsafe {
            git.pre_exec(move || process::fchdir(&directory).map_err(io::Error::from));
        }
        if *stop.borrow() {
            return Err("clone_interrupted");
        }
        let mut child = git.spawn().map_err(|_| failed)?;
        let reason = tokio::select! {
            _ = stop.wait_for(|stopping| *stopping) => "clone_interrupted",
            _ = tokio::time::sleep(Duration::from_secs(300)) => "clone_timeout",
            result = child.wait() => match result {
                Ok(status) if status.success() => return Ok(()),
                Ok(_) => return Err(failed),
                Err(_) => failed,
            }
        };
        if let Some(pid) = child.id().and_then(|id| Pid::from_raw(id as i32)) {
            let _ = process::kill_process_group(pid, Signal::KILL);
        }
        let _ = child.kill().await;
        Err(reason)
    }

    pub fn publish(mut self) -> Result<CreatedDirectory, DirectoryError> {
        self.check_stage()?;
        let dir = self.handle.as_ref().expect("unpublished stage");
        let metadata = dir
            .open_dir_nofollow(".git")
            .map_err(DirectoryError::from_io)?;
        for file in ["HEAD", "config"] {
            if !metadata.symlink_metadata(file).is_ok_and(|m| m.is_file()) {
                return Err(DirectoryError::FilesystemError);
            }
        }
        let parent = &self.target.capability;
        fs::renameat_with(
            parent,
            self.leaf.as_str(),
            parent,
            self.target.name.as_str(),
            RenameFlags::NOREPLACE,
        )
        .map_err(|err| match err {
            Errno::EXIST | Errno::NOTEMPTY => DirectoryError::DirectoryExists,
            _ => DirectoryError::from_io(err.into()),
        })?;
        let checkout = CreatedDirectory {
            handle: self.handle.take().expect("unpublished stage"),
            path: self.target.directory.clone(),
        };
        checkout.verify()?;
        Ok(checkout)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if self.handle.is_some()
            && self.check_stage().is_ok()
            && let Some(dir) = self.handle.take()
        {
            let _ = dir.remove_open_dir_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_missing_parents_without_following_links() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let parent = temp.path().canonicalize()?;
        let nested = parent.join("one/two");
        let stage = Stage::new(&nested, "checkout")?;
        assert!(nested.join(&stage.leaf).is_dir());
        drop(stage);
        assert_eq!(std::fs::read_dir(&nested)?.count(), 0);
        std::os::unix::fs::symlink(&nested, parent.join("shortcut"))?;
        assert!(Stage::new(&parent.join("shortcut/missing"), "checkout").is_err());
        assert!(!nested.join("missing").exists());
        Ok(())
    }

    #[test]
    fn late_destination_is_never_replaced() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let parent = temp.path().canonicalize()?;
        let stage = Stage::new(&parent, "example")?;
        let scratch = parent.join(&stage.leaf);
        std::fs::create_dir(scratch.join(".git"))?;
        for name in ["HEAD", "config"] {
            std::fs::write(scratch.join(".git").join(name), "fixture")?;
        }
        let destination = parent.join("example");
        std::fs::create_dir(&destination)?;
        assert_eq!(
            stage.publish().unwrap_err(),
            DirectoryError::DirectoryExists
        );
        assert!(!scratch.exists());
        assert_eq!(std::fs::read_dir(&destination)?.count(), 0);
        Ok(())
    }
}
