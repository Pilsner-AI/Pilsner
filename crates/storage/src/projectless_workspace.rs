//! Directory workspace records with no project registration.
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::File;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectlessWorkspace {
    pub id: String,
    pub cwd: String,
    pub name: String,
    pub archived: bool,
    pub archived_at: Option<String>,
}

const COLUMNS: &str = "id,cwd,name,archived,archived_at";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DirectoryIdentity {
    device: u64,
    inode: u64,
    created: Option<std::time::SystemTime>,
}

fn directory_identity(metadata: &std::fs::Metadata) -> Result<DirectoryIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(metadata.is_dir(), "workspace path is not a directory");
        Ok(DirectoryIdentity {
            device: metadata.dev(),
            inode: metadata.ino(),
            created: metadata.created().ok(),
        })
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        anyhow::bail!("directory identity is not supported on this host")
    }
}

fn record(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectlessWorkspace> {
    Ok(ProjectlessWorkspace {
        id: row.get(0)?,
        cwd: row.get(1)?,
        name: row.get(2)?,
        archived: row.get(3)?,
        archived_at: row.get(4)?,
    })
}

fn confirmed_directory(path: &Path) -> Result<(&str, File, DirectoryIdentity)> {
    let cwd = path.to_str().context("directory path is not UTF-8")?;
    ensure!(
        path.is_absolute()
            && path.parent().is_some()
            && cwd.len() <= 8192
            && !cwd.chars().any(char::is_control)
            && path.canonicalize()?.as_os_str() == path.as_os_str(),
        "directory must match a canonical folder path"
    );
    #[cfg(unix)]
    let opened = {
        use rustix::fs::{Mode, OFlags, open, openat};
        // Bind each component as a directory. A substituted symlink or FIFO must not
        // redirect the read or block the database writer between stat and open.
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut fd = open("/", flags, Mode::empty())?;
        for component in path.components() {
            if let std::path::Component::Normal(name) = component {
                fd = openat(&fd, name, flags, Mode::empty())?;
            }
        }
        File::from(fd)
    };
    #[cfg(not(unix))]
    let opened = File::open(path).context("workspace directory is not readable")?;
    let identity = directory_identity(&opened.metadata()?)?;
    ensure!(
        path.canonicalize()?.as_os_str() == path.as_os_str()
            && directory_identity(&path.symlink_metadata()?)? == identity,
        "workspace directory changed while opening"
    );
    for ancestor in path.ancestors() {
        match ancestor.join(".git").symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => anyhow::bail!("projectless directory must be outside a Git checkout"),
            Err(error) => {
                return Err(error).context("could not check the directory's Git boundary");
            }
        }
    }
    Ok((cwd, opened, identity))
}

impl Store {
    /// The caller supplies a previously authorized, exact directory on this host.
    /// Recording the folder does not register a project or confer trust.
    pub fn create_projectless_workspace(
        &mut self,
        key: &str,
        path: &Path,
        title: Option<&str>,
    ) -> Result<ProjectlessWorkspace> {
        let (cwd, _opened, directory) = confirmed_directory(path)?;
        let name = normalized_title(&json!(title))?.unwrap_or_else(|| {
            path.file_name()
                .and_then(|name| name.to_str())
                .expect("confirmed UTF-8 non-root path")
                .to_owned()
        });
        let tx = self.0.transaction()?;
        let identity = CreationIdentity {
            key,
            requested: None,
        };
        let (id, new) = creation_receipt(
            &tx,
            "projectless_workspace",
            identity,
            &json!({ "cwd": cwd, "name": name, "identity": directory }),
            "ws",
        )?;
        if new {
            require_projectless_boundary(&tx, path, None)?;
            let count: i64 = tx.query_row(
                "SELECT count(*) FROM workspaces WHERE project_id IS NULL",
                [],
                |row| row.get(0),
            )?;
            ensure!(count < 256, "folder workspace capacity reached");
            tx.execute(
                INSERT_WORKSPACE,
                params![
                    id,
                    Option::<&str>::None,
                    name,
                    cwd,
                    "directory",
                    false,
                    json!({"projectlessIdentity": directory}).to_string()
                ],
            )?;
            tx.execute(
                "UPDATE operations SET phase='created' WHERE kind='projectless_workspace' AND key=?1",
                [key],
            )?;
        }
        tx.commit()?;
        self.projectless_workspace(&id)
    }

    pub fn projectless_workspace(&self, id: &str) -> Result<ProjectlessWorkspace> {
        let query = format!("SELECT {COLUMNS} FROM workspaces WHERE id=?1 AND project_id IS NULL");
        self.0
            .query_row(&query, [id], record)
            .context("projectless workspace not found")
    }

    pub fn projectless_workspaces(&self, archived: bool) -> Result<Vec<ProjectlessWorkspace>> {
        let query = format!(
            "SELECT {COLUMNS} FROM workspaces WHERE project_id IS NULL
            AND archived=?1 ORDER BY name,id LIMIT 256"
        );
        let mut statement = self.0.prepare(&query)?;
        Ok(statement
            .query_map([archived], record)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Validate the same directory descriptor the caller will use to read files.
    pub fn open_projectless_directory(&self, workspace: &ProjectlessWorkspace) -> Result<File> {
        let saved: String = self.0.query_row(
            "SELECT json_extract(metadata,'$.projectlessIdentity') FROM workspaces
             WHERE id=?1 AND project_id IS NULL AND cwd=?2",
            params![workspace.id, workspace.cwd],
            |row| row.get(0),
        )?;
        let saved: DirectoryIdentity = serde_json::from_str(&saved)?;
        let path = Path::new(&workspace.cwd);
        require_projectless_boundary(&self.0, path, Some(&workspace.id))?;
        let (_, directory, identity) = confirmed_directory(path)?;
        ensure!(identity == saved, "workspace directory was replaced");
        Ok(directory)
    }

    pub fn rename_projectless_workspace(
        &mut self,
        id: &str,
        title: &str,
    ) -> Result<ProjectlessWorkspace> {
        let name = normalized_title(&json!(title))?.context("workspace title is required")?;
        let query = format!(
            "UPDATE workspaces SET name=?2,metadata=json_set(metadata,'$.title',?2,
               '$.updatedAt',strftime('%Y-%m-%dT%H:%M:%fZ','now'))
             WHERE id=?1 AND project_id IS NULL AND archived=0 RETURNING {COLUMNS}"
        );
        self.0
            .query_row(&query, params![id, name], record)
            .context("active projectless workspace not found")
    }

    pub fn set_projectless_workspace_archived(
        &mut self,
        id: &str,
        archived: bool,
    ) -> Result<ProjectlessWorkspace> {
        if !archived {
            let workspace = self.projectless_workspace(id)?;
            self.open_projectless_directory(&workspace)?;
        }
        let query = format!(
            "UPDATE workspaces SET archived=?2, archived_at=CASE WHEN ?2 THEN
              coalesce(archived_at,strftime('%Y-%m-%dT%H:%M:%fZ','now')) ELSE NULL END
             WHERE id=?1 AND project_id IS NULL
               AND NOT EXISTS (SELECT 1 FROM agents WHERE workspace_id=?1)
             RETURNING {COLUMNS}"
        );
        self.0
            .query_row(&query, params![id, archived], record)
            .context("projectless workspace is unavailable or has agents")
    }
}

fn require_projectless_boundary(db: &Connection, path: &Path, current: Option<&str>) -> Result<()> {
    let mut statement = db
        .prepare("SELECT root FROM projects UNION SELECT cwd FROM workspaces WHERE id IS NOT ?1")?;
    let mut rows = statement.query([current])?;
    while let Some(row) = rows.next()? {
        let root = Path::new(row.get_ref(0)?.as_str()?);
        ensure!(
            !path.starts_with(root) && !root.starts_with(path),
            "projectless directory overlaps a registered project or workspace"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_upgrade_preserves_registered_workspaces_and_the_rollback_snapshot() -> Result<()> {
        let root = tempfile::tempdir()?;
        let host = root.path().join("host.db");
        let backups = root.path().join("backups");
        schema::host_at_version(&host, 52)?;
        let old = Connection::open(&host)?;
        let server: String = old.query_row("SELECT id FROM host", [], |row| row.get(0))?;
        old.execute_batch(
            "PRAGMA foreign_keys=ON;
             INSERT INTO projects(id,name,root,kind) VALUES('project','Registered','/checkout','git');
             INSERT INTO workspaces(id,project_id,name,cwd,kind)
               VALUES('workspace','project','Existing','/checkout','local_checkout');
             INSERT INTO agents(id,workspace_id,provider,title,status,background)
               VALUES('agent','workspace','mock','Saved agent','idle',0);
             INSERT INTO timeline(agent_id,seq,kind,data) VALUES('agent',1,'text_delta','{}');",
        )?;
        drop(old);

        let store = Store::open_with_backups(&host, &backups)?;
        assert_eq!(store.server_id()?, server);
        assert_eq!(store.workspace("workspace")?.project_id, "project");
        assert_eq!(store.agent("agent")?.workspace_id, "workspace");
        assert_eq!(store.projects()?.len(), 1);
        assert_eq!(store.workspaces(false)?.len(), 1);
        assert_eq!(
            store.0.query_row(
                "SELECT count(*) FROM timeline WHERE agent_id='agent'",
                [],
                |row| row.get::<_, i64>(0)
            )?,
            1
        );
        assert!(!store.0.prepare("PRAGMA foreign_key_check")?.exists([])?);
        assert!(
            store
                .0
                .execute(
                    "INSERT INTO workspaces(id,project_id,name,cwd,kind)
             VALUES('bad','missing','Foreign','/elsewhere','directory')",
                    [],
                )
                .is_err()
        );

        let snapshots = std::fs::read_dir(&backups)?.collect::<std::io::Result<Vec<_>>>()?;
        assert_eq!(snapshots.len(), 1);
        assert!(
            snapshots[0]
                .file_name()
                .to_string_lossy()
                .starts_with(&format!("before-v52-to-v{SCHEMA_VERSION}-"))
        );
        let rollback = Connection::open(snapshots[0].path())?;
        assert_eq!(
            rollback.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
            52
        );
        assert_eq!(
            rollback.query_row("SELECT id FROM host", [], |row| row.get::<_, String>(0))?,
            server
        );
        assert_eq!(
            rollback.query_row(
                "SELECT project_id FROM workspaces WHERE id='workspace'",
                [],
                |row| row.get::<_, String>(0)
            )?,
            "project"
        );
        assert!(
            rollback
                .execute(
                    "INSERT INTO workspaces(id,project_id,name,cwd,kind)
             VALUES('future',NULL,'Future','/future','directory')",
                    [],
                )
                .is_err()
        );
        Ok(())
    }

    #[test]
    #[cfg(unix)]
    fn projectless_workspace_lifecycle_preserves_path_and_does_not_register_a_project() -> Result<()>
    {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let folder = root.join("chosen");
        let neighbor = root.join("neighbor");
        let git = root.join("repo");
        for path in [&folder, &neighbor, &git.join("child"), &git.join(".git")] {
            std::fs::create_dir_all(path)?;
        }
        std::fs::write(folder.join("keep.txt"), "original")?;
        std::fs::write(neighbor.join("keep.txt"), "neighbor")?;
        let path = root.join("host.db");
        let mut store = Store::open(&path)?;
        assert!(
            store
                .create_projectless_workspace("git", &git.join("child"), None)
                .is_err()
        );
        let made = store.create_projectless_workspace("chosen", &folder, None)?;
        let value = serde_json::to_value(&made)?;
        assert_eq!(value["cwd"], json!(folder));
        assert_eq!(value["name"], "chosen");
        assert!(value.get("projectId").is_none());
        assert_eq!(
            store.create_projectless_workspace("chosen", &folder, None)?,
            made
        );
        assert!(
            store
                .create_projectless_workspace("chosen", &neighbor, None)
                .is_err()
        );
        assert_eq!(
            store
                .0
                .query_row("SELECT count(*) FROM projects", [], |row| row
                    .get::<_, i64>(0))?,
            0
        );
        assert!(store.workspace(&made.id).is_err());
        assert!(store.workspaces(false)?.is_empty());
        assert!(store.index_scopes(Some(&made.cwd), 1)?.is_empty());
        assert!(
            store
                .0
                .execute(
                    "UPDATE workspaces SET cwd=?1 WHERE id=?2",
                    params![neighbor.to_str(), made.id]
                )
                .is_err()
        );
        assert_eq!(
            store
                .rename_projectless_workspace(&made.id, "Renamed")?
                .name,
            "Renamed"
        );
        let archived = store.set_projectless_workspace_archived(&made.id, true)?;
        assert!(archived.archived && archived.archived_at.is_some());
        assert_eq!(
            std::fs::read_to_string(folder.join("keep.txt"))?,
            "original"
        );
        drop(store);

        let mut store = Store::open(&path)?;
        assert_eq!(store.projectless_workspace(&made.id)?, archived);
        let moved = root.join("moved");
        std::fs::rename(&folder, &moved)?;
        assert!(
            store
                .set_projectless_workspace_archived(&made.id, false)
                .is_err()
        );
        std::fs::create_dir(&folder)?;
        std::fs::write(folder.join("keep.txt"), "replacement")?;
        assert!(
            store
                .set_projectless_workspace_archived(&made.id, false)
                .is_err()
        );
        std::fs::remove_file(folder.join("keep.txt"))?;
        std::fs::remove_dir(&folder)?;
        {
            std::os::unix::fs::symlink(&neighbor, &folder)?;
            assert!(
                store
                    .set_projectless_workspace_archived(&made.id, false)
                    .is_err()
            );
            std::fs::remove_file(&folder)?;
        }
        assert_eq!(store.projectless_workspace(&made.id)?, archived);
        std::fs::rename(&moved, &folder)?;
        let restored = store.set_projectless_workspace_archived(&made.id, false)?;
        assert_eq!(
            (restored.id, restored.cwd, restored.name),
            (made.id, made.cwd, "Renamed".into())
        );
        assert!(!restored.archived && restored.archived_at.is_none());
        assert_eq!(
            std::fs::read_to_string(folder.join("keep.txt"))?,
            "original"
        );
        assert_eq!(
            std::fs::read_to_string(neighbor.join("keep.txt"))?,
            "neighbor"
        );
        Ok(())
    }
}
