use pilsner_storage::Store;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

fn setup() -> (tempfile::TempDir, Store, Connection) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("host.db");
    let store = Store::open(&path).unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch(
        "INSERT INTO projects(id,name,root,kind) VALUES
         ('project','Project','/repo','git'),('other','Other','/other','git');",
    )
    .unwrap();
    for (id, project, cwd, kind, archived) in [
        ("a", "project", "/checkout", "worktree", false),
        ("b", "project", "/checkout", "worktree", false),
        ("archive", "project", "/checkout", "worktree", true),
        ("local", "project", "/checkout", "local_checkout", false),
        (
            "another",
            "project",
            "/checkout/elsewhere",
            "worktree",
            false,
        ),
        ("foreign", "other", "/checkout", "worktree", false),
    ] {
        let fields = json!({
            "baseBranch":"main", "updatedAt":"2026-01-01T00:00:00Z",
            "branch":"feature", "title":id, "unknown":{"values":[false,0,null]}
        });
        db.execute(
            "INSERT INTO workspaces(id,project_id,name,cwd,kind,archived,metadata)
             VALUES (?1,?2,?1,?3,?4,?5,?6)",
            params![id, project, cwd, kind, archived, fields.to_string()],
        )
        .unwrap();
    }
    (temp, store, db)
}

fn metadata(db: &Connection, id: &str) -> Value {
    let raw: String = db
        .query_row("SELECT metadata FROM workspaces WHERE id=?", [id], |row| {
            row.get(0)
        })
        .unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[test]
fn checkout_base_updates_only_active_worktrees_at_the_same_project_and_cwd() {
    let (_temp, mut store, db) = setup();
    let ids = ["a", "b", "archive", "local", "another", "foreign"];
    let originals = ids.map(|id| metadata(&db, id));
    let target = store.workspace("a").unwrap();
    assert_eq!(store.checkout_base("a").unwrap().as_deref(), Some("main"));
    let base = "refs/heads/release/current";
    assert_eq!(
        store.update_checkout_base(&target, base).unwrap(),
        ["a", "b"]
    );
    let stamp = metadata(&db, "a")["updatedAt"].clone();
    assert_ne!(stamp, originals[0]["updatedAt"]);
    assert!(stamp.as_str().unwrap().ends_with('Z'));
    for (id, mut expected) in ids.into_iter().zip(originals) {
        if matches!(id, "a" | "b") {
            expected["baseBranch"] = json!(base);
            expected["updatedAt"] = stamp.clone();
            assert_eq!(store.checkout_base(id).unwrap().as_deref(), Some(base));
        }
        assert_eq!(metadata(&db, id), expected);
    }
    assert_eq!(store.checkout_base("archive").unwrap(), None);
    assert_eq!(store.checkout_base("local").unwrap(), None);
    assert_eq!(store.checkout_base("missing").unwrap(), None);
}

#[test]
fn checkout_base_refuses_stale_targets_and_rolls_back_a_failed_peer_write() {
    let (_temp, mut store, db) = setup();
    let target = store.workspace("a").unwrap();
    let base = "refs/tags/v1.2";
    for stale in [
        pilsner_storage::Workspace {
            project_id: "other".into(),
            ..target.clone()
        },
        pilsner_storage::Workspace {
            cwd: "/other".into(),
            ..target.clone()
        },
        store.workspace("archive").unwrap(),
        store.workspace("local").unwrap(),
    ] {
        assert!(store.update_checkout_base(&stale, base).is_err());
    }
    db.execute_batch("UPDATE workspaces SET archived=1 WHERE id='a'")
        .unwrap();
    assert!(store.update_checkout_base(&target, base).is_err());
    db.execute_batch(
        "UPDATE workspaces SET archived=0 WHERE id='a';
         CREATE TRIGGER refuse_peer BEFORE UPDATE OF metadata ON workspaces
         WHEN OLD.id='b' BEGIN SELECT RAISE(ABORT,'fixture refused peer'); END;",
    )
    .unwrap();
    assert!(store.update_checkout_base(&target, base).is_err());
    for id in ["a", "b"] {
        assert_eq!(store.checkout_base(id).unwrap().as_deref(), Some("main"));
        assert_eq!(metadata(&db, id)["updatedAt"], "2026-01-01T00:00:00Z");
    }
}

#[test]
fn checkout_base_accepts_resolved_namespaces_and_full_lowercase_oids_only() {
    let (_temp, mut store, _db) = setup();
    let target = store.workspace("a").unwrap();
    let oid40 = "a".repeat(40);
    let oid64 = "9".repeat(64);
    for base in ["refs/remotes/origin/main", "refs/tags/v1", &oid40, &oid64] {
        store.update_checkout_base(&target, base).unwrap();
        assert_eq!(store.checkout_base("a").unwrap().as_deref(), Some(base));
    }
    for invalid in [
        "",
        "main",
        "HEAD~1",
        "refs/other/main",
        "refs/remotes/origin",
        "refs/heads/",
        "refs/heads/with space",
        "refs/heads/a..b",
        "refs/heads/a.lock/b",
        "refs/tags/.bad",
        "refs/tags/a@{1}",
        "aaa",
        &"A".repeat(40),
    ] {
        assert!(
            store.update_checkout_base(&target, invalid).is_err(),
            "{invalid}"
        );
        assert_eq!(
            store.checkout_base("b").unwrap().as_deref(),
            Some(oid64.as_str())
        );
    }
}
