//! User data is nested separately from the host's own workspace settings.
use super::*;
use serde_json::json;
use std::collections::BTreeMap;

type Metadata = BTreeMap<String, Value>;
const MAX_METADATA: usize = 64 * 1024;

pub fn agent_labels(input: &Value) -> Result<BTreeMap<String, String>> {
    if input.is_null() {
        return Ok(BTreeMap::new());
    }
    ensure!(
        input.is_object() && serde_json::to_vec(input)?.len() <= MAX_METADATA,
        "labels must be an object of at most 64 KiB"
    );
    // Changing this key without changing parent_id would split history and archive ownership.
    ensure!(
        input.get("paseo.parent-agent-id").is_none()
            && input.get("paseo.parent-server-id").is_none(),
        "parentage is managed separately"
    );
    serde_json::from_value(input.clone()).context("labels must contain strings")
}

impl Store {
    /// Remove a parent and its derived presentation labels without changing the
    /// provider, queue, workspace, or archived status.
    pub fn detach_agent_parent(&mut self, id: &str) -> Result<(Agent, bool)> {
        let agent = self.agent(id)?;
        let changed = agent.parent_id.is_some();
        let agent = if changed {
            Self::clear_agent_parent(&self.0, agent)?
        } else {
            agent
        };
        Ok((agent, changed))
    }

    pub(super) fn clear_agent_parent(db: &Connection, mut agent: Agent) -> Result<Agent> {
        agent.labels.retain(|label, _| {
            !matches!(
                label.as_str(),
                "paseo.parent-agent-id" | "paseo.parent-server-id"
            ) && !label.starts_with("paseo.open-agent-tab.")
        });
        Ok(db.query_row(
            "UPDATE agents SET parent_id=NULL,labels=?1,updated=strftime('%Y-%m-%dT%H:%M:%fZ','now')
             WHERE id=?2 AND internal=0 AND parent_id IS NOT NULL RETURNING *",
            params![serde_json::to_string(&agent.labels)?, agent.id],
            records::agent,
        )?)
    }
}

pub fn entity_metadata(input: &Value) -> Result<Metadata> {
    if input.is_null() {
        return Ok(Metadata::new());
    }
    ensure!(input.is_object(), "metadata must be an object");
    ensure!(
        serde_json::to_vec(input)?.len() <= MAX_METADATA,
        "metadata exceeds 64 KiB"
    );
    Ok(serde_json::from_value(input.clone())?)
}

fn patch(current: &Value, change: &Value) -> Result<Value> {
    ensure!(change.is_object(), "missing metadata patch");
    let mut result = entity_metadata(current)?;
    for (key, value) in entity_metadata(change)? {
        if value.is_null() {
            result.remove(&key);
        } else {
            result.insert(key, value);
        }
    }
    ensure!(
        serde_json::to_vec(&result)?.len() <= MAX_METADATA,
        "metadata exceeds 64 KiB"
    );
    Ok(json!(result))
}

pub fn normalized_title(value: &Value) -> Result<Option<String>> {
    if value.is_null() {
        return Ok(None);
    }
    let title = value
        .as_str()
        .context("title must be text or null")?
        .trim_matches(crate::handoff::js_space);
    ensure!(
        title.len() <= 4096 && !title.contains('\0'),
        "invalid title"
    );
    Ok((!title.is_empty()).then(|| title.to_owned()))
}

/// Read the current labels under the writer transaction. A provider preflight
/// may have taken long enough for another client to edit unrelated labels.
pub(super) fn annotation_values(
    tx: &Transaction<'_>,
    id: &str,
    request: &Value,
    active_only: bool,
) -> Result<(Option<String>, String)> {
    let name = normalized_title(&request["name"])?;
    let labels = agent_labels(&request["labels"])?;
    ensure!(
        name.is_some() || !labels.is_empty(),
        "Nothing to update (provide name and/or labels)"
    );
    let raw: String = tx
        .query_row(
            "SELECT labels FROM agents WHERE id=?1 AND internal=0 AND
             (NOT ?2 OR (archived=0 AND EXISTS(SELECT 1 FROM workspaces w WHERE w.id=agents.workspace_id AND w.archived=0)))",
            params![id, active_only],
            |row| row.get(0),
        )
        .optional()?
        .context("Agent not found")?;
    let mut merged: BTreeMap<String, String> = serde_json::from_str(&raw)?;
    merged.extend(labels);
    let merged = serde_json::to_string(&merged)?;
    ensure!(merged.len() <= MAX_METADATA, "labels exceed 64 KiB");
    Ok((name, merged))
}

impl Store {
    pub fn rename_project(&mut self, id: &str, name: &Value) -> Result<Project> {
        let name = normalized_title(name)?;
        self.0
            .query_row(
                "UPDATE projects SET custom_name=?2 WHERE id=?1 RETURNING *",
                params![id, name],
                records::project,
            )
            .optional()?
            .context("Project not found")
    }

    pub fn project_workspace_ids(&self, project: &str, after: &str) -> Result<Vec<String>> {
        let mut query = self.0.prepare_cached(
            "SELECT id FROM workspaces WHERE project_id=?1 AND archived=0 AND id>?2 ORDER BY id LIMIT 64"
        )?;
        Ok(query
            .query_map([project, after], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn update_agent(&mut self, id: &str, request: &Value) -> Result<()> {
        self.update_agent_fields(id, request, false)
    }

    pub fn update_agent_for_automation(&mut self, id: &str, request: &Value) -> Result<()> {
        self.update_agent_fields(id, request, true)
    }

    fn update_agent_fields(&mut self, id: &str, request: &Value, active_only: bool) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (name, merged) = annotation_values(&tx, id, request, active_only)?;
        tx.execute("UPDATE agents SET title=coalesce(?2,title),labels=?3,updated=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",
            params![id,name,merged])?;
        tx.commit()?;
        Ok(())
    }

    pub fn workspace_record(&self, id: &str) -> Result<Value> {
        let mut record = json!(self.workspace(id)?);
        let fields = self.workspace_fields(id)?;
        for key in ["title", "labels", "metadata", "pinnedAt"] {
            if let Some(value) = fields.get(key) {
                record[key] = value.clone();
            }
        }
        Ok(record)
    }

    pub fn workspace_fields(&self, id: &str) -> Result<Value> {
        let raw: String =
            self.0
                .query_row("SELECT metadata FROM workspaces WHERE id=?1", [id], |r| {
                    r.get(0)
                })?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn patch_agent_metadata(&mut self, id: &str, change: &Value) -> Result<Value> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let raw: String = tx
            .query_row(
                "SELECT metadata FROM agents WHERE id=?1 AND internal=0",
                [id],
                |row| row.get(0),
            )
            .optional()?
            .context("Agent not found")?;
        let next = patch(&serde_json::from_str(&raw)?, change)?;
        tx.execute("UPDATE agents SET metadata=?2,updated=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",
                   params![id,serde_json::to_string(&next)?])?;
        tx.commit()?;
        Ok(next)
    }

    pub fn update_workspace_for_automation(&mut self, id: &str, request: &Value) -> Result<Value> {
        ensure!(
            request.get("title").is_some() || request.get("metadata").is_some(),
            "missing title or metadata"
        );
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (ws, raw) = tx
            .query_row(
                "SELECT * FROM workspaces WHERE id=?1 AND archived=0",
                [id],
                |row| Ok((records::workspace(row)?, row.get::<_, String>("metadata")?)),
            )
            .optional()?
            .context("Workspace not found")?;
        let mut fields: Value = serde_json::from_str(&raw)?;
        ensure!(fields.is_object(), "invalid workspace state");
        let name = match request.get("title") {
            Some(title) => apply_workspace_title(&ws, &mut fields, title)?,
            None => ws.name,
        };
        if let Some(change) = request.get("metadata") {
            fields["metadata"] = patch(&fields["metadata"], change)?;
        }
        tx.execute("UPDATE workspaces SET metadata=json_set(?2,'$.updatedAt',strftime('%Y-%m-%dT%H:%M:%fZ','now')),name=?3 WHERE id=?1",
            params![id, fields.to_string(), name])?;
        let mut result = json!({
            "workspaceId":id,"projectId":ws.project_id,"cwd":ws.cwd,
            "isolation":if ws.kind=="worktree" {"worktree"} else {"local"},
            "kind":if ws.kind=="checkout" {"local_checkout"} else {&ws.kind},
            "title":fields["title"],"background":ws.background,
            "metadata":entity_metadata(&fields["metadata"])?,
        });
        if let Some(parent) = fields["parentWorkspaceId"]
            .as_str()
            .filter(|s| !s.is_empty())
        {
            result["parentWorkspaceId"] = json!(parent);
        }
        tx.commit()?;
        Ok(result)
    }

    pub fn annotate_workspace(&mut self, id: &str, method: &str, request: &Value) -> Result<Value> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (ws, raw) = tx
            .query_row("SELECT * FROM workspaces WHERE id=?1", [id], |row| {
                Ok((records::workspace(row)?, row.get::<_, String>("metadata")?))
            })
            .optional()?
            .context("Workspace not found")?;
        let mut fields: Value = serde_json::from_str(&raw)?;
        ensure!(fields.is_object(), "invalid workspace state");
        let now: String = tx.query_row("SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')", [], |r| {
            r.get(0)
        })?;
        let mut name = ws.name.clone();
        let (field, next) = match method {
            "workspace.title.set.request" => {
                name = apply_workspace_title(
                    &ws,
                    &mut fields,
                    request.get("title").context("missing title")?,
                )?;
                ("title", fields["title"].clone())
            }
            "workspace.pin.set.request" => {
                let pinned = request["pinned"].as_bool().context("missing pinned flag")?;
                ("pinnedAt", json!(pinned.then_some(&now)))
            }
            "workspace.metadata.update.request" => {
                ("metadata", patch(&fields["metadata"], &request["patch"])?)
            }
            _ => anyhow::bail!("unsupported workspace setting"),
        };
        fields[field] = next.clone();
        fields["updatedAt"] = json!(now);
        tx.execute(
            "UPDATE workspaces SET metadata=?2,name=?3 WHERE id=?1",
            params![id, fields.to_string(), name],
        )?;
        tx.commit()?;
        Ok(next)
    }
}

fn apply_workspace_title(ws: &Workspace, fields: &mut Value, value: &Value) -> Result<String> {
    let title = normalized_title(value)?;
    if fields["title"].is_null() && fields["derivedName"].is_null() {
        fields["derivedName"] = json!(ws.name);
    }
    let name = title
        .clone()
        .or_else(|| {
            fields["branch"]
                .as_str()
                .filter(|s| !s.is_empty() && ws.kind != "directory")
                .or_else(|| fields["derivedName"].as_str())
                .or_else(|| Path::new(&ws.cwd).file_name().and_then(|p| p.to_str()))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| ws.name.clone());
    fields["title"] = json!(title);
    Ok(name)
}
