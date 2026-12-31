use super::*;
use pilsner_domain::tool_policy::{ToolPolicy, inherit_tool_policy};
use rusqlite::TransactionBehavior;
use serde_json::json;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const DELEGATED_MESSAGE_KIND: &str = "msg_delegated";
const SWARM_MESSAGE_KIND: &str = "msg_swarm";

fn message_kind(delegated: bool) -> &'static str {
    if delegated {
        DELEGATED_MESSAGE_KIND
    } else {
        "msg"
    }
}

fn delegated_message(id: &str) -> bool {
    id.strip_prefix(DELEGATED_MESSAGE_KIND)
        .is_some_and(|rest| rest.starts_with('_'))
}

pub fn swarm_queue_message(id: &str) -> bool {
    id.strip_prefix(SWARM_MESSAGE_KIND)
        .is_some_and(|rest| rest.starts_with('_'))
}

/// Elapsed work inside the transaction, split at the commit boundary.
#[derive(Default)]
pub struct TurnWriteTiming {
    pub sql: Duration,
    pub commit: Duration,
}

/// Private provider inputs never appear in serialized agent records.
#[derive(Default)]
pub struct LaunchSettings<'a> {
    pub tool_policy: Option<&'a ToolPolicy>,
    pub instructions: Option<&'a str>,
    pub mcp_servers: Option<&'a Value>,
    pub environment: Option<&'a BTreeMap<String, String>>,
    pub delegated_source_workspace: Option<&'a str>,
}

fn stored_policy(db: &Connection, id: &str, provider: Option<&str>) -> Result<Option<ToolPolicy>> {
    let saved = db
        .query_row(
            "SELECT provider,settings FROM agent_tool_policy WHERE agent_id=?1",
            [id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    let Some((bound, settings)) = saved else {
        return Ok(None);
    };
    ensure!(
        provider.is_none_or(|p| p == bound),
        "tool policy belongs to a different provider"
    );
    Ok(Some(serde_json::from_str(&settings).map_err(|_| {
        anyhow::anyhow!("invalid saved tool policy")
    })?))
}

pub struct DispatchHead {
    pub id: String,
    pub target: Option<Value>,
    pub has_images: bool,
    pub attributed: bool,
}

pub struct TimelineHead {
    pub provider: String,
    pub epoch: String,
    pub segment: i64,
    pub seq: i64,
}

fn optional_json(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<Value>> {
    row.get::<_, Option<String>>(index)?
        .map(|s| serde_json::from_str(&s))
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                index,
                rusqlite::types::Type::Text,
                Box::new(e),
            )
        })
}

pub(super) fn append(tx: &Transaction<'_>, agent: &str, kind: &str, data: &Value) -> Result<Event> {
    let event=tx.query_row("INSERT INTO timeline(agent_id,seq,kind,data) VALUES (?1,1+coalesce((SELECT max(seq) FROM timeline WHERE agent_id=?1),0),?2,?3) RETURNING *",params![agent,kind,data.to_string()],records::event)?;
    tx.execute(
        "UPDATE agents SET updated=?1 WHERE id=?2",
        params![event.at, agent],
    )?;
    Ok(event)
}

fn prompt_receipt_body(
    agent: &str,
    prompt: &str,
    client_id: Option<&str>,
    parts: &PromptParts,
    intent: Option<&str>,
) -> Result<Value> {
    ensure!(
        client_id.is_none_or(|id| !id.is_empty() && id.len() <= 512),
        "invalid client message id"
    );
    let mut body = json!([agent, prompt]);
    if let Some(intent) = intent {
        ensure!(
            matches!(intent, "steer" | "steer-only" | "interrupt" | "queue"),
            "invalid prompt intent"
        );
        body = json!([agent, prompt, {"activeTurnBehavior":intent}]);
    }
    parts.bind(&mut body)?;
    Ok(body)
}

fn raise_turn_attention(tx: &Transaction<'_>, agent: &str, reason: &str, at: &str) -> Result<()> {
    tx.execute(
        "UPDATE agents SET attention_reason=?2, attention_at=?3
         WHERE id=?1 AND archived=0 AND internal=0 AND background=0
           AND EXISTS(SELECT 1 FROM workspaces WHERE id=agents.workspace_id AND archived=0)
           AND (attention_reason IS NULL OR (attention_reason='finished' AND ?2='error'))",
        params![agent, reason, at],
    )?;
    Ok(())
}

fn settle_unclaimed(tx: &Transaction<'_>, agent: &str, publish_finish: bool) -> Result<bool> {
    let waiting: Option<Option<String>> = tx
        .query_row(
            "SELECT deferred_finish_at FROM agents WHERE id=?1 AND status='initializing'
             AND NOT EXISTS(SELECT 1 FROM queue WHERE agent_id=?1
                 AND (dispatch='started' OR (held=0 AND dispatch IN ('pending','steering'))))",
            [agent],
            |row| row.get(0),
        )
        .optional()?;
    let Some(finished_at) = waiting else {
        return Ok(false);
    };
    tx.execute(
        "UPDATE agents SET status='idle', deferred_finish_at=NULL WHERE id=?1",
        [agent],
    )?;
    if publish_finish && let Some(finished_at) = finished_at {
        raise_turn_attention(tx, agent, "finished", &finished_at)?;
    }
    Ok(true)
}

impl Store {
    pub fn is_scheduled_turn(&self, workspace: &str, agent: &str, message: &str) -> Result<bool> {
        Ok(self.0.prepare_cached(
            "SELECT 1 FROM scheduled_workspaces
             WHERE workspace_id=?1 AND agent_id=?2 AND message_id=?3 AND settled=0 AND archive_on_finish=1"
        )?.exists(params![workspace,agent,message])?)
    }

    pub fn has_message_receipt(&self, key: &str) -> Result<bool> {
        Ok(self
            .0
            .prepare_cached("SELECT 1 FROM operations WHERE kind='message' AND key=?1")?
            .exists([key])?)
    }

    /// A settled agent may still have held or withdrawn sends. Never derive
    /// the outcome of an individual message from the agent's idle flag.
    pub fn send_outcome(&self, agent: &str, message: &str) -> Result<Option<String>> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT CASE WHEN q.held=1 THEN 'held' ELSE o.state END
             FROM send_outcomes o LEFT JOIN queue q ON q.id=o.message_id AND q.agent_id=o.agent_id
             WHERE o.message_id=?1 AND o.agent_id=?2",
            )?
            .query_row(params![message, agent], |row| row.get(0))
            .optional()?)
    }
    pub fn has_agent_receipt(&self, key: &str) -> Result<bool> {
        Ok(self
            .0
            .prepare_cached("SELECT 1 FROM operations WHERE kind='agent' AND key=?1")?
            .exists([key])?)
    }

    /// Only the dedicated Hub launch path writes this receipt kind.
    pub fn hub_execution_agent(&self, key: &str) -> Result<Option<Agent>> {
        let id: Option<String> = self
            .0
            .query_row(
                "SELECT resource_id FROM operations
             WHERE kind='hub_execution_agent' AND key=?1 AND phase='created'",
                [key],
                |row| row.get(0),
            )
            .optional()?;
        id.map(|id| self.agent(&id)).transpose()
    }

    /// Check an opt-in ID before the daemon performs implicit directory setup.
    /// The creation transaction still checks the receipt digest and ID itself.
    pub fn selected_agent_workspace(
        &self,
        identity: CreationIdentity<'_>,
    ) -> Result<Option<Workspace>> {
        let Some(requested) = identity.requested else {
            return Ok(None);
        };
        let receipt = self
            .0
            .query_row(
                "SELECT resource_id FROM operations WHERE kind='agent' AND key=?1",
                [identity.key],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if let Some(saved) = receipt {
            ensure!(
                saved == requested,
                "operation key already used for different input"
            );
            let agent = self
                .agent(&saved)
                .context("agent for creation receipt no longer exists")?;
            Ok(Some(self.workspace(&agent.workspace_id)?))
        } else {
            ensure_selected_id_free(&self.0, "agent", requested)?;
            Ok(None)
        }
    }

    /// Bind both phases of an isolated run before touching Git. Only the
    /// digest is stored; retries after agent creation need no checkout work.
    pub fn reserve_run_workspace(
        &mut self,
        key: &str,
        request: &Value,
    ) -> Result<(String, Option<String>)> {
        let tx = self.0.transaction()?;
        let (reservation, new) = receipt(&tx, "run_workspace", key, request, "run")?;
        let workspace = tx
            .query_row(
                "SELECT a.workspace_id FROM operations o JOIN agents a ON a.id=o.resource_id
             WHERE o.kind='agent' AND o.key=?1",
                [key],
                |row| row.get(0),
            )
            .optional()?;
        ensure!(
            !new || workspace.is_none(),
            "operation key already used for a different run"
        );
        ensure!(
            workspace.is_some()
                || !tx
                    .prepare("SELECT 1 FROM operations WHERE kind='agent' AND key=?1")?
                    .exists([key])?,
            "agent for creation receipt no longer exists"
        );
        tx.commit()?;
        Ok((reservation, workspace))
    }
    pub fn timeline_binding(&self, id: &str) -> Result<(String, String)> {
        Ok(self.0.query_row(
            "SELECT provider,epoch FROM agents WHERE id=?1 AND internal=0",
            [id],
            |r| Ok((r.get(0)?, format!("ep-{id}-{}", r.get::<_, i64>(1)?))),
        )?)
    }

    /// Read the durable cursor and provider segment together without loading
    /// message text or starting an idle provider.
    pub fn timeline_head(&self, id: &str) -> Result<Option<TimelineHead>> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT provider,epoch,
                coalesce((SELECT max(seq) FROM timeline WHERE agent_id=?1
                    AND retired_by IS NULL AND kind='provider_switch'),0),
                coalesce((SELECT max(seq) FROM timeline WHERE agent_id=?1),0)
             FROM agents WHERE id=?1 AND internal=0",
            )?
            .query_row([id], |row| {
                Ok(TimelineHead {
                    provider: row.get(0)?,
                    epoch: format!("ep-{id}-{}", row.get::<_, i64>(1)?),
                    segment: row.get(2)?,
                    seq: row.get(3)?,
                })
            })
            .optional()?)
    }

    pub fn agents(&self, archive: bool) -> Result<Vec<Agent>> {
        let mut q = self.0.prepare(
            "SELECT * FROM agents WHERE archived=?1 AND internal=0 ORDER BY updated DESC,id",
        )?;
        Ok(q.query_map([archive], records::agent)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn workspace_agent_ids(&self, workspace: &str, after: &str) -> Result<Vec<String>> {
        let mut q = self.0.prepare_cached(
            "SELECT id FROM agents WHERE workspace_id=?1 AND internal=0
             AND id>?2 ORDER BY id LIMIT 64",
        )?;
        Ok(q.query_map([workspace, after], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Resolve an unambiguous current provider session; history is not a binding.
    pub fn agent_for_current_session(&self, provider: &str, session: &str) -> Result<Agent> {
        let mut query = self.0.prepare_cached(
            "SELECT * FROM agents WHERE provider=?1 AND session_id=?2 AND internal=0 LIMIT 2",
        )?;
        let mut rows = query.query([provider, session])?;
        let target = rows
            .next()?
            .map(records::agent)
            .transpose()?
            .context("session not found")?;
        ensure!(rows.next()?.is_none(), "session is ambiguous");
        Ok(target)
    }

    pub fn agent(&self, id: &str) -> Result<Agent> {
        self.visible_agent(id)?.context("agent not found")
    }

    pub fn visible_agent(&self, id: &str) -> Result<Option<Agent>> {
        Ok(self
            .0
            .query_row(
                "SELECT * FROM agents WHERE id=?1 AND internal=0",
                [id],
                records::agent,
            )
            .optional()?)
    }

    /// Compare the exact settings checked by policy. A concurrent edit,
    /// dispatch or unresolved rewind must not inherit the proposed launch.
    pub fn configure_agent(&mut self, before: &Agent, next: &Agent) -> Result<Agent> {
        self.configure_agent_with_annotations(before, next, None)
    }

    pub fn configure_agent_with_annotations(
        &mut self,
        before: &Agent,
        next: &Agent,
        annotations: Option<&Value>,
    ) -> Result<Agent> {
        self.configure_agent_settings(before, next, annotations, false)
    }

    pub fn configure_agent_next_mode(&mut self, before: &Agent, mode: String) -> Result<Agent> {
        let mut next = before.clone();
        next.mode_id = Some(mode);
        self.configure_agent_settings(before, &next, None, true)
    }

    fn configure_agent_settings(
        &mut self,
        before: &Agent,
        next: &Agent,
        annotations: Option<&Value>,
        allow_running: bool,
    ) -> Result<Agent> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (title, labels) = if let Some(request) = annotations {
            let (title, labels) = annotations::annotation_values(&tx, &before.id, request, true)?;
            (title, Some(labels))
        } else {
            (None, None)
        };
        let updated = tx.query_row(
            "UPDATE agents SET model=?1, mode_id=?2, thinking_option_id=?3, provider_options=?10,
             title=coalesce(?12,title),labels=coalesce(?13,labels),
             updated=strftime('%Y-%m-%dT%H:%M:%fZ','now')
             WHERE id=?4 AND internal=0 AND provider=?5 AND model IS ?6 AND mode_id IS ?7
             AND thinking_option_id IS ?8 AND session_id IS ?9 AND archived=0
             AND provider_options=?11
             AND (status IN ('idle','error') OR (?14 AND status='running'))
             AND EXISTS(SELECT 1 FROM workspaces WHERE id=agents.workspace_id AND archived=0)
             AND NOT EXISTS(SELECT 1 FROM queue WHERE agent_id=agents.id AND dispatch!='imported'
                 AND NOT (?14 AND dispatch='started'))
             AND NOT EXISTS(SELECT 1 FROM rewinds WHERE agent_id=agents.id AND status IN ('pending','unknown'))
             RETURNING *",
            params![next.model, next.mode_id, next.thinking_option_id, before.id, before.provider,
                before.model, before.mode_id, before.thinking_option_id, before.session_id,
                serde_json::to_string(&next.provider_options)?,serde_json::to_string(&before.provider_options)?,
                title, labels, allow_running],
            records::agent,
        ).optional()?.context("agent is busy, archived, queued, under review or has changed settings")?;
        tx.commit()?;
        Ok(updated)
    }

    pub fn create_agent(
        &mut self,
        key: &str,
        agent: Agent,
        initial: Option<&str>,
    ) -> Result<(Agent, bool)> {
        self.create_agent_with_message(key, agent, initial, None)
    }
    pub fn create_agent_with_message(
        &mut self,
        key: &str,
        agent: Agent,
        initial: Option<&str>,
        client_id: Option<&str>,
    ) -> Result<(Agent, bool)> {
        self.create_agent_with_parts(key, agent, initial, client_id, &PromptParts::default())
    }
    pub fn create_agent_with_parts(
        &mut self,
        key: &str,
        agent: Agent,
        initial: Option<&str>,
        client_id: Option<&str>,
        parts: &PromptParts,
    ) -> Result<(Agent, bool)> {
        self.create_agent_with_instructions(key, agent, initial, client_id, parts, None)
    }

    pub fn agent_instructions(&self, id: &str, provider: &str) -> Result<Option<String>> {
        let row = self
            .0
            .query_row(
                "SELECT provider,instructions FROM agent_instructions WHERE agent_id=?1",
                [id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        let Some((owner, text)) = row else {
            return Ok(None);
        };
        ensure!(
            owner == provider,
            "cannot transfer private launch instructions to a different provider"
        );
        Ok(Some(text))
    }

    pub fn create_agent_with_instructions(
        &mut self,
        key: &str,
        agent: Agent,
        initial: Option<&str>,
        client_id: Option<&str>,
        parts: &PromptParts,
        instructions: Option<&str>,
    ) -> Result<(Agent, bool)> {
        self.create_agent_with_launch(
            key,
            agent,
            initial,
            client_id,
            parts,
            LaunchSettings {
                instructions,
                mcp_servers: None,
                environment: None,
                tool_policy: None,
                delegated_source_workspace: None,
            },
        )
    }

    pub fn agent_mcp_servers(&self, id: &str, provider: &str) -> Result<Option<Value>> {
        let row = self
            .0
            .query_row(
                "SELECT provider,settings FROM agent_mcp_servers WHERE agent_id=?1",
                [id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        let Some((owner, settings)) = row else {
            return Ok(None);
        };
        ensure!(
            owner == provider,
            "cannot transfer private MCP servers to a different provider"
        );
        Ok(Some(serde_json::from_str(&settings)?))
    }

    pub fn agent_tool_policy(&self, id: &str, provider: &str) -> Result<Option<ToolPolicy>> {
        stored_policy(&self.0, id, Some(provider))
    }

    pub fn agent_environment(&self, id: &str, provider: &str) -> Result<BTreeMap<String, String>> {
        let encoded = self
            .0
            .query_row(
                "SELECT settings FROM agent_environment WHERE agent_id=?1 AND provider=?2",
                params![id, provider],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(encoded
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or_default())
    }

    pub fn create_agent_with_launch(
        &mut self,
        key: &str,
        agent: Agent,
        initial: Option<&str>,
        client_id: Option<&str>,
        parts: &PromptParts,
        launch: LaunchSettings<'_>,
    ) -> Result<(Agent, bool)> {
        self.create_agent_with_id(
            CreationIdentity {
                key,
                requested: None,
            },
            agent,
            initial,
            client_id,
            parts,
            launch,
        )
    }

    pub fn create_agent_with_id(
        &mut self,
        identity: CreationIdentity<'_>,
        agent: Agent,
        initial: Option<&str>,
        client_id: Option<&str>,
        parts: &PromptParts,
        launch: LaunchSettings<'_>,
    ) -> Result<(Agent, bool)> {
        self.create_agent_with_receipt("agent", identity, agent, initial, client_id, parts, launch)
    }

    pub fn create_hub_execution_agent(
        &mut self,
        identity: CreationIdentity<'_>,
        agent: Agent,
        initial: Option<&str>,
        client_id: Option<&str>,
        parts: &PromptParts,
        launch: LaunchSettings<'_>,
    ) -> Result<(Agent, bool)> {
        ensure!(identity.requested.is_none() && initial.is_some());
        self.create_agent_with_receipt(
            "hub_execution_agent",
            identity,
            agent,
            initial,
            client_id,
            parts,
            launch,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn create_agent_with_receipt(
        &mut self,
        kind: &str,
        identity: CreationIdentity<'_>,
        agent: Agent,
        initial: Option<&str>,
        client_id: Option<&str>,
        parts: &PromptParts,
        launch: LaunchSettings<'_>,
    ) -> Result<(Agent, bool)> {
        let key = identity.key;
        let LaunchSettings {
            tool_policy,
            instructions,
            mcp_servers,
            environment,
            delegated_source_workspace,
        } = launch;
        ensure!(
            initial.is_some() || parts.is_empty(),
            "missing initial prompt"
        );
        let mut body = json!([agent, initial]);
        if let Some(source) = delegated_source_workspace {
            ensure!(
                source != agent.workspace_id && agent.parent_id.is_some(),
                "invalid cross-workspace parentage"
            );
            body.as_array_mut()
                .unwrap()
                .push(json!({"delegatedSourceWorkspace":source}));
        }
        if let Some(policy) = tool_policy {
            body.as_array_mut()
                .unwrap()
                .push(json!({"toolPolicy":policy}));
        }
        if let Some(values) = environment {
            let mut digest = Sha256::new();
            update_json_digest(&mut digest, values)?;
            body.as_array_mut().unwrap().push(json!({
                "environmentSha256":base16ct::lower::encode_string(&digest.finalize())
            }));
        }
        if let Some(servers) = mcp_servers {
            ensure!(
                serde_json::to_vec(servers)?.len() <= 128 * 1024,
                "invalid MCP server configuration"
            );
            body.as_array_mut()
                .unwrap()
                .push(json!({"mcpServers":servers}));
        }
        if let Some(text) = instructions {
            ensure!(
                !text.trim().is_empty() && text.len() <= 32 * 1024 && !text.contains('\0'),
                "invalid system prompt"
            );
            body.as_array_mut()
                .unwrap()
                .push(json!({"systemPrompt":text}));
        }
        if let Some(id) = client_id {
            ensure!(
                !id.is_empty() && id.len() <= 512,
                "invalid client message id"
            );
            body.as_array_mut().unwrap().push(json!(id));
        }
        parts.bind(&mut body)?;
        let tx = self.0.transaction()?;
        if kind == "hub_execution_agent"
            && !tx
                .prepare_cached("SELECT 1 FROM operations WHERE kind=?1 AND key=?2")?
                .exists(params![kind, key])?
        {
            // Older adapters used the shared kind. A matching key cannot prove
            // its origin, and creating another agent could duplicate the job.
            ensure!(
                !tx.prepare_cached("SELECT 1 FROM operations WHERE kind='agent' AND key=?1")?
                    .exists([key])?,
                "execution already has an unscoped creation receipt"
            );
        }
        let (id, new) = creation_receipt(&tx, kind, identity, &body, "agt")?;
        if new {
            ensure!(
                tx.prepare("SELECT 1 FROM workspaces WHERE id=?1 AND archived=0")?
                    .exists([&agent.workspace_id])?,
                "unknown or archived workspace"
            );
            if let Some(parent) = &agent.parent_id {
                ensure!(
                    tx.prepare(
                        "SELECT 1 FROM agents a JOIN workspaces w ON w.id=a.workspace_id
                        WHERE a.id=?1 AND a.workspace_id=?2 AND a.internal=0 AND a.archived=0
                          AND (?3=0 OR (a.status<>'closed' AND w.archived=0))"
                    )?
                    .exists(params![
                        parent,
                        delegated_source_workspace.unwrap_or(&agent.workspace_id),
                        delegated_source_workspace.is_some()
                    ])?,
                    "unknown or unavailable launch parent"
                );
            }
            tx.execute("INSERT INTO agents(id,workspace_id,provider,model,title,status,parent_id,background,mode_id,thinking_option_id,provider_options,metadata,labels)
                VALUES(?1,?2,?3,?4,?5,'idle',?6,?7,?8,?9,?10,?11,?12)",
                params![id,agent.workspace_id,agent.provider,agent.model,agent.title,agent.parent_id,agent.background,agent.mode_id,agent.thinking_option_id,serde_json::to_string(&agent.provider_options)?,serde_json::to_string(&agent.metadata)?,serde_json::to_string(&agent.labels)?])?;
            let parent_policy = agent
                .parent_id
                .as_deref()
                .map(|parent| stored_policy(&tx, parent, None))
                .transpose()?
                .flatten();
            if let Some(policy) = inherit_tool_policy(tool_policy.cloned(), parent_policy.as_ref())
            {
                tx.execute(
                    "INSERT INTO agent_tool_policy(agent_id,provider,settings) VALUES(?1,?2,?3)",
                    params![id, agent.provider, serde_json::to_string(&policy)?],
                )?;
            }
            if let Some(servers) = mcp_servers {
                tx.execute(
                    "INSERT INTO agent_mcp_servers(agent_id,provider,settings) VALUES(?1,?2,?3)",
                    params![id, agent.provider, serde_json::to_string(servers)?],
                )?;
            }
            if let Some(text) = instructions {
                tx.execute(
                    "INSERT INTO agent_instructions(agent_id,provider,instructions) VALUES(?1,?2,?3)",
                    params![id, agent.provider, text],
                )?;
            }
            if let Some(values) = environment {
                tx.execute(
                    "INSERT INTO agent_environment(agent_id,provider,settings) VALUES(?1,?2,?3)",
                    params![id, agent.provider, serde_json::to_string(values)?],
                )?;
            }
            if let Some(text) = initial {
                let message =
                    pilsner_domain::id(message_kind(delegated_source_workspace.is_some()));
                parts.insert(&tx, &message, &id, text, client_id)?;
                if key.starts_with("automation-") {
                    tx.execute(
                        "UPDATE scheduled_workspaces SET agent_id=?1,message_id=?2
                         WHERE workspace_id=?3 AND run_key=?4 AND agent_id IS NULL AND settled=0",
                        params![id, message, agent.workspace_id, key],
                    )?;
                }
                tx.execute("UPDATE agents SET status='initializing' WHERE id=?1", [&id])?;
            }
            tx.execute(
                "UPDATE operations SET phase='created' WHERE kind=?1 AND key=?2",
                params![kind, key],
            )?;
            if kind == "agent" {
                tx.execute(
                    "UPDATE operations SET phase='created' WHERE kind='run_workspace' AND key=?1",
                    [key],
                )?;
            }
        }
        tx.commit()?;
        Ok((self.agent(&id)?, new))
    }

    pub fn enqueue(&mut self, agent: &str, key: &str, prompt: &str) -> Result<(String, bool)> {
        self.enqueue_with_message(agent, key, prompt, None)
    }
    pub fn enqueue_with_message(
        &mut self,
        agent: &str,
        key: &str,
        prompt: &str,
        client_id: Option<&str>,
    ) -> Result<(String, bool)> {
        self.enqueue_with_parts(agent, key, prompt, client_id, &PromptParts::default())
    }
    pub fn enqueue_with_parts(
        &mut self,
        agent: &str,
        key: &str,
        prompt: &str,
        client_id: Option<&str>,
        parts: &PromptParts,
    ) -> Result<(String, bool)> {
        self.enqueue_with_intent(agent, key, prompt, client_id, parts, None)
    }

    pub fn enqueue_delegated_completion(
        &mut self,
        agent: &str,
        key: &str,
        prompt: &str,
        parts: &PromptParts,
    ) -> Result<(String, bool)> {
        ensure!(
            matches!(
                parts.turn_trigger,
                Some(TurnTrigger::AgentCompletion { .. })
            ),
            "missing delegated completion trigger"
        );
        self.enqueue_inner(
            agent,
            key,
            prompt,
            Some(key),
            (parts, None, DELEGATED_MESSAGE_KIND),
            None,
        )
    }

    pub fn enqueue_with_intent(
        &mut self,
        agent: &str,
        key: &str,
        prompt: &str,
        client_id: Option<&str>,
        parts: &PromptParts,
        intent: Option<&str>,
    ) -> Result<(String, bool)> {
        self.enqueue_inner(agent, key, prompt, client_id, (parts, intent, "msg"), None)
    }

    pub fn enqueue_swarm_turn(
        &mut self,
        agent: &str,
        key: &str,
        prompt: &str,
    ) -> Result<(String, bool)> {
        self.enqueue_inner(
            agent,
            key,
            prompt,
            None,
            (&PromptParts::default(), Some("queue"), SWARM_MESSAGE_KIND),
            None,
        )
    }

    pub fn swarm_queue_receipt(&self, key: &str) -> Result<Option<String>> {
        let value: Option<String> = self
            .0
            .prepare_cached(
                "SELECT resource_id FROM operations WHERE kind='swarm_message' AND key=?1",
            )?
            .query_row([key], |row| row.get(0))
            .optional()?;
        Ok(value.filter(|id| swarm_queue_message(id)))
    }

    /// Restart grants are intentionally not transferable, even to the owner.
    pub(crate) fn withdraw_swarm_after_restart(
        &mut self,
        agent: &str,
        message: &str,
    ) -> Result<()> {
        ensure!(swarm_queue_message(message), "not a scoped swarm turn");
        let tx = self.0.transaction()?;
        if tx.execute(
            "DELETE FROM queue WHERE agent_id=?1 AND id=?2 AND dispatch='pending'",
            params![agent, message],
        )? == 1
        {
            tx.execute("UPDATE send_outcomes SET state='withdrawn' WHERE agent_id=?1 AND message_id=?2 AND state='queued'",
                params![agent,message])?;
            settle_unclaimed(&tx, agent, false)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn enqueue_with_intent_timed(
        &mut self,
        agent: &str,
        key: &str,
        prompt: &str,
        client_id: Option<&str>,
        parts: &PromptParts,
        intent: Option<&str>,
    ) -> Result<((String, bool), TurnWriteTiming)> {
        let mut timing = TurnWriteTiming::default();
        let result = self.enqueue_inner(
            agent,
            key,
            prompt,
            client_id,
            (parts, intent, "msg"),
            Some(&mut timing),
        )?;
        Ok((result, timing))
    }

    fn enqueue_inner(
        &mut self,
        agent: &str,
        key: &str,
        prompt: &str,
        client_id: Option<&str>,
        (parts, intent, message_prefix): (&PromptParts, Option<&str>, &str),
        timing: Option<&mut TurnWriteTiming>,
    ) -> Result<(String, bool)> {
        let body = prompt_receipt_body(agent, prompt, client_id, parts, intent)?;
        let started = timing.is_some().then(Instant::now);
        let tx = self.0.transaction()?;
        let selected = (message_prefix == SWARM_MESSAGE_KIND).then(|| swarm_queue_id(key));
        let (id, new) = creation_receipt(
            &tx,
            if selected.is_some() {
                "swarm_message"
            } else {
                "message"
            },
            CreationIdentity {
                key,
                requested: selected.as_deref(),
            },
            &body,
            message_prefix,
        )?;
        ensure!(
            swarm_queue_message(&id) == (message_prefix == SWARM_MESSAGE_KIND),
            "queue receipt belongs to another submission path"
        );
        if new {
            if let Some(client) = client_id {
                ensure!(!tx.prepare("SELECT 1 FROM queue WHERE agent_id=?1 AND coalesce(client_id,id)=?2 AND dispatch!='imported'")?.exists(params![agent,client])?,"client message already queued");
            }
            ensure!(tx.prepare("SELECT 1 FROM agents a JOIN workspaces w ON a.workspace_id=w.id WHERE a.id=?1 AND a.archived=0 AND w.archived=0")?.exists([agent])?,"inactive agent or workspace");
            ensure!(
                tx.query_row(
                    "SELECT count(*) FROM queue WHERE agent_id=?1 AND dispatch != 'imported'",
                    [agent],
                    |r| r.get::<_, i64>(0)
                )? < 128,
                "queue full"
            );
            parts.insert(&tx, &id, agent, prompt, client_id)?;
            if intent == Some("steer-only") {
                // A lost connector must never turn an undelivered steer into a new turn.
                tx.execute("UPDATE queue SET held=1 WHERE id=?1", [&id])?;
            }
            if intent.is_some() {
                tx.execute(
                    "INSERT INTO send_outcomes(message_id,agent_id,state) VALUES (?1,?2,'queued')",
                    params![id, agent],
                )?;
            }
            // A new submission is not permission to replay imported or cancelled work.
            tx.execute(
                "UPDATE agents SET status='initializing' WHERE id=?1 AND status!='running'",
                [agent],
            )?;
        }
        if let (Some(timing), Some(started)) = (timing, started) {
            let committing = Instant::now();
            timing.sql = committing.duration_since(started);
            let result = tx.commit();
            timing.commit = committing.elapsed();
            result?;
        } else {
            tx.commit()?;
        }
        Ok((id, new))
    }

    /// Persist a command and its reply without changing the active turn or queue.
    pub fn record_handled_prompt(
        &mut self,
        agent: &str,
        key: &str,
        (prompt, reply): (&str, &str),
        client_id: Option<&str>,
        intent: Option<&str>,
    ) -> Result<(String, Vec<Event>)> {
        let body = prompt_receipt_body(agent, prompt, client_id, &PromptParts::default(), intent)?;
        let tx = self.0.transaction()?;
        let (id, new) = receipt(&tx, "message", key, &body, "msg")?;
        let mut rows = Vec::new();
        if new {
            ensure!(tx.prepare("SELECT 1 FROM agents a JOIN workspaces w ON a.workspace_id=w.id WHERE a.id=?1 AND a.archived=0 AND w.archived=0")?.exists([agent])?,"inactive agent or workspace");
            rows.push(append(
                &tx,
                agent,
                "handled_user_message",
                &json!({"text":prompt,"clientMessageId":client_id}),
            )?);
            rows.push(append(
                &tx,
                agent,
                "handled_assistant_message",
                &json!({"text":reply}),
            )?);
            if intent.is_some() {
                tx.execute(
                    "INSERT INTO send_outcomes(message_id,agent_id,state) VALUES (?1,?2,'completed')",
                    params![id, agent],
                )?;
            }
        }
        tx.commit()?;
        Ok((id, rows))
    }
    pub fn record_rejected_mock_prompt(
        &mut self,
        agent: &str,
        prompt: &str,
        error: &str,
    ) -> Result<[Event; 2]> {
        let tx = self.0.transaction()?;
        // Keep the diagnostic exchange visible without acknowledging the failed submission.
        let rows = [
            append(&tx, agent, "handled_user_message", &json!({"text":prompt}))?,
            append(
                &tx,
                agent,
                "handled_assistant_message",
                &json!({"text":format!("[System Error] {error}")}),
            )?,
        ];
        tx.commit()?;
        Ok(rows)
    }

    pub fn pending(&self, agent: &str) -> Result<Vec<Pending>> {
        self.queue_rows(agent, false)
    }
    pub fn client_queue(&self, agent: &str) -> Result<Vec<Pending>> {
        self.queue_rows(agent, true)
    }
    pub fn resolve_queue_id(&self, agent: &str, client: &str) -> Result<Option<String>> {
        Ok(self.0.query_row("SELECT id FROM queue WHERE agent_id=?1 AND coalesce(client_id,id)=?2 AND dispatch!='imported'",params![agent,client],|row|row.get(0)).optional()?)
    }
    fn queue_rows(&self, agent: &str, external: bool) -> Result<Vec<Pending>> {
        let mut q=self.0.prepare("SELECT CASE WHEN ?2 THEN coalesce(client_id,id) ELSE id END,
            agent_id,prompt,held,enqueued_at,dispatch='steering',attachments,coalesce(i.image_count,0),sender,provider_switch
            FROM queue q LEFT JOIN queue_images i ON i.message_id=q.id
            WHERE agent_id=?1 AND dispatch IN ('pending','steering') ORDER BY ordinal")?;
        Ok(q.query_map(params![agent, external], |r| {
            Ok(Pending {
                id: r.get(0)?,
                agent_id: r.get(1)?,
                prompt: r.get(2)?,
                held: r.get(3)?,
                enqueued_at: r.get(4)?,
                dispatching: r.get(5)?,
                attachments: serde_json::from_str(&r.get::<_, String>(6)?).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        6,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?,
                image_count: usize::from(r.get::<_, u8>(7)?),
                sender: optional_json(r, 8)?,
                provider_switch: optional_json(r, 9)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }
    pub fn queue_revision(&self, agent: &str) -> Result<i64> {
        self.0.query_row("SELECT a.queue_revision FROM agents a JOIN workspaces w ON a.workspace_id=w.id WHERE a.id=?1 AND a.archived=0 AND w.archived=0", [agent],|row|row.get(0)).context("inactive agent or workspace")
    }
    pub fn dispatching(&self, agent: &str, msg: &str) -> Result<bool> {
        Ok(self.0.prepare_cached("SELECT 1 FROM queue WHERE agent_id=?1 AND id=?2 AND dispatch IN ('started','steering')")?.exists(params![agent,msg])?)
    }
    pub fn update_pending(
        &mut self,
        agent: &str,
        msg: &str,
        change: &str,
        text: Option<&str>,
    ) -> Result<bool> {
        self.queue_revision(agent)?;
        // An owner can discard the entry or write a new prompt. Editing or
        // promoting this entry cannot stand in for the original delegation.
        ensure!(
            change == "remove" || (!delegated_message(msg) && !swarm_queue_message(msg)),
            "scoped prompts can only be discarded"
        );
        let tx = self.0.transaction()?;
        ensure!(
            tx.prepare("SELECT 1 FROM queue WHERE agent_id=?1 AND id=?2 AND dispatch='pending'")?
                .exists(params![agent, msg])?,
            "message is no longer queued"
        );
        let settled = match change {
            "edit" => {
                let text = text
                    .filter(|v| !v.trim().is_empty())
                    .context("empty prompt")?;
                tx.execute(
                    "UPDATE queue SET prompt=?1,turn_trigger=NULL WHERE id=?2",
                    params![text, msg],
                )?;
                prompt_parts::check_budget(&tx, agent)?;
                false
            }
            "remove" => {
                tx.execute(
                    "UPDATE send_outcomes SET state='withdrawn' WHERE message_id=?1",
                    [msg],
                )?;
                tx.execute("DELETE FROM queue WHERE id=?1", [msg])?;
                settle_unclaimed(&tx, agent, true)?
            }
            "promote" => {
                tx.execute("UPDATE queue SET ordinal=(SELECT min(ordinal) FROM queue)-1,held=0 WHERE id=?1",[msg])?;
                tx.execute(
                    "UPDATE agents SET status='initializing' WHERE id=?1 AND status!='running'",
                    [agent],
                )?;
                false
            }
            _ => anyhow::bail!("unknown queue action"),
        };
        tx.commit()?;
        Ok(settled)
    }
    pub fn hold(&mut self, agent: &str) -> Result<bool> {
        self.hold_pending(agent, true)
    }

    pub fn hold_for_close(&mut self, agent: &str) -> Result<()> {
        self.hold_pending(agent, false)?;
        Ok(())
    }

    fn hold_pending(&mut self, agent: &str, publish_finish: bool) -> Result<bool> {
        let tx = self.0.transaction()?;
        tx.execute(
            "UPDATE queue SET held=1 WHERE agent_id=?1 AND dispatch='pending' AND held=0",
            [agent],
        )?;
        let settled = settle_unclaimed(&tx, agent, publish_finish)?;
        tx.commit()?;
        Ok(settled)
    }

    pub fn next_pending(&self, agent: &str) -> Result<Option<String>> {
        Ok(self.0.query_row("SELECT id FROM queue WHERE agent_id=?1 AND held=0 AND dispatch='pending' ORDER BY ordinal LIMIT 1",[agent], |r|r.get(0)).optional()?)
    }
    pub fn next_dispatch(&self, agent: &str) -> Result<Option<DispatchHead>> {
        Ok(self.0.prepare_cached(
            "SELECT id,provider_switch,EXISTS(SELECT 1 FROM queue_images WHERE message_id=q.id),
               sender IS NOT NULL OR turn_trigger IS NOT NULL OR substr(q.id,1,10)='msg_swarm_'
             FROM queue q WHERE agent_id=?1 AND held=0 AND dispatch='pending' ORDER BY ordinal LIMIT 1"
        )?.query_row([agent], |r| Ok(DispatchHead {
            id: r.get(0)?, target: optional_json(r, 1)?, has_images: r.get(2)?, attributed: r.get(3)?
        })).optional()?)
    }
    pub fn pending_has_parts(&self, agent: &str, msg: &str) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT turn_trigger IS NOT NULL OR output_schema IS NOT NULL OR provider_switch IS NOT NULL OR attachments!='[]' OR EXISTS(SELECT 1 FROM queue_images WHERE message_id=q.id)
            FROM queue q WHERE agent_id=?1 AND id=?2 AND dispatch='pending'",
            params![agent, msg],
            |r| r.get(0),
        )?)
    }
    pub fn pending_agent_notices(&self, agent: &str) -> Result<Vec<String>> {
        let mut query = self.0.prepare_cached(
            "SELECT DISTINCT json_extract(turn_trigger,'$.agent_completion.source')
             FROM queue WHERE agent_id=?1 AND dispatch='pending' AND held=0
             AND json_type(turn_trigger,'$.agent_completion.source')='text'",
        )?;
        Ok(query
            .query_map([agent], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn claim(&mut self, agent: &str) -> Result<Option<(String, Event)>> {
        Ok(self
            .claim_inner(agent, false, None, "msg", None)?
            .map(|p| (p.text, p.event)))
    }
    pub fn claim_with_parts(&mut self, agent: &str) -> Result<Option<ClaimedPrompt>> {
        self.claim_inner(agent, true, None, "msg", None)
    }
    pub fn claim_authorized(
        &mut self,
        agent: &str,
        expected: &str,
    ) -> Result<Option<ClaimedPrompt>> {
        self.claim_inner(agent, true, Some(expected), "msg", None)
    }
    pub fn claim_delegated(
        &mut self,
        agent: &str,
        expected: &str,
    ) -> Result<Option<ClaimedPrompt>> {
        self.claim_inner(agent, true, Some(expected), DELEGATED_MESSAGE_KIND, None)
    }

    pub fn claim_swarm_turn(
        &mut self,
        agent: &str,
        expected: &str,
        adapter: &str,
    ) -> Result<Option<ClaimedPrompt>> {
        self.claim_inner(
            agent,
            true,
            Some(expected),
            SWARM_MESSAGE_KIND,
            Some(adapter),
        )
    }
    fn claim_inner(
        &mut self,
        agent: &str,
        accept_parts: bool,
        expected: Option<&str>,
        message_prefix: &str,
        swarm_adapter: Option<&str>,
    ) -> Result<Option<ClaimedPrompt>> {
        let tx = self.0.transaction()?;
        if tx
            .prepare("SELECT 1 FROM queue WHERE agent_id=?1 AND dispatch='started'")?
            .exists([agent])?
        {
            return Ok(None);
        }
        let Some((msg, text, client_id, attachments, images, sender, provider_switch, output_schema, turn_trigger)) = tx
            .query_row(
                "SELECT id,prompt,COALESCE(client_id,id),attachments,coalesce(i.images,'[]'),sender,provider_switch,output_schema,turn_trigger
             FROM queue q LEFT JOIN queue_images i ON i.message_id=q.id
             WHERE agent_id=?1 AND held=0 AND dispatch='pending' ORDER BY ordinal LIMIT 1",
                [agent],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        optional_json(r, 5)?,
                        optional_json(r, 6)?,
                        optional_json(r, 7)?,
                        r.get::<_, Option<String>>(8)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        ensure!(
            expected.is_none_or(|id| id == msg),
            "queue head changed during authorization"
        );
        ensure!(
            delegated_message(&msg) == (message_prefix == DELEGATED_MESSAGE_KIND)
                && swarm_queue_message(&msg) == (message_prefix == SWARM_MESSAGE_KIND),
            "queued prompt requires its original scope"
        );
        let parts = PromptParts {
            attachments: serde_json::from_str(&attachments)?,
            images: serde_json::from_str(&images)?,
            sender,
            provider_switch,
            output_schema,
            turn_trigger: turn_trigger
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?,
        };
        ensure!(
            accept_parts
                || (parts.is_empty()
                    && parts.sender.is_none()
                    && parts.provider_switch.is_none()
                    && parts.output_schema.is_none()),
            "rich prompt requires attachment-aware dispatch"
        );
        let (switch_marker, handoff) = if let Some(target) = &parts.provider_switch {
            let (_, marker, text) = provider_switch::apply(&tx, agent, target)?;
            (marker, text)
        } else {
            (None, None)
        };
        tx.execute("UPDATE queue SET dispatch='started' WHERE id=?1", [&msg])?;
        tx.execute(
            "UPDATE send_outcomes SET state='running' WHERE message_id=?1",
            [&msg],
        )?;
        tx.execute(
            "UPDATE agents SET status='running', deferred_finish_at=NULL WHERE id=?1",
            [agent],
        )?;
        let mut data = json!({"text":text,"clientMessageId":client_id,"turnId":msg});
        if let Some(sender) = &parts.sender {
            data["sender"] = sender.clone();
        }
        if !parts.is_empty() {
            let previews: Vec<_> = parts
                .attachments
                .iter()
                .filter(|a| a["type"] == "uploaded_file" && a["role"] == "image")
                .map(|a| {
                    json!({"id":a["id"],"fileName":a["fileName"],"mimeType":a["mimeType"],
                    "size":a["size"],"path":a["path"]})
                })
                .collect();
            data["attachmentCount"] = json!(parts.attachments.len() - previews.len());
            if !previews.is_empty() {
                data["images"] = Value::Array(previews);
            }
            data["imageCount"] = json!(parts.images.len());
        }
        let event = match &parts.turn_trigger {
            Some(trigger) => {
                let mut marker = trigger.event_data(&msg);
                marker["clientMessageId"] = json!(client_id);
                append(&tx, agent, "tool_call", &marker)?
            }
            None => append(&tx, agent, "user_message", &data)?,
        };
        if let Some(adapter) = swarm_adapter {
            crate::swarm_review::bind_turn(&tx, agent, &msg, &event, adapter)?;
        }
        if parts.output_schema.is_some() {
            tx.execute(
                "INSERT INTO run_output_turn(agent_id,start_seq) VALUES(?1,?2)
                 ON CONFLICT(agent_id) DO UPDATE SET start_seq=excluded.start_seq,end_seq=NULL",
                params![agent, event.seq],
            )?;
        }
        tx.commit()?;
        Ok(Some(ClaimedPrompt {
            id: msg,
            text,
            event,
            parts,
            switch_marker,
            handoff,
        }))
    }

    /// Reserve the item before crossing the process boundary. Recovery must
    /// never infer a rejection from the absence of an acknowledgement.
    pub fn begin_steer(&mut self, agent: &str, msg: &str) -> Result<String> {
        self.reserve_steer(agent, msg, false, false)
            .map(|(text, _, _)| text)
    }
    pub fn begin_attributed_steer(
        &mut self,
        agent: &str,
        msg: &str,
    ) -> Result<(String, String, Option<Value>)> {
        self.reserve_steer(agent, msg, true, false)
    }
    pub fn begin_strict_steer(
        &mut self,
        agent: &str,
        msg: &str,
    ) -> Result<Option<(String, String, Option<Value>)>> {
        match self.reserve_steer(agent, msg, false, true) {
            Ok(prompt) => Ok(Some(prompt)),
            Err(error)
                if error
                    .downcast_ref::<rusqlite::Error>()
                    .is_some_and(|cause| matches!(cause, rusqlite::Error::QueryReturnedNoRows)) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub fn withdraw_strict_steer(&mut self, agent: &str, msg: &str) -> Result<()> {
        let tx = self.0.transaction()?;
        if tx.execute(
            "DELETE FROM queue WHERE agent_id=?1 AND id=?2 AND dispatch='pending' AND held=1",
            params![agent, msg],
        )? == 1
        {
            tx.execute(
                "UPDATE send_outcomes SET state='withdrawn' WHERE message_id=?1",
                [msg],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn reserve_steer(
        &mut self,
        agent: &str,
        msg: &str,
        attributed: bool,
        strict: bool,
    ) -> Result<(String, String, Option<Value>)> {
        ensure!(
            !delegated_message(msg) && !swarm_queue_message(msg),
            "scoped prompts cannot steer another turn"
        );
        let tx = self.0.transaction()?;
        let (text,client,sender):(String,String,Option<String>)=tx.query_row(
            "UPDATE queue SET dispatch='steering' WHERE agent_id=?1 AND id=?2 AND dispatch='pending' AND held=?4
            AND (?3 OR sender IS NULL) AND turn_trigger IS NULL AND provider_switch IS NULL AND output_schema IS NULL AND attachments='[]' AND NOT EXISTS(SELECT 1 FROM queue_images WHERE message_id=?2)
            AND EXISTS(SELECT 1 FROM queue WHERE agent_id=?1 AND dispatch='started') RETURNING prompt,coalesce(client_id,id),sender",
            params![agent,msg,attributed,strict], |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?;
        let sender = sender.map(|s| serde_json::from_str(&s)).transpose()?;
        tx.commit()?;
        Ok((text, client, sender))
    }
    pub fn finish_steer(
        &mut self,
        agent: &str,
        msg: &str,
        result: SteerResult,
    ) -> Result<Option<Event>> {
        let tx = self.0.transaction()?;
        let event = match result {
            SteerResult::Delivered => {
                tx.execute(
                    "UPDATE send_outcomes SET state=CASE WHEN EXISTS(
                    SELECT 1 FROM queue WHERE agent_id=?1 AND dispatch='started'
                ) THEN 'running' ELSE 'interrupted' END WHERE message_id=?2",
                    params![agent, msg],
                )?;
                let (text,client_id,sender):(String,String,Option<String>)=tx.query_row("DELETE FROM queue WHERE agent_id=?1 AND id=?2 AND dispatch='steering' RETURNING prompt,coalesce(client_id,id),sender",
                    params![agent,msg],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?;
                let mut data = json!({"text":text,"clientMessageId":client_id,"steered":true});
                let turn: Option<String> = tx
                    .query_row(
                        "SELECT id FROM queue WHERE agent_id=?1 AND dispatch='started'",
                        [agent],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(turn) = turn {
                    data["turnId"] = json!(turn);
                }
                if let Some(sender) = sender {
                    data["sender"] = serde_json::from_str(&sender)?;
                }
                Some(append(&tx, agent, "user_message", &data)?)
            }
            SteerResult::Rejected | SteerResult::Unknown => {
                let unknown = matches!(result, SteerResult::Unknown);
                ensure!(tx.execute("UPDATE queue SET dispatch='pending',held=(held OR ?3) WHERE agent_id=?1 AND id=?2 AND dispatch='steering'",params![agent,msg,unknown])?==1,"steer no longer pending");
                if unknown {
                    Some(append(
                        &tx,
                        agent,
                        "steer_uncertain",
                        &json!({"messageId":msg,"message":"Provider did not confirm delivery. Check the session before retrying."}),
                    )?)
                } else {
                    None
                }
            }
        };
        tx.commit()?;
        Ok(event)
    }

    pub fn record(&mut self, agent: &str, kind: &str, data: Value) -> Result<Event> {
        self.record_turn(agent, kind, data, false)
    }

    pub fn record_claude_plan(
        &mut self,
        agent: &str,
        mut data: Value,
        markdown: &str,
    ) -> Result<Event> {
        ensure!(
            !markdown.trim().is_empty()
                && markdown.len() <= 32 * 1024
                && !markdown.contains('\0')
                && matches!(
                    data["reason"].as_str(),
                    Some("explicit" | "timeout" | "no_listener" | "cancelled" | "provider_ended")
                )
                && matches!(
                    data["choice"].as_str(),
                    Some("allow_once" | "deny" | "cancel")
                ),
            "invalid resolved Claude plan"
        );
        let tx = self.0.transaction()?;
        let turn: Option<String> = tx
            .query_row(
                "SELECT id FROM queue WHERE agent_id=?1 AND dispatch='started'",
                [agent],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(turn) = turn {
            data["turnId"] = json!(turn);
        }
        let event = append(&tx, agent, "permission_resolved", &data)?;
        tx.execute(
            "INSERT INTO claude_plan_history(agent_id,seq,markdown) VALUES(?1,?2,?3)",
            params![agent, event.seq, markdown],
        )?;
        tx.commit()?;
        Ok(event)
    }

    pub fn claude_plan_markdown(&self, agent: &str, seq: i64) -> Result<Option<String>> {
        Ok(self
            .0
            .query_row(
                "SELECT markdown FROM claude_plan_history WHERE agent_id=?1 AND seq=?2",
                params![agent, seq],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Append one ordered batch of streamed text to the same timeline as individual events.
    pub fn record_deltas(
        &mut self,
        agent: &str,
        items: Vec<(&'static str, Value)>,
    ) -> Result<Vec<Event>> {
        ensure!(
            (1..=16).contains(&items.len()),
            "invalid delta batch length"
        );
        let mut bytes = 0;
        for (kind, data) in &items {
            ensure!(
                matches!(*kind, "text_delta" | "reasoning_delta") && data["type"] == *kind,
                "invalid delta kind"
            );
            let text = data["text"].as_str().context("missing delta text")?;
            bytes += text.len();
            ensure!(bytes <= 64 * 1024, "delta batch exceeds text limit");
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut rows = Vec::with_capacity(items.len());
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO timeline(agent_id,seq,kind,data) VALUES
                 (?1,1+coalesce((SELECT max(seq) FROM timeline WHERE agent_id=?1),0),?2,?3)
                 RETURNING *",
            )?;
            for (kind, data) in items {
                rows.push(
                    insert.query_row(params![agent, kind, data.to_string()], records::event)?,
                );
            }
        }
        tx.execute(
            "UPDATE agents SET updated=?1 WHERE id=?2",
            params![rows.last().expect("validated nonempty batch").at, agent],
        )?;
        tx.commit()?;
        Ok(rows)
    }

    pub fn record_turn(
        &mut self,
        agent: &str,
        kind: &str,
        data: Value,
        replacing: bool,
    ) -> Result<Event> {
        self.record_turn_inner(agent, kind, data, replacing, None)
    }

    pub fn record_turn_timed(
        &mut self,
        agent: &str,
        kind: &str,
        data: Value,
        replacing: bool,
        timing: &mut TurnWriteTiming,
    ) -> Result<Event> {
        self.record_turn_inner(agent, kind, data, replacing, Some(timing))
    }

    fn record_turn_inner(
        &mut self,
        agent: &str,
        kind: &str,
        data: Value,
        replacing: bool,
        timing: Option<&mut TurnWriteTiming>,
    ) -> Result<Event> {
        let started = timing.is_some().then(Instant::now);
        let tx = self.0.transaction()?;
        let mut ev = append(&tx, agent, kind, &data)?;
        match kind {
            "usage_updated" => {
                ensure!(data["usage"].is_object(), "invalid usage snapshot");
                tx.execute(
                    "UPDATE agents SET last_usage=?1 WHERE id=?2",
                    params![data["usage"].to_string(), agent],
                )?;
            }
            "session_started" => {
                tx.execute(
                    "UPDATE agents SET session_id=?1 WHERE id=?2",
                    params![
                        data["session_id"].as_str().context("missing session id")?,
                        agent
                    ],
                )?;
            }
            "completed" | "cancelled" | "failed" | "interrupted" => {
                if kind == "completed"
                    && let Some(seq) = data["metricAnchorSeq"].as_i64()
                    && let Some(turn) = data["turnId"].as_str()
                    && let Some(metrics) = data["metrics"].as_array()
                {
                    // The footer belongs to one exact turn, even after a rewind
                    // or model switch. Commit it together with the outcome.
                    tx.execute(
                        "UPDATE timeline SET data=json_set(data,'$.turnMetrics',json(?4))
                         WHERE agent_id=?1 AND seq=?2 AND json_extract(data,'$.turnId')=?3
                         AND retired_by IS NULL",
                        params![agent, seq, turn, serde_json::to_string(metrics)?],
                    )?;
                }
                tx.execute(
                    "UPDATE run_output_turn SET end_seq=?2 WHERE agent_id=?1 AND end_seq IS NULL",
                    params![agent, ev.seq],
                )?;
                tx.execute(
                    "UPDATE send_outcomes SET state=?2 WHERE agent_id=?1 AND state='running'",
                    params![agent, kind],
                )?;
                let started = tx.execute(
                    "DELETE FROM queue WHERE agent_id=?1 AND dispatch='started'",
                    [agent],
                )? > 0;
                if kind != "completed" && !(kind == "cancelled" && replacing) {
                    tx.execute("UPDATE queue SET held=1,dispatch='pending' WHERE agent_id=?1 AND (dispatch='steering' OR (dispatch='pending' AND held=0))", [agent])?;
                }
                let next = tx
                    .prepare("SELECT 1 FROM queue WHERE agent_id=?1 AND held=0 AND dispatch IN ('pending','steering')")?
                    .exists([agent])?;
                let status = if next {
                    "initializing"
                } else if kind == "failed" || kind == "interrupted" {
                    "error"
                } else {
                    "idle"
                };
                let deferred = (started && next && kind == "completed").then_some(&ev.at);
                // This live handoff hint belongs to the exact terminal transaction,
                // not a later snapshot or a replay of historical events.
                if deferred.is_some() {
                    ev.data["nextTurnPending"] = json!(true);
                }
                tx.execute(
                    "UPDATE agents SET status=?1, deferred_finish_at=
                         CASE WHEN ?3 THEN deferred_finish_at ELSE ?4 END WHERE id=?2",
                    params![status, agent, kind == "completed" && !started, deferred],
                )?;
                // A stopped turn counts as finished once it actually ran. A ready
                // continuation or a restart repair does not publish an unread finish.
                let reason = match (status, kind) {
                    ("idle", "completed") if started => Some("finished"),
                    ("idle", "cancelled") if started && !replacing => Some("finished"),
                    ("error", "failed") => Some("error"),
                    _ => None,
                };
                if let Some(reason) = reason {
                    raise_turn_attention(&tx, agent, reason, &ev.at)?;
                }
            }
            _ => {}
        }
        if let (Some(timing), Some(started)) = (timing, started) {
            let committing = Instant::now();
            timing.sql = committing.duration_since(started);
            let result = tx.commit();
            timing.commit = committing.elapsed();
            result?;
        } else {
            tx.commit()?;
        }
        Ok(ev)
    }
    /// Mock response sequences consume only a bounded prefix of actual prompts.
    pub fn mock_prior_prompts(&self, agent: &str) -> Result<usize> {
        Ok(self.0.query_row(
            "SELECT count(*) FROM (SELECT 1 FROM timeline
             WHERE agent_id=?1 AND kind='user_message' AND retired_by IS NULL LIMIT 100)",
            [agent],
            |row| row.get::<_, u32>(0),
        )? as usize)
    }

    pub fn timeline(&self, agent: &str, after: i64, limit: usize) -> Result<Vec<Event>> {
        self.timeline_rows(agent, after, limit, true)
    }

    /// Preserve the raw RPC contract: approval summaries belong to the log projection.
    pub fn legacy_timeline(&self, agent: &str, after: i64, limit: usize) -> Result<Vec<Event>> {
        self.timeline_rows(agent, after, limit, false)
    }

    fn timeline_rows(
        &self,
        agent: &str,
        after: i64,
        limit: usize,
        log_activity: bool,
    ) -> Result<Vec<Event>> {
        let mut q = self.0.prepare_cached(if log_activity {
            "SELECT * FROM timeline WHERE agent_id=?1 AND seq>?2 AND retired_by IS NULL ORDER BY seq LIMIT ?3"
        } else {
            "SELECT * FROM timeline WHERE agent_id=?1 AND seq>?2 AND retired_by IS NULL
             AND kind NOT IN ('permission_requested','permission_resolved') ORDER BY seq LIMIT ?3"
        })?;
        Ok(q.query_map(
            params![agent, after, limit.clamp(1, 1000) as i64],
            records::event,
        )?
        .collect::<rusqlite::Result<_>>()?)
    }
    pub fn recover(&mut self) -> Result<usize> {
        // Native children belong to provider processes from the previous
        // host lifetime. Startup has not launched any replacements yet.
        self.0.execute(
            "UPDATE provider_children SET status='canceled',updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
             WHERE status='running'",
            [],
        )?;
        self.0.execute(
            "UPDATE rewinds SET status='unknown' WHERE status='pending'",
            [],
        )?;
        let affected = self
            .agents(false)?
            .into_iter()
            .filter(|x| matches!(x.status.as_str(), "running" | "initializing"))
            .collect::<Vec<_>>();
        for a in &affected {
            self.record(&a.id,"interrupted",json!({"message":"Daemon stopped. Confirm the last result before continuing; no prompt was replayed."}))?;
        }
        Ok(affected.len())
    }
    /// Retain the native session reference and history after its runtime exits.
    pub fn close_agent(&mut self, agent: &str) -> Result<Option<Event>> {
        let tx = self.0.transaction()?;
        tx.execute(
            "UPDATE send_outcomes SET state='cancelled' WHERE agent_id=?1 AND state='running'",
            [agent],
        )?;
        let terminal = if tx.execute(
            "DELETE FROM queue WHERE agent_id=?1 AND dispatch='started'",
            [agent],
        )? > 0
        {
            Some(append(
                &tx,
                agent,
                "cancelled",
                &json!({"reason":"agent closed"}),
            )?)
        } else {
            None
        };
        tx.execute(
            "UPDATE queue SET held=1,dispatch='pending' WHERE agent_id=?1
             AND (dispatch='steering' OR (dispatch='pending' AND held=0))",
            [agent],
        )?;
        ensure!(
            tx.execute(
                "UPDATE agents SET status='closed', deferred_finish_at=NULL WHERE id=?1 AND internal=0",
                [agent]
            )? == 1,
            "unknown agent"
        );
        tx.commit()?;
        Ok(terminal)
    }

    /// Restoring the conversation does not restore or start its workspace.
    /// The caller has drained the worker and held its old queue. A newer
    /// submission must win rather than being reset to idle.
    pub fn finish_agent_reload(&mut self, agent: &str) -> Result<Agent> {
        self.0.query_row(
            "UPDATE agents SET status='idle',archived=0,archived_at=NULL,deferred_finish_at=NULL
             WHERE id=?1 AND internal=0 AND status NOT IN ('running','initializing')
               AND NOT EXISTS(SELECT 1 FROM queue WHERE agent_id=?1
                   AND (dispatch NOT IN ('pending','imported') OR held=0))
               AND NOT EXISTS(SELECT 1 FROM rewinds WHERE agent_id=?1 AND status IN ('pending','unknown'))
             RETURNING *",
            [agent], records::agent
        ).optional()?.context("agent changed during reload")
    }

    /// Read only active event kinds in sequence order. A long transcript
    /// must not be deserialized just to report its visible length.
    pub fn visit_timeline_kinds(
        &self,
        agent: &str,
        mut visit: impl FnMut(i64, &str, bool),
    ) -> Result<()> {
        let mut statement = self.0.prepare_cached(
            "SELECT seq,kind,CASE WHEN kind IN ('assistant_message','text_delta','reasoning_delta')
             THEN json_type(data,'$.text') IS 'text' ELSE 0 END
             FROM timeline WHERE agent_id=?1 AND retired_by IS NULL ORDER BY seq",
        )?;
        let mut rows = statement.query([agent])?;
        while let Some(row) = rows.next()? {
            visit(row.get(0)?, row.get_ref(1)?.as_str()?, row.get(2)?);
        }
        Ok(())
    }

    pub fn archive_agent(&mut self, agent: &str, archived: bool) -> Result<Agent> {
        Self::set_agent_archive(&self.0, agent, archived)
    }

    /// Apply the cascade atomically. The caller must authorize every child action.
    pub fn archive_agent_tree(
        &mut self,
        agent: &Agent,
        mut authorized: impl FnMut(&Agent, bool) -> bool,
    ) -> Result<(Agent, Vec<(Agent, bool)>)> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let root = Self::set_agent_archive(&tx, &agent.id, true)?;
        let mut pending = vec![root.id.clone()];
        let mut changes = Vec::new();
        while let Some(parent) = pending.pop() {
            let children = {
                let mut query = tx.prepare_cached(
                    "SELECT a.* FROM agents a JOIN workspaces w ON w.id=a.workspace_id
                     WHERE a.parent_id=?1 AND a.archived=0 AND a.internal=0 AND w.archived=0
                       AND NOT EXISTS(SELECT 1 FROM rewinds r WHERE r.agent_id=a.id AND r.status='unknown')
                     ORDER BY a.id",
                )?;
                query
                    .query_map([parent], records::agent)?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };
            for child in children {
                let detach = child.workspace_id != root.workspace_id
                    || child.labels.iter().any(|(key, value)| {
                        key.starts_with("paseo.open-agent-tab.") && value == "true"
                    });
                if (!detach && matches!(child.status.as_str(), "running" | "initializing"))
                    || !authorized(&child, detach)
                {
                    continue;
                }
                if detach {
                    let child = Self::clear_agent_parent(&tx, child)?;
                    changes.push((child, false));
                } else {
                    let child = Self::set_agent_archive(&tx, &child.id, true)?;
                    pending.push(child.id.clone());
                    changes.push((child, true));
                }
            }
        }
        tx.commit()?;
        Ok((root, changes))
    }

    fn set_agent_archive(db: &Connection, agent: &str, archived: bool) -> Result<Agent> {
        db.query_row(
            "UPDATE agents SET archived=?1, archived_at=CASE WHEN ?1 THEN
                coalesce(archived_at,strftime('%Y-%m-%dT%H:%M:%fZ','now')) ELSE NULL END
             WHERE id=?2 AND internal=0 AND status NOT IN ('running','initializing')
               AND EXISTS(SELECT 1 FROM workspaces WHERE id=agents.workspace_id AND archived=0)
             RETURNING *",
            params![archived, agent],
            records::agent,
        )
        .optional()?
        .context("agent busy, missing or in an archived workspace")
    }
}

pub fn swarm_queue_id(key: &str) -> String {
    format!(
        "{SWARM_MESSAGE_KIND}_{}",
        base16ct::lower::encode_string(&Sha256::digest(key.as_bytes())[..16])
    )
}

#[cfg(test)]
mod swarm_queue_tests {
    use super::*;

    #[test]
    fn swarm_message_replay_and_withdrawal_are_exact() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("host.db");
        let mut db = Store::open(&path)?;
        db.0.execute("INSERT INTO projects(id,name,root,kind) VALUES('fixture-project','Fixture',?1,'directory')", [directory.path().to_string_lossy().as_ref()])?;
        db.0.execute("INSERT INTO workspaces(id,project_id,name,cwd,kind) VALUES('fixture-workspace','fixture-project','Fixture',?1,'directory')", [directory.path().to_string_lossy().as_ref()])?;
        db.0.execute("INSERT INTO agents(id,workspace_id,provider,title,status,background) VALUES('fixture-agent','fixture-workspace','mock','Fixture','idle',0)", [])?;
        let key = "swarm-agent-v1:attempt";
        let (neighbor, _) = db.enqueue_with_intent(
            "fixture-agent",
            key,
            "another owner's work",
            None,
            &PromptParts::default(),
            Some("queue"),
        )?;
        let (message, first) = db.enqueue_swarm_turn("fixture-agent", key, "exact swarm prompt")?;
        assert!(first);
        assert_eq!(message, swarm_queue_id(key));
        assert!(
            db.enqueue_swarm_turn("fixture-agent", key, "switched prompt")
                .is_err()
        );
        assert!(
            db.update_pending("fixture-agent", &message, "edit", Some("injected"))
                .is_err()
        );
        assert!(
            db.update_pending("fixture-agent", &message, "promote", None)
                .is_err()
        );
        assert!(
            db.claim_swarm_turn("fixture-agent", &message, "mock")
                .is_err()
        );
        db.claim_authorized("fixture-agent", &neighbor)?
            .context("neighbor claim")?;
        db.record("fixture-agent", "completed", json!({}))?;
        assert!(db.claim_authorized("fixture-agent", &message).is_err());
        assert!(
            db.next_dispatch("fixture-agent")?
                .is_some_and(|head| head.attributed)
        );
        drop(db);

        let mut db = Store::open(&path)?;
        assert_eq!(
            db.swarm_queue_receipt(key)?.as_deref(),
            Some(message.as_str())
        );
        assert_eq!(
            db.enqueue_swarm_turn("fixture-agent", key, "exact swarm prompt")?,
            (message.clone(), false)
        );
        db.update_pending("fixture-agent", &message, "remove", None)?;
        assert_eq!(
            db.send_outcome("fixture-agent", &message)?.as_deref(),
            Some("withdrawn")
        );
        assert_eq!(
            db.send_outcome("fixture-agent", &neighbor)?.as_deref(),
            Some("completed")
        );
        assert_eq!(
            db.enqueue_swarm_turn("fixture-agent", key, "exact swarm prompt")?,
            (message, false)
        );
        assert!(db.next_dispatch("fixture-agent")?.is_none());
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SteerResult {
    Delivered,
    Rejected,
    Unknown,
}

pub struct Window {
    pub events: Vec<Event>,
    pub epoch: String,
    pub first: i64,
    pub last: i64,
    pub stale: bool,
    pub gap: bool,
}
impl Store {
    pub(super) fn window_bounds(
        &self,
        agent: &str,
        direction: &str,
        seq: Option<i64>,
        epoch: Option<&str>,
    ) -> Result<Window> {
        let (version,last):(i64,i64)=self.0.query_row("SELECT epoch,coalesce((SELECT max(seq) FROM timeline WHERE agent_id=?1),0) FROM agents WHERE id=?1",[agent],|row|Ok((row.get(0)?,row.get(1)?)))?;
        let current = format!("ep-{agent}-{version}");
        let stale = epoch.is_some_and(|e| e != current);
        let first: i64 = self.0.query_row(
            "SELECT coalesce(min(seq),0) FROM timeline WHERE agent_id=?1 AND retired_by IS NULL",
            [agent],
            |r| r.get(0),
        )?;
        // A restored database can have the same epoch and fewer committed
        // events. Continuing from the future cursor would hide subsequent work.
        let gap = !stale
            && direction == "after"
            && seq.is_some_and(|s| s > last || (first > 0 && s < first - 1));
        Ok(Window {
            events: Vec::new(),
            epoch: current,
            first,
            last,
            stale,
            gap,
        })
    }

    pub fn window(
        &self,
        agent: &str,
        direction: &str,
        seq: Option<i64>,
        epoch: Option<&str>,
        limit: usize,
    ) -> Result<Window> {
        let base = self.window_bounds(agent, direction, seq, epoch)?;
        let n = if limit == 0 { 1000 } else { limit.min(1000) };
        let events = match (direction, seq, base.stale || base.gap) {
            ("after", cursor, false) => self.timeline(agent, cursor.unwrap_or(0).max(0), n)?,
            _ => {
                let upper = if direction == "before" && !base.stale {
                    seq.map(|s| s.saturating_sub(1)).unwrap_or(base.last)
                } else {
                    base.last
                };
                let mut q=self.0.prepare_cached("SELECT * FROM timeline WHERE agent_id=?1 AND seq<=?2 AND retired_by IS NULL ORDER BY seq DESC LIMIT ?3")?;
                let mut rows = q
                    .query_map(params![agent, upper, n as i64], records::event)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows.reverse();
                rows
            }
        };
        Ok(Window { events, ..base })
    }
    pub fn now(&self) -> Result<String> {
        Ok(self
            .0
            .query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |row| {
                row.get(0)
            })?)
    }
}

impl Store {
    /// A separate read transaction keeps long searches out of the host write queue.
    pub fn find(
        path: &std::path::Path,
        id: &str,
        query: Option<&str>,
        cursor: i64,
    ) -> Result<Value> {
        Self::find_for(path, id, query, cursor, true)
    }

    pub fn find_for(
        path: &std::path::Path,
        id: &str,
        query: Option<&str>,
        cursor: i64,
        rewind: bool,
    ) -> Result<Value> {
        use pilsner_client_engine::Finder;
        let mut db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(std::time::Duration::from_secs(3))?;
        let tx = db.transaction()?;
        let version: i64 =
            tx.query_row("SELECT epoch FROM agents WHERE id=?1", [id], |r| r.get(0))?;
        let mut epoch = format!("ep-{id}-{version}");
        if !rewind {
            epoch.push_str(&retirement_suffix(super::rewind::retirement_count_in(
                &tx, id, None,
            )?));
        }
        if let Some(query) = query {
            let mut finder =
                Finder::new(query).context("query must contain between 1 and 1024 characters")?;
            let mut hits = Vec::new();
            let mut stmt=tx.prepare("SELECT seq,kind,json_extract(data,'$.text') FROM timeline WHERE agent_id=?1 AND seq>=?2 AND retired_by IS NULL AND kind IN ('user_message','assistant_message','text_delta') ORDER BY seq")?;
            let mut rows = stmt.query(params![id, cursor])?;
            let mut next = None;
            while let Some(row) = rows.next()? {
                let seq = row.get(0)?;
                if let Some(location) = finder.accept(
                    seq,
                    &row.get::<_, String>(1)?,
                    &row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                ) {
                    hits.push(location);
                    if hits.len() == 100 {
                        next = Some(seq);
                        break;
                    }
                }
            }
            if next.is_none()
                && let Some(hit) = finder.finish()
            {
                hits.push(hit)
            }
            return Ok(
                json!({"agentId":id,"epoch":epoch,"locations":hits,"nextCursor":next,"error":null}),
            );
        }
        let mut stmt=tx.prepare("SELECT seq,at,substr(json_extract(data,'$.text'),1,240) FROM timeline WHERE agent_id=?1 AND retired_by IS NULL AND kind='user_message' ORDER BY seq")?;
        let prompts=stmt.query_map([id],|r|Ok(json!({"seq":r.get::<_,i64>(0)?,"timestamp":r.get::<_,String>(1)?,"preview":r.get::<_,String>(2)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"agentId":id,"epoch":epoch,"prompts":prompts,"error":null}))
    }
}
