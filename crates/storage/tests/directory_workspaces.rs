use pilsner_storage::Store;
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
