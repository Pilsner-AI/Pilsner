use super::{WorkerError, WorkerProgram};
use std::path::Path;
use tokio::process::Command;

#[cfg(all(
    target_os = "linux",
    target_endian = "little",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod linux;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) use linux::{Filter, install_filter};

pub(super) struct Sandbox {
    pub(super) command: Command,
    #[cfg(all(
        target_os = "linux",
        target_endian = "little",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    _inherited_fds: Vec<std::fs::File>,
    #[cfg(all(
        target_os = "linux",
        target_endian = "little",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    info: std::fs::File,
}

impl Sandbox {
    pub(super) fn was_initialized(&self) -> bool {
        #[cfg(all(
            target_os = "linux",
            target_endian = "little",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        return self
            .info
            .metadata()
            .is_ok_and(|metadata| metadata.len() > 0);
        #[cfg(not(all(
            target_os = "linux",
            target_endian = "little",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )))]
        false
    }

    pub(super) fn new(program: &WorkerProgram, cwd: &Path) -> Result<Self, WorkerError> {
        Self::with_profile(program, cwd, false)
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(super) fn for_native_debug(
        program: &WorkerProgram,
        cwd: &Path,
    ) -> Result<Self, WorkerError> {
        Self::with_profile(program, cwd, true)
    }

    fn with_profile(
        program: &WorkerProgram,
        cwd: &Path,
        native_debug: bool,
    ) -> Result<Self, WorkerError> {
        #[cfg(all(
            target_os = "linux",
            target_endian = "little",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        {
            linux::build(program, cwd, native_debug)
        }
        #[cfg(not(all(
            target_os = "linux",
            target_endian = "little",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )))]
        {
            let _ = (program, cwd, native_debug);
            Err(WorkerError::Sandbox(
                "only little-endian Linux x86-64 and aarch64 are supported".into(),
            ))
        }
    }
}
