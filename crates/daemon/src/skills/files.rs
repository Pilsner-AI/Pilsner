//! Filesystem boundary for embedded skills. Selection and recovery are owned by the caller.
use anyhow::Result;
use std::{collections::BTreeSet, path::Path};

#[derive(Default)]
pub(super) struct Inventory {
    pub installed: BTreeSet<String>,
    pub missing: BTreeSet<String>,
    pub changed: BTreeSet<String>,
    pub blocked: BTreeSet<String>,
    pub preserved: BTreeSet<String>,
}

#[cfg(target_os = "linux")]
mod linux;

pub(super) fn inspect(user_home: &Path, owner: &str, bundle: &[(&str, &str)]) -> Result<Inventory> {
    #[cfg(target_os = "linux")]
    return linux::inspect(user_home, owner, bundle);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (user_home, owner, bundle);
        anyhow::bail!("Managed skill files are unsupported on this platform")
    }
}

pub(super) fn apply(
    user_home: &Path,
    owner: &str,
    bundle: &[(&str, &str)],
    writes: &BTreeSet<String>,
    removals: &BTreeSet<String>,
    authorize: impl Fn() -> Result<()>,
) -> Result<()> {
    #[cfg(target_os = "linux")]
    return linux::apply(user_home, owner, bundle, writes, removals, authorize);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (user_home, owner, bundle, writes, removals, authorize);
        anyhow::bail!("Managed skill files are unsupported on this platform")
    }
}
