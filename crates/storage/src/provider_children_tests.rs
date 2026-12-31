use super::*;
use crate::Workspace;
use tempfile::TempDir;

const OWNER: &str = "agt_owner";
const OTHER: &str = "agt_other";
const ROOT: &str = "provider-root-owner";
const OTHER_ROOT: &str = "provider-root-other";
const THREAD: &str = "private-provider-child-thread";
const ITEM: &str = "private-provider-tool-item";

fn fixture() -> Result<(TempDir, Store, String)> {
    let directory = tempfile::tempdir()?;
    let mut store = Store::open(&directory.path().join("host.db"))?;
    let cwd = directory.path().to_str().context("fixture path")?;
    let project = store.register(cwd, "Fixture", false)?;
    let workspace = store.create_workspace(
        "fixture-workspace",
        Workspace {
            id: String::new(),
            project_id: project.id,
            name: "Fixture".into(),
            cwd: cwd.into(),
            kind: "directory".into(),
            archived: false,
            background: false,
        },
    )?;
    for (id, provider, session, internal) in [
        (OWNER, "codex", ROOT, false),
        (OTHER, "codex", OTHER_ROOT, false),
        ("non-codex", "other", "other-root", false),
        ("internal", "codex", "internal-provider-root", true),
    ] {
        store.0.execute(
            "INSERT INTO agents(id,workspace_id,provider,title,status,session_id,background,internal)
             VALUES (?1,?2,?3,'Fixture','running',?4,0,?5)",
            params![id,workspace.id,provider,session,internal],
        )?;
    }
    Ok((directory, store, workspace.id))
}

fn obs(thread: &str, parent: &str, call: &str, update: Value) -> Value {
    json!({"thread_id":thread,"parent_thread_id":parent,"call_id":call,"update":update})
}

fn started(thread: &str, parent: &str, call: &str) -> Value {
    obs(thread, parent, call, json!({"type":"started"}))
}

fn delta(text: &str) -> Value {
    obs(
        THREAD,
        ROOT,
        "call-spawn",
        json!({"type":"text_delta","text":text}),
    )
}

fn status(status: &str) -> Value {
    obs(
        THREAD,
        ROOT,
        "call-spawn",
        json!({"type":"status","status":status}),
    )
}

#[test]
fn persisted_children_keep_opaque_identity_and_order_and_use_typed_updates() -> Result<()> {
    let (dir, mut store, _) = fixture()?;
    let start = started(THREAD, ROOT, "call-spawn");
    let updates = store.observe_child(OWNER, &start)?;
    assert_eq!(updates[0]["kind"], "upsert");
    let descriptor = &updates[0]["subagent"];
    let parent = descriptor["id"].as_str().unwrap();
    assert!(parent.starts_with("child_") && !descriptor.to_string().contains(THREAD));
    assert_eq!(descriptor["toolCallId"], "call-spawn");
    assert_eq!(descriptor["status"], "running");
    assert!(descriptor["parentSubagentId"].is_null());
    assert!(store.observe_child(OWNER, &start)?.is_empty());

    let nested = store.observe_child(
        OWNER,
        &started("nested-provider-private", THREAD, "call-nested"),
    )?;
    assert_eq!(nested[0]["subagent"]["parentSubagentId"], parent);
    assert_eq!(store.provider_children(OWNER)?.len(), 2);
    assert_eq!(store.provider_children(OWNER)?[0]["id"], parent);
    let text = store.observe_child(OWNER, &delta("Hello\tchild"))?;
    let epoch = text[0]["epoch"].as_str().unwrap();
    assert_eq!(text[0]["seq"], 1);
    assert_eq!(
        text[0]["item"],
        json!({"type":"assistant_message","text":"Hello\tchild"})
    );

    let tool = |completed| {
        obs(
            THREAD,
            ROOT,
            "call-spawn",
            json!({
                "type":"tool","item_id":ITEM,"kind":"command_execution","completed":completed
            }),
        )
    };
    let running = store.observe_child(OWNER, &tool(false))?;
    let completed = store.observe_child(OWNER, &tool(true))?;
    assert!(store.observe_child(OWNER, &tool(true))?.is_empty());
    assert!(store.observe_child(OWNER, &tool(false))?.is_empty());
    assert_eq!(running[0]["item"]["callId"], completed[0]["item"]["callId"]);
    assert_eq!(running[0]["item"]["status"], "running");
    assert_eq!(completed[0]["item"]["status"], "completed");
    assert!(!running[0].to_string().contains(ITEM));
    assert_eq!(
        running[0]["item"]["detail"],
        json!({"type":"plain_text","label":"Command execution"})
    );
    let canceled = store.observe_child(OWNER, &status("cancelled"))?;
    assert_eq!(canceled[0]["subagent"]["status"], "canceled");
    assert!(store.observe_child(OWNER, &status("running"))?.is_empty());
    assert!(store.observe_child(OWNER, &status("cancelled"))?.is_empty());

    drop(store);
    let store = Store::open(&dir.path().join("host.db"))?;
    assert_eq!(store.provider_children(OWNER)?[0]["id"], parent);
    assert_eq!(store.provider_children(OWNER)?[0]["status"], "canceled");
    let page = store.provider_child_page(OWNER, parent, &json!({"requestId":"reopen"}))?;
    assert_eq!(page["epoch"], epoch);
    assert_eq!(page["window"], json!({"minSeq":1,"maxSeq":3,"nextSeq":4}));
    assert_eq!(page["rows"].as_array().unwrap().len(), 3);
    assert!(page["error"].is_null());
    Ok(())
}

#[test]
fn startup_recovery_settles_stale_native_children_without_changing_history() -> Result<()> {
    let (dir, mut store, _) = fixture()?;
    let running = store.observe_child(OWNER, &started(THREAD, ROOT, "call-spawn"))?;
    let child = running[0]["subagent"]["id"].as_str().unwrap();
    store.observe_child(OWNER, &delta("persisted output"))?;
    store.observe_child(OWNER, &started("nested-fixture", THREAD, "call-nested"))?;
    store.observe_child(OTHER, &started("other-child", OTHER_ROOT, "other-call"))?;
    store.observe_child(
        OTHER,
        &obs(
            "other-child",
            OTHER_ROOT,
            "other-call",
            json!({"type":"status","status":"completed"}),
        ),
    )?;
    let original = store.provider_child_page(OWNER, child, &json!({"requestId":"fixture"}))?;
    drop(store);
    let mut store = Store::open(&dir.path().join("host.db"))?;
    store.recover()?;
    let children = store.provider_children(OWNER)?;
    assert_eq!(children.len(), 2);
    assert!(children.iter().all(|row| row["status"] == "canceled"));
    assert_eq!(store.provider_children(OTHER)?[0]["status"], "completed");
    let recovered = store.provider_child_page(OWNER, child, &json!({"requestId":"fixture"}))?;
    assert_eq!(recovered["rows"], original["rows"]);
    assert_eq!(recovered["window"], original["window"]);
    store.recover()?;
    assert_eq!(store.provider_children(OWNER)?, children);
    Ok(())
}

#[test]
fn unrelated_or_replaced_session_cannot_claim_children_and_no_untyped_data_is_stored() -> Result<()>
{
    let (_, mut store, workspace) = fixture()?;
    assert!(
        store
            .observe_child(OWNER, &delta("seen before start"))
            .is_err()
    );
    assert!(
        store
            .observe_child(OWNER, &started(THREAD, OTHER_ROOT, "call-spawn"))
            .is_err()
    );
    assert!(
        store
            .observe_child(OWNER, &started(OTHER_ROOT, ROOT, "call-spawn"))
            .is_err()
    );
    assert!(
        store
            .observe_child("non-codex", &started(THREAD, "other-root", "call-spawn"))
            .is_err()
    );
    assert!(
        store
            .observe_child(
                "internal",
                &started(THREAD, "internal-provider-root", "call-spawn")
            )
            .is_err()
    );
    let seed = started(THREAD, ROOT, "call-spawn");
    let created = store.observe_child(OWNER, &seed)?;
    let child = created[0]["subagent"]["id"].as_str().unwrap();
    assert!(
        store
            .observe_child(OTHER, &started(THREAD, OTHER_ROOT, "call-spawn"))
            .is_err()
    );
    assert!(
        store
            .observe_child(OTHER, &started("other-nested", THREAD, "call-nested"))
            .is_err()
    );
    assert!(
        store
            .observe_child(OWNER, &started(THREAD, ROOT, "another-call"))
            .is_err()
    );
    assert!(store.provider_children(OTHER)?.is_empty());
    assert!(
        store
            .provider_child_page(OTHER, child, &json!({"requestId":"cross"}))
            .is_err()
    );
    assert!(
        store
            .provider_child_page(
                OWNER,
                child,
                &json!({"requestId":"cross","parentAgentId":OTHER})
            )
            .is_err()
    );
    for update in [
        json!({"type":"reasoning_delta","text":"private"}),
        json!({"type":"tool","item_id":"item","kind":"file_change", "completed":true,"args":"private"}),
    ] {
        assert!(
            store
                .observe_child(OWNER, &obs(THREAD, ROOT, "call-spawn", update))
                .is_err()
        );
    }
    store.0.execute(
        "UPDATE agents SET session_id='replacement' WHERE id=?1",
        [OWNER],
    )?;
    assert!(store.observe_child(OWNER, &seed).is_err());
    assert!(
        store
            .observe_child(
                OWNER,
                &started("nested-after-switch", THREAD, "call-nested")
            )
            .is_err()
    );
    assert_eq!(store.provider_children(OWNER)?.len(), 1);
    store
        .0
        .execute("UPDATE workspaces SET archived=1 WHERE id=?1", [&workspace])?;
    assert!(
        store
            .observe_child(OWNER, &started("new-child", "replacement", "call"))
            .is_err()
    );
    Ok(())
}

#[test]
fn before_after_and_stale_or_evicted_cursors_have_bounded_pages() -> Result<()> {
    let (_, mut store, _) = fixture()?;
    let out = store.observe_child(OWNER, &started(THREAD, ROOT, "call-spawn"))?;
    let child = out[0]["subagent"]["id"].as_str().unwrap();
    for seq in 1..=RETAINED + 3 {
        let change = store.observe_child(OWNER, &delta(&format!("line {seq}")))?;
        assert_eq!(change[0]["seq"], seq);
    }
    let read = |input: Value| store.provider_child_page(OWNER, child, &input);
    let tail = read(json!({"requestId":"tail","limit":2}))?;
    let epoch = tail["epoch"].as_str().unwrap();
    let seqs = |page: &Value| {
        page["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["seq"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(seqs(&tail), vec![RETAINED + 2, RETAINED + 3]);
    assert_eq!(
        tail["window"],
        json!({"minSeq":4,"maxSeq":RETAINED+3,"nextSeq":RETAINED+4})
    );
    assert_eq!(tail["hasOlder"], true);
    assert_eq!(tail["hasNewer"], false);
    let before = read(
        json!({"requestId":"before","direction":"before","limit":2,"cursor":tail["startCursor"]}),
    )?;
    assert_eq!(seqs(&before), vec![RETAINED, RETAINED + 1]);
    assert_eq!(before["hasNewer"], true);
    let after = read(
        json!({"requestId":"after","direction":"after","limit":2,"cursor":before["endCursor"]}),
    )?;
    assert_eq!(seqs(&after), seqs(&tail));
    let reset = read(
        json!({"requestId":"reset","direction":"after","limit":2,"cursor":{"epoch":"other","seq":0}}),
    )?;
    assert_eq!(seqs(&reset), seqs(&tail));
    assert_eq!(reset["staleCursor"], true);
    assert_eq!(reset["gap"], false);
    assert_eq!(reset["reset"], true);
    let lost = read(
        json!({"requestId":"lost","direction":"after","limit":2,"cursor":{"epoch":epoch,"seq":1}}),
    )?;
    assert_eq!(seqs(&lost), seqs(&tail));
    assert_eq!(lost["staleCursor"], false);
    assert_eq!(lost["gap"], true);
    assert_eq!(lost["reset"], true);
    let max = read(json!({"requestId":"bounded","limit":1_000_000}))?;
    assert_eq!(max["rows"].as_array().unwrap().len(), MAX_PAGE as usize);
    Ok(())
}

#[test]
fn foreign_keys_remove_nested_history_with_parent_and_reject_cross_owner_links() -> Result<()> {
    let (_, mut store, _) = fixture()?;
    let out = store.observe_child(OWNER, &started(THREAD, ROOT, "call-spawn"))?;
    let parent = out[0]["subagent"]["id"].as_str().unwrap();
    store.observe_child(
        OWNER,
        &started("nested-provider-private", THREAD, "call-nested"),
    )?;
    store.observe_child(OWNER, &delta("redacted fixture text"))?;
    store.observe_child(
        OWNER,
        &obs(
            THREAD,
            ROOT,
            "call-spawn",
            json!({
                "type":"tool","item_id":ITEM,"kind":"mcp_tool_call","completed":false
            }),
        ),
    )?;
    assert!(
        store
            .0
            .execute(
                "UPDATE provider_children SET parent_subagent_id=?1 WHERE parent_agent_id=?2",
                params![parent, OTHER],
            )
            .is_ok()
    );
    let other = store.observe_child(OTHER, &started("other-child", OTHER_ROOT, "other-call"))?;
    let other = other[0]["subagent"]["id"].as_str().unwrap();
    assert!(
        store
            .0
            .execute(
                "UPDATE provider_children SET parent_subagent_id=?1 WHERE id=?2",
                params![parent, other],
            )
            .is_err()
    );

    store.0.execute("DELETE FROM agents WHERE id=?1", [OWNER])?;
    assert!(store.provider_children(OWNER).is_err());
    assert_eq!(store.provider_children(OTHER)?.len(), 1);
    for table in ["provider_child_items", "provider_child_tools"] {
        let count = store
            .0
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get::<_, i64>(0)
            })?;
        assert_eq!(count, 0, "{table}");
    }
    assert!(
        store
            .0
            .prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none()
    );
    Ok(())
}

#[test]
fn preserves_a_full_utf8_delta_in_contiguous_bounded_rows() -> Result<()> {
    let (directory, mut store, _) = fixture()?;
    let created = store.observe_child(OWNER, &started(THREAD, ROOT, "call-spawn"))?;
    let child = created[0]["subagent"]["id"].as_str().unwrap();
    let prefix = "x".repeat(MAX_TEXT - 1);
    let data = format!(
        "{prefix}{}",
        "\u{1f642}".repeat((MAX_DELTA - prefix.len()) / 4)
    );
    assert!(data.len() > MAX_DELTA - 4 && data.len() <= MAX_DELTA);
    let updates = store.observe_child(OWNER, &delta(&data))?;
    assert!(updates.len() > 1);
    let mut rebuilt = String::new();
    for (index, row) in updates.iter().enumerate() {
        let text = row["item"]["text"].as_str().unwrap();
        assert!(text.len() <= MAX_TEXT);
        assert_eq!(row["seq"], index + 1);
        rebuilt.push_str(text);
    }
    assert_eq!(rebuilt, data);
    assert!(
        store
            .observe_child(OWNER, &delta(&"x".repeat(MAX_DELTA + 1)))
            .is_err()
    );
    drop(store);
    let store = Store::open(&directory.path().join("host.db"))?;
    let initial =
        store.provider_child_page(OWNER, child, &json!({"requestId":"full","limit":1}))?;
    assert_eq!(initial["projection"], "projected");
    assert_eq!(initial["window"]["maxSeq"], updates.len());
    let following = store.provider_child_page(
        OWNER,
        child,
        &json!({
            "requestId":"following","cursor":{"epoch":initial["epoch"],"seq":1}
        }),
    )?;
    assert_eq!(following["direction"], "after");
    assert_eq!(following["rows"][0]["seq"], 2);
    let text: String = following["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["item"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(text, &data[MAX_TEXT - 1..]);
    Ok(())
}

#[test]
fn only_a_proven_new_turn_reopens_a_completed_child() -> Result<()> {
    let (directory, mut store, _) = fixture()?;
    let spawned = started(THREAD, ROOT, "call-spawn");
    let created = store.observe_child(OWNER, &spawned)?;
    let child = created[0]["subagent"]["id"].as_str().unwrap();
    let original = obs(
        THREAD,
        ROOT,
        "call-spawn",
        json!({"type":"turn_started","turn_id":"one"}),
    );
    store.observe_child(OWNER, &original)?;
    let first = store.observe_child(OWNER, &delta("first turn"))?;
    assert_eq!(
        store.observe_child(OWNER, &status("completed"))?[0]["subagent"]["status"],
        "completed"
    );
    drop(store);

    let mut store = Store::open(&directory.path().join("host.db"))?;
    assert!(store.observe_child(OWNER, &spawned)?.is_empty());
    assert!(store.observe_child(OWNER, &status("running"))?.is_empty());
    assert!(store.observe_child(OWNER, &original)?.is_empty());
    assert!(store.observe_child(OWNER, &delta("late text"))?.is_empty());
    let turn = |thread, parent, call| {
        obs(
            thread,
            parent,
            call,
            json!({"type":"turn_started","turn_id":"two"}),
        )
    };
    assert!(
        store
            .observe_child(OWNER, &turn("unknown", ROOT, "call-spawn"))
            .is_err()
    );
    assert!(
        store
            .observe_child(OWNER, &turn(THREAD, ROOT, "other-call"))
            .is_err()
    );
    assert!(
        store
            .observe_child(OTHER, &turn(THREAD, OTHER_ROOT, "call-spawn"))
            .is_err()
    );
    let new_turn = turn(THREAD, ROOT, "call-spawn");
    let updates = store.observe_child(OWNER, &new_turn)?;
    assert_eq!(updates[0]["subagent"]["id"], child);
    assert_eq!(updates[0]["subagent"]["status"], "running");
    assert!(store.observe_child(OWNER, &new_turn)?.is_empty());
    let second = store.observe_child(OWNER, &delta("second turn"))?;
    assert_eq!(second[0]["seq"], 2);
    assert_eq!(second[0]["epoch"], first[0]["epoch"]);
    assert_eq!(
        store.observe_child(OWNER, &status("cancelled"))?[0]["subagent"]["status"],
        "canceled"
    );
    assert!(store.observe_child(OWNER, &new_turn)?.is_empty());
    Ok(())
}

#[test]
fn claude_history_upgrade_preserves_codex_children_and_cascades_private_plans() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("host.db");
    crate::schema::host_at_version(&path, 33)?;
    let db = Connection::open(&path)?;
    db.execute_batch(
        "INSERT INTO projects(id,name,root,kind) VALUES('p','Fixture','/synthetic','directory');
         INSERT INTO workspaces(id,project_id,name,cwd,kind)
           VALUES('w','p','Fixture','/synthetic','directory');
         INSERT INTO agents(id,workspace_id,provider,title,status,background)
           VALUES('a','w','codex','Fixture','idle',0);
         INSERT INTO provider_children(id,parent_agent_id,position,thread_key,root_key,call_id,epoch,status,depth)
           VALUES('old-child','a',1,zeroblob(32),zeroblob(32),'call','epoch','completed',1);",
    )?;
    drop(db);
    let store = Store::open(&path)?;
    let db = &store.0;
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        crate::schema::SCHEMA_VERSION
    );
    let (reader, provider, description): (i64, String, Option<String>) = db.query_row(
        "SELECT h.min_reader,c.provider,c.description FROM host h,provider_children c WHERE c.id='old-child'",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(
        (reader, provider.as_str(), description),
        (crate::schema::SCHEMA_VERSION, "codex", None)
    );
    db.execute_batch(
        "INSERT INTO timeline(agent_id,seq,kind,data) VALUES('a',1,'permission_resolved','{}');
         INSERT INTO claude_plan_history(agent_id,seq,markdown) VALUES('a',1,'synthetic private plan');
         DELETE FROM timeline WHERE agent_id='a' AND seq=1;",
    )?;
    assert!(store.claude_plan_markdown("a", 1)?.is_none());
    Ok(())
}
