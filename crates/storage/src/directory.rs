use crate::{Project, Store, Workspace, records};
use anyhow::{Context, Result, ensure};
use rusqlite::{Row, params, params_from_iter, types::Value as Sql};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Component, PathBuf},
};

pub(crate) const SYNC_ROW_LIMIT: usize = 65_536;
const SYNC_BYTE_LIMIT: usize = 16 * 1024 * 1024;

pub(crate) fn check_sync_row(row: &Row<'_>, count: usize, bytes: &mut usize) -> Result<()> {
    use rusqlite::types::ValueRef;
    ensure!(count < SYNC_ROW_LIMIT, "directory sync row limit exceeded");
    // Inspect SQLite's borrowed data before allocating or decoding large JSON fields.
    for column in 0..row.as_ref().column_count() {
        let len = match row.get_ref(column)? {
            ValueRef::Text(value) | ValueRef::Blob(value) => value.len(),
            _ => std::mem::size_of::<i64>(),
        };
        ensure!(
            len <= SYNC_BYTE_LIMIT - *bytes,
            "directory sync byte limit exceeded"
        );
        *bytes += len;
    }
    Ok(())
}

/// Live terminal status and completion waits by workspace, plus native jobs by agent.
#[derive(Clone, Default, Serialize)]
pub struct TerminalPriorities {
    workspaces: BTreeMap<String, (u8, Option<u64>, u32)>,
    native_jobs: BTreeMap<String, (u64, u32, bool)>,
}

impl TerminalPriorities {
    pub fn add(&mut self, workspace_id: &str, status: &str) {
        self.add_at(workspace_id, status, None);
    }

    pub fn add_at(&mut self, workspace_id: &str, status: &str, at: Option<u64>) {
        let priority = match status {
            "needs_input" => 0,
            "running" => 2,
            "waiting" => 3,
            "attention" => 4,
            _ => return,
        };
        self.workspaces
            .entry(workspace_id.to_owned())
            .and_modify(|current| {
                if priority < current.0 || (priority == current.0 && at > current.1) {
                    (current.0, current.1) = (priority, at);
                }
            })
            .or_insert((priority, at, 0));
    }
    pub fn add_wait(&mut self, workspace_id: &str, at: u64) {
        self.add_at(workspace_id, "waiting", Some(at));
        let item = self
            .workspaces
            .get_mut(workspace_id)
            .expect("workspace wait present");
        item.2 = item.2.saturating_add(1);
    }

    pub fn add_agent_waits(&mut self, agent_id: &str, at: u64, count: u32) {
        self.agent_jobs(agent_id, at, count, false);
    }

    pub fn add_agent_background_processes(&mut self, agent_id: &str, at: u64, count: u32) {
        self.agent_jobs(agent_id, at, count, true);
    }

    fn agent_jobs(&mut self, agent_id: &str, at: u64, count: u32, running: bool) {
        if count > 0 {
            let item = self.native_jobs.entry(agent_id.to_owned()).or_default();
            item.0 = item.0.max(at);
            item.1 = item.1.saturating_add(count);
            item.2 |= running;
        }
    }
}

#[derive(Debug)]
pub struct WorkspacePage {
    pub entries: Vec<WorkspaceRow>,
    pub next: Option<String>,
    pub empty_projects: Vec<Project>,
}

#[derive(Debug)]
pub struct WorkspaceRow {
    pub workspace: Workspace,
    pub project: Project,
    pub fields: Option<Value>,
    pub activity_at: Option<String>,
    pub last_user_message_at: Option<String>,
    pub status_source_at: Option<String>,
    pub status: String,
    pub heartbeat_count: u32,
    pub waiting_on: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Key {
    StatusPriority,
    ActivityAt,
    Name,
    ProjectId,
}

impl Key {
    fn column(self) -> &'static str {
        match self {
            Self::StatusPriority => "status_priority",
            Self::ActivityAt => "activity_sort",
            Self::Name => "name_sort",
            Self::ProjectId => "project_sort",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Direction {
    Asc,
    Desc,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
struct Sort {
    key: Key,
    direction: Direction,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Filter {
    query: Option<String>,
    project_id: Option<String>,
    cwd: Option<String>,
    include_background: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Request {
    filter: Filter,
    include_background: bool,
    sort: Vec<Sort>,
    page: Option<PageRequest>,
}

#[derive(Deserialize)]
struct PageRequest {
    limit: usize,
    cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
enum SortValue {
    Int(i64),
    Text(String),
    Null,
}

impl SortValue {
    fn sql(&self) -> Sql {
        match self {
            Self::Int(value) => Sql::Integer(*value),
            Self::Text(value) => Sql::Text(value.clone()),
            Self::Null => Sql::Null,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct Cursor {
    binding: String,
    rank: u8,
    keys: Vec<SortValue>,
    id: String,
}

impl Request {
    fn parse(value: &Value, paging: bool) -> Result<Self> {
        ensure!(value.is_object(), "invalid workspace directory request");
        let mut value = value.clone();
        if !paging {
            value.as_object_mut().expect("object").remove("page");
        }
        let mut request: Self =
            serde_json::from_value(value).context("invalid workspace directory request")?;
        if let Some(page) = &request.page {
            ensure!(
                (1..=200).contains(&page.limit),
                "invalid workspace directory limit"
            );
        }
        request.filter.include_background |= request.include_background;
        fn trim(value: Option<String>) -> Option<String> {
            value
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        }
        request.filter.query = trim(request.filter.query);
        request.filter.project_id = trim(request.filter.project_id);
        request.filter.cwd = trim(request.filter.cwd)
            .map(|cwd| normalize_cwd(&cwd))
            .transpose()?;
        ensure!(
            request
                .filter
                .query
                .as_ref()
                .is_none_or(|q| q.len() <= 1024 && q.split_whitespace().count() <= 64),
            "workspace directory query is too long"
        );
        let mut seen = Vec::new();
        request.sort.retain(|item| {
            if seen.contains(&item.key) {
                return false;
            }
            seen.push(item.key);
            true
        });
        Ok(request)
    }
}

fn normalize_cwd(input: &str) -> Result<String> {
    let path = if input == "~" || input.starts_with("~/") {
        PathBuf::from(std::env::var_os("HOME").context("workspace directory home is unavailable")?)
            .join(input.strip_prefix("~/").unwrap_or(""))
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
    normalized
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid workspace directory path"))
}

// Terminal reports supplement the persisted agent state by exact workspace ID.
const BASE: &str = "
    WITH terminal_priorities AS MATERIALIZED (
            SELECT key, json_extract(value,'$[0]') AS priority,
                   strftime('%Y-%m-%dT%H:%M:%fZ',json_extract(value,'$[1]')/1000.0,'unixepoch') AS changed_at,
                   json_extract(value,'$[2]') AS waiting_on
            FROM json_each(?8,'$.workspaces')
         ),
         native_waits AS MATERIALIZED (
            SELECT a.workspace_id, sum(json_extract(n.value,'$[1]')) AS total,
                   max(json_extract(n.value,'$[2]')) AS running,
                   strftime('%Y-%m-%dT%H:%M:%fZ',max(json_extract(n.value,'$[0]'))/1000.0,'unixepoch') AS changed_at
            FROM json_each(?8,'$.native_jobs') n JOIN agents a ON a.id=n.key
                JOIN workspaces w ON w.id=a.workspace_id
            WHERE NOT a.archived AND NOT a.internal AND (w.background OR NOT a.background)
                AND (?6 IS NULL OR a.workspace_id=?6)
            GROUP BY a.workspace_id
         ),
         heartbeat_counts AS MATERIALIZED (
            SELECT a.workspace_id, sum(h.value) AS total
            FROM json_each(?9) h JOIN agents a ON a.id=h.key
            WHERE NOT a.archived AND NOT a.internal AND NOT a.background
                AND (?6 IS NULL OR a.workspace_id=?6)
            GROUP BY a.workspace_id
         ),
         observations AS (
    SELECT w.id,w.project_id,w.name,w.cwd,w.kind,w.archived,w.background,
           coalesce(p.custom_name,p.name),p.root,p.kind,w.metadata,
           (SELECT max(a.updated) FROM agents a WHERE a.workspace_id=w.id AND a.archived=0
                    AND a.internal=0 AND (w.background OR NOT a.background)) AS agent_updated,
           (SELECT max((SELECT m.at FROM timeline m WHERE m.agent_id=a.id
                    AND m.kind='user_message' AND m.retired_by IS NULL ORDER BY m.seq DESC LIMIT 1))
                    FROM agents a WHERE a.workspace_id=w.id AND a.internal=0
                    AND (w.background OR NOT a.background)) AS last_prompt,
           (SELECT json_array(priority,changed_at) FROM (
                SELECT CASE
                       WHEN a.id IN (SELECT value FROM json_each(?7)) OR a.status='needs_input' THEN 0
                       WHEN a.attention_reason='error' THEN 1
                       WHEN a.status='running' THEN 2
                       WHEN a.status IN ('initializing','waiting') THEN 3
                       WHEN a.attention_reason='finished' OR a.status='attention' THEN 4
                       ELSE 5 END AS priority, coalesce(a.attention_at,a.updated) AS changed_at
                FROM agents a WHERE a.workspace_id=w.id AND a.archived=0 AND a.internal=0
                     AND (w.background OR NOT a.background)
                UNION ALL SELECT t.priority,t.changed_at WHERE t.priority IS NOT NULL
                UNION ALL SELECT CASE WHEN n.running THEN 2 ELSE 3 END,n.changed_at WHERE n.total IS NOT NULL
            ) ORDER BY priority,changed_at DESC LIMIT 1) AS winner,
           lower(w.name) AS name_sort, lower(w.project_id) AS project_sort,p.custom_name AS project_override,
           p.custom_icon_revision, coalesce(h.total,0) AS heartbeat_count,
           min(coalesce(t.waiting_on,0) + coalesce(n.total,0),4294967295) AS waiting_on
    FROM workspaces w JOIN projects p ON p.id=w.project_id
    LEFT JOIN terminal_priorities t ON t.key=w.id
    LEFT JOIN native_waits n ON n.workspace_id=w.id
    LEFT JOIN heartbeat_counts h ON h.workspace_id=w.id
    WHERE w.archived=0 AND (?1 OR w.background=0 OR w.id=?2)
       AND (?3 IS NULL OR w.project_id=?3)
       AND (?4 IS NULL OR w.cwd=?4 OR substr(w.cwd,1,length(?5))=?5)
       AND (?6 IS NULL OR w.id=?6)
    )
    SELECT *, coalesce(json_extract(winner,'$[0]'),5) AS status_priority,
           nullif(max(coalesce(json_extract(metadata,'$.createdAt'),''),
                      coalesce(json_extract(metadata,'$.updatedAt'),''),
                      coalesce(agent_updated,''),coalesce(last_prompt,'')), '') AS activity
    FROM observations";

fn select() -> String {
    format!(
        "SELECT *, CAST(round((julianday(activity)-2440587.5)*86400000) AS INTEGER) AS activity_sort FROM ({BASE})"
    )
}

fn parameters(
    filter: &Filter,
    id: Option<&str>,
    attention: &str,
    terminals: &str,
    heartbeats: &str,
) -> Vec<Sql> {
    fn text(value: Option<&str>) -> Sql {
        value.map_or(Sql::Null, |value| Sql::Text(value.to_owned()))
    }
    let cwd = filter.cwd.as_deref();
    let prefix = cwd.map(|dir| {
        if dir.ends_with(std::path::MAIN_SEPARATOR) {
            dir.to_owned()
        } else {
            format!("{dir}{}", std::path::MAIN_SEPARATOR)
        }
    });
    vec![
        Sql::Integer(i64::from(filter.include_background)),
        text(filter.query.as_deref()),
        text(filter.project_id.as_deref()),
        text(cwd),
        text(prefix.as_deref()),
        text(id),
        text(Some(attention)),
        text(Some(terminals)),
        text(Some(heartbeats)),
    ]
}

fn row(row: &Row<'_>) -> Result<WorkspaceRow> {
    let workspace = records::workspace(row)?;
    let project = Project {
        id: workspace.project_id.clone(),
        name: row.get(7)?,
        custom_name: row.get("project_override")?,
        custom_icon_revision: row.get("custom_icon_revision")?,
        root: row.get(8)?,
        kind: row.get(9)?,
    };
    let metadata: String = row.get(10)?;
    let fields: Value = serde_json::from_str(&metadata)?;
    let priority: u8 = row.get("status_priority")?;
    let winner: Option<String> = row.get("winner")?;
    let status_source_at = if let Some(winner) = winner {
        serde_json::from_str::<(u8, Option<String>)>(&winner)?.1
    } else {
        fields["createdAt"].as_str().map(str::to_owned)
    };
    Ok(WorkspaceRow {
        workspace,
        project,
        fields: fields
            .as_object()
            .is_some_and(|fields| !fields.is_empty())
            .then_some(fields),
        activity_at: row.get("activity")?,
        last_user_message_at: row.get("last_prompt")?,
        status_source_at,
        heartbeat_count: row.get("heartbeat_count")?,
        waiting_on: row.get("waiting_on")?,
        status: [
            "needs_input",
            "failed",
            "running",
            "waiting",
            "attention",
            "done",
        ][usize::from(priority)]
        .into(),
    })
}

fn rank(query: Option<&str>, entry: &WorkspaceRow) -> Option<u8> {
    let Some(query) = query else {
        return Some(0);
    };
    let w = &entry.workspace;
    let mut fields = vec![
        w.name.as_str(),
        entry.project.name.as_str(),
        w.project_id.as_str(),
        w.cwd.as_str(),
        w.id.as_str(),
    ]
    .into_iter()
    .map(str::to_lowercase)
    .collect::<Vec<_>>();
    fn metadata(value: &Value, depth: usize, fields: &mut Vec<String>) {
        if fields.len() >= 69 {
            return;
        }
        match value {
            Value::String(text) => fields.push(text.to_lowercase()),
            Value::Number(number) => fields.push(number.to_string()),
            Value::Bool(boolean) => fields.push(boolean.to_string()),
            Value::Array(values) if depth < 2 => {
                for item in values.iter().take(64) {
                    metadata(item, depth + 1, fields);
                }
            }
            Value::Object(values) if depth < 2 => {
                for item in values.values().take(64) {
                    metadata(item, depth + 1, fields);
                }
            }
            _ => (),
        }
    }
    if let Some(values) = entry.fields.as_ref().and_then(Value::as_object) {
        if let Some(issues) = values.get("issues") {
            metadata(issues, 0, &mut fields);
        }
        for (key, value) in values.iter().take(64) {
            if key != "issues" {
                metadata(value, 0, &mut fields);
            }
        }
    }
    let query = query.to_lowercase();
    let mut worst = 0;
    for token in query.split_whitespace() {
        let best = fields
            .iter()
            .filter_map(|field| token_rank(token, field))
            .min()?;
        worst = worst.max(best);
    }
    Some(worst)
}

fn token_rank(token: &str, field: &str) -> Option<u8> {
    let mut inside = false;
    for (offset, _) in field.char_indices() {
        if !field[offset..].starts_with(token) {
            continue;
        }
        if offset == 0 || !field.as_bytes()[offset - 1].is_ascii_alphanumeric() {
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
            let mut chars = word.chars();
            token.chars().all(|wanted| chars.any(|ch| ch == wanted))
        })
        .then_some(2)
}

fn key_values(row: &Row<'_>, sorts: &[Sort]) -> rusqlite::Result<Vec<SortValue>> {
    sorts
        .iter()
        .map(|sort| match sort.key {
            Key::StatusPriority | Key::ActivityAt => Ok(row
                .get::<_, Option<i64>>(sort.key.column())?
                .map_or(SortValue::Null, SortValue::Int)),
            _ => Ok(SortValue::Text(row.get(sort.key.column())?)),
        })
        .collect()
}

fn decode(cursor: &str, binding: &str, sorts: &[Sort], max_rank: u8) -> Result<Cursor> {
    ensure!(
        !cursor.is_empty()
            && cursor.len() <= 16 * 1024
            && cursor.len().is_multiple_of(2)
            && cursor.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid workspace directory cursor"
    );
    let bytes = (0..cursor.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&cursor[i..i + 2], 16))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let cursor: Cursor =
        serde_json::from_slice(&bytes).context("invalid workspace directory cursor")?;
    ensure!(
        cursor.binding == binding
            && cursor.rank <= max_rank
            && cursor.keys.len() == sorts.len()
            && !cursor.id.is_empty()
            && cursor.keys.iter().zip(sorts).all(|(value, sort)| matches!(
                (sort.key, value),
                (Key::ActivityAt, SortValue::Int(_) | SortValue::Null)
                    | (Key::StatusPriority, SortValue::Int(0..=5))
                    | (Key::Name | Key::ProjectId, SortValue::Text(_))
            )),
        "invalid workspace directory cursor for this query"
    );
    Ok(cursor)
}

fn seek(sorts: &[Sort], cursor: &Cursor, values: &mut Vec<Sql>) -> String {
    let mut same = Vec::new();
    let mut later = Vec::new();
    for (sort, value) in sorts.iter().zip(&cursor.keys) {
        values.push(value.sql());
        let parameter = format!("?{}", values.len());
        let column = sort.key.column();
        let cmp = match sort.direction {
            Direction::Asc => {
                format!("({column} IS NOT NULL AND ({parameter} IS NULL OR {column}>{parameter}))")
            }
            Direction::Desc => {
                format!("({parameter} IS NOT NULL AND ({column} IS NULL OR {column}<{parameter}))")
            }
        };
        later.push(format!(
            "({})",
            same.iter()
                .cloned()
                .chain([cmp])
                .collect::<Vec<_>>()
                .join(" AND ")
        ));
        same.push(format!("{column} IS {parameter}"));
    }
    values.push(Sql::Text(cursor.id.clone()));
    same.push(format!("id>?{}", values.len()));
    later.push(format!("({})", same.join(" AND ")));
    later.join(" OR ")
}

impl Store {
    /// Resolve changed heartbeat owners for one shared observer notification.
    pub fn heartbeat_workspaces(&self, agents: &[String]) -> Result<Vec<String>> {
        let mut query = self.0.prepare_cached(
            "SELECT DISTINCT a.workspace_id FROM json_each(?1) changed
             JOIN agents a ON a.id=changed.value JOIN workspaces w ON w.id=a.workspace_id
             WHERE NOT a.archived AND NOT a.internal AND NOT a.background AND NOT w.archived",
        )?;
        Ok(query
            .query_map([serde_json::to_string(agents)?], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn workspace_directory(&self, request: &Value) -> Result<WorkspacePage> {
        self.workspace_directory_with_attention(request, &[])
    }
    pub fn workspace_directory_with_attention(
        &self,
        request: &Value,
        attention: &[String],
    ) -> Result<WorkspacePage> {
        self.workspace_directory_with_activity(request, attention, &TerminalPriorities::default())
    }
    pub fn workspace_directory_with_activity(
        &self,
        request: &Value,
        attention: &[String],
        terminals: &TerminalPriorities,
    ) -> Result<WorkspacePage> {
        self.workspace_directory_with_heartbeats(request, attention, terminals, &BTreeMap::new())
    }

    pub fn workspace_directory_with_heartbeats(
        &self,
        request: &Value,
        attention: &[String],
        terminals: &TerminalPriorities,
        heartbeats: &BTreeMap<String, u32>,
    ) -> Result<WorkspacePage> {
        let heartbeats = serde_json::to_string(heartbeats)?;
        let attention = serde_json::to_string(attention)?;
        let terminals = serde_json::to_string(terminals)?;
        let request = Request::parse(request, true)?;
        let filter = &request.filter;
        let ranked = request.sort.is_empty() && filter.query.is_some();
        let sorts = if request.sort.is_empty() {
            vec![Sort {
                key: Key::ActivityAt,
                direction: Direction::Desc,
            }]
        } else {
            request.sort
        };
        let binding = base16ct::lower::encode_string(&Sha256::digest(serde_json::to_vec(&(
            self.server_id()?,
            filter,
            &sorts,
            ranked,
        ))?));
        let (limit, token) = request
            .page
            .map_or((200, None), |page| (page.limit, page.cursor));
        let max_rank = if ranked { 2 } else { 0 };
        let cursor = token
            .as_deref()
            .map(|token| decode(token, &binding, &sorts, max_rank))
            .transpose()?;
        let order = sorts
            .iter()
            .map(|sort| {
                format!(
                    "{} {}",
                    sort.key.column(),
                    match sort.direction {
                        Direction::Asc => "ASC",
                        Direction::Desc => "DESC",
                    }
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let tx = self.0.unchecked_transaction()?;
        let mut entries = Vec::with_capacity(limit + 1);
        let mut next = None;
        'ranks: for current_rank in cursor.as_ref().map_or(0, |cursor| cursor.rank)..=max_rank {
            let mut values = parameters(filter, None, &attention, &terminals, &heartbeats);
            let after = cursor
                .as_ref()
                .filter(|cursor| cursor.rank == current_rank)
                .map(|cursor| seek(&sorts, cursor, &mut values))
                .unwrap_or_else(|| "1".into());
            let base = select();
            let bounded = if filter.query.is_none() {
                format!(" LIMIT {}", limit + 1)
            } else {
                String::new()
            };
            let mut stmt = tx.prepare(&format!(
                "SELECT * FROM ({base}) WHERE {after} ORDER BY {order},id ASC{bounded}"
            ))?;
            let mut rows = stmt.query(params_from_iter(&values))?;
            while let Some(record) = rows.next()? {
                let entry = row(record)?;
                if !rank(filter.query.as_deref(), &entry)
                    .is_some_and(|rank| !ranked || rank == current_rank)
                {
                    continue;
                }
                if entries.len() == limit {
                    break 'ranks;
                }
                next = Some(Cursor {
                    binding: binding.clone(),
                    rank: current_rank,
                    keys: key_values(record, &sorts)?,
                    id: entry.workspace.id.clone(),
                });
                entries.push(entry);
            }
            if current_rank == max_rank {
                next = None;
            }
        }
        let empty_projects = if cursor.is_none() {
            let mut stmt = tx.prepare("SELECT p.* FROM projects p WHERE p.archived_registration=0 AND (?1 IS NULL OR p.id=?1)
                AND NOT EXISTS(SELECT 1 FROM workspaces w WHERE w.project_id=p.id AND w.archived=0 AND (?2 OR w.background=0))
                ORDER BY coalesce(p.custom_name,p.name),p.id")?;
            stmt.query_map(
                params![filter.project_id, filter.include_background],
                records::project,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            Vec::new()
        };
        Ok(WorkspacePage {
            entries,
            next: next
                .map(|cursor| {
                    serde_json::to_vec(&cursor)
                        .map(|bytes| bytes.iter().map(|byte| format!("{byte:02x}")).collect())
                })
                .transpose()?,
            empty_projects,
        })
    }

    /// Complete project directory for a caller holding a read snapshot.
    pub fn project_sync_rows(&self) -> Result<Vec<Project>> {
        let mut stmt = self
            .0
            .prepare_cached("SELECT * FROM projects WHERE archived_registration=0 LIMIT ?1")?;
        let mut rows = stmt.query([(SYNC_ROW_LIMIT + 1) as i64])?;
        let mut entries = Vec::new();
        let mut bytes = 0;
        while let Some(record) = rows.next()? {
            check_sync_row(record, entries.len(), &mut bytes)?;
            entries.push(records::project(record)?);
        }
        Ok(entries)
    }

    /// Complete workspace directory for a caller holding a read snapshot.
    pub fn workspace_sync_rows(
        &self,
        background: bool,
        attention: &[String],
    ) -> Result<Vec<WorkspaceRow>> {
        self.workspace_sync_rows_with_activity(
            background,
            attention,
            &TerminalPriorities::default(),
        )
    }

    pub fn workspace_sync_rows_with_activity(
        &self,
        background: bool,
        attention: &[String],
        terminals: &TerminalPriorities,
    ) -> Result<Vec<WorkspaceRow>> {
        self.workspace_sync_rows_with_heartbeats(background, attention, terminals, &BTreeMap::new())
    }

    pub fn workspace_sync_rows_with_heartbeats(
        &self,
        background: bool,
        attention: &[String],
        terminals: &TerminalPriorities,
        heartbeats: &BTreeMap<String, u32>,
    ) -> Result<Vec<WorkspaceRow>> {
        let filter = Filter {
            include_background: background,
            ..Default::default()
        };
        let mut values = parameters(
            &filter,
            None,
            &serde_json::to_string(attention)?,
            &serde_json::to_string(terminals)?,
            &serde_json::to_string(heartbeats)?,
        );
        values.push(Sql::Integer((SYNC_ROW_LIMIT + 1) as i64));
        let mut stmt = self.0.prepare_cached(&format!("{BASE} LIMIT ?10"))?;
        let mut rows = stmt.query(params_from_iter(values))?;
        let mut entries = Vec::new();
        let mut bytes = 0;
        while let Some(record) = rows.next()? {
            check_sync_row(record, entries.len(), &mut bytes)?;
            entries.push(row(record)?);
        }
        Ok(entries)
    }

    pub fn workspace_directory_member(
        &self,
        id: &str,
        request: &Value,
    ) -> Result<Option<WorkspaceRow>> {
        self.workspace_directory_member_with_attention(id, request, &[])
    }
    pub fn workspace_directory_member_with_attention(
        &self,
        id: &str,
        request: &Value,
        attention: &[String],
    ) -> Result<Option<WorkspaceRow>> {
        self.workspace_directory_member_with_activity(
            id,
            request,
            attention,
            &TerminalPriorities::default(),
        )
    }
    pub fn workspace_directory_member_with_activity(
        &self,
        id: &str,
        request: &Value,
        attention: &[String],
        terminals: &TerminalPriorities,
    ) -> Result<Option<WorkspaceRow>> {
        self.workspace_directory_member_with_heartbeats(
            id,
            request,
            attention,
            terminals,
            &BTreeMap::new(),
        )
    }

    pub fn workspace_directory_member_with_heartbeats(
        &self,
        id: &str,
        request: &Value,
        attention: &[String],
        terminals: &TerminalPriorities,
        heartbeats: &BTreeMap<String, u32>,
    ) -> Result<Option<WorkspaceRow>> {
        let request = Request::parse(request, false)?;
        let mut stmt = self
            .0
            .prepare_cached(&format!("{} WHERE id=?6", select()))?;
        let mut rows = stmt.query(params_from_iter(parameters(
            &request.filter,
            Some(id),
            &serde_json::to_string(attention)?,
            &serde_json::to_string(terminals)?,
            &serde_json::to_string(heartbeats)?,
        )))?;
        let entry = rows.next()?.map(row).transpose()?;
        Ok(entry.filter(|entry| rank(request.filter.query.as_deref(), entry).is_some()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_sync_reads_apply_visibility_and_workspace_attention() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(&temp.path().join("directory.db"))?;
        store.0.execute_batch(
            "INSERT INTO projects(id,name,root,kind) VALUES ('p','Project','/p','directory');
             INSERT INTO workspaces(id,project_id,name,cwd,kind,background,archived) VALUES
                ('active','p','Active','/p','directory',0,0),
                ('background','p','Background','/p/bg','directory',1,0),
                ('archived','p','Archived','/p/old','directory',0,1);
             INSERT INTO agents(id,workspace_id,provider,title,status,background,internal,archived,archived_at) VALUES
                ('visible','active','codex','Visible','running',0,0,0,NULL),
                ('bg-agent','active','codex','Background','idle',1,0,0,NULL),
                ('bg-workspace','background','codex','Background','idle',0,0,0,NULL),
                ('private','active','codex','Internal','needs_input',0,1,0,NULL),
                ('old-agent','active','codex','Archived','needs_input',0,0,1,'2026-01-01'),
                ('old-workspace','archived','codex','Archived','idle',0,0,0,NULL);",
        )?;

        let agents = |background| -> Result<Vec<String>> {
            let mut ids: Vec<_> = store
                .agent_sync_rows(background)?
                .into_iter()
                .map(|row| row.agent.id)
                .collect();
            ids.sort();
            Ok(ids)
        };
        assert_eq!(agents(false)?, ["visible"]);
        assert_eq!(agents(true)?, ["bg-agent", "bg-workspace", "visible"]);

        let foreground = store.workspace_sync_rows(false, &["bg-agent".into()])?;
        assert_eq!(foreground.len(), 1);
        assert_eq!(foreground[0].workspace.id, "active");
        assert_eq!(foreground[0].status, "running");

        let mut all = store.workspace_sync_rows(true, &["visible".into()])?;
        all.sort_by(|a, b| a.workspace.id.cmp(&b.workspace.id));
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].workspace.id, "active");
        assert_eq!(all[0].status, "needs_input");
        assert_eq!(all[1].workspace.id, "background");

        let mut live = TerminalPriorities::default();
        for agent in ["visible", "bg-agent", "private", "old-agent", "missing"] {
            live.add_agent_waits(agent, 1_767_225_600_000, 2);
        }
        let workspace = |live: &TerminalPriorities| {
            store.workspace_directory_member_with_activity(
                "active",
                &serde_json::json!({}),
                &[],
                live,
            )
        };
        let row = workspace(&live)?.expect("active workspace");
        assert_eq!((row.status.as_str(), row.waiting_on), ("running", 2));

        store
            .0
            .execute("UPDATE agents SET status='idle' WHERE id='visible'", [])?;
        assert_eq!(
            workspace(&live)?.expect("active workspace").status,
            "waiting"
        );
        live.add_wait("active", 1_767_225_600_000);
        assert_eq!(workspace(&live)?.expect("active workspace").waiting_on, 3);
        store
            .0
            .execute("UPDATE agents SET archived=1 WHERE id='visible'", [])?;
        assert_eq!(workspace(&live)?.expect("active workspace").waiting_on, 1);

        store.0.execute(
            "UPDATE workspaces SET metadata=json_object('large',hex(zeroblob(?1))) WHERE id='active'",
            [(SYNC_BYTE_LIMIT / 2) as i64],
        )?;
        assert_eq!(
            store
                .workspace_sync_rows(false, &[])
                .unwrap_err()
                .to_string(),
            "directory sync byte limit exceeded"
        );
        Ok(())
    }
}
