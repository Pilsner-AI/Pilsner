use crate::{Store, TerminalPriorities, WorkspaceRow};
use anyhow::{Context, Result, ensure};
use rusqlite::{Statement, params};
use serde_json::{Map, Value, json};
use std::path::{Component, PathBuf};

impl Store {
    /// Count and rank within one WAL snapshot. Only summaries leave the host;
    /// native handles, user metadata and per-client tab state stay private.
    pub fn automation_agents(
        &self,
        request: &Value,
        attention: &[String],
        providers: &[String],
    ) -> Result<Value> {
        let input = request.as_object().context("expected agent filters")?;
        let query = optional_text(input, "query")?.unwrap_or_default();
        ensure!(
            query.len() <= 1024 && query.split(js_space).filter(|s| !s.is_empty()).count() <= 64,
            "agent query is too long"
        );
        let limit = input
            .get("limit")
            .map(|v| {
                v.as_u64()
                    .filter(|n| (1..=100).contains(n))
                    .context("limit must be between 1 and 100")
            })
            .transpose()?
            .unwrap_or(20);
        let mut filter = json!({"enabledProviders":providers});
        for (key, value) in input {
            match key.as_str() {
                "query" | "limit" => continue,
                "cwd" => {
                    let cwd = optional_text(input, key)?.context("missing agent directory")?;
                    ensure!(!cwd.is_empty(), "empty agent directory");
                    filter[key] = json!(normalize_path(cwd)?);
                }
                "workspaceId" if value.as_str().is_some_and(|s| !s.trim().is_empty()) => {
                    filter[key] = value.clone()
                }
                "includeBackground" | "includeArchived" if value.is_boolean() => {
                    filter[key] = value.clone()
                }
                "labels"
                    if value
                        .as_object()
                        .is_some_and(|m| m.len() <= 64 && m.values().all(Value::is_string)) =>
                {
                    filter[key] = value.clone()
                }
                "statuses"
                    if value.as_array().is_some_and(|v| {
                        v.len() <= 5
                            && v.iter().all(|s| {
                                matches!(
                                    s.as_str(),
                                    Some("initializing" | "idle" | "running" | "error" | "closed")
                                )
                            })
                    }) =>
                {
                    filter[key] = value.clone()
                }
                _ => anyhow::bail!("invalid agent filter"),
            }
        }
        let (page, total) = self.counted_agent_directory(
            &json!({"filter":filter,"search":query,"order":"attention","page":{"limit":limit}}),
            attention,
        )?;
        let agents = page.entries.into_iter().map(|row| {
            let mut a = row.agent;
            let provider = match a.model.as_deref().filter(|s| !s.is_empty()) {
                Some(model) => format!("{}/{model}", a.provider),
                None => a.provider,
            };
            let mut item = json!({"agentId":a.id,"title":a.title,"status":a.status,"provider":provider,
                "workspaceId":a.workspace_id,"cwd":row.workspace.cwd,"updatedAt":a.updated});
            if attention.contains(&a.id) {
                item["requiresAttention"] = json!(true);
                item["attentionReason"] = json!("permission");
            } else if let Some(reason) = a.attention_reason {
                item["requiresAttention"] = json!(true);
                item["attentionReason"] = json!(reason);
                item["attentionTimestamp"] = json!(a.attention_timestamp);
            }
            if a.background { item["background"] = json!(true); }
            if let Some(at) = a.archived_at { item["archivedAt"] = json!(at); }
            a.labels.retain(|key, _| !key.starts_with("paseo.open-agent-tab."));
            if !a.labels.is_empty() { item["labels"] = json!(a.labels); }
            item
        }).collect::<Vec<_>>();
        Ok(json!({"hasMore":agents.len()<total,"totalCount":total,"agents":agents}))
    }

    /// List MCP workspace summaries from the caller's read snapshot.
    pub fn automation_workspaces(&self, request: &Value, attention: &[String]) -> Result<Value> {
        self.automation_workspaces_with_activity(request, attention, &TerminalPriorities::default())
    }

    pub fn automation_workspaces_with_activity(
        &self,
        request: &Value,
        attention: &[String],
        terminals: &TerminalPriorities,
    ) -> Result<Value> {
        let request = request
            .as_object()
            .context("Expected a workspace list object")?;
        let query = optional_text(request, "query")?.unwrap_or_default();
        let project = optional_text(request, "projectId")?.filter(|value| !value.is_empty());
        let cwd = optional_text(request, "cwd")?
            .filter(|value| !value.is_empty())
            .map(normalize_path)
            .transpose()?;
        let background = request
            .get("includeBackground")
            .map(|value| {
                value
                    .as_bool()
                    .context("includeBackground must be a boolean")
            })
            .transpose()?
            .unwrap_or(false);
        let limit = request
            .get("limit")
            .map(|value| {
                value
                    .as_f64()
                    .filter(|number| (1.0..=100.0).contains(number) && number.fract() == 0.0)
                    .map(|number| number as usize)
                    .context("limit must be an integer between 1 and 100")
            })
            .transpose()?
            .unwrap_or(20);
        let normalized = query.to_lowercase();
        let tokens: Vec<_> = normalized
            .split(js_space)
            .filter(|token| !token.is_empty())
            .collect();
        ensure!(
            query.len() <= 1024 && tokens.len() <= 64,
            "workspace query is too long"
        );

        let mut rows = self.workspace_sync_rows_with_activity(background, attention, terminals)?;
        // The upstream visibility filter makes an exception for exact workspace IDs.
        if !background && !query.is_empty() && !rows.iter().any(|row| row.workspace.id == query) {
            rows.extend(
                self.workspace_directory_member_with_activity(
                    query,
                    &json!({"includeBackground": true}),
                    attention,
                    terminals,
                )?
                .filter(|row| row.workspace.background),
            );
        }
        let mut times = self.0.prepare_cached(WORKSPACE_TIMES)?;
        let mut matches = Vec::new();
        for row in rows {
            if project.is_some_and(|project| row.workspace.project_id != project) {
                continue;
            }
            if let Some(filter) = &cwd {
                let Ok(candidate) = normalize_path(&row.workspace.cwd) else {
                    continue;
                };
                if !candidate.starts_with(filter) {
                    continue;
                }
            }
            let Some(rank) = match_class(&row, &tokens) else {
                continue;
            };
            let (recency, _) = workspace_times(&mut times, &row)?;
            matches.push((rank, recency, row));
        }
        matches.sort_unstable_by(|(rank_a, time_a, a), (rank_b, time_b, b)| {
            rank_a
                .cmp(rank_b)
                .then_with(|| time_b.cmp(time_a))
                .then_with(|| a.workspace.id.cmp(&b.workspace.id))
        });
        let total = matches.len();
        let items: Vec<_> = matches
            .iter()
            .take(limit)
            .map(|(_, _, row)| list_item(row))
            .collect();
        Ok(json!({"workspaces": items, "totalCount": total, "hasMore": total > limit}))
    }

    /// Inspect an active MCP workspace from the caller's read snapshot.
    pub fn automation_workspace(&self, id: &str, attention: &[String]) -> Result<Value> {
        self.automation_workspace_with_activity(id, attention, &TerminalPriorities::default())
    }

    pub fn automation_workspace_with_activity(
        &self,
        id: &str,
        attention: &[String],
        terminals: &TerminalPriorities,
    ) -> Result<Value> {
        let id = id.trim_matches(js_space);
        ensure!(!id.is_empty(), "Expected a workspace ID");
        let row = self
            .workspace_directory_member_with_activity(
                id,
                &json!({"includeBackground": true}),
                attention,
                terminals,
            )?
            .with_context(|| format!("Workspace {id} not found"))?;
        let mut times = self.0.prepare_cached(WORKSPACE_TIMES)?;
        let (_, last_message) = workspace_times(&mut times, &row)?;
        let fields = fields(&row);
        let mut payload = json!({
            "workspaceId": row.workspace.id,
            "projectId": row.workspace.project_id,
            "project": row.project.name,
            "name": row.workspace.name,
            "title": fields["title"].as_str(),
            "cwd": row.workspace.cwd,
            "isolation": isolation(&row),
            "kind": match row.workspace.kind.as_str() {
                "checkout" => "local_checkout",
                kind => kind,
            },
            "branch": fields["branch"].as_str(),
            "baseBranch": fields["baseBranch"].as_str(),
            "background": row.workspace.background,
            "labels": labels(&row).collect::<Vec<_>>(),
            "metadata": metadata(&row).cloned().unwrap_or_default(),
            "status": row.status,
            "activityAt": row.activity_at,
            "createdAt": fields["createdAt"].as_str(),
            "updatedAt": fields["updatedAt"].as_str(),
            "lastUserMessageAt": last_message,
        });
        if let Some(parent) = fields["parentWorkspaceId"]
            .as_str()
            .filter(|value| !value.is_empty())
        {
            payload["parentWorkspaceId"] = json!(parent);
        }
        Ok(payload)
    }
}

// Archived agents still contribute human prompt recency, while internal and
// background agents don't. Choose the newest visible prompt by time across agents.
const WORKSPACE_TIMES: &str = "
    WITH last_message(at) AS (
        SELECT t.at FROM agents a JOIN timeline t ON t.agent_id=a.id AND t.seq=(
            SELECT m.seq FROM timeline m WHERE m.agent_id=a.id
                AND m.kind='user_message' AND m.retired_by IS NULL ORDER BY m.seq DESC LIMIT 1
        )
        WHERE a.workspace_id=?1 AND a.internal=0 AND a.background=0
        ORDER BY julianday(t.at) DESC, t.at DESC LIMIT 1
    )
    SELECT CAST(max(0, coalesce(unixepoch(?2, 'subsec'),0),
                      coalesce(unixepoch(?3, 'subsec'),0),
                      coalesce(unixepoch((SELECT at FROM last_message), 'subsec'),0)) * 1000 AS INTEGER),
           (SELECT at FROM last_message)";

fn workspace_times(
    statement: &mut Statement<'_>,
    row: &WorkspaceRow,
) -> Result<(i64, Option<String>)> {
    let fields = fields(row);
    Ok(statement.query_row(
        params![
            row.workspace.id,
            fields["createdAt"].as_str(),
            fields["updatedAt"].as_str()
        ],
        |record| Ok((record.get(0)?, record.get(1)?)),
    )?)
}

fn optional_text<'a>(request: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>> {
    let Some(value) = request.get(key) else {
        return Ok(None);
    };
    let value = value
        .as_str()
        .with_context(|| format!("{key} must be a string"))?;
    ensure!(
        key == "query" || !value.is_empty(),
        "{key} must not be empty"
    );
    Ok(Some(value.trim_matches(js_space)))
}

fn normalize_path(input: &str) -> Result<PathBuf> {
    let path = if input == "~" || input.starts_with("~/") {
        PathBuf::from(std::env::var_os("HOME").context("workspace home directory is unavailable")?)
            .join(
                input
                    .strip_prefix("~/")
                    .unwrap_or("")
                    .trim_start_matches('/'),
            )
    } else {
        PathBuf::from(input)
    };
    let path = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut normalized = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => (),
            Component::ParentDir => {
                normalized.pop();
            }
            _ => normalized.push(part),
        }
    }
    Ok(normalized)
}

fn fields(row: &WorkspaceRow) -> &Value {
    row.fields.as_ref().unwrap_or(&Value::Null)
}

fn metadata(row: &WorkspaceRow) -> Option<&Map<String, Value>> {
    fields(row)["metadata"].as_object()
}

fn labels(row: &WorkspaceRow) -> impl Iterator<Item = &str> {
    fields(row)["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn isolation(row: &WorkspaceRow) -> &str {
    if row.workspace.kind == "worktree" {
        "worktree"
    } else {
        "local"
    }
}

fn list_item(row: &WorkspaceRow) -> Value {
    let fields = fields(row);
    let mut item = json!({
        "workspaceId": row.workspace.id,
        "projectId": row.workspace.project_id,
        "project": row.project.name,
        "name": row.workspace.name,
        "cwd": row.workspace.cwd,
        "isolation": isolation(row),
        "updatedAt": fields["updatedAt"].as_str().or(row.activity_at.as_deref())
            .or(fields["createdAt"].as_str()).unwrap_or_default(),
    });
    if let Some(branch) = fields["branch"]
        .as_str()
        .filter(|branch| !branch.is_empty())
    {
        item["branch"] = json!(branch);
    }
    if row.workspace.background {
        item["background"] = json!(true);
    }
    if metadata(row).is_some_and(|metadata| !metadata.is_empty()) {
        item["hasMetadata"] = json!(true);
    }
    item
}

fn js_space(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}'
}

fn match_class(row: &WorkspaceRow, tokens: &[&str]) -> Option<u8> {
    if tokens.is_empty() {
        return Some(0);
    }
    let workspace = &row.workspace;
    let fields = fields(row);
    let mut texts = [
        workspace.name.as_str(),
        fields["title"].as_str().unwrap_or_default(),
        fields["branch"].as_str().unwrap_or_default(),
        row.project.name.as_str(),
        workspace.project_id.as_str(),
        workspace.cwd.as_str(),
        workspace.id.as_str(),
    ]
    .into_iter()
    .chain(labels(row))
    .map(str::to_lowercase)
    .collect::<Vec<_>>();
    if let Some(metadata) = metadata(row) {
        let mut values = Vec::new();
        if let Some(issues) = metadata.get("issues") {
            metadata_text(issues, 0, &mut values);
        }
        for (key, value) in metadata {
            if values.len() == 64 {
                break;
            }
            if key != "issues" {
                metadata_text(value, 0, &mut values);
            }
        }
        texts.extend(values);
    }
    let mut worst = 0;
    for token in tokens {
        let mut best = None;
        for text in &texts {
            if let Some(class) = token_class(token, text) {
                best = Some(best.map_or(class, |previous: u8| previous.min(class)));
                if best == Some(0) {
                    break;
                }
            }
        }
        worst = worst.max(best?);
    }
    Some(worst)
}

fn metadata_text(value: &Value, depth: usize, texts: &mut Vec<String>) {
    if texts.len() == 64 {
        return;
    }
    match value {
        Value::String(text) => {
            let text = text.trim_matches(js_space);
            if !text.is_empty() {
                texts.push(text.to_lowercase());
            }
        }
        Value::Number(_) | Value::Bool(_) => texts.push(value.to_string()),
        Value::Object(map) if depth < 2 => {
            for value in map.values() {
                metadata_text(value, depth + 1, texts);
                if texts.len() == 64 {
                    break;
                }
            }
        }
        Value::Array(items) if depth < 2 => {
            for value in items {
                metadata_text(value, depth + 1, texts);
                if texts.len() == 64 {
                    break;
                }
            }
        }
        _ => (),
    }
}

// Discovery uses word boundary, interior, and word-local subsequence matching.
// Unlike archive search, the pinned discovery matcher doesn't allow typos.
fn token_class(token: &str, field: &str) -> Option<u8> {
    let mut interior = false;
    let mut start = 0;
    while let Some(found) = field[start..].find(token) {
        let offset = start + found;
        if offset == 0 || !field.as_bytes()[offset - 1].is_ascii_alphanumeric() {
            return Some(0);
        }
        interior = true;
        start = offset + field[offset..].chars().next()?.len_utf8();
    }
    if interior {
        return Some(1);
    }
    field
        .split(js_space)
        .any(|word| {
            let mut letters = word.chars();
            token
                .chars()
                .all(|wanted| letters.any(|letter| letter == wanted))
        })
        .then_some(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Result<(tempfile::TempDir, Store)> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(&temp.path().join("automation.db"))?;
        store.0.execute_batch(
            r#"INSERT INTO projects(id,name,root,kind) VALUES
                   ('p','Payments','/work','git'),('q','Other','/workbench','directory');
               INSERT INTO workspaces(id,project_id,name,cwd,kind,background,archived,metadata) VALUES
                   ('word','p','Billing audit','/work/a','worktree',0,0,
                    '{"title":"Billing audit","branch":"feature/a","baseBranch":"main","parentWorkspaceId":"parent",
                      "labels":["Routine"],"createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-02T00:00:00Z",
                      "metadata":{"issues":[{"id":412,"title":"Reconcile"}],"secretKey":"field value"}}'),
                   ('recent','p','Audit console','/work/b','checkout',0,0,
                    '{"updatedAt":"2026-01-02T00:00:00Z","labels":["Routine"]}'),
                   ('inside','p','Reaudit','/work/c','directory',0,0,
                    '{"updatedAt":"2026-02-01T00:00:00Z"}'),
                   ('scattered','p','a-u-d-i-t','/work/d','directory',0,0,
                    '{"updatedAt":"2026-03-01T00:00:00Z"}'),
                   ('hidden','p','Audit','/work/e','directory',1,0,'{}'),
                   ('archived','p','Audit','/work/f','directory',0,1,'{}'),
                   ('other','q','Audit','/workbench','directory',0,0,'{}');
               INSERT INTO agents(id,workspace_id,provider,title,status,background,archived) VALUES
                   ('historical','recent','codex','Previous agent','idle',0,1),
                   ('current','word','codex','Current agent','running',0,0),
                   ('machine','word','codex','Background agent','idle',1,0);
               INSERT INTO timeline(agent_id,seq,kind,data,at) VALUES
                   ('historical',1,'user_message','{}','2026-01-03T00:00:00Z'),
                   ('current',1,'user_message','{}','2026-01-01T18:00:00Z'),
                   ('machine',1,'user_message','{}','2026-10-01T00:00:00Z');"#,
        )?;
        Ok((temp, store))
    }

    #[test]
    fn agent_discovery_counts_matches_before_limiting_and_filters_before_ranking() -> Result<()> {
        let (_temp, store) = fixture()?;
        store.0.execute_batch(r#"
            UPDATE agents SET model='model-a',labels='{"stage":"review","paseo.open-agent-tab.client":"true"}'
            WHERE id='current';
            INSERT INTO agents(id,workspace_id,provider,title,status,background,archived) VALUES
                ('waiting','recent','codex','Agent audit','idle',0,0),
                ('outside','other','codex','Agent elsewhere','idle',0,0),
                ('disabled','recent','hidden','Agent disabled','idle',0,0),
                ('invisible','hidden','codex','Agent hidden','idle',0,0),
                ('retired','archived','codex','Agent archived workspace','idle',0,0);
        "#)?;
        let list = |args| store.automation_agents(&args, &["waiting".into()], &["codex".into()]);
        let first = list(json!({"cwd":"/work/./","limit":1}))?;
        assert_eq!(first["agents"][0]["agentId"], "waiting");
        assert_eq!(first["agents"][0]["requiresAttention"], true);
        assert_eq!(first["totalCount"], 2);
        assert_eq!(first["hasMore"], true);
        let ranked = list(json!({"query":"agent payments","limit":1,
            "includeArchived":true,"includeBackground":true}))?;
        assert_eq!(ranked["totalCount"], 5);
        assert_eq!(ranked["agents"].as_array().unwrap().len(), 1);
        assert_eq!(ranked["hasMore"], true);
        let selected = list(
            json!({"query":"codex/model-a feature/a","statuses":["running"],
            "labels":{"stage":"review"},"workspaceId":"word"}),
        )?;
        assert_eq!(selected["totalCount"], 1);
        assert_eq!(selected["agents"][0]["provider"], "codex/model-a");
        assert_eq!(selected["agents"][0]["labels"], json!({"stage":"review"}));
        assert_eq!(selected["hasMore"], false);
        assert_eq!(list(json!({"labels":{"stage":"other"}}))?["totalCount"], 0);
        assert!(list(json!({"enabledProviders":["hidden"]})).is_err());
        Ok(())
    }

    #[test]
    fn discovery_ranks_match_class_and_human_recency_with_exact_counts() -> Result<()> {
        let (_temp, store) = fixture()?;
        let result = store
            .automation_workspaces(&json!({"query":"audit", "cwd":"/work/./", "limit":3}), &[])?;
        let rows = result["workspaces"].as_array().unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| row["workspaceId"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["recent", "word", "inside"]
        );
        assert_eq!(result["totalCount"], 4);
        assert_eq!(result["hasMore"], true);
        assert_eq!(rows[1]["updatedAt"], "2026-01-02T00:00:00Z");
        assert_eq!(rows[1]["hasMetadata"], true);
        assert!(rows[0].get("hasMetadata").is_none());

        let annotations = store.automation_workspaces(
            &json!({"query":" routine 412 feature/a ", "projectId":" p "}),
            &[],
        )?;
        assert_eq!(annotations["totalCount"], 1);
        assert_eq!(annotations["workspaces"][0]["workspaceId"], "word");
        assert_eq!(
            store.automation_workspaces(&json!({"query":"secretKey"}), &[])?["totalCount"],
            0
        );
        assert_eq!(
            store.automation_workspaces(&json!({"query":"aduit"}), &[])?["totalCount"],
            0
        );

        let background = store.automation_workspaces(&json!({"query":"hidden"}), &[])?;
        assert_eq!(background["workspaces"][0]["background"], true);
        assert_eq!(background["workspaces"][0]["updatedAt"], "");
        let all = store
            .automation_workspaces(&json!({"includeBackground":true, "projectId":"p"}), &[])?;
        assert_eq!(all["totalCount"], 5);
        assert!(
            store
                .automation_workspaces(&json!({"limit":101}), &[])
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn inspect_preserves_annotations_and_refuses_archived_workspaces() -> Result<()> {
        let (_temp, store) = fixture()?;
        let result = store.automation_workspace(" word ", &["current".into()])?;
        assert_eq!(result["title"], "Billing audit");
        assert_eq!(result["isolation"], "worktree");
        assert_eq!(result["baseBranch"], "main");
        assert_eq!(result["parentWorkspaceId"], "parent");
        assert_eq!(result["labels"], json!(["Routine"]));
        assert_eq!(result["metadata"]["issues"][0]["id"], 412);
        assert!(result["metadata"].get("labels").is_none());
        assert_eq!(result["status"], "needs_input");
        assert_eq!(result["lastUserMessageAt"], "2026-01-01T18:00:00Z");
        assert_eq!(
            store.automation_workspace("recent", &[])?["kind"],
            "local_checkout"
        );
        assert!(store.automation_workspace("hidden", &[])?["createdAt"].is_null());
        assert_eq!(
            store
                .automation_workspace("archived", &[])
                .unwrap_err()
                .to_string(),
            "Workspace archived not found"
        );
        Ok(())
    }
}
