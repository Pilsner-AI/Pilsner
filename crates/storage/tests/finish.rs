use pilsner_storage::{Store, Workspace};
use rusqlite::{Connection, params};
use serde_json::json;

struct Fixture {
    db: Store,
    raw: Connection,
    workspace: String,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> anyhow::Result<Self> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("host.db");
        let mut db = Store::open(&path)?;
        let cwd = temp.path().to_string_lossy().into_owned();
        let project = db.register(&cwd, "finish", false)?;
        let workspace = db.create_workspace(
            "finish-workspace",
            Workspace {
                id: String::new(),
                project_id: project.id,
                name: "finish".into(),
                cwd,
                kind: "directory".into(),
                archived: false,
                background: false,
            },
        )?;
        Ok(Self {
            db,
            raw: Connection::open(path)?,
            workspace: workspace.id,
            _dir: temp,
        })
    }

    fn add(
        &self,
        id: &str,
        title: &str,
        status: &str,
        internal: bool,
        archived: bool,
    ) -> anyhow::Result<()> {
        self.raw.execute(
            "INSERT INTO agents(id,workspace_id,provider,title,status,background,internal,archived)
             VALUES (?1,?2,'codex',?3,?4,0,?5,?6)",
            params![id, self.workspace, title, status, internal, archived],
        )?;
        Ok(())
    }
}

#[test]
fn identifiers_prefer_exact_ids_then_literal_prefixes_then_titles() -> anyhow::Result<()> {
    let f = Fixture::new()?;
    let full = "agt_12345678901234567890123456789012";
    f.add(full, "Report", "idle", false, true)?;
    f.add("agt_123x", "Repeat", "idle", false, false)?;
    f.add("other", "Repeat", "idle", false, false)?;
    f.add("hidden", "Report", "idle", true, false)?;
    f.add("agt_123456-private", "Internal", "idle", true, true)?;
    f.add("special[*]id", "Special", "idle", false, false)?;
    f.add(
        "title",
        "a1a1a1a1-1111-1111-1111-111111111111",
        "idle",
        false,
        false,
    )?;
    assert_eq!(f.db.resolve_agent_id(&format!(" {full} "))?, full);
    assert_eq!(f.db.resolve_agent_id("agt_123456")?, full);
    assert_eq!(f.db.resolve_agent_id("Report")?, full);
    assert_eq!(f.db.resolve_agent_id("special[*]")?, "special[*]id");
    assert!(
        f.db.resolve_agent_id("agt_123")
            .unwrap_err()
            .to_string()
            .contains("ambiguous")
    );
    assert!(
        f.db.resolve_agent_id("Repeat")
            .unwrap_err()
            .to_string()
            .contains("title")
    );
    for missing in [
        "",
        " hidden ",
        "Internal",
        "report",
        "a1a1a1a1-1111-1111-1111-111111111111",
    ] {
        assert!(f.db.resolve_agent_id(missing).is_err(), "{missing}");
    }
    assert!(f.db.finish_state("hidden").is_err());
    Ok(())
}

#[test]
fn workspace_filters_every_agent_selector_before_reporting_ambiguity() -> anyhow::Result<()> {
    let mut f = Fixture::new()?;
    let mut outside = f.db.workspace(&f.workspace)?;
    outside.id.clear();
    outside.name = "outside".into();
    let outside = f.db.create_workspace("outside-workspace", outside)?.id;
    let local = "agt_12345000000000000000000000000000";
    let external = "agt_12399000000000000000000000000000";
    f.add(local, "Report", "idle", false, false)?;
    f.raw.execute(
        "INSERT INTO agents(id,workspace_id,provider,title,status,background)
         VALUES (?1,?2,'codex','Report','idle',0)",
        params![external, outside],
    )?;
    f.add("named-like-id", external, "idle", false, false)?;

    let scope = Some(f.workspace.as_str());
    assert_eq!(f.db.resolve_scoped_agent_id("Report", scope)?, local);
    assert_eq!(f.db.resolve_scoped_agent_id("agt_123", scope)?, local);
    assert_eq!(f.db.resolve_scoped_agent_id(local, scope)?, local);
    assert_eq!(
        f.db.resolve_scoped_agent_id("Report", Some(&outside))?,
        external
    );
    for missing in [
        external,
        "agt_12399",
        "agt_00000000000000000000000000000000",
    ] {
        assert_eq!(
            f.db.resolve_scoped_agent_id(missing, scope)
                .unwrap_err()
                .to_string(),
            format!("Agent not found: {missing}"),
        );
    }

    let local_duplicate = "agt_12346000000000000000000000000000";
    f.add(local_duplicate, "Report", "idle", false, false)?;
    for ambiguous in ["Report", "agt_123"] {
        let error =
            f.db.resolve_scoped_agent_id(ambiguous, scope)
                .unwrap_err()
                .to_string();
        assert!(error.contains("ambiguous"));
        assert!(!error.contains("agt_1239"));
    }
    assert!(
        f.db.resolve_agent_id("Report")
            .unwrap_err()
            .to_string()
            .contains("agt_1239")
    );
    Ok(())
}

#[test]
fn reads_streamed_completion_and_failure_without_reusing_an_earlier_reply() -> anyhow::Result<()> {
    let mut f = Fixture::new()?;
    f.add("finish", "Finish", "running", false, false)?;
    f.db.record("finish", "user_message", json!({"text":"first"}))?;
    f.db.record("finish", "text_delta", json!({"text":"First "}))?;
    f.db.record("finish", "usage_updated", json!({"usage":{}}))?;
    f.db.record("finish", "text_delta", json!({"text":"reply"}))?;
    let waiting = f.db.finish_state("finish")?;
    assert_eq!(waiting.agent.status, "running");
    assert_eq!(waiting.last_message, None);
    f.db.record("finish", "completed", json!({}))?;
    let settled = f.db.finish_state("finish")?;
    assert_eq!(settled.agent.status, "idle");
    assert_eq!(settled.last_message.as_deref(), Some("First reply"));
    assert_eq!(settled.error, None);

    f.db.record("finish", "user_message", json!({"text":"second"}))?;
    f.db.record(
        "finish",
        "failed",
        json!({"message":"Provider unavailable"}),
    )?;
    let failed = f.db.finish_state("finish")?;
    assert_eq!(failed.last_message, None);
    assert_eq!(failed.error.as_deref(), Some("Provider unavailable"));

    f.db.record("finish", "user_message", json!({"text":"third"}))?;
    f.db.record("finish", "text_delta", json!({"text":"Partial answer"}))?;
    f.db.record("finish", "interrupted", json!({"message":"Daemon stopped"}))?;
    let interrupted = f.db.finish_state("finish")?;
    assert_eq!(interrupted.last_message.as_deref(), Some("Partial answer"));
    assert_eq!(interrupted.error.as_deref(), Some("Daemon stopped"));
    Ok(())
}

#[test]
fn rewound_rows_are_invisible_and_imported_message_boundaries_are_preserved() -> anyhow::Result<()>
{
    let mut f = Fixture::new()?;
    let id = "12345678-1234-1234-1234-123456789abc";
    f.add(id, "Imported", "idle", false, false)?;
    f.db.record(id, "user_message", json!({"text":"first"}))?;
    f.db.record(
        id,
        "assistant_message",
        json!({"text":"Old","messageId":"a","paseo":{"turnId":"1"}}),
    )?;
    f.db.record(
        id,
        "assistant_message",
        json!({"text":"Keep ","messageId":"b","paseo":{"turnId":"1"}}),
    )?;
    f.db.record(
        id,
        "notification",
        json!({"message":"Note","paseo":{"turnId":"1"}}),
    )?;
    f.db.record(
        id,
        "assistant_message",
        json!({"text":"me","messageId":"b","paseo":{"turnId":"1"}}),
    )?;
    let removed = f.db.record(id, "user_message", json!({"text":"retired"}))?;
    f.db.record(id, "text_delta", json!({"text":"Retired response"}))?;
    f.db.record(id, "completed", json!({}))?;
    let marker = f.db.record(id, "rewind", json!({}))?;
    f.raw.execute(
        "UPDATE timeline SET retired_by=?1 WHERE agent_id=?2 AND seq>=?3 AND seq<?1",
        params![marker.seq, id, removed.seq],
    )?;
    assert_eq!(
        f.db.finish_state(id)?.last_message.as_deref(),
        Some("Keep me")
    );
    Ok(())
}

#[test]
fn caps_returned_text_at_a_utf8_boundary() -> anyhow::Result<()> {
    let mut f = Fixture::new()?;
    f.add("finish", "Finish", "error", false, false)?;
    f.db.record("finish", "user_message", json!({"text":"prompt"}))?;
    f.db.record(
        "finish",
        "text_delta",
        json!({"text":"\u{00e9}".repeat(300_000)}),
    )?;
    f.db.record("finish", "text_delta", json!({"text":"!"}))?;
    let state = f.db.finish_state("finish")?;
    let text = state.last_message.unwrap();
    assert!(text.len() <= 256 * 1024 && text.len() >= 256 * 1024 - 1 && text.ends_with('!'));
    assert_eq!(state.error.as_deref(), Some("Agent failed"));
    Ok(())
}
