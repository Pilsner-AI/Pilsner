//! Directory paging uses the previous row's sort values, never a shifting offset.
use super::*;
use serde_json::json;

pub struct HistoryRow {
    pub agent: Agent,
    pub project: Project,
    pub workspace: Workspace,
    pub branch: Option<String>,
}
pub struct HistoryPage {
    pub entries: Vec<HistoryRow>,
    pub next: Option<String>,
}

fn ordering(sort: &Value) -> Result<Vec<(&'static str, bool)>> {
    let mut order = vec![];
    if let Some(fields) = sort.as_array() {
        ensure!(fields.len() <= 5, "too many sort keys");
        for field in fields {
            let expression = match field["key"].as_str() {
                Some("title") => "lower(a.title)",
                Some("created_at") => "a.created",
                Some("updated_at") => "a.updated",
                Some("archived_at") => "coalesce(a.archived_at,'')",
                Some("status_priority") => {
                    "CASE a.status WHEN 'running' THEN 0 WHEN 'initializing' THEN 1 WHEN 'error' THEN 2 ELSE 3 END"
                }
                _ => anyhow::bail!("unsupported agent history order"),
            };
            let descending = match field["direction"].as_str() {
                Some("asc") => false,
                Some("desc") => true,
                _ => anyhow::bail!("invalid agent history direction"),
            };
            order.push((expression, descending));
        }
    }
    if order.is_empty() {
        order.push(("a.updated", true));
    }
    order.push(("a.id", false));
    Ok(order)
}

impl Store {
    pub fn history(&self, request: &Value) -> Result<HistoryPage> {
        let filter = &request["filter"];
        let query = request["search"]
            .as_str()
            .or_else(|| filter["query"].as_str())
            .unwrap_or("")
            .trim();
        let limit = request["page"]["limit"].as_u64().unwrap_or(50);
        ensure!(
            (1..=200).contains(&limit) && query.len() <= 1024,
            "invalid agent history request"
        );
        let sort = &request["sort"];
        let order = ordering(sort)?;
        let scope = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&json!([filter, query, sort]))?)
        );
        let mut parts = vec![];
        let mut equals = vec![];
        let mut columns = vec![];
        let mut clauses = vec![];
        // Only enumerated SQL expressions enter these fragments. Bind all
        // caller-provided keys and filter values as JSON parameters.
        for (index, (expr, desc)) in order.iter().enumerate() {
            let op = if *desc { "<" } else { ">" };
            let direction = if *desc { "DESC" } else { "ASC" };
            columns.push(*expr);
            clauses.push(format!("{expr} {direction}"));
            let key = format!("json_extract(?2,'$[{index}]')");
            let compare = format!("{expr} {op} {key}");
            parts.push(format!(
                "({})",
                equals
                    .iter()
                    .cloned()
                    .chain([compare])
                    .collect::<Vec<_>>()
                    .join(" AND ")
            ));
            equals.push(format!("{expr} = {key}"));
        }
        let mut after = String::from("[]");
        let mut filters = vec!["a.internal=0".to_owned(), "w.archived=0".to_owned()];
        if let Some(raw) = request["page"]["cursor"].as_str() {
            ensure!(raw.len() <= 32768, "invalid history cursor");
            let (saved, values): (String, Vec<Value>) =
                serde_json::from_str(raw).context("invalid history cursor")?;
            ensure!(
                saved == scope
                    && values.len() == order.len()
                    && values.iter().all(|v| v.is_string() || v.is_i64()),
                "history cursor does not match request"
            );
            after = serde_json::to_string(&values)?;
            filters.push(format!("({})", parts.join(" OR ")));
        }
        if filter["archivedOnly"] == true {
            filters.push("a.archived=1".into());
        } else if filter["includeArchived"] != true {
            filters.push("a.archived=0".into());
        }
        if filter["excludeSubagents"] == true {
            filters.push("a.parent_id IS NULL".into());
        }
        if filter["includeBackground"] != true {
            filters.push("a.background=0 AND w.background=0".into());
        }
        if filter.get("thinkingOptionId").is_some() {
            filters.push("a.thinking_option_id IS json_extract(?1,'$.thinkingOptionId')".into());
        }
        if filter["workspaceId"].is_string() {
            filters.push("a.workspace_id=json_extract(?1,'$.workspaceId')".into());
        }
        if filter["cwd"].is_string() {
            filters.push("w.cwd=json_extract(?1,'$.cwd')".into());
        }
        for (key, column) in [("statuses", "a.status"), ("projectKeys", "p.id")] {
            if filter[key].as_array().is_some_and(|v| !v.is_empty()) {
                filters.push(format!(
                    "{column} IN (SELECT value FROM json_each(?1,'$.{key}'))"
                ));
            }
        }
        if filter["labels"].is_object() {
            filters.push("NOT EXISTS (SELECT 1 FROM json_each(?1,'$.labels') f WHERE NOT EXISTS (SELECT 1 FROM json_each(a.labels) l WHERE f.key=l.key AND f.value=l.value))".into());
        }
        if !query.is_empty() {
            filters.push(if filter["workspaceId"].is_string() {
                "instr(lower(a.title),lower(?3))>0"
            } else {
                "(instr(lower(a.title),lower(?3))>0 OR instr(lower(w.name),lower(?3))>0 OR instr(lower(p.name),lower(?3))>0 OR instr(lower(json_extract(w.metadata,'$.branch')),lower(?3))>0)"
            }.into());
        }
        let sql = format!("SELECT a.*, json_array({}) AS sort_values,
            w.project_id AS project_id, w.name AS workspace_name, w.cwd AS cwd,
            w.kind AS workspace_kind, w.background AS workspace_background,
            p.name AS project_name, p.root AS project_root, p.kind AS project_kind,
            json_extract(w.metadata,'$.branch') AS branch
            FROM agents a JOIN workspaces w ON w.id=a.workspace_id JOIN projects p ON p.id=w.project_id
            WHERE {} ORDER BY {} LIMIT ?4",columns.join(","),filters.join(" AND "),clauses.join(","));
        let mut statement = self.0.prepare(&sql)?;
        let mut rows = statement.query(params![
            filter.to_string(),
            after,
            query,
            i64::try_from(limit)? + 1
        ])?;
        let mut entries = Vec::new();
        let mut last = String::new();
        let mut next = None;
        while let Some(row) = rows.next()? {
            if entries.len() == limit as usize {
                next = Some(serde_json::to_string(&(
                    &scope,
                    serde_json::from_str::<Value>(&last)?,
                ))?);
                break;
            }
            let agent = records::agent(row)?;
            let project = Project {
                id: row.get("project_id")?,
                name: row.get("project_name")?,
                root: row.get("project_root")?,
                kind: row.get("project_kind")?,
            };
            let workspace = Workspace {
                id: agent.workspace_id.clone(),
                project_id: project.id.clone(),
                cwd: row.get("cwd")?,
                name: row.get("workspace_name")?,
                kind: row.get("workspace_kind")?,
                background: row.get("workspace_background")?,
                archived: false,
            };
            last = row.get("sort_values")?;
            entries.push(HistoryRow {
                agent,
                workspace,
                project,
                branch: row.get("branch")?,
            });
        }
        Ok(HistoryPage { entries, next })
    }
}
