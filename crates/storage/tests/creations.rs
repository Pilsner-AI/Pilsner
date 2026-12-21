use anyhow::Result;
use pilsner_storage::{CreationClaim, Store};
use serde_json::json;

#[test]
fn a_crash_fences_incomplete_work_and_preserves_the_last_committed_phase() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let file = tmp.path().join("host.db");
    let mut store = Store::open(&file)?;
    let accepted = json!({"kind":"workspace","idempotencyKey":"first","phase":"accepted",
        "workspaceId":"wks_1111111111111111","agentId":null,"revision":0,"error":null});
    assert!(matches!(
        store.claim_creation(&[5; 32], &accepted)?,
        CreationClaim::Accepted
    ));
    assert!(matches!(
        store.claim_creation(&[6; 32], &accepted)?,
        CreationClaim::Conflict
    ));
    let mut ready = accepted.clone();
    ready["phase"] = json!("workspace_ready");
    ready["revision"] = json!(1);
    store.advance_creation(&ready, Some("agent"))?;
    assert!(store.advance_creation(&ready, Some("agent")).is_err());
    drop(store);
    let mut store = Store::open(&file)?;
    assert_eq!(store.recover_creations()?, 1);
    assert_eq!(store.recover_creations()?, 0);
    let failed = store.creation_snapshot("workspace", "first")?.unwrap();
    assert_eq!(failed["phase"], "failed");
    assert_eq!(failed["revision"], 2);
    assert_eq!(failed["outcomeUnknown"], true);
    assert_eq!(failed["failedStage"], "agent");
    assert_eq!(failed["workspaceId"], accepted["workspaceId"]);
    assert!(
        matches!(store.claim_creation(&[5;32], &accepted)?, CreationClaim::Existing(s) if s == failed)
    );
    assert!(store.creation_snapshot("agent", "first")?.is_none());
    let mut late = ready;
    late["phase"] = json!("completed");
    late["revision"] = json!(3);
    assert!(store.advance_creation(&late, None).is_err());
    Ok(())
}

#[test]
fn deletion_and_failed_writes_cannot_restore_stale_descriptors() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("host.db");
    let mut store = Store::open(&path)?;
    let connection = rusqlite::Connection::open(&path)?;
    connection.execute_batch(
        "INSERT INTO projects(id,name,root,kind) VALUES('p','test','/fixture','directory');
         INSERT INTO workspaces(id,project_id,name,cwd,kind) VALUES('w','p','test','/fixture','directory');
         INSERT INTO agents(id,workspace_id,provider,title,status,background) VALUES('a','w','codex','old','idle',0)"
    )?;
    let mut next = json!({"kind":"agent","idempotencyKey":"operation","phase":"accepted",
        "workspaceId":"w","agentId":null,"revision":0,"error":null});
    store.claim_creation(&[2; 32], &next)?;
    next["phase"] = json!("agent_ready");
    next["revision"] = json!(1);
    next["agentId"] = json!("a");
    next["agent"] = json!({"id":"a","title":"sensitive old title"});
    store.advance_creation(&next, Some("prompt"))?;
    connection.execute("DELETE FROM agents WHERE id='a'", [])?;
    next["phase"] = json!("completed");
    next["revision"] = json!(2);
    assert!(store.advance_creation(&next, None).is_err());
    let failed = store.fail_creation("agent", "operation", "launch_failed", false)?;
    assert_eq!(failed["revision"], 2);
    assert_eq!(failed["failedStage"], "prompt");
    assert!(failed.get("agent").is_none());
    assert_eq!(
        store.fail_creation("agent", "operation", "late_failure", true)?,
        failed
    );
    Ok(())
}
