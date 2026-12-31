//! Link local review attempts to their own replies without copying a transcript into a run.
use crate::{Event, Store, swarm_queue_id};
use anyhow::Result;
use pilsner_domain::{memory::redact_secrets, swarm::SwarmReviewer};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::Value;

const MAX_REPORT: usize = 4096;

// Native metadata is a boundary witness, never a source for the displayed
// text. It must agree, byte for byte, with the visible assistant stream.
fn final_block(adapter: &str, native: &Value) -> Option<String> {
    let payload = &native["payload"];
    let text = match (adapter, native["kind"].as_str()?) {
        ("codex", "item/completed") => {
            let item = &payload["params"]["item"];
            if item["type"] != "agentMessage"
                || !matches!(item["phase"].as_str(), None | Some("final_answer"))
            {
                return None;
            }
            item["text"].as_str()?
        }
        ("claude", "assistant") | ("pi" | "omp", "message_end") => {
            let message = &payload["message"];
            if message["role"] != "assistant" {
                return None;
            }
            let mut parts = message["content"].as_array()?.iter().filter(|part| {
                !matches!(
                    part["type"].as_str(),
                    Some("thinking" | "redacted_thinking")
                )
            });
            let part = parts.next()?;
            if parts.next().is_some() || part["type"] != "text" {
                return None;
            }
            part["text"].as_str()?
        }
        _ => return None,
    };
    (!text.is_empty() && text.len() <= MAX_REPORT).then(|| text.to_owned())
}

fn boundary(adapter: &str, kind: &str) -> bool {
    matches!(
        (adapter, kind),
        ("codex", "item/completed") | ("claude", "assistant") | ("pi" | "omp", "message_end")
    )
}

// Quotes must refer to an unmodified answer, including its spacing. Omit the
// whole answer if it would need redaction instead of inventing citable text.
fn quotable(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let markers = [
        "authorization:",
        "authorization\"",
        "bearer ",
        "basic ",
        "password",
        "passwd",
        "secret",
        "access_token",
        "refresh_token",
        "api_key",
        "api-key",
        "apikey",
        "private key-----",
        "github_pat_",
        "ghp_",
        "sk-",
        "sk_live_",
        "sk_test_",
        "xoxb-",
        "xoxp-",
        "cookie:",
        "token:",
        "token\"",
        "token'",
        "token =",
        "token=",
    ];
    !text.trim().is_empty()
        && !markers.iter().any(|marker| lower.contains(marker))
        && !text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\r' | '\n'))
        && text
            .split_whitespace()
            .all(|word| redact_secrets(word) == word)
}

// The queue claim and its opening timeline row commit together. Keep only a
// cursor here: deleting or rewinding the source must also retire its report.
pub(super) fn bind_turn(
    tx: &Transaction<'_>,
    agent: &str,
    message: &str,
    event: &Event,
    adapter: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO swarm_audit(id,swarm_id,run_id,action,actor_id,detail_json,at)
         SELECT 'review:'||a.id, s.swarm_id, a.run_id, 'review.source', g.id,
                json_object('start',?3,'turnId',?2,'provider',g.provider,'adapter',?5),?4
           FROM operations o INDEXED BY operations_by_resource
           JOIN swarm_attempts a ON a.id=substr(o.key,length('swarm-agent-v1:')+1)
           JOIN swarm_schedules s ON s.run_id=a.run_id
           JOIN swarms w ON w.id=s.swarm_id
           JOIN agents g ON g.id=?1 AND g.workspace_id=w.workspace_id AND g.internal=0
          WHERE o.kind='swarm_message' AND o.resource_id=?2 AND a.status='running'
            AND o.key='swarm-agent-v1:'||a.id
            AND EXISTS (SELECT 1 FROM json_each(s.definition_json,'$.nodes') n
                 WHERE n.value->>'id'=a.node_id AND n.value->>'kind'='review'
                   AND n.value->>'topology'='local' AND n.value->>'agentId'=g.id
                   AND n.value->>'provider'=g.provider AND n.value->>'pairedAgent' IS NULL)",
        params![agent, message, event.seq, event.at, adapter],
    )?;
    Ok(())
}

impl Store {
    /// Callers must separately check local owner and agent timeline access.
    pub fn local_swarm_review(
        &self,
        workspace: &str,
        run: &str,
        node: &str,
        attempt: &str,
        agent: &str,
    ) -> Result<Option<(SwarmReviewer, String)>> {
        let key = format!("swarm-agent-v1:{attempt}");
        let turn = swarm_queue_id(&key);
        let source: Option<(i64, String, String)> = self
            .0
            .query_row(
                "SELECT x.detail_json->>'start',x.detail_json->>'provider',x.detail_json->>'adapter'
             FROM swarm_audit x
             JOIN swarm_attempts a ON x.run_id=a.run_id AND a.id=?1 AND a.node_id=?2
             JOIN swarm_runs r ON r.id=a.run_id AND r.swarm_id=x.swarm_id
             JOIN swarms w ON w.id=x.swarm_id AND w.workspace_id=?3
             JOIN agents g ON g.id=x.actor_id AND g.workspace_id=w.workspace_id
             JOIN operations o ON o.kind='swarm_message' AND o.key=?4 AND o.resource_id=?5
             JOIN send_outcomes m ON m.message_id=?5 AND m.agent_id=g.id
             WHERE x.id='review:'||?1 AND x.action='review.source'
               AND x.run_id=?6 AND x.actor_id=?7 AND x.detail_json->>'turnId'=?5
               AND a.status='completed' AND m.state='completed' AND g.archived=0 AND g.internal=0
               AND NOT EXISTS (SELECT 1 FROM swarm_attempts newer
                     WHERE newer.run_id=a.run_id AND newer.node_id=a.node_id AND newer.attempt>a.attempt)",
                params![attempt, node, workspace, key, turn, run, agent],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((start, provider, adapter)) = source else {
            return Ok(None);
        };
        if !matches!(
            adapter.as_str(),
            "mock" | "codex" | "claude" | "pi" | "omp" | "opencode"
        ) {
            return Ok(None);
        }
        let mut query = self.0.prepare_cached(
            "SELECT seq,kind,data->>'turnId',retired_by,
                    CASE WHEN kind IN ('text_delta','assistant_message') AND json_type(data,'$.text')='text'
                              AND length(CAST(data->>'text' AS BLOB))<=4096 THEN data->>'text'
                         WHEN kind='completed' THEN data->>'metrics'
                         WHEN kind='native' AND data->>'kind' IN ('item/completed','assistant','message_end')
                              AND length(CAST(data AS BLOB))<=65536 THEN data END,
                    CASE WHEN kind='native' THEN data->>'kind' END
             FROM timeline WHERE agent_id=?1 AND seq>=?2 ORDER BY seq LIMIT 1024")?;
        let mut rows = query.query(params![agent, start])?;
        let mut text = String::new();
        let mut confirmed = None;
        let mut chunks = 0;
        let mut started = false;
        let mut full_answer = false;
        while let Some(row) = rows.next()? {
            let seq: i64 = row.get(0)?;
            let kind: String = row.get(1)?;
            if row.get::<_, Option<i64>>(3)?.is_some() {
                return Ok(None);
            }
            let own = row.get::<_, Option<String>>(2)?.as_deref() == Some(turn.as_str());
            if seq == start && (kind != "user_message" || !own) {
                return Ok(None);
            }
            match kind.as_str() {
                "user_message" if seq == start => (),
                "turn_started" if own && !started => started = true,
                "native" if started && own => {
                    let kind: Option<String> = row.get(5)?;
                    if kind.as_deref().is_some_and(|kind| boundary(&adapter, kind)) {
                        let native = row
                            .get::<_, Option<String>>(4)?
                            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
                        confirmed = native
                            .as_ref()
                            .and_then(|data| final_block(&adapter, data))
                            .filter(|answer| answer == &text);
                        text.clear();
                        full_answer = false;
                    }
                }
                "text_delta" | "assistant_message" if started && own && !full_answer => {
                    confirmed = None;
                    chunks += 1;
                    let Some(chunk) = row.get::<_, Option<String>>(4)? else {
                        return Ok(None);
                    };
                    if kind == "assistant_message" && !text.is_empty() {
                        return Ok(None);
                    }
                    full_answer = kind == "assistant_message";
                    if text.len() + chunk.len() > MAX_REPORT || chunk.contains('\0') {
                        return Ok(None);
                    }
                    text.push_str(&chunk);
                }
                "completed" if started && own => {
                    let text = match adapter.as_str() {
                        "mock" => text,
                        "opencode" if chunks == 1 => text,
                        _ => match confirmed {
                            Some(answer) if text.is_empty() => answer,
                            _ => return Ok(None),
                        },
                    };
                    let Some(raw) = row.get::<_, Option<String>>(4)? else {
                        return Ok(None);
                    };
                    let Ok(metrics) = serde_json::from_str::<Vec<Value>>(&raw) else {
                        return Ok(None);
                    };
                    let mut models = metrics.iter().filter(|v| v["label"] == "Model");
                    let Some(model) = models
                        .next()
                        .and_then(|v| v["value"].as_str())
                        .map(str::trim)
                        .filter(|m| {
                            !m.is_empty() && m.len() <= 256 && !m.chars().any(char::is_control)
                        })
                    else {
                        return Ok(None);
                    };
                    if models.next().is_some() || !quotable(model) || !quotable(&text) {
                        return Ok(None);
                    }
                    return Ok(Some((
                        SwarmReviewer {
                            agent_id: agent.to_owned(),
                            provider,
                            model: model.to_owned(),
                        },
                        text,
                    )));
                }
                "completed" | "failed" | "cancelled" | "interrupted" | "user_message"
                | "turn_started" | "text_delta" | "assistant_message" | "provider_switch" => {
                    return Ok(None);
                }
                _ => (),
            }
        }
        Ok(None)
    }
}
