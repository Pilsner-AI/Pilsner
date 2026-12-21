//! Directory paging uses the previous row's sort values, never a shifting offset.
use super::*;
use serde_json::json;

const ATTENTION: &str =
    "(a.attention_reason IS NOT NULL OR EXISTS(SELECT 1 FROM json_each(?5) t WHERE t.value=a.id))";
const PRIORITY: &str = "CASE a.status WHEN 'running' THEN 0 WHEN 'initializing' THEN 1 WHEN 'idle' THEN 2 WHEN 'error' THEN 3 WHEN 'closed' THEN 4 ELSE 999 END";
const ACTIVITY: &str = "max(a.updated,a.created,coalesce(a.archived_at,''),coalesce((SELECT at FROM timeline t WHERE t.agent_id=a.id AND t.kind='user_message' AND t.retired_by IS NULL ORDER BY t.seq DESC LIMIT 1),''))";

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

const DIRECTORY_COLUMNS: &str = "a.*,
    w.project_id AS project_id, w.name AS workspace_name, w.cwd AS cwd,
    w.kind AS workspace_kind, w.background AS workspace_background,
    coalesce(p.custom_name,p.name) AS project_name, p.custom_name AS project_override,
    p.root AS project_root, p.kind AS project_kind, p.custom_icon_revision,
    json_extract(w.metadata,'$.branch') AS branch";
const DIRECTORY_FROM: &str = "FROM agents a JOIN workspaces w ON w.id=a.workspace_id
    JOIN projects p ON p.id=w.project_id";
const LEGACY_PROVIDERS: &str = "a.provider IN ('codex','claude','opencode')";

#[derive(Clone, Copy)]
enum BackgroundVisibility {
    Foreground,
    Workspaces,
    All,
}

impl BackgroundVisibility {
    fn new(requested: bool, supports_background_agents: bool) -> Self {
        match (requested, supports_background_agents) {
            (false, _) => Self::Foreground,
            (true, false) => Self::Workspaces,
            (true, true) => Self::All,
        }
    }

    fn condition(self) -> &'static str {
        match self {
            Self::Foreground => "a.background=0 AND w.background=0",
            Self::Workspaces => "a.background=0",
            Self::All => "1",
        }
    }
}

fn history_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryRow> {
    let agent = records::agent(row)?;
    let project = Project {
        id: row.get("project_id")?,
        name: row.get("project_name")?,
        custom_name: row.get("project_override")?,
        custom_icon_revision: row.get("custom_icon_revision")?,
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
    Ok(HistoryRow {
        agent,
        workspace,
        project,
        branch: row.get("branch")?,
    })
}

fn ordering(
    sort: &Value,
    directory: bool,
    attention: bool,
    search: bool,
) -> Result<Vec<(&'static str, bool)>> {
    let mut order = vec![];
    if let Some(fields) = sort.as_array() {
        ensure!(fields.len() <= 5, "too many sort keys");
        for field in fields {
            let expression = match field["key"].as_str() {
                Some("title") => "lower(a.title)",
                Some("created_at") => "a.created",
                Some("updated_at") => "a.updated",
                Some("archived_at") => "coalesce(a.archived_at,'')",
                Some("status_priority") if directory => PRIORITY,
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
        if attention && !search {
            order.extend([(ATTENTION, true), (PRIORITY, false), (ACTIVITY, true)]);
        } else {
            order.push((if search { ACTIVITY } else { "a.updated" }, true));
        }
    }
    order.push(("a.id", false));
    Ok(order)
}

impl Store {
    pub fn history(&self, request: &Value) -> Result<HistoryPage> {
        self.directory_query(request, &[], false, None, None, (true, true))
    }

    pub fn agent_directory(&self, request: &Value, attention: &[String]) -> Result<HistoryPage> {
        self.agent_directory_for(request, attention, true)
    }

    pub fn agent_directory_for(
        &self,
        request: &Value,
        attention: &[String],
        supports_background_agents: bool,
    ) -> Result<HistoryPage> {
        self.agent_directory_view(request, attention, supports_background_agents, true)
    }

    pub fn agent_directory_view(
        &self,
        request: &Value,
        attention: &[String],
        supports_background_agents: bool,
        all_providers: bool,
    ) -> Result<HistoryPage> {
        self.directory_query(
            request,
            attention,
            true,
            None,
            None,
            (supports_background_agents, all_providers),
        )
    }

    pub(super) fn counted_agent_directory(
        &self,
        request: &Value,
        attention: &[String],
    ) -> Result<(HistoryPage, usize)> {
        let mut total = 0;
        let page = self.directory_query(
            request,
            attention,
            true,
            None,
            Some(&mut total),
            (true, true),
        )?;
        Ok((page, total))
    }

    pub fn agent_directory_member(
        &self,
        id: &str,
        request: &Value,
        attention: bool,
    ) -> Result<Option<HistoryRow>> {
        self.agent_directory_member_for(id, request, attention, true)
    }

    pub fn agent_directory_member_for(
        &self,
        id: &str,
        request: &Value,
        attention: bool,
        supports_background_agents: bool,
    ) -> Result<Option<HistoryRow>> {
        self.agent_directory_member_view(id, request, attention, supports_background_agents, true)
    }

    pub fn agent_directory_member_view(
        &self,
        id: &str,
        request: &Value,
        attention: bool,
        supports_background_agents: bool,
        all_providers: bool,
    ) -> Result<Option<HistoryRow>> {
        let attention = attention.then(|| id.to_owned());
        Ok(self
            .directory_query(
                request,
                attention.as_slice(),
                true,
                Some(id),
                None,
                (supports_background_agents, all_providers),
            )?
            .entries
            .pop())
    }

    /// Complete active directory for a caller holding a read snapshot.
    pub fn agent_sync_rows(&self, background: bool) -> Result<Vec<HistoryRow>> {
        self.agent_sync_rows_for(background, true)
    }

    pub fn agent_sync_rows_for(
        &self,
        background: bool,
        supports_background_agents: bool,
    ) -> Result<Vec<HistoryRow>> {
        self.agent_sync_rows_view(background, supports_background_agents, true)
    }

    pub fn agent_sync_rows_view(
        &self,
        background: bool,
        supports_background_agents: bool,
        all_providers: bool,
    ) -> Result<Vec<HistoryRow>> {
        let visibility =
            BackgroundVisibility::new(background, supports_background_agents).condition();
        let providers = if all_providers { "1" } else { LEGACY_PROVIDERS };
        let sql = format!(
            "SELECT {DIRECTORY_COLUMNS} {DIRECTORY_FROM}
             WHERE a.internal=0 AND a.archived=0 AND w.archived=0
               AND {visibility} AND {providers}
             LIMIT ?1"
        );
        let mut stmt = self.0.prepare_cached(&sql)?;
        let mut rows = stmt.query([(crate::directory::SYNC_ROW_LIMIT + 1) as i64])?;
        let mut entries = Vec::new();
        let mut bytes = 0;
        while let Some(record) = rows.next()? {
            crate::directory::check_sync_row(record, entries.len(), &mut bytes)?;
            entries.push(history_row(record)?);
        }
        Ok(entries)
    }

    fn directory_query(
        &self,
        request: &Value,
        attention: &[String],
        directory: bool,
        member: Option<&str>,
        total: Option<&mut usize>,
        (supports_background_agents, all_providers): (bool, bool),
    ) -> Result<HistoryPage> {
        let mut filter = request["filter"].clone();
        if directory {
            normalize_filter(&mut filter, request)?;
        }
        let query = request["search"]
            .as_str()
            .or_else(|| filter["query"].as_str())
            .unwrap_or("")
            .trim();
        let limit = if member.is_some() {
            1
        } else {
            request["page"]["limit"]
                .as_u64()
                .unwrap_or(if directory { 200 } else { 50 })
        };
        ensure!(
            (1..=200).contains(&limit) && query.len() <= 1024,
            "invalid agent history request"
        );
        let sort = &request["sort"];
        let attention_order = directory && request["order"] == "attention";
        let search = directory && !query.is_empty();
        let ranked = search && sort.as_array().is_none_or(Vec::is_empty);
        let order = ordering(sort, directory, attention_order, ranked)?;
        let active = directory && request["scope"] == "active";
        let visibility = BackgroundVisibility::new(
            filter["includeBackground"] == true,
            supports_background_agents,
        );
        let mut scope_input = if directory && matches!(visibility, BackgroundVisibility::Workspaces)
        {
            json!([
                filter,
                query,
                sort,
                "directory",
                active,
                attention_order,
                "backgroundWorkspacesOnly"
            ])
        } else if directory {
            json!([filter, query, sort, "directory", active, attention_order])
        } else {
            json!([filter, query, sort])
        };
        if !all_providers {
            scope_input
                .as_array_mut()
                .expect("cursor scope array")
                .push(json!("legacyProviders"));
        }
        let scope =
            base16ct::lower::encode_string(&Sha256::digest(serde_json::to_vec(&scope_input)?));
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
        if total.is_some() {
            filters.push(
                "a.provider IN (SELECT value FROM json_each(?1,'$.enabledProviders'))".into(),
            );
        }
        let mut search_after = None;
        if let Some(raw) = request["page"]["cursor"]
            .as_str()
            .filter(|_| member.is_none())
        {
            ensure!(raw.len() <= 32768, "invalid history cursor");
            let (saved, values): (String, Vec<Value>) =
                serde_json::from_str(raw).context("invalid history cursor")?;
            ensure!(
                saved == scope
                    && values.len() == order.len() + usize::from(ranked)
                    && values.iter().all(|v| v.is_string() || v.is_i64()),
                "history cursor does not match request"
            );
            if ranked {
                let rank = values[0]
                    .as_u64()
                    .filter(|v| *v < 3)
                    .context("invalid search cursor rank")? as usize;
                let activity = values[1]
                    .as_str()
                    .context("invalid search cursor activity")?
                    .to_owned();
                let id = values[2]
                    .as_str()
                    .context("invalid search cursor agent")?
                    .to_owned();
                search_after = Some((rank, activity, id));
            } else {
                after = serde_json::to_string(&values)?;
                filters.push(format!("({})", parts.join(" OR ")));
            }
        }
        if active {
            filters.push(
                if filter["archivedOnly"] == true {
                    "0"
                } else {
                    "a.archived=0"
                }
                .into(),
            );
        } else if filter["archivedOnly"] == true {
            filters.push("a.archived=1".into());
        } else if filter["includeArchived"] != true {
            filters.push("a.archived=0".into());
        }
        if filter["excludeSubagents"] == true {
            filters.push("a.parent_id IS NULL".into());
            if directory {
                filters.push(
                    "trim(coalesce(json_extract(a.labels,'$.\"paseo.parent-agent-id\"'),''))=''"
                        .into(),
                );
            }
        }
        filters.push(visibility.condition().into());
        if !all_providers {
            filters.push(LEGACY_PROVIDERS.into());
        }
        if filter.get("thinkingOptionId").is_some() {
            filters.push(if directory { "nullif(trim(a.thinking_option_id),'') IS nullif(trim(json_extract(?1,'$.thinkingOptionId')),'')" } else { "a.thinking_option_id IS json_extract(?1,'$.thinkingOptionId')" }.into());
        }
        if filter["workspaceId"].is_string() {
            filters.push("a.workspace_id=json_extract(?1,'$.workspaceId')".into());
        }
        if filter["cwd"].is_string() {
            filters.push(if directory { "(w.cwd=json_extract(?1,'$.cwd') OR instr(w.cwd,rtrim(json_extract(?1,'$.cwd'),'/') || '/')=1)" } else { "w.cwd=json_extract(?1,'$.cwd')" }.into());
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
        if let Some(required) = filter["requiresAttention"].as_bool().filter(|_| directory) {
            filters.push(format!("({ATTENTION})={}", i32::from(required)));
        }
        if member.is_some() {
            filters.push("a.id=?6".into());
        }
        if !query.is_empty() && !directory {
            filters.push(if filter["workspaceId"].is_string() {
                "instr(lower(a.title),lower(?3))>0"
            } else {
                "(instr(lower(a.title),lower(?3))>0 OR instr(lower(w.name),lower(?3))>0 OR instr(lower(coalesce(p.custom_name,p.name)),lower(?3))>0 OR instr(lower(json_extract(w.metadata,'$.branch')),lower(?3))>0)"
            }.into());
        }
        let sources = format!(
            "{DIRECTORY_FROM} WHERE {} AND ?5 IS NOT NULL AND (?6 IS NULL OR a.id=?6)",
            filters.join(" AND ")
        );
        let sql = format!(
            "SELECT {DIRECTORY_COLUMNS}, json_array({}) AS sort_values
             {sources} ORDER BY {} LIMIT ?4",
            columns.join(","),
            clauses.join(",")
        );
        let mut statement = self.0.prepare(&sql)?;
        let bindings = params![
            filter.to_string(),
            after,
            query,
            if search {
                -1
            } else {
                i64::try_from(limit)? + 1
            },
            serde_json::to_string(attention)?,
            member,
        ];
        // MCP needs an exact count. Keep ordinary page reads and subscriptions
        // on the original short path, and count ranked matches while scanning.
        let mut count = if total.is_some() && !search {
            usize::try_from(self.0.query_row(
                &format!("SELECT count(*) {sources}"),
                bindings,
                |r| r.get::<_, i64>(0),
            )?)?
        } else {
            0
        };
        let mut rows = statement.query(bindings)?;
        let mut entries = Vec::new();
        let mut last = String::new();
        let mut next = None;
        let tokens: Vec<_> = if search {
            query.split_whitespace().map(str::to_lowercase).collect()
        } else {
            vec![]
        };
        let mut matches: [Vec<(HistoryRow, Value)>; 3] = Default::default();
        while let Some(row) = rows.next()? {
            let entry = history_row(row)?;
            let rank = if search {
                let Some(rank) = match_query(&tokens, &entry) else {
                    continue;
                };
                count += 1;
                rank
            } else {
                0
            };
            if ranked {
                let key: String = row.get("sort_values")?;
                let key: [String; 2] = serde_json::from_str(&key)?;
                if search_after
                    .as_ref()
                    .is_some_and(|(old_rank, activity, id)| {
                        rank < *old_rank
                            || (rank == *old_rank
                                && (&key[0] > activity || (&key[0] == activity && &key[1] <= id)))
                    })
                {
                    continue;
                }
                if matches[rank].len() <= limit as usize {
                    matches[rank].push((entry, json!([rank, key[0], key[1]])));
                }
            } else {
                if entries.len() == limit as usize {
                    next = Some(serde_json::to_string(&(
                        &scope,
                        serde_json::from_str::<Value>(&last)?,
                    ))?);
                    break;
                }
                last = row.get("sort_values")?;
                entries.push(entry);
            }
        }
        if ranked {
            let mut last = Value::Null;
            for (entry, key) in matches.into_iter().flatten() {
                if entries.len() == limit as usize {
                    next = Some(serde_json::to_string(&(&scope, last))?);
                    break;
                }
                last = key;
                entries.push(entry);
            }
        }
        if let Some(total) = total {
            *total = count;
        }
        Ok(HistoryPage { entries, next })
    }
}

fn normalize_filter(filter: &mut Value, request: &Value) -> Result<()> {
    if filter.is_null() {
        *filter = json!({});
    }
    let object = filter
        .as_object_mut()
        .context("invalid agent directory filter")?;
    if request["includeBackground"] == true {
        object.insert("includeBackground".into(), json!(true));
    }
    for key in ["workspaceId", "cwd"] {
        if let Some(value) = object.get(key).and_then(Value::as_str).map(str::trim) {
            if value.is_empty() {
                object.remove(key);
            } else {
                let value = if key == "cwd" {
                    value.trim_end_matches('/')
                } else {
                    value
                };
                object.insert(
                    key.into(),
                    json!(if value.is_empty() { "/" } else { value }),
                );
            }
        }
    }
    if let Some(Value::Array(keys)) = object.get_mut("projectKeys") {
        keys.retain(|key| key.as_str().is_some_and(|key| !key.trim().is_empty()));
    }
    Ok(())
}

fn match_query(tokens: &[String], entry: &HistoryRow) -> Option<usize> {
    let model = entry.agent.model.as_deref().unwrap_or_default();
    let fields = [
        entry.agent.title.as_str(),
        &entry.agent.id,
        &entry.workspace.cwd,
        &entry.workspace.name,
        entry.branch.as_deref().unwrap_or_default(),
        &entry.project.name,
        &entry.agent.provider,
        model,
        &format!("{}/{model}", entry.agent.provider),
    ]
    .map(str::to_lowercase);
    tokens
        .iter()
        .map(|token| {
            fields
                .iter()
                .filter_map(|field| classify(token, field))
                .min()
        })
        .try_fold(0, |rank, next| Some(rank.max(next?)))
}

fn classify(token: &str, field: &str) -> Option<usize> {
    let mut inside = false;
    for (index, _) in field.match_indices(token) {
        if index == 0 || !field.as_bytes()[index - 1].is_ascii_alphanumeric() {
            return Some(0);
        }
        inside = true;
    }
    if inside {
        return Some(1);
    }
    field
        .split_whitespace()
        .any(|word| {
            let mut want = token.chars();
            let mut next = want.next();
            for ch in word.chars() {
                if next == Some(ch) {
                    next = want.next();
                    if next.is_none() {
                        return true;
                    }
                }
            }
            false
        })
        .then_some(2)
}
