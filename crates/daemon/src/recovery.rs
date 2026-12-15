use super::*;
use std::path::Path;

/// Local filesystem authority only; no remote RPC can choose a destination.
pub fn backup_database(home: &Path) -> Result<Value> {
    let source = home.join("data/pilsner.db");
    ensure!(source.try_exists()?, "no host database to back up");
    init_home(home)?;
    let path = home
        .join("backups")
        .join(format!("{}.db", pilsner_domain::id("snapshot")));
    let server = Store::copy_host(&source, &path)?;
    Ok(json!({"serverId":server, "path":path}))
}

pub fn restore_database(home: &Path, source: &Path) -> Result<Value> {
    init_home(home)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("runtime/host.lock"))?;
    lock.try_lock_exclusive()
        .context("another daemon is using this home")?;
    let data = home.join("data");
    ensure!(
        fs::read_dir(&data)?.next().is_none(),
        "restore requires an empty data directory"
    );
    let path = data.join("pilsner.db");
    let server = Store::copy_host(source, &path)?;
    Ok(json!({"serverId":server, "path":path}))
}
