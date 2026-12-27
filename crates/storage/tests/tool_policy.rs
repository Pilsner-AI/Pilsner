use anyhow::Result;
use pilsner_domain::tool_policy::{Decision, ToolPolicy, ToolRef};
use pilsner_storage::{Agent, LaunchSettings, PromptParts, Store, Workspace};
use rusqlite::Connection;
use serde_json::json;

fn draft(db: &mut Store) -> Result<Agent> {
    let project = db.register("/synthetic/checkout", "Fixture project", false)?;
    let workspace = db.create_workspace(
        "fixture-workspace",
        Workspace {
            id: String::new(),
            project_id: project.id,
            name: "Fixture workspace".into(),
            cwd: "/synthetic/checkout".into(),
            kind: "directory".into(),
            archived: false,
            background: false,
        },
    )?;
    Ok(serde_json::from_value(json!({
        "id":"","workspaceId":workspace.id,"provider":"codex","title":"Fixture agent",
        "status":"idle","background":false,"archived":false,"created":"","updated":"",
    }))?)
}

fn create(
    db: &mut Store,
    key: &str,
    agent: &Agent,
    policy: Option<&ToolPolicy>,
) -> Result<(Agent, bool)> {
    db.create_agent_with_launch(
        key,
        agent.clone(),
        Some("Initial prompt"),
        None,
        &PromptParts::default(),
        LaunchSettings {
            tool_policy: policy,
            ..Default::default()
        },
    )
}

fn tool(name: &str) -> ToolRef {
    ToolRef::Tool { name: name.into() }
}

#[test]
fn launch_policy_is_private_provider_bound_and_part_of_the_creation_receipt() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("host.db");
    let mut db = Store::open(&path)?;
    let draft = draft(&mut db)?;
    let policy: ToolPolicy = serde_json::from_value(json!({
        "preapproved":[{"kind":"tool","name":"CodexBash"}],
        "unmatched":"deny","denyMessage":"Private fixture refusal",
    }))?;
    let different: ToolPolicy = serde_json::from_value(json!({
        "preapproved":[{"kind":"tool","name":"CodexFileChange"}],
        "unmatched":"deny","denyMessage":"Private fixture refusal",
    }))?;
    let (agent, fresh) = create(&mut db, "agent", &draft, Some(&policy))?;
    assert!(fresh);
    let (replayed, fresh) = create(&mut db, "agent", &draft, Some(&policy))?;
    assert_eq!(replayed.id, agent.id);
    assert!(!fresh);
    assert!(create(&mut db, "agent", &draft, Some(&different)).is_err());
    assert!(create(&mut db, "agent", &draft, None).is_err());
    assert_eq!(db.agents(false)?.len(), 1);
    assert_eq!(db.pending(&agent.id)?.len(), 1);
    drop(db);

    let db = Store::open(&path)?;
    assert_eq!(db.agent_tool_policy(&agent.id, "codex")?, Some(policy));
    assert!(db.agent_tool_policy(&agent.id, "other-profile").is_err());
    let public = serde_json::to_value(db.agent(&agent.id)?)?;
    assert!(public.get("toolPolicy").is_none());
    for private in ["CodexBash", "Private fixture refusal"] {
        assert!(!public.to_string().contains(private));
        assert!(!serde_json::to_string(&db.pending(&agent.id)?)?.contains(private));
    }
    Ok(())
}

#[test]
fn child_inherits_parent_denial_without_inheriting_approvals() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut db = Store::open(&root.path().join("host.db"))?;
    let mut draft = draft(&mut db)?;
    let parent_policy: ToolPolicy = serde_json::from_value(json!({
        "preapproved":[{"kind":"tool","name":"ParentAllowed"}],
        "unmatched":"deny","denyMessage":"Fixture parent refusal",
    }))?;
    let child_policy: ToolPolicy = serde_json::from_value(json!({
        "preapproved":[{"kind":"tool","name":"ChildAllowed"}],
        "unmatched":"ask",
    }))?;
    let (parent, _) = create(&mut db, "parent", &draft, Some(&parent_policy))?;
    draft.parent_id = Some(parent.id);
    let (only_inherited, _) = create(&mut db, "inherited", &draft, None)?;
    let (child, _) = create(&mut db, "child", &draft, Some(&child_policy))?;
    let inherited = db.agent_tool_policy(&only_inherited.id, "codex")?.unwrap();
    let own = db.agent_tool_policy(&child.id, "codex")?.unwrap();
    let denial = Decision::Deny {
        message: "Fixture parent refusal",
    };
    assert_eq!(inherited.decide(None), denial);
    assert_eq!(inherited.decide(Some(&tool("ParentAllowed"))), denial);
    assert_eq!(inherited.decide(Some(&tool("ChildAllowed"))), denial);
    assert_eq!(own.decide(Some(&tool("ParentAllowed"))), denial);
    assert_eq!(own.decide(Some(&tool("ChildAllowed"))), Decision::Allow);
    Ok(())
}

#[test]
fn version_27_agent_and_receipt_survive_tool_policy_upgrade() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("host.db");
    let mut db = Store::open(&path)?;
    let draft = draft(&mut db)?;
    let (existing, _) = db.create_agent("pre-policy", draft.clone(), Some("Initial prompt"))?;
    drop(db);

    // Recreate the previous table layout while retaining a real agent, queue
    // row and operation receipt produced by the no-policy creation path.
    let raw = Connection::open(&path)?;
    raw.execute_batch(
        "DROP TABLE mobile_push_registrations; DROP TABLE agent_mcp_servers; DROP TABLE agent_tool_policy;
         ALTER TABLE projects DROP COLUMN archived_registration;
         ALTER TABLE queue DROP COLUMN turn_trigger;
         UPDATE host SET min_reader=27;
         PRAGMA user_version=27;",
    )?;
    drop(raw);

    let mut db = Store::open(&path)?;
    assert_eq!(db.agent(&existing.id)?.title, existing.title);
    assert_eq!(db.pending(&existing.id)?.len(), 1);
    assert!(db.agent_tool_policy(&existing.id, "codex")?.is_none());
    let (replayed, fresh) = create(&mut db, "pre-policy", &draft, None)?;
    assert_eq!(replayed.id, existing.id);
    assert!(!fresh);
    let raw = Connection::open(&path)?;
    assert_eq!(
        raw.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
        32
    );
    assert_eq!(
        raw.query_row("SELECT min_reader FROM host", [], |row| row
            .get::<_, i64>(0))?,
        32
    );
    assert_eq!(
        raw.query_row("SELECT count(*) FROM agent_tool_policy", [], |row| row
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}
