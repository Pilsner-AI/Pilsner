#[path = "support/historical.rs"]
mod historical;
use pilsner_storage::*;
use serde_json::json;
fn prepare(db: &mut Store) -> anyhow::Result<Agent> {
    prepare_provider(db, "codex")
}

fn prepare_provider(db: &mut Store, provider: &str) -> anyhow::Result<Agent> {
    let root = std::env::current_dir()?.display().to_string();
    let p = db.register(&root, "orchard", false)?;
    let ws = Workspace {
        id: String::new(),
        project_id: p.id,
        name: "project".into(),
        cwd: root,
        kind: "directory".into(),
        archived: false,
        background: false,
    };
    let w = db.create_workspace("ws-create", ws.clone())?;
    assert_eq!(w, db.create_workspace("ws-create", ws)?);
    let a = Agent {
        id: String::new(),
        workspace_id: w.id,
        title: "Review".into(),
        status: "idle".into(),
        next_turn_pending: false,
        provider: provider.into(),
        model: None,
        mode_id: None,
        thinking_option_id: None,
        provider_options: Default::default(),
        last_usage: None,
        attention_reason: None,
        attention_timestamp: None,
        archived_at: None,
        labels: Default::default(),
        metadata: Default::default(),
        session_id: None,
        parent_id: None,
        background: false,
        archived: false,
        created: String::new(),
        updated: String::new(),
    };
    let (record, new) = db.create_agent("a-create", a.clone(), Some("review"))?;
    assert!(new);
    assert!(!db.create_agent("a-create", a.clone(), Some("review"))?.1);
    assert!(db.create_agent("a-create", a, Some("other")).is_err());
    Ok(record)
}

#[test]
fn hub_execution_receipts_are_private_and_durable() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let mut draft = prepare(&mut db)?;
    draft.id.clear();
    let launch = |db: &mut Store, key| {
        db.create_hub_execution_agent(
            CreationIdentity {
                key,
                requested: None,
            },
            draft.clone(),
            Some("hub prompt"),
            None,
            &PromptParts::default(),
            LaunchSettings::default(),
        )
    };

    let key = "hub-execution-wire-legacy";
    db.create_agent(key, draft.clone(), Some("hub prompt"))?;
    assert!(db.hub_execution_agent(key)?.is_none());
    assert!(launch(&mut db, key).is_err());

    let key = "hub-execution-wire-current";
    let (agent, created) = launch(&mut db, key)?;
    assert!(created);
    assert!(!db.has_agent_receipt(key)?);
    let (unrelated, _) = db.create_agent(key, draft.clone(), Some("hub prompt"))?;
    assert_ne!(agent.id, unrelated.id);
    drop(db);

    let mut db = Store::open(&path)?;
    assert_eq!(db.hub_execution_agent(key)?.unwrap().id, agent.id);
    let (same, created) = launch(&mut db, key)?;
    assert!(!created);
    assert_eq!(same.id, agent.id);
    assert_eq!(db.pending(&agent.id)?.len(), 1);
    Ok(())
}

#[test]
fn private_instructions_are_atomic_bound_to_the_provider_and_not_projected() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let mut draft = prepare(&mut db)?;
    assert!(db.agent_instructions(&draft.id, "codex")?.is_none());
    draft.id.clear();
    let instructions = "stay private\nsecond line";
    let create = |db: &mut Store, text: Option<&str>| {
        db.create_agent_with_instructions(
            "private-agent",
            draft.clone(),
            Some("hello"),
            None,
            &PromptParts::default(),
            text,
        )
    };
    assert!(create(&mut db, Some("  ")).is_err());
    assert!(create(&mut db, Some(&"x".repeat(32769))).is_err());
    assert!(!db.has_agent_receipt("private-agent")?);
    let (agent, created) = create(&mut db, Some(instructions))?;
    assert!(created);
    let backup = dir.path().join("copy.db");
    db.backup(&backup)?;
    drop(db);
    for path in [path, backup] {
        let mut db = Store::open(&path)?;
        let (same, created) = create(&mut db, Some(instructions))?;
        assert!(!created);
        assert_eq!(agent.id, same.id);
        assert!(create(&mut db, None).is_err());
        assert!(create(&mut db, Some("changed")).is_err());
        assert_eq!(
            db.agent_instructions(&agent.id, "codex")?.as_deref(),
            Some(instructions)
        );
        assert!(db.agent_instructions(&agent.id, "another-profile").is_err());
        let projection = json!([
            db.agents(false)?,
            db.agent(&agent.id)?,
            db.pending(&agent.id)?
        ]);
        assert!(!projection.to_string().contains("stay private"));
        assert_eq!(db.pending(&agent.id)?.len(), 1);
    }
    Ok(())
}

#[test]
fn private_mcp_servers_survive_backup_restart_and_never_project() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let mut draft = prepare(&mut db)?;
    draft.id.clear();
    let servers = json!({"local":{"type":"http","url":"http://127.0.0.1:8123/mcp","headers":{"Authorization":"Bearer secret"}}});
    let launch = LaunchSettings {
        tool_policy: None,
        instructions: None,
        mcp_servers: Some(&servers),
        environment: None,
        ..Default::default()
    };
    let (agent, created) = db.create_agent_with_launch(
        "mcp-private",
        draft,
        Some("hello"),
        None,
        &PromptParts::default(),
        launch,
    )?;
    assert!(created);
    assert_eq!(
        db.agent_mcp_servers(&agent.id, "codex")?,
        Some(servers.clone())
    );
    let projection = json!([
        db.agents(false)?,
        db.agent(&agent.id)?,
        db.pending(&agent.id)?
    ]);
    assert!(!projection.to_string().contains("Bearer secret"));
    let backup = dir.path().join("mcp-copy.db");
    db.backup(&backup)?;
    drop(db);
    let db = Store::open(&backup)?;
    assert_eq!(db.agent_mcp_servers(&agent.id, "codex")?, Some(servers));
    assert!(db.agent_mcp_servers(&agent.id, "other").is_err());
    Ok(())
}

#[test]
fn annotation_receipts_survive_edits_and_limits_leave_prior_state_intact() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let mut agent = prepare(&mut db)?;
    let mut ws = db.workspace(&agent.workspace_id)?;
    ws.id.clear();
    ws.name = "Review".into();
    let original = json!({"review":{"team":"A"},"branch":"private note"});
    let create = |db: &mut Store, metadata: &serde_json::Value| {
        db.create_workspace_with_metadata(
            "annotated-ws",
            ws.clone(),
            Some("Review".into()),
            metadata,
        )
    };
    let saved = create(&mut db, &original)?;
    db.annotate_workspace(
        &saved.id,
        "workspace.title.set.request",
        &json!({"title":"Renamed"}),
    )?;
    db.annotate_workspace(
        &saved.id,
        "workspace.metadata.update.request",
        &json!({"patch":{
        "review":{"state":"ready"},"branch":null,"labels":["only metadata"]}}),
    )?;
    let replay = create(&mut db, &original)?;
    assert_eq!(replay.id, saved.id);
    assert_eq!(replay.name, "Renamed");
    assert!(create(&mut db, &json!({"unexpected":true})).is_err());
    let fields = db.workspace_fields(&saved.id)?;
    assert_eq!(
        fields["metadata"],
        json!({"review":{"state":"ready"},"labels":["only metadata"]})
    );
    assert!(fields.get("labels").is_none() && fields.get("branch").is_none());
    assert!(
        db.annotate_workspace(
            &saved.id,
            "workspace.metadata.update.request",
            &json!({"patch":{"oversize":"z".repeat(65536)}})
        )
        .is_err()
    );
    assert_eq!(db.workspace_fields(&saved.id)?, fields);

    agent.id.clear();
    agent.workspace_id = saved.id;
    agent.metadata = entity_metadata(&original)?;
    let (stored, _) = db.create_agent("annotated-agent", agent.clone(), None)?;
    let changed =
        db.patch_agent_metadata(&stored.id, &json!({"review":{"team":"B"},"branch":null}))?;
    assert!(
        db.patch_agent_metadata(&stored.id, &json!({"remove":"a".repeat(65536)}))
            .is_err()
    );
    drop(db);
    let mut db = Store::open(&path)?;
    let (retry, new) = db.create_agent("annotated-agent", agent.clone(), None)?;
    assert!(!new);
    assert_eq!(changed, json!({"review":{"team":"B"}}));
    assert_eq!(json!(retry.metadata), changed);
    agent.metadata.clear();
    assert!(db.create_agent("annotated-agent", agent, None).is_err());
    Ok(())
}

#[test]
fn switched_claim_commits_one_segment_and_survives_lost_acknowledgement() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let id = prepare(&mut db)?.id;
    db.claim(&id)?;
    db.record(&id, "session_started", json!({"session_id":"old-session"}))?;
    db.record(&id, "text_delta", json!({"text":"prior work"}))?;
    let parts = PromptParts {
        provider_switch: Some(json!({"provider":"pi","model":"review"})),
        ..Default::default()
    };
    let (msg, _) =
        db.enqueue_with_parts(&id, "switch", "continue", Some("client-switch"), &parts)?;
    assert!(db.begin_attributed_steer(&id, &msg).is_err());
    db.record(&id, "completed", json!({}))?;
    assert!(db.claim(&id).is_err());
    assert!(db.claim_authorized(&id, "stale-head").is_err());
    assert_eq!(db.active_segment(&id)?, 0);
    assert_eq!(db.agent(&id)?.session_id.as_deref(), Some("old-session"));
    let claim = db.claim_authorized(&id, &msg)?.unwrap();
    let seq = claim.switch_marker.unwrap().seq;
    assert_eq!(claim.event.seq, seq + 1);
    assert!(claim.handoff.unwrap().contains("prior work"));
    drop(db);

    let mut db = Store::open(&path)?;
    assert_eq!(db.recover()?, 1);
    let target = db.agent(&id)?;
    assert_eq!(target.provider, "pi");
    assert!(target.session_id.is_none());
    assert_eq!(target.status, "error");
    assert_eq!(db.active_segment(&id)?, seq);
    assert_eq!(
        db.enqueue_with_parts(&id, "switch", "continue", Some("client-switch"), &parts)?,
        (msg, false)
    );
    let other = PromptParts {
        provider_switch: Some(json!({"provider":"codex"})),
        ..Default::default()
    };
    assert!(
        db.enqueue_with_parts(&id, "switch", "continue", Some("client-switch"), &other)
            .is_err()
    );
    assert!(db.next_dispatch(&id)?.is_none());
    let history = db.timeline(&id, seq - 1, 20)?;
    assert_eq!(
        history
            .iter()
            .map(|row| row.kind.as_str())
            .collect::<Vec<_>>(),
        ["provider_switch", "user_message", "interrupted"]
    );
    assert!(!serde_json::to_string(&history)?.contains("prior work"));
    Ok(())
}

#[test]
fn launch_environment_is_bound_to_one_provider_and_one_receipt() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let mut draft = prepare(&mut db)?;
    draft.id.clear();
    let values =
        std::collections::BTreeMap::from([("ATLAS_REGION".into(), "fixture-setting".into())]);
    let (created, new) = db.create_agent_with_launch(
        "environment",
        draft.clone(),
        Some("hello"),
        None,
        &PromptParts::default(),
        LaunchSettings {
            instructions: None,
            mcp_servers: None,
            environment: Some(&values),
            tool_policy: None,
            ..Default::default()
        },
    )?;
    assert!(new);
    assert!(
        db.create_agent("environment", draft, Some("hello"))
            .is_err()
    );
    let backup = dir.path().join("backup.db");
    db.backup(&backup)?;
    drop(db);
    for file in [path, backup] {
        let db = Store::open(&file)?;
        assert_eq!(
            db.agent_environment(&created.id, &created.provider)?,
            values
        );
        assert!(
            db.agent_environment(&created.id, "other-profile")?
                .is_empty()
        );
        assert!(!serde_json::to_string(&db.agent(&created.id)?)?.contains("fixture-setting"));
    }
    Ok(())
}

#[test]
fn schema_upgrade_keeps_queued_work_and_limits_new_schemas_to_their_turn() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let seed = path.with_file_name("seed.db");
    let mut db = Store::open(&seed)?;
    let first = prepare(&mut db)?;
    drop(db);
    historical::seeded(&seed, &path, 21)?;
    let mut db = Store::open(&path)?;
    historical::assert_current(&rusqlite::Connection::open(&path)?)?;
    let existing = db.claim_with_parts(&first.id)?.unwrap();
    assert_eq!(existing.text, "review");
    assert!(existing.parts.output_schema.is_none());
    let schema = json!({"type":"object","description":"private-output-contract"});
    let parts = PromptParts {
        output_schema: Some(schema.clone()),
        ..Default::default()
    };
    let mut draft = first;
    draft.id.clear();
    let (agent, _) =
        db.create_agent_with_parts("schema", draft.clone(), Some("report"), None, &parts)?;
    assert!(
        db.create_agent_with_parts(
            "schema",
            draft,
            Some("report"),
            None,
            &PromptParts::default()
        )
        .is_err()
    );
    let pending = db.pending(&agent.id)?;
    assert!(!serde_json::to_string(&pending)?.contains("private-output-contract"));
    let id = pending[0].id.clone();
    drop(db);
    let mut db = Store::open(&path)?;
    assert!(db.pending_has_parts(&agent.id, &id)?);
    assert!(db.begin_steer(&agent.id, &id).is_err());
    let claim = db.claim_with_parts(&agent.id)?.unwrap();
    assert_eq!(claim.parts.output_schema.as_ref(), Some(&schema));
    assert!(
        !claim
            .event
            .data
            .to_string()
            .contains("private-output-contract")
    );
    Ok(())
}

#[test]
fn rich_queue_edit_recovery_receipt_and_cleanup() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let agent = prepare(&mut db)?.id;
    db.claim(&agent)?;
    let mut parts = PromptParts {
        sender: None,
        provider_switch: None,
        output_schema: None,
        turn_trigger: None,
        attachments: vec![json!({"type":"text","text":"private context","mimeType":"text/plain"})],
        images: vec![json!({"mimeType":"image/png","data":"opaque-fixture"})],
    };
    let (msg, new) = db.enqueue_with_parts(&agent, "key", "draft", Some("client"), &parts)?;
    assert!(new);
    assert!(db.pending_has_parts(&agent, &msg)?);
    assert!(db.begin_steer(&agent, &msg).is_err());
    assert!(
        !db.enqueue_with_parts(&agent, "key", "draft", Some("client"), &parts)?
            .1
    );
    assert!(db.enqueue(&agent, "key", "draft").is_err());
    parts.images[0]["data"] = json!("other");
    assert!(
        db.enqueue_with_parts(&agent, "key", "draft", Some("client"), &parts)
            .is_err()
    );
    db.update_pending(&agent, &msg, "edit", Some("revised"))?;
    drop(db);
    let mut db = Store::open(&path)?;
    assert_eq!(db.recover()?, 1);
    let queue = db.client_queue(&agent)?;
    assert_eq!(queue.len(), 1);
    assert!(queue[0].held);
    assert_eq!(queue[0].id, "client");
    assert_eq!(queue[0].prompt, "revised");
    assert_eq!(queue[0].image_count, 1);
    assert_eq!(queue[0].attachments, parts.attachments);
    assert!(!serde_json::to_string(&queue)?.contains("opaque-fixture"));
    assert!(db.claim_with_parts(&agent)?.is_none());
    db.update_pending(&agent, &msg, "promote", None)?;
    assert!(db.claim(&agent).is_err());
    let claim = db.claim_with_parts(&agent)?.unwrap();
    assert_eq!(claim.text, "revised");
    assert_eq!(claim.parts.attachments, parts.attachments);
    assert_eq!(claim.parts.images[0]["data"], "opaque-fixture");
    assert_eq!(
        claim.event.data,
        json!({"text":"revised","clientMessageId":"client","turnId":msg,"attachmentCount":1,"imageCount":1})
    );
    drop(db);
    let mut db = Store::open(&path)?;
    assert_eq!(db.recover()?, 1);
    assert!(db.pending(&agent)?.is_empty());
    assert!(db.claim_with_parts(&agent)?.is_none());
    let conn = rusqlite::Connection::open(&path)?;
    assert_eq!(
        conn.query_row("SELECT count(*) FROM queue_images", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn rich_creation_is_atomic_even_when_private_storage_rejects_it() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let seed = prepare(&mut db)?;
    let mut parts = PromptParts {
        images: vec![json!({"data":"test"}); 9],
        ..Default::default()
    };
    assert!(
        db.create_agent_with_parts("key", seed.clone(), Some(""), None, &parts)
            .is_err()
    );
    assert!(!db.has_agent_receipt("key")?);
    assert_eq!(db.agents(false)?.len(), 1);
    parts.images.truncate(1);
    let (created, new) = db.create_agent_with_parts("key", seed.clone(), Some(""), None, &parts)?;
    assert!(new);
    assert!(
        !db.create_agent_with_parts("key", seed.clone(), Some(""), None, &parts)?
            .1
    );
    assert!(
        db.create_agent_with_message("key", seed, Some(""), None)
            .is_err()
    );
    let msg = db.pending(&created.id)?.remove(0);
    db.update_pending(&created.id, &msg.id, "remove", None)?;
    let conn = rusqlite::Connection::open(&path)?;
    assert_eq!(
        conn.query_row("SELECT count(*) FROM queue_images", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn archived_history_paging_survives_restoring_the_previous_boundary() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("host.db");
    let mut db = Store::open(&path)?;
    let mut seed = prepare(&mut db)?;
    db.claim(&seed.id)?;
    db.record(&seed.id, "completed", json!({}))?;
    let mut ids = vec![];
    for i in 0..4 {
        seed.title = format!("Archive {i}");
        seed.parent_id = (i == 3).then(|| seed.id.clone());
        let (row, _) = db.create_agent(&format!("item-{i}"), seed.clone(), None)?;
        let archived = db.archive_agent(&row.id, true)?;
        assert!(archived.archived_at.is_some());
        assert_eq!(
            db.archive_agent(&row.id, true)?.archived_at,
            archived.archived_at
        );
        ids.push(row.id);
    }
    drop(db);
    let mut db = Store::open(&path)?;
    let mut request = json!({"filter":{"archivedOnly":true,"workspaceId":seed.workspace_id,
        "excludeSubagents":true},"search":"archIVE",
        "sort":[{"key":"title","direction":"asc"}],"page":{"limit":1}});
    for (i, id) in ids.iter().take(3).enumerate() {
        let page = db.history(&request)?;
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].agent.id, *id);
        assert_eq!(page.next.is_some(), i < 2);
        if let Some(cursor) = page.next {
            request["page"]["cursor"] = json!(cursor);
            let mut foreign = request.clone();
            foreign["filter"]["workspaceId"] = json!("another");
            assert!(db.history(&foreign).is_err());
        }
        assert!(db.archive_agent(id, false)?.archived_at.is_none());
    }
    let page = db.history(&json!({"filter":{"archivedOnly":true}}))?;
    assert_eq!(page.entries.len(), 1);
    assert_eq!(page.entries[0].agent.id, ids[3]);
    Ok(())
}

#[test]
fn configuration_does_not_race_a_claim_or_another_edit() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("host.db");
    let mut db = Store::open(&file)?;
    let original = prepare(&mut db)?;
    let mut proposed = original.clone();
    proposed.thinking_option_id = Some("high".into());
    assert!(db.configure_agent(&original, &proposed).is_err());
    db.claim(&original.id)?;
    assert!(db.configure_agent(&original, &proposed).is_err());
    db.record(&original.id, "completed", json!({}))?;
    db.configure_agent(&original, &proposed)?;
    assert!(db.configure_agent(&original, &original).is_err());
    drop(db);
    let db = Store::open(&file)?;
    assert_eq!(
        db.agent(&original.id)?.thinking_option_id.as_deref(),
        Some("high")
    );
    Ok(())
}

#[test]
fn settings_and_annotations_commit_together_without_losing_concurrent_labels() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("host.db");
    let mut db = Store::open(&file)?;
    let original = prepare(&mut db)?;
    let mut next = original.clone();
    next.model = Some("new-model".into());
    let edits = json!({"name":"Reviewed","labels":{"phase":"done"}});
    assert!(
        db.configure_agent_with_annotations(&original, &next, Some(&edits))
            .is_err()
    );
    assert_eq!(db.agent(&original.id)?, original);
    db.claim(&original.id)?;
    db.record(&original.id, "completed", json!({}))?;
    db.update_agent(&original.id, &json!({"labels":{"other":"preserved"}}))?;
    let current = db.agent(&original.id)?;
    let invalid = json!({"name":"Partial","labels":{"invalid":true}});
    assert!(
        db.configure_agent_with_annotations(&original, &next, Some(&invalid))
            .is_err()
    );
    assert_eq!(db.agent(&original.id)?, current);
    let saved = db.configure_agent_with_annotations(&original, &next, Some(&edits))?;
    assert_eq!(saved.title, "Reviewed");
    assert_eq!(saved.model, next.model);
    assert_eq!(saved.labels["other"], "preserved");
    assert_eq!(saved.labels["phase"], "done");
    assert!(
        db.configure_agent_with_annotations(&original, &original, Some(&json!({"name":"Stale"})))
            .is_err()
    );
    drop(db);
    assert_eq!(Store::open(&file)?.agent(&original.id)?, saved);
    Ok(())
}

#[test]
fn provider_options_are_durable_and_part_of_create_and_edit_identity() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("host.db");
    let mut db = Store::open(&file)?;
    let mut agent = prepare(&mut db)?;
    agent
        .provider_options
        .insert("plan_mode".into(), json!(true));
    let (saved, _) = db.create_agent("with-options", agent.clone(), None)?;
    assert_eq!(saved.provider_options, agent.provider_options);
    assert!(!db.create_agent("with-options", agent.clone(), None)?.1);
    agent.provider_options.clear();
    assert!(db.create_agent("with-options", agent, None).is_err());
    let mut edited = saved.clone();
    edited
        .provider_options
        .insert("service_tier".into(), json!("priority"));
    db.configure_agent(&saved, &edited)?;
    assert!(db.configure_agent(&saved, &saved).is_err());
    drop(db);
    assert_eq!(
        Store::open(&file)?.agent(&saved.id)?.provider_options,
        edited.provider_options
    );
    Ok(())
}

#[test]
fn automatic_attention_survives_reopen_and_can_be_dismissed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let id = prepare(&mut db)?.id;
    assert!(db.claim(&id)?.is_some());
    let done = db.record(&id, "completed", json!({}))?;
    drop(db);

    let mut db = Store::open(&path)?;
    let agent = db.agent(&id)?;
    assert_eq!(agent.attention_reason.as_deref(), Some("finished"));
    assert_eq!(agent.attention_timestamp.as_deref(), Some(done.at.as_str()));
    assert_eq!(
        db.clear_agent_attention(std::slice::from_ref(&id), &[])?,
        std::slice::from_ref(&id)
    );
    db.record(&id, "text_delta", json!({"text":"late log output"}))?;
    db.record(&id, "completed", json!({}))?;
    assert!(db.agent(&id)?.attention_reason.is_none());
    drop(db);

    let mut db = Store::open(&path)?;
    assert_eq!(db.recover()?, 0);
    assert!(db.agent(&id)?.attention_timestamp.is_none());
    db.enqueue(&id, "try-again", "Continue")?;
    assert!(db.claim(&id)?.is_some());
    db.record(&id, "failed", json!({"message":"Provider failed"}))?;
    assert_eq!(db.agent(&id)?.attention_reason.as_deref(), Some("error"));
    db.enqueue(&id, "try-once-more", "Continue again")?;
    assert!(db.agent(&id)?.attention_reason.is_none());
    assert!(db.claim(&id)?.is_some());
    db.record(&id, "cancelled", json!({}))?;
    assert_eq!(db.agent(&id)?.attention_reason.as_deref(), Some("finished"));
    Ok(())
}

#[test]
fn automatic_attention_waits_for_ready_follow_ups_and_replacements() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(&dir.path().join("host.db"))?;
    let id = prepare(&mut db)?.id;
    assert!(db.claim(&id)?.is_some());
    db.enqueue(&id, "follow-up", "Continue")?;
    db.record(&id, "completed", json!({}))?;
    let agent = db.agent(&id)?;
    assert_eq!(agent.status, "initializing");
    assert!(agent.attention_reason.is_none());
    assert!(db.claim(&id)?.is_some());

    db.enqueue(&id, "replacement", "Start over")?;
    db.record_turn(&id, "cancelled", json!({}), true)?;
    assert!(db.agent(&id)?.attention_reason.is_none());
    assert!(db.claim(&id)?.is_some());

    db.enqueue(&id, "held-after-error", "Later")?;
    db.record(&id, "failed", json!({"message":"Provider failed"}))?;
    assert_eq!(db.agent(&id)?.attention_reason.as_deref(), Some("error"));
    let pending = db.pending(&id)?;
    assert_eq!(pending.len(), 1);
    assert!(pending[0].held);
    Ok(())
}

#[test]
fn deferred_attention_is_published_when_the_last_follow_up_is_removed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let id = prepare(&mut db)?.id;
    assert!(db.claim(&id)?.is_some());
    let (first, _) = db.enqueue(&id, "follow-up-first", "First")?;
    let (last, _) = db.enqueue(&id, "follow-up-last", "Last")?;
    let done = db.record(&id, "completed", json!({}))?;
    assert_eq!(done.data["nextTurnPending"], true);
    let persisted = db.timeline(&id, done.seq - 1, 1)?;
    assert!(persisted[0].data.get("nextTurnPending").is_none());
    assert!(!db.update_pending(&id, &first, "remove", None)?);
    assert_eq!(db.agent(&id)?.status, "initializing");
    assert!(db.agent(&id)?.next_turn_pending);
    assert!(db.agent(&id)?.attention_reason.is_none());
    drop(db);

    let mut db = Store::open(&path)?;
    assert!(db.update_pending(&id, &last, "remove", None)?);
    let agent = db.agent(&id)?;
    assert_eq!(agent.status, "idle");
    assert!(!agent.next_turn_pending);
    assert_eq!(agent.attention_reason.as_deref(), Some("finished"));
    assert_eq!(agent.attention_timestamp.as_deref(), Some(done.at.as_str()));

    db.clear_agent_attention(std::slice::from_ref(&id), &[])?;
    let (fresh, _) = db.enqueue(&id, "fresh", "Fresh")?;
    assert!(db.update_pending(&id, &fresh, "remove", None)?);
    assert!(db.agent(&id)?.attention_reason.is_none());
    Ok(())
}

#[test]
fn deferred_attention_is_consumed_by_stop_but_discarded_by_close_and_recovery() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let id = prepare(&mut db)?.id;
    assert!(db.claim(&id)?.is_some());
    let (saved, _) = db.enqueue(&id, "after-stop", "Later")?;
    db.record(&id, "completed", json!({}))?;
    assert!(db.hold(&id)?);
    assert_eq!(db.agent(&id)?.attention_reason.as_deref(), Some("finished"));
    db.clear_agent_attention(std::slice::from_ref(&id), &[])?;
    assert!(!db.hold(&id)?);
    assert!(db.agent(&id)?.attention_reason.is_none());
    assert!(!db.update_pending(&id, &saved, "promote", None)?);
    assert!(db.hold(&id)?);
    assert!(db.agent(&id)?.attention_reason.is_none());

    let start_and_defer =
        |db: &mut Store, start: &str, follow_up: &str| -> anyhow::Result<String> {
            db.enqueue(&id, start, "Start")?;
            assert!(db.claim(&id)?.is_some());
            let (waiting, _) = db.enqueue(&id, follow_up, "Follow")?;
            db.record(&id, "completed", json!({}))?;
            Ok(waiting)
        };
    start_and_defer(&mut db, "before-close", "discard-on-close")?;
    db.hold_for_close(&id)?;
    db.close_agent(&id)?;
    assert!(db.agent(&id)?.attention_reason.is_none());

    let waiting = start_and_defer(&mut db, "before-restart", "discard-on-restart")?;
    drop(db);
    let mut db = Store::open(&path)?;
    assert_eq!(db.recover()?, 1);
    assert!(db.agent(&id)?.attention_reason.is_none());
    assert!(!db.update_pending(&id, &waiting, "promote", None)?);
    assert!(db.hold(&id)?);
    assert!(db.agent(&id)?.attention_reason.is_none());
    Ok(())
}

#[test]
fn automatic_attention_ignores_background_and_restart_repairs() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let agent = prepare(&mut db)?;
    let foreground = agent.id.clone();
    let (background, _) = db.create_agent(
        "create-background",
        Agent {
            background: true,
            ..agent
        },
        Some("background"),
    )?;
    assert!(db.claim(&background.id)?.is_some());
    db.record(&background.id, "completed", json!({}))?;
    assert!(db.agent(&background.id)?.attention_reason.is_none());
    db.enqueue(&background.id, "background-retry", "Continue")?;
    db.record(&background.id, "failed", json!({"message":"Launch failed"}))?;
    assert!(db.agent(&background.id)?.attention_reason.is_none());

    assert!(db.claim(&foreground)?.is_some());
    drop(db);
    let mut db = Store::open(&path)?;
    assert_eq!(db.recover()?, 1);
    let interrupted = db.agent(&foreground)?;
    assert_eq!(interrupted.status, "error");
    assert!(interrupted.attention_reason.is_none());
    assert_eq!(db.recover()?, 0);
    Ok(())
}

#[test]
fn accepted_work_is_never_automatically_resent_after_crash() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let dbfile = dir.path().join("host.db");
    let mut db = Store::open(&dbfile)?;
    let host = db.server_id()?;
    let agent = prepare(&mut db)?.id;
    assert_eq!(db.claim(&agent)?.unwrap().0, "review");
    assert!(db.claim(&agent)?.is_none());
    db.record(&agent, "session_started", json!({"session_id":"native-01"}))?;
    let (pending, _) = db.enqueue(&agent, "follow-up", "publish")?;
    drop(db);
    let mut db = Store::open(&dbfile)?;
    assert_eq!(db.server_id()?, host);
    assert_eq!(db.recover()?, 1);
    assert_eq!(db.recover()?, 0);
    assert_eq!(db.agent(&agent)?.session_id.as_deref(), Some("native-01"));
    assert!(db.claim(&agent)?.is_none());
    assert_eq!(db.pending(&agent)?[0].id, pending);
    assert!(db.pending(&agent)?[0].held);
    assert!(!db.enqueue(&agent, "follow-up", "publish")?.1);
    assert!(db.enqueue(&agent, "follow-up", "other").is_err());
    assert_eq!(db.timeline(&agent, 2, 10)?[0].kind, "interrupted");
    db.update_pending(&agent, &pending, "edit", Some("review more"))?;
    db.update_pending(&agent, &pending, "promote", None)?;
    assert_eq!(db.claim(&agent)?.unwrap().0, "review more");
    db.record(&agent, "completed", json!({}))?;
    let dest = dir.path().join("backup.db");
    db.backup(&dest)?;
    let copy = Store::open(&dest)?;
    assert_eq!(copy.timeline(&agent, 0, 100)?, db.timeline(&agent, 0, 100)?);
    Ok(())
}

#[test]
fn delivery_outcomes_survive_steering_interruption_and_recovery() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("host.db");
    let mut db = Store::open(&file)?;
    let id = prepare(&mut db)?.id;
    db.claim(&id)?;
    let send = |db: &mut Store, key: &str| {
        db.enqueue_with_intent(&id, key, key, None, &PromptParts::default(), Some("steer"))
    };
    let (steer, _) = send(&mut db, "steer")?;
    db.begin_steer(&id, &steer)?;
    db.finish_steer(&id, &steer, SteerResult::Delivered)?;
    let (interrupted, _) = send(&mut db, "follow-up")?;
    db.record(&id, "completed", json!({}))?;
    db.claim(&id)?;
    let (held, _) = send(&mut db, "held")?;
    drop(db);
    let mut db = Store::open(&file)?;
    assert_eq!(db.recover()?, 1);
    assert_eq!(db.send_outcome(&id, &steer)?.as_deref(), Some("completed"));
    assert_eq!(
        db.send_outcome(&id, &interrupted)?.as_deref(),
        Some("interrupted")
    );
    assert_eq!(db.send_outcome(&id, &held)?.as_deref(), Some("held"));
    assert_eq!(db.send_outcome("different-agent", &held)?, None);
    assert!(!send(&mut db, "held")?.1);
    assert!(db.claim(&id)?.is_none());
    db.update_pending(&id, &held, "promote", None)?;
    assert_eq!(db.claim(&id)?.unwrap().0, "held");
    db.record(&id, "completed", json!({}))?;
    assert_eq!(db.send_outcome(&id, &held)?.as_deref(), Some("completed"));
    assert_eq!(
        db.send_outcome(&id, &interrupted)?.as_deref(),
        Some("interrupted")
    );
    Ok(())
}

#[test]
fn new_messages_do_not_release_held_prompts() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("host.db");
    let mut db = Store::open(&file)?;
    let id = prepare(&mut db)?.id;
    db.hold(&id)?;
    assert_eq!(db.agent(&id)?.status, "idle");
    let held = db.pending(&id)?[0].id.clone();
    drop(db);
    let mut db = Store::open(&file)?;
    db.enqueue_with_message(&id, "fresh", "new work", Some("browser-msg"))?;
    drop(db);
    let mut db = Store::open(&file)?;
    let (text, event) = db.claim(&id)?.unwrap();
    assert_eq!(text, "new work");
    assert_eq!(event.data["clientMessageId"], "browser-msg");
    db.record(&id, "completed", json!({}))?;
    assert!(db.claim(&id)?.is_none());
    assert!(db.pending(&id)?[0].held);
    db.update_pending(&id, &held, "promote", None)?;
    assert_eq!(db.claim(&id)?.unwrap().0, "review");
    Ok(())
}

#[test]
fn interrupted_rewind_never_redispatches_and_cannot_race_new_work() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let a = prepare(&mut db)?;
    let id = &a.id;
    db.claim(id)?;
    db.record(id, "session_started", json!({"session_id":"native-01"}))?;
    db.record(id, "completed", json!({}))?;
    let pending = db.reserve_rewind(id, "request", 1)?.unwrap();
    assert_eq!(db.retirement_count(id, None)?, 0);
    assert!(db.enqueue(id, "later", "more").is_err());
    assert!(db.archive_agent(id, true).is_err());
    let blocked = db
        .set_workspace_archived(&a.workspace_id, true)
        .unwrap_err();
    assert!(
        blocked
            .to_string()
            .contains("conversation rewind unresolved")
    );
    assert!(!db.workspace(&a.workspace_id)?.archived);
    assert!(
        db.finish_rewind(
            &pending,
            RewindOutcome::Confirmed {
                session: "native-01",
                before: 1,
                after: 0
            }
        )
        .is_err()
    );
    drop(db);
    let mut db = Store::open(&path)?;
    db.recover()?;
    assert!(db.reserve_rewind(id, "request", 1).is_err());
    assert!(db.enqueue(id, "later", "more").is_err());
    let unresolved = db.uncertain_rewind(id)?.unwrap();
    assert_eq!(unresolved.source, "native-01");
    assert_eq!(db.retirement_count(id, None)?, 0);
    db.finish_rewind(&unresolved, RewindOutcome::KeepSource)?;
    assert_eq!(db.timeline(id, 0, 10)?.len(), 3);
    let rejected = db.reserve_rewind(id, "rejected", 1)?.unwrap();
    db.finish_rewind(&rejected, RewindOutcome::Rejected)?;
    assert_eq!(db.retirement_count(id, None)?, 0);
    assert!(db.enqueue(id, "later", "more")?.1);
    Ok(())
}

#[test]
fn pi_rewind_clears_the_binding_only_for_a_confirmed_empty_branch() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let agent = prepare_provider(&mut db, "pi")?;
    let id = &agent.id;
    let (_, first) = db.claim(id)?.unwrap();
    db.record(id, "session_started", json!({"session_id":"pi-source"}))?;
    db.record(id, "completed", json!({}))?;
    db.enqueue(id, "next", "second prompt")?;
    let (_, second) = db.claim(id)?.unwrap();
    db.record(id, "completed", json!({}))?;

    let partial = db.reserve_pi_rewind(id, "partial", second.seq)?.unwrap();
    assert!(
        db.finish_rewind(&partial, RewindOutcome::ConfirmedEmptyPi)
            .is_err()
    );
    assert_eq!(db.agent(id)?.session_id.as_deref(), Some("pi-source"));
    db.finish_rewind(&partial, RewindOutcome::Rejected)?;

    let empty = db.reserve_pi_rewind(id, "empty", first.seq)?.unwrap();
    assert_eq!(db.pi_rewind_prompts(&empty)?, ["review", "second prompt"]);
    assert!(
        db.finish_rewind(&empty, RewindOutcome::ConfirmedEmptyPi)?
            .is_some()
    );
    drop(db);

    let mut db = Store::open(&path)?;
    assert!(db.agent(id)?.session_id.is_none());
    assert_eq!(db.retirement_count(id, None)?, 1);
    assert!(db.reserve_pi_rewind(id, "empty", first.seq)?.is_none());
    assert!(db.enqueue(id, "after-rewind", "fresh prompt")?.1);
    assert_eq!(db.claim(id)?.unwrap().0, "fresh prompt");
    Ok(())
}

#[test]
fn rewind_retires_rows_but_keeps_monotonic_cursors_and_clean_indexes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let a = prepare(&mut db)?;
    let id = &a.id;
    db.claim(id)?;
    db.record(id, "session_started", json!({"session_id":"source"}))?;
    db.record(
        id,
        "usage_updated",
        json!({"usage":{"contextWindowUsedTokens":100}}),
    )?;
    db.record(id, "completed", json!({}))?;
    db.enqueue(id, "later", "discarded prompt")?;
    let (_, target) = db.claim(id)?.unwrap();
    for _ in 0..40 {
        db.record(id, "text_delta", json!({"text":"discarded answer"}))?;
    }
    db.record(
        id,
        "usage_updated",
        json!({"usage":{"contextWindowUsedTokens":400}}),
    )?;
    assert_eq!(
        db.agent(id)?.last_usage,
        Some(json!({"contextWindowUsedTokens":400}))
    );
    let prior = db.record(id, "completed", json!({}))?;
    let indexed = Store::index_replay(&path, &a.workspace_id, &[])?;
    let old_cursor = indexed.messages.last().unwrap().cursor.clone();
    assert!(old_cursor.seq >= target.seq);
    let tail = db.window(id, "tail", None, None, 5)?;
    assert_eq!(
        Store::find_for(&path, id, None, 0, false)?,
        Store::find(&path, id, None, 0)?
    );
    let boundary = |epoch: &str, seq: i64| json!({"boundaryCursor":{"epoch":epoch,"seq":seq}});
    assert_eq!(
        Store::read_fork_context_for(&path, id, &boundary(&tail.epoch, 1), false)?,
        Store::read_fork_context(&path, id, &boundary(&tail.epoch, 1))?,
    );
    let pending = db.reserve_rewind(id, "cut", target.seq)?.unwrap();
    assert_eq!((pending.before, pending.remove), (2, 1));
    let marker = db
        .finish_rewind(
            &pending,
            RewindOutcome::Confirmed {
                session: "fork",
                before: 2,
                after: 1,
            },
        )?
        .unwrap();
    assert_eq!(marker.seq, prior.seq + 1);
    drop(db);
    let mut db = Store::open(&path)?;
    assert_eq!(db.retirement_count(id, Some(prior.seq))?, 0);
    assert_eq!(db.retirement_count(id, Some(marker.seq))?, 1);
    assert_eq!(db.retirement_count(id, None)?, 1);
    assert_eq!(db.agent(id)?.session_id.as_deref(), Some("fork"));
    assert_eq!(
        db.agent(id)?.last_usage,
        Some(json!({"contextWindowUsedTokens":100}))
    );
    assert!(db.reserve_rewind(id, "cut", target.seq)?.is_none());
    assert!(db.reserve_rewind(id, "repeat", target.seq).is_err());
    let replay = db.window(id, "after", Some(prior.seq), Some(&tail.epoch), 5)?;
    assert!(!replay.stale);
    assert_eq!(replay.events, vec![marker.clone()]);
    let before = db.window(id, "before", Some(marker.seq), Some(&tail.epoch), 4)?;
    assert_eq!(before.events[0].kind, "user_message");
    assert_eq!(before.events.len(), 4);
    assert_eq!(
        Store::find(&path, id, Some("discarded"), 0)?["locations"],
        json!([])
    );
    let legacy = format!("{}.r1", tail.epoch);
    let found = Store::find_for(&path, id, Some("review"), 0, false)?;
    let modern = Store::find(&path, id, Some("review"), 0)?;
    assert_eq!(found["epoch"], legacy);
    assert_eq!(modern["epoch"], tail.epoch);
    assert_eq!(found["locations"], modern["locations"]);
    assert_eq!(found["locations"][0]["seq"], 1);
    let prompts = Store::find_for(&path, id, None, 0, false)?;
    assert_eq!(prompts["epoch"], legacy);
    assert_eq!(prompts["prompts"].as_array().unwrap().len(), 1);
    assert_eq!(prompts["prompts"][0]["preview"], "review");
    let checkpoint = boundary(&legacy, 1);
    let fork = Store::read_fork_context_for(&path, id, &checkpoint, false)?;
    assert_eq!(fork["boundaryCursor"], checkpoint["boundaryCursor"]);
    assert!(
        fork["attachment"]["text"]
            .as_str()
            .unwrap()
            .contains("review")
    );
    assert!(
        Store::read_fork_context_for(&path, id, &boundary(&legacy, target.seq), false).is_err()
    );
    assert!(Store::read_fork_context_for(&path, id, &boundary(&tail.epoch, 1), false).is_err());
    assert!(
        Store::read_fork_context_for(&path, id, &boundary("ep-foreign-1.r1", 1), false).is_err()
    );
    assert!(Store::read_fork_context(&path, id, &checkpoint).is_err());
    assert!(Store::read_fork_context(&path, id, &boundary(&tail.epoch, 1)).is_ok());
    let search = Store::index_replay(&path, &a.workspace_id, &[old_cursor])?;
    assert_eq!(search.active[0].seq, 0);
    assert_eq!(search.messages.len(), 1);
    assert_eq!(search.messages[0].text, "review");
    db.enqueue(id, "again", "next prompt")?;
    assert_eq!(db.claim(id)?.unwrap().1.seq, marker.seq + 1);
    db.record(id, "completed", json!({}))?;
    let nested = db.reserve_rewind(id, "nested", 1)?.unwrap();
    let second = db
        .finish_rewind(
            &nested,
            RewindOutcome::Confirmed {
                session: "nested-fork",
                before: 2,
                after: 0,
            },
        )?
        .unwrap();
    assert!(db.reserve_rewind(id, "nested", 1)?.is_none());
    drop(db);
    let db = Store::open(&path)?;
    assert_eq!(db.retirement_count(id, Some(marker.seq))?, 1);
    assert_eq!(db.retirement_count(id, Some(second.seq - 1))?, 1);
    assert_eq!(db.retirement_count(id, Some(second.seq))?, 2);
    assert_eq!(db.retirement_count(id, None)?, 2);
    assert_eq!(db.retirement_count("other-agent", None)?, 0);
    let prompts = Store::find_for(&path, id, None, 0, false)?;
    assert_eq!(prompts["epoch"], format!("{}.r2", tail.epoch));
    assert_eq!(prompts["prompts"], json!([]));
    Ok(())
}

#[test]
fn queue_revision_survives_restart_and_every_visible_mutation() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("host.db");
    let mut db = Store::open(&file)?;
    let id = prepare(&mut db)?.id;
    let start = db.queue_revision(&id)?;
    assert!(start > 0);
    let first = db.pending(&id)?[0].clone();
    assert!(first.enqueued_at.ends_with('Z'));
    db.claim(&id)?;
    let dispatched = db.queue_revision(&id)?;
    assert!(dispatched > start && db.dispatching(&id, &first.id)?);
    let (msg, _) = db.enqueue_with_message(&id, "item", "first", Some("original"))?;
    let admitted = db.queue_revision(&id)?;
    assert_eq!(db.client_queue(&id)?[0].id, "original");
    assert_eq!(
        db.resolve_queue_id(&id, "original")?.as_deref(),
        Some(msg.as_str())
    );
    assert!(
        db.enqueue_with_message(&id, "different-key", "other", Some("original"))
            .is_err()
    );
    assert!(admitted > dispatched);
    assert!(
        !db.enqueue_with_message(&id, "item", "first", Some("original"))?
            .1
    );
    assert_eq!(db.queue_revision(&id)?, admitted);
    let time = db.pending(&id)?[0].enqueued_at.clone();
    db.update_pending(&id, &msg, "edit", Some("second"))?;
    let edited = db.queue_revision(&id)?;
    assert!(edited > admitted);
    assert_eq!(db.begin_steer(&id, &msg)?, "second");
    assert!(db.pending(&id)?[0].dispatching);
    assert!(db.update_pending(&id, &msg, "remove", None).is_err());
    drop(db);
    let mut db = Store::open(&file)?;
    assert_eq!(db.recover()?, 1);
    let recovered = db.pending(&id)?[0].clone();
    assert_eq!(db.client_queue(&id)?[0].id, "original");
    assert_eq!(recovered.enqueued_at, time);
    assert!(recovered.held && !recovered.dispatching);
    assert!(db.claim(&id)?.is_none());
    let restored = db.queue_revision(&id)?;
    assert!(restored > edited);
    db.update_pending(&id, &msg, "remove", None)?;
    assert!(db.queue_revision(&id)? > restored);
    Ok(())
}

#[test]
fn delegated_initial_prompt_needs_scoped_claim_and_cannot_be_revived_on_recovery()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut db = Store::open(&path)?;
    let parent = prepare(&mut db)?;
    let mut target = db.workspace(&parent.workspace_id)?;
    target.id.clear();
    target.cwd = dir.path().display().to_string();
    let target = db.create_workspace("delegated-target", target)?;
    let mut draft = parent.clone();
    draft.id.clear();
    draft.workspace_id = target.id;
    draft.parent_id = Some(parent.id);
    let create = |db: &mut Store| {
        db.create_agent_with_launch(
            "delegated-child",
            draft.clone(),
            Some("initial delegated prompt"),
            None,
            &PromptParts::default(),
            LaunchSettings {
                delegated_source_workspace: Some(&parent.workspace_id),
                ..Default::default()
            },
        )
    };
    let (child, fresh) = create(&mut db)?;
    assert!(fresh);
    let message = db.pending(&child.id)?.remove(0).id;
    assert!(db.claim_authorized(&child.id, &message).is_err());
    drop(db);
    let mut db = Store::open(&path)?;
    db.recover()?;
    let (replayed, fresh) = create(&mut db)?;
    assert!(!fresh);
    assert_eq!(replayed.id, child.id);
    assert!(db.pending(&child.id)?[0].held);
    assert!(db.claim_delegated(&child.id, &message)?.is_none());
    assert!(
        db.update_pending(&child.id, &message, "promote", None)
            .is_err()
    );
    assert!(
        db.update_pending(&child.id, &message, "edit", Some("changed"))
            .is_err()
    );
    db.update_pending(&child.id, &message, "remove", None)?;
    assert!(db.pending(&child.id)?.is_empty());
    Ok(())
}

#[test]
fn rejected_steer_can_dispatch_but_ambiguous_steer_stays_held() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(&dir.path().join("host.db"))?;
    let id = prepare(&mut db)?.id;
    db.claim(&id)?;
    for (key, result) in [
        ("unknown", SteerResult::Unknown),
        ("rejected", SteerResult::Rejected),
        ("ok", SteerResult::Delivered),
    ] {
        let (msg, _) = db.enqueue_with_message(&id, key, key, Some(key))?;
        db.begin_steer(&id, &msg)?;
        let event = db.finish_steer(&id, &msg, result)?;
        if result == SteerResult::Delivered {
            assert_eq!(event.unwrap().data["clientMessageId"], key);
            assert!(db.finish_steer(&id, &msg, result).is_err());
        }
    }
    db.record(&id, "completed", json!({}))?;
    assert_eq!(db.claim(&id)?.unwrap().0, "rejected");
    db.record(&id, "completed", json!({}))?;
    assert!(db.claim(&id)?.is_none());
    assert_eq!(db.pending(&id)?[0].prompt, "unknown");
    assert!(db.pending(&id)?[0].held);
    Ok(())
}

#[test]
fn newer_database_is_not_replaced() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let db = rusqlite::Connection::open(&path)?;
    db.execute_batch(
        "PRAGMA user_version=99; CREATE TABLE future(t); INSERT INTO future VALUES ('keep');",
    )?;
    assert!(Store::open(&path).is_err());
    assert_eq!(
        db.query_row("SELECT t FROM future", [], |r| r.get::<_, String>(0))?,
        "keep"
    );
    Ok(())
}

#[test]
fn upgrade_preserves_v1_agent_identity_and_receipts() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let db = rusqlite::Connection::open(&path)?;
    db.execute_batch(include_str!("../src/schema/legacy/001-host.sql"))?;
    db.execute_batch("INSERT INTO host VALUES('existing',1);
        INSERT INTO projects VALUES('prj','original','/tmp','directory');
        INSERT INTO workspaces(id,project_id,name,cwd,kind) VALUES('ws','prj','original','/tmp','directory');
        INSERT INTO agents(id,workspace_id,provider,model,title,status,background)
            VALUES('a','ws','codex','original-model','original','idle',0);
        INSERT INTO operations VALUES ('agent','op',X'0102','a','created');")?;
    drop(db);
    for _ in 0..2 {
        let store = Store::open(&path)?;
        let agent = store.agent("a")?;
        assert_eq!(store.server_id()?, "existing");
        assert_eq!(agent.model.as_deref(), Some("original-model"));
        assert!(agent.mode_id.is_none());
        assert!(serde_json::to_value(agent)?.get("modeId").is_none());
    }
    let db = rusqlite::Connection::open(&path)?;
    let id: String = db.query_row(
        "SELECT resource_id FROM operations WHERE key='op' AND digest=X'0102'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(id, "a");
    Ok(())
}

#[test]
fn selected_workspace_identity_survives_replay_removal_and_worktree_reservations()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("host.db");
    let mut db = Store::open(&db_path)?;
    let cwd = temp.path().to_str().unwrap();
    let workspace = Workspace {
        id: String::new(),
        project_id: String::new(),
        name: "Fixture directory".into(),
        cwd: cwd.into(),
        kind: "directory".into(),
        archived: false,
        background: false,
    };
    let selected = "wks_1234567890abcdef";
    let reserved = "wks_0123456789abcdef";
    let create = |db: &mut Store, key, requested, workspace: Workspace| {
        db.create_local_workspace_with_id(
            CreationIdentity { key, requested },
            workspace,
            None,
            &serde_json::Value::Null,
            None,
            "Fixture directory",
        )
    };
    assert_eq!(
        create(&mut db, "create", Some(selected), workspace.clone())?
            .0
            .id,
        selected
    );
    assert_eq!(
        create(&mut db, "create", Some(selected), workspace.clone())?
            .0
            .id,
        selected
    );
    assert!(create(&mut db, "other-key", Some(selected), workspace.clone()).is_err());
    assert!(create(&mut db, "create", Some(reserved), workspace.clone()).is_err());
    assert!(create(&mut db, "create", None, workspace.clone()).is_err());
    let changed = Workspace {
        name: "Different directory".into(),
        ..workspace.clone()
    };
    assert!(create(&mut db, "create", Some(selected), changed).is_err());
    assert!(
        create(
            &mut db,
            "invalid",
            Some("wks_000000000000000A"),
            workspace.clone()
        )
        .is_err()
    );
    assert_eq!(
        db.reserve_worktree("held", &json!({"source":"fixture"}), Some(reserved))?,
        reserved
    );
    assert!(
        db.reserve_worktree("held", &json!({"source":"fixture"}), Some(selected))
            .is_err()
    );
    assert!(
        db.reserve_worktree("another", &json!({"source":"fixture"}), Some(selected))
            .is_err()
    );
    assert!(create(&mut db, "reserved", Some(reserved), workspace.clone()).is_err());

    let legacy = db
        .create_local_workspace(
            "legacy",
            workspace.clone(),
            None,
            &serde_json::Value::Null,
            None,
            "Fixture directory",
        )?
        .0;
    drop(db);
    rusqlite::Connection::open(&db_path)?
        .execute("DELETE FROM workspaces WHERE id=?1", [selected])?;
    let mut db = Store::open(&db_path)?;
    assert!(create(&mut db, "create", Some(selected), workspace.clone()).is_err());
    assert!(create(&mut db, "after-delete", Some(selected), workspace.clone()).is_err());
    assert_eq!(create(&mut db, "legacy", None, workspace)?.0.id, legacy.id);
    Ok(())
}

#[test]
fn selected_agent_identity_survives_replay_removal_and_legacy_aliases() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let db_path = temp.path().join("host.db");
    let mut db = Store::open(&db_path)?;
    let legacy = prepare(&mut db)?;
    let mut draft = legacy.clone();
    draft.id.clear();
    let selected = "12345678-1234-4234-8234-123456789abc";
    let other = "12345678-1234-4234-8234-123456789abd";
    let simple = legacy.id.strip_prefix("agt_").unwrap();
    let alias = format!(
        "{}-{}-{}-{}-{}",
        &simple[..8],
        &simple[8..12],
        &simple[12..16],
        &simple[16..20],
        &simple[20..]
    );
    let create = |db: &mut Store, key, requested, prompt| {
        db.create_agent_with_id(
            CreationIdentity { key, requested },
            draft.clone(),
            prompt,
            None,
            &PromptParts::default(),
            LaunchSettings {
                instructions: None,
                mcp_servers: None,
                environment: None,
                tool_policy: None,
                ..Default::default()
            },
        )
    };
    let (first, fresh) = create(&mut db, "selected", Some(selected), None)?;
    assert!(fresh);
    assert_eq!(first.id, selected);
    assert!(valid_selected_agent_id(&alias));
    assert!(create(&mut db, "legacy-alias", Some(&alias), None).is_err());
    assert!(create(&mut db, "different-key", Some(selected), None).is_err());
    assert!(create(&mut db, "selected", Some(other), None).is_err());
    assert!(create(&mut db, "selected", None, None).is_err());
    assert!(create(&mut db, "selected", Some(selected), Some("different")).is_err());
    assert!(
        create(
            &mut db,
            "invalid",
            Some("12345678-1234-4234-8234-123456789abC"),
            None
        )
        .is_err()
    );
    drop(db);

    let mut db = Store::open(&db_path)?;
    let (same, fresh) = create(&mut db, "selected", Some(selected), None)?;
    assert!(!fresh);
    assert_eq!(same.id, first.id);
    assert!(db.delete_idle_agent("delete", selected, selected, &first.workspace_id)?);
    assert!(create(&mut db, "selected", Some(selected), None).is_err());
    assert!(create(&mut db, "after-delete", Some(selected), None).is_err());
    Ok(())
}
