use super::*;
use crate::{PromptParts, Workspace};
use serde_json::json;

const HELD: &str = "upload_abcdef01-0000-4000-8000-000000000001";
const HISTORY: &str = "upload_abcdef01-0000-4000-8000-000000000002";
const WAL_ONLY: &str = "upload_abcdef01-0000-4000-8000-000000000003";
const DECOY: &str = "upload_abcdef01-0000-4000-8000-000000000004";

fn fixture(path: &Path) -> Result<Store> {
    let mut db = Store::open(path)?;
    let cwd = path.parent().unwrap().to_str().unwrap().to_owned();
    let project = db.register(&cwd, "Fixture", false)?;
    let workspace = db.create_workspace(
        "workspace",
        Workspace {
            id: String::new(),
            project_id: project.id,
            name: "Fixture".into(),
            cwd,
            kind: "directory".into(),
            archived: false,
            background: false,
        },
    )?;
    db.0.execute(
        "INSERT INTO agents(id,workspace_id,provider,title,status,background)
         VALUES('queued',?1,'codex','Queued','idle',0),('history',?1,'codex','History','idle',0)",
        [&workspace.id],
    )?;
    Ok(db)
}

fn image(id: &str) -> Value {
    json!({"id":id,"path":format!("/fixture/uploads/{id}/diagram.png"),
           "fileName":"diagram.png","mimeType":"image/png","size":1})
}

#[test]
fn retains_held_and_retired_archived_references_and_reads_wal_and_backup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let backup = dir.path().join("backup ?%#.db");
    let mut db = fixture(&path)?;
    let mut attachment = image(HELD);
    attachment["type"] = json!("uploaded_file");
    attachment["role"] = json!("image");
    db.enqueue_with_parts(
        "queued",
        "send",
        "private prompt",
        None,
        &PromptParts {
            attachments: vec![attachment],
            ..Default::default()
        },
    )?;
    db.hold("queued")?;
    db.record(
        "history",
        "user_message",
        json!({"text":format!("prompt contains {DECOY}"),"images":[image(HISTORY)]}),
    )?;
    db.0.execute(
        "UPDATE timeline SET retired_by=2 WHERE agent_id='history'",
        [],
    )?;
    db.archive_agent("history", true)?;
    let expected = BTreeSet::from([HELD.to_owned(), HISTORY.to_owned()]);
    db.backup(&backup)?;
    let before = fs::read(&backup)?;
    assert_eq!(Store::protected_upload_ids(&backup)?, expected);
    assert_eq!(fs::read(&backup)?, before);
    assert!(!Path::new(&sidecar(&backup, "-wal")).exists());
    assert!(!Path::new(&sidecar(&backup, "-shm")).exists());

    db.record(
        "history",
        "user_message",
        json!({"images":[image(WAL_ONLY)]}),
    )?;
    let wal_path = sidecar(&path, "-wal");
    let wal = fs::read(&wal_path)?;
    assert!(!wal.is_empty());
    let main = fs::read(&path)?;
    let expected_current = expected
        .union(&BTreeSet::from([WAL_ONLY.to_owned()]))
        .cloned()
        .collect();
    assert_eq!(Store::protected_upload_ids(&path)?, expected_current);
    assert_eq!(fs::read(&path)?, main);
    assert_eq!(fs::read(&wal_path)?, wal);
    assert_eq!(Store::protected_upload_ids(&backup)?, expected);

    // An invalid/truncated WAL must not be ignored as if it never held a reference.
    let torn = dir.path().join("torn.db");
    fs::write(&torn, main)?;
    let mut damaged = wal.clone();
    damaged[56] ^= 1;
    fs::write(sidecar(&torn, "-wal"), damaged)?;
    assert!(Store::protected_upload_ids(&torn).is_err());
    fs::write(sidecar(&torn, "-wal"), &wal[..wal.len() - 1])?;
    assert!(Store::protected_upload_ids(&torn).is_err());
    drop(db);
    assert!(!Path::new(&wal_path).exists());
    assert_eq!(Store::protected_upload_ids(&path)?, expected_current);
    assert!(!Path::new(&wal_path).exists());
    assert!(!Path::new(&sidecar(&path, "-shm")).exists());
    Ok(())
}

#[test]
fn refuses_missing_unknown_corrupt_and_malformed_input_without_diagnostics() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let malformed = dir.path().join("malformed.db");
    assert!(Store::protected_upload_ids(&path).is_err());
    assert!(!path.exists());
    fs::write(&malformed, b"private non-database bytes")?;
    assert!(Store::protected_upload_ids(&malformed).is_err());
    let mut db = fixture(&path)?;
    db.backup(&malformed.with_extension("new"))?;
    let unknown = malformed.with_extension("new");
    {
        let other = Connection::open(&unknown)?;
        other.pragma_update(None, "user_version", SCHEMA_VERSION + 1)?;
    }
    assert!(Store::protected_upload_ids(&unknown).is_err());
    db.record(
        "history", "user_message",
        json!({"text":"private prompt","images":[{"id":"upload_secret-malformed","path":image(HELD)["path"]}]}),
    )?;
    let error = Store::protected_upload_ids(&path).unwrap_err().to_string();
    assert!(!error.contains("private prompt") && !error.contains("secret"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn refuses_symlinked_paths_and_wal_sidecars() -> Result<()> {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir()?;
    let inner = dir.path().join("nested");
    fs::create_dir(&inner)?;
    let path = inner.join("host.db");
    let db = fixture(&path)?;
    let alias = dir.path().join("aliased");
    symlink(&inner, &alias)?;
    assert!(Store::protected_upload_ids(&alias.join("host.db")).is_err());
    symlink(&path, dir.path().join("link.db"))?;
    assert!(Store::protected_upload_ids(&dir.path().join("link.db")).is_err());

    let backup = inner.join("backup.db");
    db.backup(&backup)?;
    symlink(&path, sidecar(&backup, "-wal"))?;
    assert!(Store::protected_upload_ids(&backup).is_err());
    Ok(())
}
