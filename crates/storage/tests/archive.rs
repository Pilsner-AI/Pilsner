use anyhow::Result;
use pilsner_storage::{MergedHead, Store};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const AT: &str = "2026-01-02T03:04:05.000Z";

struct Fixture {
    _directory: tempfile::TempDir,
    path: PathBuf,
    store: Store,
    sql: Connection,
}

impl Fixture {
    fn new() -> Result<Self> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("archive.db");
        let store = Store::open(&path)?;
        let sql = Connection::open(&path)?;
        project(&sql)?;
        Ok(Self {
            _directory: directory,
            path,
            store,
            sql,
        })
    }

    fn workspace(&self, id: &str, title: &str, background: bool) -> Result<()> {
        self.sql.execute("INSERT INTO workspaces(id,project_id,name,cwd,kind,archived,archived_at,background,metadata) VALUES (?1,'project',?2,?1,'directory',1,?3,?4,'{\"branch\":\"trunk\"}')", params![id,title,AT,background])?;
        Ok(())
    }

    fn agent(
        &self,
        workspace: &str,
        id: &str,
        title: &str,
        visibility: Visibility<'_>,
    ) -> Result<()> {
        self.sql.execute("INSERT INTO agents(id,workspace_id,provider,title,status,background,internal,parent_id,labels,archived,archived_at,created) VALUES (?1,?2,'codex',?3,'idle',?4,?5,?6,?7,1,?8,?8)",
            params![id,workspace,title,visibility.background,visibility.internal,visibility.parent,visibility.labels.unwrap_or("{}"),AT])?;
        Ok(())
    }
}

#[derive(Default)]
struct Visibility<'a> {
    background: bool,
    internal: bool,
    parent: Option<&'a str>,
    labels: Option<&'a str>,
}

fn project(db: &Connection) -> Result<()> {
    db.execute("INSERT INTO projects(id,name,root,kind) VALUES ('project','Project fixture','/synthetic','directory')", [])?;
    Ok(())
}

#[test]
fn merge_archive_latches_after_restore_and_reopen_but_later_merge_can_archive() -> Result<()> {
    let mut f = Fixture::new()?;
    f.workspace("managed", "Managed fixture", false)?;
    f.agent(
        "managed",
        "agent",
        "Archive candidate",
        Visibility::default(),
    )?;
    f.sql.execute_batch(
        "UPDATE workspaces SET kind='worktree',archived=0,archived_at=NULL;
         UPDATE agents SET archived=0,archived_at=NULL;",
    )?;
    let workspace = f.store.workspace("managed")?;
    let merge = MergedHead {
        repository: "Github:github.com/fixture/repo".into(),
        change_number: 26,
        head_sha: "a".repeat(40),
    };
    let (prompt, _) = f
        .store
        .enqueue("agent", "paused-queue", "Keep queued work")?;
    assert!(
        f.store
            .archive_merged_workspace(&workspace, &merge, |_| Ok(()))?
            .is_none()
    );
    f.sql.execute("DELETE FROM queue WHERE id=?1", [prompt])?;
    f.sql
        .execute("UPDATE agents SET status='idle' WHERE id='agent'", [])?;
    assert!(
        f.store
            .archive_merged_workspace(&workspace, &merge, |_| anyhow::bail!("denied"))
            .is_err()
    );
    assert!(!f.store.workspace("managed")?.archived);
    assert_eq!(
        f.store
            .archive_merged_workspace(&workspace, &merge, |_| Ok(()))?,
        Some(vec!["agent".into()]),
    );
    assert!(f.store.agent("agent")?.archived);
    f.store.archive_workspace("managed", false)?;
    drop(f.store);
    f.store = Store::open(&f.path)?;
    assert!(!f.store.agent("agent")?.archived);
    assert!(
        f.store
            .archive_merged_workspace(&workspace, &merge, |_| Ok(()))?
            .is_none()
    );
    let later = MergedHead {
        head_sha: "b".repeat(40),
        ..merge
    };
    assert!(
        f.store
            .archive_merged_workspace(&workspace, &later, |_| Ok(()))?
            .is_some()
    );
    Ok(())
}

#[test]
fn parent_archive_applies_only_authorized_actions_and_keeps_busy_children() -> Result<()> {
    let mut f = Fixture::new()?;
    for workspace in ["main", "other"] {
        f.workspace(workspace, workspace, false)?;
    }
    for (id, parent, workspace) in [
        ("root", None, "main"),
        ("child", Some("root"), "main"),
        ("grandchild", Some("child"), "main"),
        ("open", Some("root"), "main"),
        ("busy", Some("root"), "main"),
        ("denied", Some("root"), "main"),
        ("cross", Some("root"), "other"),
    ] {
        f.agent(
            workspace,
            id,
            id,
            Visibility {
                parent,
                ..Default::default()
            },
        )?;
    }
    f.sql.execute_batch(
        r#"UPDATE workspaces SET archived=0,archived_at=NULL;
           UPDATE agents SET archived=0,archived_at=NULL;
           UPDATE agents SET status='running' WHERE id='busy';
           UPDATE agents SET labels='{"paseo.open-agent-tab.test":"true","user":"kept"}' WHERE id='open';"#,
    )?;
    let root = f.store.agent("root")?;
    f.store.archive_agent_tree(&root, |agent, detach| {
        agent.id != "denied" && (agent.workspace_id == "main" || detach)
    })?;
    for id in ["root", "child", "grandchild"] {
        assert!(f.store.agent(id)?.archived);
    }
    for id in ["busy", "denied", "open", "cross"] {
        let child = f.store.agent(id)?;
        assert!(!child.archived);
        let attached = matches!(id, "busy" | "denied");
        assert_eq!(child.parent_id.as_deref(), attached.then_some("root"));
    }
    let open = f.store.agent("open")?;
    assert_eq!(open.labels.len(), 1);
    assert_eq!(open.labels["user"], "kept");
    Ok(())
}

fn page(path: &Path, options: Value) -> Result<(Vec<Value>, bool)> {
    let reply = Store::archived_workspaces(path, &options)?;
    Ok((
        reply["workspaces"]
            .as_array()
            .expect("archive rows")
            .clone(),
        reply["hasMore"].as_bool().expect("pagination flag"),
    ))
}

#[test]
fn project_override_invalidates_saved_archive_names_without_changing_workspace_identity()
-> Result<()> {
    let mut f = Fixture::new()?;
    f.workspace("archived", "One", false)?;
    let original = f.store.archive_head(None)?;
    let name = json!("  New project  ");
    f.store.rename_project("project", &name)?;
    let updated = f.store.archive_head(None)?;
    assert_eq!(updated.revision, original.revision + 1);
    assert_eq!(updated.items[0]["projectName"], "New project");
    assert_eq!(updated.items[0]["workspaceId"], "archived");
    f.store.rename_project("project", &name)?;
    assert_eq!(f.store.archive_head(None)?.revision, updated.revision);
    f.store.rename_project("project", &Value::Null)?;
    let reset = f.store.archive_head(None)?;
    assert_eq!(reset.revision, updated.revision + 1);
    assert_eq!(reset.items, original.items);
    Ok(())
}

#[test]
fn workspace_head_caps_user_and_background_independently_and_searches_beyond_them() -> Result<()> {
    let f = Fixture::new()?;
    let seed = f.sql.unchecked_transaction()?;
    for index in 0..=101 {
        f.workspace(
            &format!("user-{index:03}"),
            if index == 101 {
                "zebracinnabar"
            } else {
                "Inbox"
            },
            false,
        )?;
    }
    for index in 0..=100 {
        f.workspace(
            &format!("background-{index:03}"),
            if index == 100 {
                "amberplatypus"
            } else {
                "Background work"
            },
            true,
        )?;
    }
    seed.commit()?;
    let head = f.store.archive_head(None)?;
    assert_eq!(
        head.items
            .iter()
            .filter(|item| item["background"] == false)
            .count(),
        100
    );
    assert_eq!(
        head.items
            .iter()
            .filter(|item| item["background"] == true)
            .count(),
        100
    );
    assert!(head.has_older);
    assert!(!head.complete);
    assert!(
        !head
            .items
            .iter()
            .any(|item| item["workspaceId"] == "user-101")
    );
    let (matches, more) = page(&f.path, json!({"limit":1,"query":"zebracinnabar trunk"}))?;
    assert!(!more);
    assert_eq!(matches[0]["workspaceId"], "user-101");
    assert!(
        page(&f.path, json!({"limit":1,"query":"amberplatypus"}))?
            .0
            .is_empty()
    );
    let (background, more) = page(
        &f.path,
        json!({"limit":1,"query":"amberplatypus","includeBackground":true}),
    )?;
    assert!(!more);
    assert_eq!(background[0]["workspaceId"], "background-100");
    Ok(())
}

#[test]
fn truncated_workspace_titles_remain_searchable_and_agent_heads_filter_delegates() -> Result<()> {
    let f = Fixture::new()?;
    let seed = f.sql.unchecked_transaction()?;
    f.workspace("w", "Billing dashboard", false)?;
    for index in 0..=100 {
        f.agent(
            "w",
            &format!("agent-{index:03}"),
            if index == 100 {
                "Iridium Seabirds"
            } else {
                "Audit title"
            },
            Visibility::default(),
        )?;
    }
    f.agent(
        "w",
        "aaa-hidden",
        "Invisible internal",
        Visibility {
            internal: true,
            ..Visibility::default()
        },
    )?;
    f.agent(
        "w",
        "aaa-background",
        "Invisible background",
        Visibility {
            background: true,
            ..Visibility::default()
        },
    )?;
    seed.commit()?;
    let head = f.store.archive_head(None)?;
    assert_eq!(head.items.len(), 1);
    assert_eq!(head.items[0]["agents"].as_array().unwrap().len(), 50);
    assert!(!head.has_older);
    assert!(
        !head.complete,
        "the 50-title cutoff makes the head incomplete"
    );
    let (matches, more) = page(
        &f.path,
        json!({"limit":2,"query":"billing iridium","workspaceId":"w"}),
    )?;
    assert!(!more);
    assert_eq!(matches[0]["agents"][0]["id"], "agent-000");
    assert_eq!(matches[0]["agents"][1]["id"], "agent-100");
    f.agent(
        "w",
        "aaa-linked-child",
        "Delegated child",
        Visibility {
            parent: Some("agent-000"),
            ..Visibility::default()
        },
    )?;
    f.agent(
        "w",
        "aaa-labelled-child",
        "Delegated by label",
        Visibility {
            labels: Some(r#"{"paseo.parent-agent-id":"agent-000"}"#),
            ..Visibility::default()
        },
    )?;
    let agents = f.store.archive_head(Some("w"))?;
    assert!(agents.has_older && !agents.complete);
    assert_eq!(agents.items.len(), 100);
    assert!(
        agents
            .items
            .iter()
            .all(|item| item["id"].as_str().unwrap().starts_with("agent-"))
    );
    assert!(
        page(&f.path, json!({"limit":2,"query":"invisible"}))?
            .0
            .is_empty()
    );
    Ok(())
}

#[test]
fn tied_archive_cursor_survives_restoring_its_boundary_and_repeated_archive_is_idempotent()
-> Result<()> {
    let mut f = Fixture::new()?;
    for id in ["first", "middle", "tail"] {
        f.workspace(id, id, false)?;
    }
    let revision = f.store.archive_head(None)?.revision;
    let (first, more) = page(&f.path, json!({"limit":2}))?;
    assert!(more);
    assert_eq!(first[0]["workspaceId"], "first");
    assert_eq!(first[1]["workspaceId"], "middle");
    let before =
        json!({"archivedAt":first[1]["archivedAt"], "workspaceId":first[1]["workspaceId"]});
    assert_eq!(
        f.store.archive_workspace("middle", true)?.as_deref(),
        Some(AT)
    );
    assert_eq!(f.store.archive_head(None)?.revision, revision);
    assert_eq!(f.store.archive_workspace("middle", false)?, None);
    assert_eq!(f.store.archive_head(None)?.revision, revision + 1);
    let (tail, more) = page(&f.path, json!({"limit":2,"before":before}))?;
    assert!(!more);
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0]["workspaceId"], "tail");
    let rearchived = f.store.archive_workspace("middle", true)?;
    assert_ne!(rearchived.as_deref(), Some(AT));
    assert_eq!(f.store.archive_workspace("middle", true)?, rearchived);
    assert_eq!(f.store.archive_head(None)?.revision, revision + 2);
    Ok(())
}

#[test]
fn original_schema_archive_dates_survive_migration() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("legacy.db");
    let old = Connection::open(&path)?;
    old.execute_batch(include_str!("../src/schema/legacy/001-host.sql"))?;
    old.execute("INSERT INTO host(id,min_reader) VALUES ('legacy',1)", [])?;
    project(&old)?;
    for (id, metadata, archived) in [
        ("with-date", json!({"archivedAt":AT}), true),
        ("unknown-date", json!({}), true),
        ("live", json!({"archivedAt":AT}), false),
    ] {
        old.execute("INSERT INTO workspaces(id,project_id,name,cwd,kind,archived,metadata) VALUES (?1,'project',?1,?1,'directory',?2,?3)", params![id,archived,metadata.to_string()])?;
    }
    drop(old);
    let store = Store::open(&path)?;
    let head = store.archive_head(None)?;
    assert!(head.complete && !head.has_older);
    assert_eq!(head.items.len(), 2);
    assert_eq!(head.items[0]["workspaceId"], "with-date");
    assert_eq!(head.items[0]["archivedAt"], AT);
    assert_eq!(head.items[1]["workspaceId"], "unknown-date");
    assert_eq!(head.items[1]["archivedAt"], "1970-01-01T00:00:00.000Z");
    Ok(())
}
