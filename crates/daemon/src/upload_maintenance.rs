//! Offline upload inventory. Never use a client-provided list of live references.
use anyhow::Result;
use serde_json::Value;
use std::path::Path;

#[cfg(not(unix))]
pub fn maintain_uploads(_: &Path, _: u32, _: bool) -> Result<Value> {
    anyhow::bail!("Local upload maintenance is unavailable on this platform.")
}

#[cfg(unix)]
pub fn maintain_uploads(home: &Path, days: u32, prune: bool) -> Result<Value> {
    use crate::{config_home::Home, upload_store};
    use anyhow::{Context, ensure};
    use pilsner_storage::Store;
    use serde_json::json;
    use std::{
        fs,
        os::unix::fs::MetadataExt,
        time::{Duration, SystemTime},
    };

    ensure!(
        (1..=36500).contains(&days),
        "Invalid upload retention period."
    );
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(u64::from(days) * 86400))
        .context("Invalid upload retention cutoff.")?;
    let selected = Home::open(home)
        .ok()
        .flatten()
        .context("Select an existing private Pilsner home.")?;
    let _lock = selected
        .maintenance_lock()
        .context("Stop the local daemon and check its private home before inspecting uploads.")?;
    let refs = (|| -> Result<_> {
        let data = home.join("data");
        let backups = home.join("backups");
        for path in [&data, &backups] {
            let meta = path.symlink_metadata()?;
            ensure!(
                meta.is_dir() && meta.mode() & 0o077 == 0,
                "unsafe host directory"
            );
        }
        let mut protected = Store::protected_upload_ids(&data.join("pilsner.db"))?;
        let mut count = 0;
        for entry in fs::read_dir(&backups)? {
            count += 1;
            ensure!(count <= 256, "too many snapshots");
            let path = entry?.path();
            let meta = path.symlink_metadata()?;
            ensure!(
                meta.is_file()
                    && meta.nlink() == 1
                    && path.extension().is_some_and(|ext| ext == "db"),
                "unexpected backup entry"
            );
            protected.extend(Store::protected_upload_ids(&path)?);
            ensure!(protected.len() <= 65536, "too many historical references");
        }
        Ok((protected, count))
    })()
    .context(
        "Could not verify the host database and all local backups. No uploads were removed.",
    )?;
    let (protected, backup_count) = refs;
    let mut report = upload_store::maintain(home, &protected, cutoff, prune).context(
        "Upload maintenance could not finish. Check the private upload store before retrying.",
    )?;
    report["dryRun"] = json!(!prune);
    report["olderThanDays"] = json!(days);
    report["backupsChecked"] = json!(backup_count);
    Ok(report)
}
