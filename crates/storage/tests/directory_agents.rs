use anyhow::Result;
use pilsner_storage::{HistoryPage, Store};
use rusqlite::{Connection, params};
use serde_json::json;

struct Fixture {
    _temp: tempfile::TempDir,
    store: Store,
    sql: Connection,
}

impl Fixture {
    fn new() -> Result<Self> {
        let _temp = tempfile::tempdir()?;
        let path = _temp.path().join("directory.db");
        let store = Store::open(&path)?;
        let sql = Connection::open(path)?;
        sql.execute_batch("INSERT INTO projects(id,name,root,kind) VALUES ('p','Payments','/fixture','directory');
            INSERT INTO workspaces(id,project_id,name,cwd,kind,background,archived) VALUES
            ('w','p','Billing','/fixture/nested','directory',0,0),('near','p','Other','/fixture-other','directory',0,0),
            ('bg','p','Background','/fixture/bg','directory',1,0),('hidden','p','Hidden','/fixture/hidden','directory',0,1);")?;
        Ok(Self { _temp, store, sql })
    }

    fn agents(&self, rows: &[(&str, &str, &str, &str)]) -> Result<()> {
        for (id, workspace, title, status) in rows {
            self.sql.execute("INSERT INTO agents(id,workspace_id,provider,title,status,background,created,updated) VALUES (?1,?2,'codex',?3,?4,0,'2026-01-01','2026-01-02')",params![id,workspace,title,status])?;
        }
        Ok(())
    }
}

fn ids(page: &HistoryPage) -> Vec<&str> {
    page.entries
        .iter()
        .map(|row| row.agent.id.as_str())
        .collect()
}

#[test]
fn legacy_provider_view_filters_before_paging_search_and_sync() -> Result<()> {
    let f = Fixture::new()?;
    f.agents(&[
        ("a_modern", "w", "Audit private provider", "idle"),
        ("b_codex", "w", "Audit", "idle"),
        ("c_claude", "bg", "Audit", "idle"),
        ("d_opencode", "w", "Audit", "idle"),
        ("e_explicit", "bg", "Audit", "idle"),
    ])?;
    f.sql.execute_batch(
        "UPDATE agents SET provider='muse' WHERE id='a_modern';
         UPDATE agents SET provider='claude' WHERE id='c_claude';
         UPDATE agents SET provider='opencode' WHERE id='d_opencode';
         UPDATE agents SET background=1 WHERE id='e_explicit';",
    )?;
    let mut paged = json!({"includeBackground":true,"filter":{"allProviders":true,
        "enabledProviders":["muse"]},"page":{"limit":1}});
    let modern = f.store.agent_directory_for(&paged, &[], false)?;
    assert_eq!(ids(&modern), ["a_modern"]);
    assert_eq!(
        modern.next,
        f.store.agent_directory_view(&paged, &[], false, true)?.next
    );
    let modern_cursor = modern.next.unwrap();
    let legacy = f.store.agent_directory_view(&paged, &[], false, false)?;
    assert_eq!(ids(&legacy), ["b_codex"]);
    let legacy_cursor = legacy.next.unwrap();
    paged["page"]["cursor"] = json!(modern_cursor);
    assert!(
        f.store
            .agent_directory_view(&paged, &[], false, false)
            .is_err()
    );
    paged["page"]["cursor"] = json!(legacy_cursor);
    assert!(
        f.store
            .agent_directory_view(&paged, &[], false, true)
            .is_err()
    );
    let next = f.store.agent_directory_view(&paged, &[], false, false)?;
    assert_eq!(ids(&next), ["c_claude"]);
    paged["page"]["cursor"] = json!(next.next.unwrap());
    let last = f.store.agent_directory_view(&paged, &[], false, false)?;
    assert_eq!(ids(&last), ["d_opencode"]);
    assert!(last.next.is_none());
    assert!(
        f.store
            .agent_directory_view(&json!({"search":"private provider"}), &[], true, false)?
            .entries
            .is_empty()
    );
    assert_eq!(
        ids(&f.store.agent_directory_view(
            &json!({"search":"private provider"}),
            &[],
            true,
            true
        )?),
        ["a_modern"]
    );

    let inclusive = json!({"includeBackground":true});
    assert!(
        f.store
            .agent_directory_member_view("a_modern", &inclusive, false, false, true)?
            .is_some()
    );
    assert!(
        f.store
            .agent_directory_member_view("a_modern", &inclusive, false, false, false)?
            .is_none()
    );
    assert!(
        f.store
            .agent_directory_member_view("c_claude", &inclusive, false, false, false)?
            .is_some()
    );
    assert!(
        f.store
            .agent_directory_member_view("e_explicit", &inclusive, false, false, false)?
            .is_none()
    );
    assert!(
        f.store
            .agent_directory_member_view("e_explicit", &inclusive, false, true, false)?
            .is_some()
    );
    for (background, support, expected) in [
        (false, false, vec!["b_codex", "d_opencode"]),
        (true, false, vec!["b_codex", "c_claude", "d_opencode"]),
        (
            true,
            true,
            vec!["b_codex", "c_claude", "d_opencode", "e_explicit"],
        ),
    ] {
        let mut sync: Vec<_> = f
            .store
            .agent_sync_rows_view(background, support, false)?
            .into_iter()
            .map(|row| row.agent.id)
            .collect();
        sync.sort_unstable();
        assert_eq!(sync, expected);
    }
    Ok(())
}

#[test]
fn legacy_inclusive_discovery_keeps_workspace_background_only_across_read_paths() -> Result<()> {
    let f = Fixture::new()?;
    f.agents(&[
        ("a_foreground", "w", "Audit", "idle"),
        ("b_explicit", "w", "Audit", "idle"),
        ("c_workspace", "bg", "Audit", "idle"),
        ("d_both", "bg", "Audit", "idle"),
        ("e_internal", "bg", "Audit", "idle"),
        ("f_archived", "bg", "Audit", "idle"),
        ("g_archived_workspace", "hidden", "Audit", "idle"),
    ])?;
    f.sql.execute_batch(
        "UPDATE agents SET background=1 WHERE id IN ('b_explicit','d_both');
         UPDATE agents SET internal=1 WHERE id='e_internal';
         UPDATE agents SET archived=1,archived_at='2026-01-01' WHERE id='f_archived';",
    )?;
    let top = json!({"includeBackground":true});
    let filter = json!({"filter":{"includeBackground":true}});
    let default = json!({});
    assert_eq!(
        ids(&f.store.agent_directory_for(&default, &[], false)?),
        ["a_foreground"]
    );
    assert_eq!(
        ids(&f.store.agent_directory_for(&default, &[], true)?),
        ["a_foreground"]
    );
    for input in [&top, &filter] {
        assert_eq!(
            ids(&f.store.agent_directory_for(input, &[], false)?),
            ["a_foreground", "c_workspace"]
        );
        assert_eq!(
            ids(&f.store.agent_directory_for(input, &[], true)?),
            ["a_foreground", "b_explicit", "c_workspace", "d_both"]
        );
        for id in [
            "a_foreground",
            "b_explicit",
            "c_workspace",
            "d_both",
            "e_internal",
            "f_archived",
            "g_archived_workspace",
        ] {
            assert_eq!(
                f.store
                    .agent_directory_member_for(id, input, false, false)?
                    .is_some(),
                matches!(id, "a_foreground" | "c_workspace")
            );
        }
        assert!(
            f.store
                .agent_directory_member("d_both", input, false)?
                .is_some()
        );
    }
    assert!(
        f.store
            .agent_directory_member_for("c_workspace", &default, false, false)?
            .is_none()
    );
    assert!(f.store.agent("d_both").is_ok());
    for (background, capability, expected) in [
        (false, false, vec!["a_foreground"]),
        (true, false, vec!["a_foreground", "c_workspace"]),
        (
            true,
            true,
            vec!["a_foreground", "b_explicit", "c_workspace", "d_both"],
        ),
    ] {
        let mut sync = f
            .store
            .agent_sync_rows_for(background, capability)?
            .into_iter()
            .map(|row| row.agent.id)
            .collect::<Vec<_>>();
        sync.sort_unstable();
        assert_eq!(sync, expected);
    }

    let mut request =
        json!({"includeBackground":true,"filter":{"query":"audit"},"page":{"limit":1}});
    let page = f.store.agent_directory_for(&request, &[], false)?;
    assert_eq!(ids(&page), ["a_foreground"]);
    request["page"]["cursor"] = json!(page.next.unwrap());
    assert!(f.store.agent_directory_for(&request, &[], true).is_err());
    request.as_object_mut().unwrap().remove("includeBackground");
    request["filter"]["includeBackground"] = json!(true);
    let page = f.store.agent_directory_for(&request, &[], false)?;
    assert_eq!(ids(&page), ["c_workspace"]);
    assert!(page.next.is_none());
    Ok(())
}

#[test]
fn directory_and_membership_share_visibility_and_requested_filters() -> Result<()> {
    let f = Fixture::new()?;
    f.agents(&[
        ("keep", "w", "Invoice audit", "idle"),
        ("delegated", "w", "Delegated", "idle"),
        ("private", "w", "Private", "idle"),
        ("archived", "w", "Old", "idle"),
        ("background", "bg", "Background", "idle"),
        ("nearby", "near", "Nearby", "idle"),
        ("hidden", "hidden", "Hidden", "idle"),
    ])?;
    f.sql.execute_batch(
        r#"UPDATE agents SET thinking_option_id='high',labels='{"priority":"1"}' WHERE id='keep';
        UPDATE agents SET labels='{"paseo.parent-agent-id":"keep"}' WHERE id='delegated';
        UPDATE agents SET internal=1 WHERE id='private';
        UPDATE agents SET archived=1,archived_at='2026-01-01' WHERE id='archived';"#,
    )?;
    let all = f.store.agent_directory(&json!({"includeBackground":true,"filter":{"includeInternal":true,"includeArchived":true,"excludeSubagents":true,"cwd":" /fixture/ "}}),&[])?;
    assert_eq!(ids(&all), ["archived", "background", "keep"]);

    let filter = json!({"filter":{"workspaceId":" w ","projectKeys":["","p"],"statuses":["idle"],"labels":{"priority":"1"},"thinkingOptionId":"high","requiresAttention":true}});
    assert_eq!(
        ids(&f.store.agent_directory(&filter, &["keep".into()])?),
        ["keep"]
    );
    assert!(f.store.agent_directory(&filter, &[])?.entries.is_empty());
    let mut subscription = filter;
    subscription["page"] = json!({"limit":1,"cursor":"irrelevant"});
    assert_eq!(
        f.store
            .agent_directory_member("keep", &subscription, true)?
            .unwrap()
            .agent
            .id,
        "keep"
    );
    assert!(
        f.store
            .agent_directory_member("keep", &subscription, false)?
            .is_none()
    );
    assert!(
        f.store
            .agent_directory_member(
                "private",
                &json!({"filter":{"includeInternal":true}}),
                false
            )?
            .is_none()
    );
    let archived = json!({"filter":{"archivedOnly":true}});
    assert_eq!(ids(&f.store.agent_directory(&archived, &[])?), ["archived"]);
    let active = json!({"scope":"active","filter":{"archivedOnly":true}});
    assert!(f.store.agent_directory(&active, &[])?.entries.is_empty());
    Ok(())
}

#[test]
fn ranked_and_attention_pages_survive_removing_the_previous_boundary() -> Result<()> {
    let f = Fixture::new()?;
    f.agents(&[
        ("inside", "w", "Reaudit", "running"),
        ("exact", "w", "Audit", "idle"),
        ("fuzzy", "w", "a-u-d-i-t", "idle"),
        ("needs", "w", "Approval", "idle"),
    ])?;
    let order = json!({"scope":"active","order":"attention","page":{"limit":1}});
    let page = f.store.agent_directory(&order, &["needs".into()])?;
    assert_eq!(ids(&page), ["needs"]);
    assert!(page.next.is_some());
    let mut query = json!({"filter":{"query":"billing audit"},"page":{"limit":1}});
    let page = f.store.agent_directory(&query, &[])?;
    assert_eq!(ids(&page), ["exact"]);
    f.sql.execute(
        "UPDATE agents SET archived=1,archived_at='2026-01-02' WHERE id='exact'",
        [],
    )?;
    query["page"]["cursor"] = json!(page.next.unwrap());
    let page = f.store.agent_directory(&query, &[])?;
    assert_eq!(ids(&page), ["inside"]);
    query["page"]["cursor"] = json!(page.next.unwrap());
    let page = f.store.agent_directory(&query, &[])?;
    assert_eq!(ids(&page), ["fuzzy"]);
    assert!(page.next.is_none());
    query["filter"]["workspaceId"] = json!("other");
    assert!(f.store.agent_directory(&query, &[]).is_err());
    Ok(())
}

#[test]
fn omitted_page_uses_the_legacy_two_hundred_row_head() -> Result<()> {
    let f = Fixture::new()?;
    f.sql.execute_batch("WITH RECURSIVE seq(n) AS (VALUES(0) UNION ALL SELECT n+1 FROM seq WHERE n<200)
        INSERT INTO agents(id,workspace_id,provider,title,status,background,created,updated)
        SELECT printf('agent-%03d',n),'w','codex','Fixture','idle',0,'2026-01-01','2026-01-02' FROM seq;")?;
    let page = f.store.agent_directory(&json!({}), &[])?;
    assert_eq!(page.entries.len(), 200);
    assert_eq!(page.entries[0].agent.id, "agent-000");
    let cursor = page.next.unwrap();
    let tail = f
        .store
        .agent_directory(&json!({"page":{"limit":10,"cursor":cursor}}), &[])?;
    assert_eq!(ids(&tail), ["agent-200"]);
    assert!(tail.next.is_none());
    Ok(())
}
