use pilsner_storage::{Store, TerminalPriorities};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::Path;

fn dataset(path: &Path) -> Store {
    let store = Store::open(path).unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch(
        "INSERT INTO projects(id,name,root,kind) VALUES
        ('alpha','Alpha','/repo','git'),
        ('empty','Empty','/empty','directory'),
        ('hidden','Hidden','/hidden','directory');",
    )
    .unwrap();
    let data = [
        (
            "word",
            "alpha",
            "needle docs",
            "/repo/a",
            false,
            false,
            "{}",
        ),
        (
            "inside",
            "alpha",
            "aneedle",
            "/repo/b",
            false,
            false,
            r#"{"updatedAt":"2026-04-03T00:00:00Z"}"#,
        ),
        (
            "scattered",
            "alpha",
            "next-energy-data-laser-edge",
            "/repo/c",
            false,
            false,
            r#"{"updatedAt":"2026-04-04T00:00:00Z"}"#,
        ),
        (
            "similar",
            "alpha",
            "special",
            "/repository",
            false,
            false,
            r#"{"branch":"side-branch","issues":[{"title":"Other task"}]}"#,
        ),
        (
            "hidden-id",
            "hidden",
            "Private",
            "/hidden/sub",
            false,
            true,
            "{}",
        ),
        (
            "archived-id",
            "alpha",
            "Archived",
            "/repo/archived",
            true,
            false,
            "{}",
        ),
    ];
    for (id, project, name, cwd, archived, bg, meta) in data {
        db.execute(
            "INSERT INTO workspaces(id,project_id,name,cwd,kind,archived,background,metadata)
            VALUES(?1,?2,?3,?4,'directory',?5,?6,?7)",
            params![id, project, name, cwd, archived, bg, meta],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO agents(id,workspace_id,provider,title,status,background,updated)
        VALUES('agent','word','fixture','Running','running',0,'2026-04-01T00:00:00.000Z')",
        [],
    )
    .unwrap();
    store
}

fn ids(store: &Store, value: &Value) -> Vec<String> {
    store
        .workspace_directory(value)
        .unwrap()
        .entries
        .into_iter()
        .map(|row| row.workspace.id)
        .collect()
}

#[test]
fn discovery_ranks_matches_and_scopes_background_and_empty_projects() {
    let temporary = tempfile::tempdir().unwrap();
    let store = dataset(&temporary.path().join("host.db"));
    let query = json!({"filter":{"query":"needle","cwd":"/repo/./"}, "page":{"limit":1}});
    let one = store.workspace_directory(&query).unwrap();
    assert_eq!(one.entries[0].workspace.id, "word");
    assert_eq!(one.entries[0].status, "running");
    assert_eq!(
        one.entries[0].activity_at.as_deref(),
        Some("2026-04-01T00:00:00.000Z")
    );
    assert_eq!(
        one.empty_projects
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        ["empty", "hidden"]
    );
    let mut next = query.clone();
    next["page"]["cursor"] = json!(one.next.unwrap());
    let two = store.workspace_directory(&next).unwrap();
    assert_eq!(two.entries[0].workspace.id, "inside");
    assert!(two.empty_projects.is_empty());
    next["page"]["cursor"] = json!(two.next.unwrap());
    let three = store.workspace_directory(&next).unwrap();
    assert_eq!(three.entries[0].workspace.id, "scattered");
    assert!(three.next.is_none());

    assert_eq!(
        ids(&store, &json!({"filter":{"query":"side-branch Other"}})),
        ["similar"]
    );
    assert_eq!(
        ids(&store, &json!({"filter":{"query":"hidden-id"}})),
        ["hidden-id"]
    );
    assert!(ids(&store, &json!({"filter":{"query":"Private"}})).is_empty());
    assert_eq!(
        ids(
            &store,
            &json!({"includeBackground":true,"filter":{"query":"Private","includeBackground":false}})
        ),
        ["hidden-id"]
    );
    let hidden = store
        .workspace_directory(&json!({"filter":{"projectId":" hidden ","includeBackground":true}}))
        .unwrap();
    assert_eq!(hidden.entries[0].workspace.id, "hidden-id");
    assert!(hidden.empty_projects.is_empty());
    assert!(!ids(&store, &json!({"filter":{"cwd":"/repo"}})).contains(&"similar".into()));
}

#[test]
fn mixed_sort_cursor_is_stable_and_member_ignores_the_page() {
    let temporary = tempfile::tempdir().unwrap();
    let store = dataset(&temporary.path().join("host.db"));
    let q = json!({"filter":{"projectId":"alpha"}, "sort":[
        {"key":"status_priority","direction":"asc"},
        {"key":"activity_at","direction":"asc"},
        {"key":"name","direction":"desc"}
    ]});
    let expected = ids(&store, &q);
    assert_eq!(expected, ["word", "similar", "inside", "scattered"]);
    let mut paged = q.clone();
    paged["page"] = json!({"limit":1});
    let mut seen = Vec::new();
    loop {
        let page = store.workspace_directory(&paged).unwrap();
        seen.extend(page.entries.into_iter().map(|e| e.workspace.id));
        let Some(cursor) = page.next else {
            break;
        };
        paged["page"]["cursor"] = json!(cursor);
    }
    assert_eq!(seen, expected);
    assert!(
        store
            .workspace_directory_member("word", &paged)
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .workspace_directory_member("archived-id", &paged)
            .unwrap()
            .is_none()
    );
    paged["filter"]["projectId"] = json!("hidden");
    assert!(store.workspace_directory(&paged).is_err());
    paged["page"]["cursor"] = json!("invalid");
    assert!(
        store
            .workspace_directory_member("hidden-id", &paged)
            .unwrap()
            .is_none()
    );
    paged["includeBackground"] = json!(true);
    let row = store
        .workspace_directory_member("hidden-id", &paged)
        .unwrap()
        .unwrap();
    assert_eq!(row.project.id, "hidden");
}

#[test]
fn workspace_times_track_real_prompts_and_winning_sources() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("host.db");
    let mut store = dataset(&path);
    let (opened, _, _) = store.open_project("open", "/new", "New", false)?;
    let original = store.workspace_fields(&opened.id)?;
    assert!(original["createdAt"].is_string());
    assert_eq!(original["createdAt"], original["updatedAt"]);
    store.annotate_workspace(
        &opened.id,
        "workspace.title.set.request",
        &json!({"title":"Renamed"}),
    )?;
    let (replayed, _, _) = store.open_project("open", "/new", "New", false)?;
    assert_eq!(replayed.name, "Renamed");
    assert_eq!(
        store.workspace_fields(&replayed.id)?["createdAt"],
        original["createdAt"]
    );
    Connection::open(&path)?.execute_batch(
        "INSERT INTO agents(id,workspace_id,provider,title,status,background,updated)
          VALUES ('background','word','fixture','Private','needs_input',1,'2026-04-09T00:00:00Z');
         INSERT INTO timeline(agent_id,seq,kind,data,at,retired_by) VALUES
            ('agent',1,'user_message','{}','2026-03-31T23:00:00Z',NULL),
            ('agent',2,'user_message','{}','2026-04-02T00:00:00Z',1),
            ('agent',3,'assistant_message','{}','2026-04-03T00:00:00Z',NULL),
            ('background',1,'user_message','{}','2026-04-09T00:00:00Z',NULL);",
    )?;
    let mut terminals = TerminalPriorities::default();
    terminals.add_at("word", "running", Some(1_775_088_000_000));
    terminals.add_at("word", "running", Some(1_775_087_000_000));
    terminals.add_at("word", "attention", Some(1_775_090_000_000));
    let row = store
        .workspace_directory_member_with_activity("word", &json!({}), &[], &terminals)?
        .unwrap();
    assert_eq!(
        row.last_user_message_at.as_deref(),
        Some("2026-03-31T23:00:00Z")
    );
    assert_eq!(row.status, "running");
    assert_eq!(
        row.status_source_at.as_deref(),
        Some("2026-04-02T00:00:00.000Z")
    );
    Ok(())
}

#[test]
fn terminal_activity_merges_by_workspace_id_before_status_paging() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("host.db");
    let store = dataset(&path);
    Connection::open(&path)?.execute_batch(
        "UPDATE workspaces SET cwd='/repo/a' WHERE id='inside';
         INSERT INTO agents(id,workspace_id,provider,title,status,background,attention_reason,attention_at)
         VALUES ('failed','similar','fixture','Failed','error',0,'error','2026-04-01T00:00:00Z');",
    )?;
    let mut terminals = TerminalPriorities::default();
    for (id, status) in [
        ("word", "attention"),
        ("scattered", "attention"),
        ("scattered", "needs_input"),
        ("scattered", "running"),
        ("similar", "running"),
        ("hidden-id", "needs_input"),
        ("archived-id", "needs_input"),
        ("/repo/a", "needs_input"),
        ("inside", "unknown"),
    ] {
        terminals.add(id, status);
    }
    let mut request =
        json!({"sort":[{"key":"status_priority","direction":"asc"}],"page":{"limit":1}});
    for (id, expected) in [
        ("scattered", "needs_input"),
        ("similar", "failed"),
        ("word", "running"),
        ("inside", "done"),
    ] {
        let page = store.workspace_directory_with_activity(&request, &[], &terminals)?;
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].workspace.id, id);
        assert_eq!(page.entries[0].status, expected);
        assert_eq!(
            store
                .workspace_directory_member_with_activity(id, &request, &[], &terminals)?
                .unwrap()
                .status,
            expected
        );
        request["page"]["cursor"] = json!(page.next);
    }
    assert!(request["page"]["cursor"].is_null());
    assert_eq!(
        store
            .workspace_directory_member_with_activity(
                "word",
                &json!({}),
                &["agent".into()],
                &terminals
            )?
            .unwrap()
            .status,
        "needs_input"
    );
    assert_eq!(
        store
            .workspace_sync_rows_with_activity(false, &[], &terminals)?
            .into_iter()
            .find(|row| row.workspace.id == "scattered")
            .unwrap()
            .status,
        "needs_input"
    );
    assert_eq!(
        store.automation_workspace_with_activity("scattered", &[], &terminals)?["status"],
        "needs_input"
    );
    let listed = store.automation_workspaces_with_activity(
        &json!({"query":"hidden-id"}),
        &[],
        &terminals,
    )?;
    assert_eq!(listed["workspaces"][0]["workspaceId"], "hidden-id");
    Ok(())
}

#[test]
fn completion_waits_project_a_count_without_hiding_active_workspace_status() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = dataset(&dir.path().join("host.db"));
    let mut live = TerminalPriorities::default();
    live.add_wait("word", 1_767_225_600_000);
    live.add_wait("inside", 1_767_225_600_000);
    live.add_wait("inside", 1_767_225_601_000);

    let request = json!({});
    let running = store
        .workspace_directory_member_with_activity("word", &request, &[], &live)?
        .unwrap();
    assert_eq!(
        (running.status.as_str(), running.waiting_on),
        ("running", 1)
    );
    let waiting = store
        .workspace_directory_member_with_activity("inside", &request, &[], &live)?
        .unwrap();
    assert_eq!(
        (waiting.status.as_str(), waiting.waiting_on),
        ("waiting", 2)
    );
    assert_eq!(
        waiting.status_source_at.as_deref(),
        Some("2026-01-01T00:00:01.000Z")
    );
    let settled = store
        .workspace_directory_member_with_activity(
            "inside",
            &request,
            &[],
            &TerminalPriorities::default(),
        )?
        .unwrap();
    assert_eq!((settled.status.as_str(), settled.waiting_on), ("done", 0));
    Ok(())
}
