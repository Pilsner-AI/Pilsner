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
        input.get("paseo.parent-agent-id").is_none(),
        "parentage is managed separately"
    );
    serde_json::from_value(input.clone()).context("labels must contain strings")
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
        let name = normalized_title(&request["name"])?;
        let labels = agent_labels(&request["labels"])?;
        ensure!(
            name.is_some() || !labels.is_empty(),
            "Nothing to update (provide name and/or labels)"
        );
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let raw: String = tx
            .query_row(
                "SELECT labels FROM agents WHERE id=?1 AND internal=0",
                [id],
                |row| row.get(0),
            )
            .optional()?
            .context("Agent not found")?;
        let mut merged: BTreeMap<String, String> = serde_json::from_str(&raw)?;
        merged.extend(labels);
        let merged = serde_json::to_string(&merged)?;
        ensure!(merged.len() <= MAX_METADATA, "labels exceed 64 KiB");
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
        let mut name = ws.name;
        let (field, next) = match method {
            "workspace.title.set.request" => {
                let title = normalized_title(request.get("title").context("missing title")?)?;
                if fields["title"].is_null() && fields["derivedName"].is_null() {
                    fields["derivedName"] = json!(name);
                }
                name = title
                    .clone()
                    .or_else(|| {
                        fields["branch"]
                            .as_str()
                            .filter(|s| !s.is_empty() && ws.kind != "directory")
                            .or_else(|| fields["derivedName"].as_str())
                            .or_else(|| Path::new(&ws.cwd).file_name().and_then(|p| p.to_str()))
                            .map(str::to_owned)
                    })
                    .unwrap_or(name);
                ("title", json!(title))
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
