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
    let mut missing = Missing::default();
    let server = Store::copy_host_checked(source, &path, |store| {
        missing = check_worktrees(home, store)?;
        startup_recovery::revoke_after_restore(home, &store.server_id()?)
    })?;
    let mut restored = json!({"serverId":server, "path":path});
    if missing.count != 0 {
        restored["missingManagedWorktrees"] = json!(missing.ids);
        restored["missingManagedWorktreeCount"] = json!(missing.count);
    }
    Ok(restored)
}

const MAX_LINK: u64 = 4096;

#[derive(Default)]
pub(super) struct Missing {
    pub count: usize,
    pub ids: Vec<String>,
}

/// A relocated registration is actionable even if the old checkout still exists.
/// Never follow its path outside the destination home.
pub(super) fn check_worktrees(home: &Path, store: &Store) -> Result<Missing> {
    let home = home.canonicalize()?;
    let mut missing = Missing::default();
    store.visit_managed_worktrees(|worktree, project| {
        if !wire::managed::is_managed(&home, &worktree) {
            return Err(anyhow::Error::new(crate::operational_log::RecoveryFault::OutsideHome))
                .with_context(|| format!(
                    "managed worktree {} is registered outside this home at {}; restore at the original paths (see docs/recovery.md)",
                    worktree.id, worktree.cwd,
                ));
        }
        if crate::workspace_actions::retirement::check_recovery(&home, &worktree, Path::new(&project))? {
            return Ok(());
        }
        match check_checkout(&home, Path::new(&worktree.cwd), Path::new(&project)) {
            Ok(Checkout::Present(_)) => {}
            Ok(Checkout::Missing) => {
                missing.count += 1;
                if missing.ids.len() < 128 {
                    missing.ids.push(worktree.id);
                }
            }
            Err(error) => {
                return Err(error.context(crate::operational_log::RecoveryFault::ConflictingIdentity).context(format!(
                    "managed worktree {} has conflicting Git identity at {}; check the restored paths (see docs/recovery.md)",
                    worktree.id, worktree.cwd,
                )));
            }
        }
        Ok(())
    })?;
    Ok(missing)
}

enum Checkout {
    Present(std::path::PathBuf),
    Missing,
}

pub(super) fn verify_managed_checkout(
    home: &Path,
    checkout: &Path,
    project: &Path,
) -> Result<std::path::PathBuf> {
    match check_checkout(home, checkout, project)? {
        Checkout::Present(admin) => Ok(admin),
        Checkout::Missing => anyhow::bail!("managed checkout is unavailable"),
    }
}

fn check_checkout(home: &Path, checkout: &Path, project: &Path) -> Result<Checkout> {
    let Some(meta) = metadata(checkout)? else {
        return Ok(Checkout::Missing);
    };
    ensure!(
        meta.is_dir() && checkout.canonicalize()? == checkout && checkout.starts_with(home),
        "managed checkout is redirected or is not a directory"
    );

    let project_meta = metadata(project)?;
    let gitfile = checkout.join(".git");
    let worktree_git = link(&gitfile, Some("gitdir: "))?;
    ensure!(
        !worktree_git.starts_with(home),
        "managed checkout points to Git administration inside the private home"
    );
    if project_meta.is_none() || metadata(&worktree_git)?.is_none() {
        return Ok(Checkout::Missing);
    }
    ensure!(
        project_meta.is_some_and(|m| m.is_dir()) && worktree_git.is_dir(),
        "invalid repository or worktree Git directory"
    );

    let admin = worktree_git.canonicalize()?;
    let worktree_common = link(&admin.join("commondir"), None)?.canonicalize()?;
    let project_common = common_dir(project)?;
    ensure!(
        worktree_common == project_common
            && admin.parent() == Some(worktree_common.join("worktrees").as_path()),
        "managed checkout belongs to a different Git repository"
    );
    let backlink = link(&admin.join("gitdir"), None)?;
    ensure!(
        backlink.canonicalize().ok().as_deref() == Some(gitfile.as_path()),
        "Git administration points to a different checkout"
    );
    Ok(Checkout::Present(admin))
}

fn common_dir(project: &Path) -> Result<std::path::PathBuf> {
    let entry = project.join(".git");
    let meta = entry.symlink_metadata()?;
    let gitdir = if meta.is_dir() {
        entry.canonicalize()?
    } else {
        link(&entry, Some("gitdir: "))?.canonicalize()?
    };
    let commondir = gitdir.join("commondir");
    Ok(if metadata(&commondir)?.is_some() {
        link(&commondir, None)?.canonicalize()?
    } else {
        gitdir
    })
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    match path.symlink_metadata() {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn link(path: &Path, prefix: Option<&str>) -> Result<std::path::PathBuf> {
    use std::io::Read;
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_LINK,
        "invalid worktree link file"
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_LINK + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_LINK,
        "worktree link file is too long"
    );
    let value = std::str::from_utf8(&bytes)?.trim_end_matches(['\r', '\n']);
    let value = match prefix {
        Some(prefix) => value.strip_prefix(prefix).context("invalid Git link")?,
        None => value,
    };
    ensure!(
        !value.is_empty() && !value.chars().any(char::is_control),
        "invalid Git link path"
    );
    let target = Path::new(value);
    if target.is_absolute() {
        Ok(target.to_owned())
    } else {
        Ok(path
            .parent()
            .context("invalid Git link location")?
            .join(target))
    }
}
