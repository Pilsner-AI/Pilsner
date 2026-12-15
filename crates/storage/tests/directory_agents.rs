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
