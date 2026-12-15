use super::{Agent, Context, Event, Result, Store, Transaction, Value, params, records, turns};
use rusqlite::Connection;
use serde_json::json;

const MAX_HANDOFF_ROWS: usize = 512;
const MAX_HANDOFF_BYTES: usize = 512 * 1024;

impl Store {
    pub fn active_segment(&self, agent: &str) -> Result<i64> {
        active_segment(&self.0, agent)
    }

    /// Provider owning the given visible sequence, including the marker itself.
    pub fn provider_at(&self, agent: &str, seq: i64, current: &str) -> Result<String> {
        use rusqlite::OptionalExtension;
        let prior: Option<String> = self
            .0
            .prepare_cached(
                "SELECT json_extract(data,'$.toProvider') FROM timeline
             WHERE agent_id=?1 AND seq<=?2 AND retired_by IS NULL AND kind='provider_switch'
             ORDER BY seq DESC LIMIT 1",
            )?
            .query_row(params![agent, seq], |row| row.get(0))
            .optional()?
            .flatten();
        if let Some(prior) = prior {
            return Ok(prior);
        }
        let next: Option<String> = self
            .0
            .prepare_cached(
                "SELECT json_extract(data,'$.fromProvider') FROM timeline
             WHERE agent_id=?1 AND seq>?2 AND retired_by IS NULL AND kind='provider_switch'
             ORDER BY seq LIMIT 1",
            )?
            .query_row(params![agent, seq], |row| row.get(0))
            .optional()?
            .flatten();
        Ok(next.unwrap_or_else(|| current.to_owned()))
    }
}

pub(super) fn active_segment(db: &Connection, agent: &str) -> Result<i64> {
    Ok(db
        .prepare_cached(
            "SELECT coalesce((SELECT seq FROM timeline
          WHERE agent_id=?1 AND retired_by IS NULL AND kind='provider_switch'
          ORDER BY seq DESC LIMIT 1),0)",
        )?
        .query_row([agent], |row| row.get(0))?)
}

/// Return the configuration a queued provider target would apply at dispatch.
pub fn switch_target(current: &Agent, target: &Value) -> Result<Agent> {
    let target = target
        .as_object()
        .context("invalid provider switch settings")?;
    let provider = target
        .get("provider")
        .and_then(Value::as_str)
        .filter(|provider| !provider.is_empty())
        .context("missing target provider")?;
    let mut next = current.clone();
    if target.get("sessionModeOnly") == Some(&Value::Bool(true)) {
        anyhow::ensure!(
            provider == current.provider,
            "queued mode belongs to a different provider"
        );
    }
    if next.provider != provider {
        next.provider = provider.into();
        next.model = None;
        next.mode_id = None;
        next.thinking_option_id = None;
        next.provider_options.clear();
        next.session_id = None;
        next.last_usage = None;
    }
    for (key, setting) in [
        ("model", &mut next.model),
        ("modeId", &mut next.mode_id),
        ("thinkingOptionId", &mut next.thinking_option_id),
    ] {
        match target.get(key) {
            Some(Value::Null) => *setting = None,
            Some(Value::String(value)) => *setting = Some(value.clone()),
            Some(_) => anyhow::bail!("invalid provider switch field {key}"),
            None => {}
        }
    }
    if let Some(patch) = target.get("providerOptions") {
        for (key, value) in patch
            .as_object()
            .context("invalid target provider options")?
        {
            if value.is_null() {
                next.provider_options.remove(key);
            } else {
                next.provider_options.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(next)
}

pub(crate) fn apply(
    tx: &Transaction<'_>,
    agent: &str,
    target: &Value,
) -> Result<(Agent, Option<Event>, Option<String>)> {
    let source = tx.query_row(
        "SELECT * FROM agents WHERE id=?1 AND internal=0 AND archived=0",
        [agent],
        records::agent,
    )?;
    let next = switch_target(&source, target)?;
    let switched = source.provider != next.provider;
    let (event, handoff) = if switched {
        let cwd: String = tx.query_row(
            "SELECT cwd FROM workspaces WHERE id=?1",
            [&source.workspace_id],
            |row| row.get(0),
        )?;
        let (history, has_older) = handoff_history(tx, agent)?;
        let (text, context) = crate::handoff::handoff(
            &history,
            has_older,
            &source.provider,
            &next.provider,
            &source.title,
            &cwd,
        );
        let marker = turns::append(
            tx,
            agent,
            "provider_switch",
            &json!({
                "type":"provider_switch", "fromProvider":source.provider, "toProvider":next.provider,
                "fromModel":source.model, "toModel":next.model,
                "fromSessionId":source.session_id, "toSessionId":null, "context":context,
            }),
        )?;
        (Some(marker), text)
    } else {
        (None, None)
    };

    let updated = tx.query_row(
        "UPDATE agents SET provider=?2, model=?3, mode_id=?4, thinking_option_id=?5,
         provider_options=?6,
         session_id=CASE WHEN ?7 THEN NULL ELSE session_id END,
         last_usage=CASE WHEN ?7 THEN NULL ELSE last_usage END,
         updated=strftime('%Y-%m-%dT%H:%M:%fZ','now')
         WHERE id=?1 AND internal=0 AND archived=0 RETURNING *",
        params![
            agent,
            next.provider,
            next.model,
            next.mode_id,
            next.thinking_option_id,
            serde_json::to_string(&next.provider_options)?,
            switched
        ],
        records::agent,
    )?;
    Ok((updated, event, handoff))
}

fn handoff_history(tx: &Transaction<'_>, agent: &str) -> Result<(Vec<Event>, bool)> {
    let mut query = tx.prepare_cached(
        "SELECT agent_id,seq,kind,
            CASE WHEN length(CAST(data AS blob)) <= ?2 THEN data END,at
         FROM timeline INDEXED BY active_timeline
         WHERE agent_id=?1 AND retired_by IS NULL ORDER BY seq DESC LIMIT ?3",
    )?;
    let mut rows = query.query(params![
        agent,
        MAX_HANDOFF_BYTES as i64,
        (MAX_HANDOFF_ROWS + 1) as i64
    ])?;
    let mut events = Vec::new();
    let mut remaining = MAX_HANDOFF_BYTES;
    let mut has_older = false;
    while let Some(row) = rows.next()? {
        if events.len() == MAX_HANDOFF_ROWS {
            has_older = true;
            break;
        }
        let Some(payload) = row.get_ref(3)?.as_str_or_null()? else {
            has_older = true;
            break;
        };
        let kind = row.get_ref(2)?.as_str()?;
        let timestamp = row.get_ref(4)?.as_str()?;
        let bytes = payload.len() + kind.len() + timestamp.len() + agent.len();
        if bytes > remaining {
            has_older = true;
            break;
        }
        remaining -= bytes;
        events.push(records::event(row)?);
    }
    events.reverse();
    Ok((events, has_older))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RewindOutcome, Workspace};

    fn fixture() -> Result<(tempfile::TempDir, Store, String)> {
        let dir = tempfile::tempdir()?;
        let cwd = dir.path().to_string_lossy().into_owned();
        let mut db = Store::open(&dir.path().join("switch.db"))?;
        let project = db.register(&cwd, "fixture", false)?;
        let workspace = db.create_workspace(
            "fixture",
            Workspace {
                id: String::new(),
                project_id: project.id,
                name: "fixture".into(),
                cwd,
                kind: "directory".into(),
                archived: false,
                background: false,
            },
        )?;
        db.0.execute(r#"INSERT INTO agents(id,workspace_id,provider,model,title,status,background,session_id,mode_id,thinking_option_id,provider_options,last_usage)
            VALUES ('agent',?1,'codex','before','Fixture','idle',0,'old-native','old-mode','old-thinking','{"service_tier":"fast"}','{}')"#, [&workspace.id])?;
        Ok((dir, db, "agent".into()))
    }

    #[test]
    fn persisted_switch_uses_the_same_target_preview_and_resets_native_state() -> Result<()> {
        let (_dir, mut db, agent) = fixture()?;
        let target = json!({"provider":"codex","model":null,"providerOptions":{"new":true}});
        let tx = db.0.transaction()?;
        let before = tx.query_row("SELECT * FROM agents WHERE id=?1", [&agent], records::agent)?;
        let preview = switch_target(&before, &target)?;
        let (same, event, handoff) = apply(&tx, &agent, &target)?;
        assert_eq!(same.model, preview.model);
        assert!(same.model.is_none());
        assert_eq!(same.mode_id.as_deref(), Some("old-mode"));
        assert_eq!(same.session_id.as_deref(), Some("old-native"));
        assert_eq!(same.provider_options, preview.provider_options);
        assert_eq!(same.provider_options["service_tier"], "fast");
        assert!(event.is_none() && handoff.is_none());
        tx.commit()?;

        db.record(&agent, "user_message", json!({"text":"Prior prompt"}))?;
        db.record(&agent, "assistant_message", json!({"text":"Prior work"}))?;
        let tx = db.0.transaction()?;
        let (changed, marker, handoff) =
            apply(&tx, &agent, &json!({"provider":"pi","model":"after"}))?;
        let marker = marker.expect("provider switch marker");
        assert_eq!(changed.provider, "pi");
        assert_eq!(changed.model.as_deref(), Some("after"));
        assert!(changed.session_id.is_none() && changed.last_usage.is_none());
        assert!(changed.mode_id.is_none() && changed.thinking_option_id.is_none());
        assert!(changed.provider_options.is_empty());
        assert_eq!(marker.data["fromProvider"], "codex");
        assert_eq!(marker.data["toProvider"], "pi");
        assert_eq!(marker.data["fromSessionId"], "old-native");
        assert!(marker.data["toSessionId"].is_null());
        assert!(marker.data["context"].is_object());
        let handoff = handoff.expect("handoff from prior conversation");
        assert!(!marker.data.to_string().contains(&handoff));
        tx.commit()?;
        assert_eq!(db.active_segment(&agent)?, marker.seq);
        assert_eq!(db.timeline(&agent, 0, 32)?.len(), 3);
        Ok(())
    }

    #[test]
    fn rewind_counts_only_current_segment_and_does_not_restore_old_usage() -> Result<()> {
        let (_dir, mut db, agent) = fixture()?;
        let old = db.record(&agent, "user_message", json!({"text":"Prior prompt"}))?;
        db.record(&agent, "usage_updated", json!({"usage":{"old":true}}))?;
        let switch = db.record(
            &agent,
            "provider_switch",
            json!({"fromProvider":"pi","toProvider":"codex"}),
        )?;
        let active = db.record(&agent, "user_message", json!({"text":"Current prompt"}))?;
        db.record(&agent, "completed", json!({}))?;
        assert!(
            db.reserve_rewind(&agent, "old", old.seq)
                .unwrap_err()
                .to_string()
                .contains("earlier provider")
        );
        let op = db
            .reserve_rewind(&agent, "new", active.seq)?
            .expect("current turn rewind");
        assert_eq!((op.before, op.remove), (1, 1));
        db.finish_rewind(
            &op,
            RewindOutcome::Confirmed {
                session: "fork",
                before: 1,
                after: 0,
            },
        )?;
        let visible = db.timeline(&agent, 0, 32)?;
        assert!(visible.iter().any(|e| e.seq == old.seq));
        assert!(visible.iter().all(|e| e.seq != active.seq));
        assert_eq!(db.active_segment(&agent)?, switch.seq);
        assert!(db.agent(&agent)?.last_usage.is_none());
        Ok(())
    }

    #[test]
    fn provider_at_attributes_pages_without_their_switch_markers() -> Result<()> {
        let (_dir, mut db, agent) = fixture()?;
        let beginning = db.record(&agent, "text_delta", json!({"text":"first"}))?;
        let first = db.record(
            &agent,
            "provider_switch",
            json!({"fromProvider":"codex","toProvider":"pi"}),
        )?;
        let middle = db.record(&agent, "text_delta", json!({"text":"second"}))?;
        let second = db.record(
            &agent,
            "provider_switch",
            json!({"fromProvider":"pi","toProvider":"omp"}),
        )?;
        let end = db.record(&agent, "text_delta", json!({"text":"third"}))?;
        assert_eq!(db.active_segment(&agent)?, second.seq);
        for (row, expected) in [
            (beginning, "codex"),
            (first, "pi"),
            (middle, "pi"),
            (second, "omp"),
            (end, "omp"),
        ] {
            let page = db.window(&agent, "before", Some(row.seq + 1), None, 1)?;
            let head = page.events.first().expect("nonempty page");
            assert_eq!(head.seq, row.seq);
            assert_eq!(db.provider_at(&agent, head.seq, "omp")?, expected);
        }
        Ok(())
    }

    #[test]
    fn handoff_reads_only_bounded_active_suffix() -> Result<()> {
        let (_dir, mut db, agent) = fixture()?;
        let tx = db.0.transaction()?;
        turns::append(
            &tx,
            &agent,
            "user_message",
            &json!({"text":"x".repeat(MAX_HANDOFF_BYTES)}),
        )?;
        let newest = turns::append(&tx, &agent, "assistant_message", &json!({"text":"latest"}))?;
        let retired = turns::append(&tx, &agent, "assistant_message", &json!({"text":"retired"}))?;
        tx.execute(
            "UPDATE timeline SET retired_by=999 WHERE agent_id=?1 AND seq=?2",
            params![agent, retired.seq],
        )?;
        let (suffix, older) = handoff_history(&tx, &agent)?;
        assert!(older);
        assert_eq!(suffix, vec![newest]);
        Ok(())
    }
}
