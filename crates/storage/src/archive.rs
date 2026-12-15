//! Bounded archive heads and stable, newest-first workspace history.
use super::*;
use crate::archive_match::matching_agents;
use serde_json::json;

const HEAD: usize = 100;
const TITLES: usize = 50;

pub struct ArchiveHead {
    pub revision: i64,
    pub items: Vec<Value>,
    pub has_older: bool,
    pub complete: bool,
}

struct Row {
    id: String,
    project: String,
    project_name: String,
    name: String,
    branch: Option<String>,
    at: String,
    background: bool,
}

const COLUMNS: &str = "SELECT w.id,w.project_id,coalesce(p.custom_name,p.name),w.name,json_extract(w.metadata,'$.branch'),
    w.archived_at,w.background FROM workspaces w JOIN projects p ON p.id=w.project_id
    WHERE w.archived=1";
const ORDER: &str = "ORDER BY w.archived_at DESC,w.id";

fn workspace(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        id: row.get(0)?,
        project: row.get(1)?,
        project_name: row.get(2)?,
        name: row.get(3)?,
        branch: row.get(4)?,
        at: row.get(5)?,
        background: row.get(6)?,
    })
}

#[derive(serde::Serialize)]
struct Summary {
    id: String,
    title: String,
    provider: String,
}

impl Row {
    fn item(&self, agents: &[&Summary]) -> Value {
        json!({"workspaceId":self.id,"projectId":self.project,"projectName":self.project_name,
            "name":self.name,"branch":self.branch,"archivedAt":self.at,"agents":agents})
    }

    fn agents(&self, db: &Connection, limit: Option<usize>) -> Result<Vec<Summary>> {
        // The partial index skips retired turns. Reading the timeline data
        // itself is unnecessary, even for a very long conversation.
        let mut q = db.prepare_cached(
            "SELECT a.id,a.title,a.provider FROM agents a
             WHERE a.workspace_id=?1 AND a.internal=0 AND (?2 OR a.background=0)
             ORDER BY coalesce((SELECT at FROM timeline t WHERE t.agent_id=a.id
             AND t.kind='user_message' AND t.retired_by IS NULL ORDER BY seq DESC LIMIT 1),
             a.created) DESC,a.id LIMIT ?3",
        )?;
        let sql_limit = if limit == Some(1) { 1 } else { -1 };
        Ok(
            q.query_map(params![self.id, self.background, sql_limit], |r| {
                Ok(Summary {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    provider: r.get(2)?,
                })
            })?
            .enumerate()
            .filter_map(|(i, row)| match row {
                Ok(a) if i > 0 && a.title.is_empty() => None,
                row => Some(row),
            })
            .take(limit.unwrap_or(usize::MAX))
            .collect::<rusqlite::Result<_>>()?,
        )
    }

    fn search(&self, db: &Connection, query: &str) -> Result<Option<Value>> {
        let agents = self.agents(db, query.is_empty().then_some(1))?;
        let fields = agents
            .iter()
            .map(|a| (a.id.as_str(), a.title.as_str(), a.provider.as_str()))
            .collect::<Vec<_>>();
        let names = [
            self.name.as_str(),
            self.project_name.as_str(),
            self.branch.as_deref().unwrap_or_default(),
        ];
        let Some(matching) = matching_agents(query, &names, &fields) else {
            return Ok(None);
        };
        let selected = agents
            .first()
            .into_iter()
            .chain(
                matching
                    .into_iter()
                    .filter(|i| *i != 0)
                    .take(4)
                    .map(|i| &agents[i]),
            )
            .collect::<Vec<_>>();
        Ok(Some(self.item(&selected)))
    }
}

impl Store {
    pub fn recovery_target(&self, id: &str) -> Result<Option<(Workspace, Option<String>)>> {
        Ok(self
            .0
            .query_row(
                "SELECT *,json_extract(metadata,'$.branch') AS archive_branch
            FROM workspaces WHERE id=?1",
                [id],
                |r| Ok((records::workspace(r)?, r.get("archive_branch")?)),
            )
            .optional()?)
    }

    /// Search can inspect many title rows, so use an independent read snapshot.
    pub fn archived_workspaces(path: &Path, request: &Value) -> Result<Value> {
        let limit = request["limit"]
            .as_u64()
            .filter(|n| (1..=200).contains(n))
            .context("invalid archive page size")? as usize;
        let query = request["query"].as_str().unwrap_or("").trim();
        ensure!(query.len() <= 1024, "archive query too long");
        let before = request.get("before");
        let (at, id) = match before {
            Some(v) => (
                Some(v["archivedAt"].as_str().context("invalid archive date")?),
                Some(
                    v["workspaceId"]
                        .as_str()
                        .context("invalid archive boundary")?,
                ),
            ),
            None => (None, None),
        };
        let mut db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_secs(2))?;
        let tx = db.transaction()?;
        let mut q = tx.prepare(&format!(
            "{COLUMNS} AND (?1 OR w.background=0)
           AND (?2 IS NULL OR w.id=?2) AND (?3 IS NULL OR w.archived_at<?3 OR
             (w.archived_at=?3 AND w.id>?4)) {ORDER}"
        ))?;
        let candidates = q.query_map(
            params![
                request["includeBackground"] == true,
                request["workspaceId"].as_str(),
                at,
                id
            ],
            workspace,
        )?;
        let mut rows = vec![];
        for candidate in candidates {
            if let Some(item) = candidate?.search(&tx, query)? {
                if rows.len() == limit {
                    return Ok(json!({"workspaces":rows,"hasMore":true}));
                }
                rows.push(item);
            }
        }
        Ok(json!({"workspaces":rows,"hasMore":false}))
    }

    pub fn archive_head(&self, workspace_id: Option<&str>) -> Result<ArchiveHead> {
        if let Some(id) = workspace_id {
            let (revision, background): (i64, bool) = self
                .0
                .query_row(
                    "SELECT agent_archive_revision,background FROM workspaces WHERE id=?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .context("workspace not found")?;
            let mut stmt = self.0.prepare(
                "SELECT id,title,provider,archived_at FROM agents
                 WHERE workspace_id=?1 AND archived=1 AND archived_at IS NOT NULL
                 AND internal=0 AND parent_id IS NULL AND (?2 OR background=0)
                 AND trim(coalesce(json_extract(labels,'$.\"paseo.parent-agent-id\"'),''))=''
                 ORDER BY archived_at DESC,id LIMIT ?3",
            )?;
            let mut items = stmt
                .query_map(params![id, background, HEAD as i64 + 1], |r| {
                    Ok(json!({
                        "id":r.get::<_,String>(0)?,"title":r.get::<_,String>(1)?,
                        "provider":r.get::<_,String>(2)?,"archivedAt":r.get::<_,String>(3)?
                    }))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let has_older = items.len() > HEAD;
            items.truncate(HEAD);
            return Ok(ArchiveHead {
                revision,
                items,
                has_older,
                complete: !has_older,
            });
        }
        let revision =
            self.0
                .query_row("SELECT workspace_archive_revision FROM host", [], |row| {
                    row.get(0)
                })?;
        let mut q = self
            .0
            .prepare(&format!("{COLUMNS} AND w.background=?1 {ORDER} LIMIT ?2"))?;
        let mut items = vec![];
        let mut has_older = false;
        let mut cut = false;
        for background in [false, true] {
            for (index, row) in q
                .query_map(params![background, HEAD as i64 + 1], workspace)?
                .enumerate()
            {
                let row = row?;
                if index == HEAD {
                    has_older = true;
                    break;
                }
                let agents = row.agents(&self.0, Some(TITLES + 1))?;
                cut |= agents.len() > TITLES;
                let selected = agents.iter().take(TITLES).collect::<Vec<_>>();
                let mut item = row.item(&selected);
                item["background"] = json!(background);
                items.push(item);
            }
        }
        Ok(ArchiveHead {
            revision,
            items,
            has_older,
            complete: !cut && !has_older,
        })
    }
}
