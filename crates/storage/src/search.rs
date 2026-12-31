//! Bounded, workspace-scoped replay from committed host timeline rows.
use super::*;

const MAX_AGENTS: usize = 512;
const MAX_ROWS: usize = 1024;

#[derive(Clone, Debug)]
pub struct IndexCursor {
    pub agent_id: String,
    pub epoch: i64,
    pub seq: i64,
}

#[derive(Debug)]
pub struct IndexText {
    pub cursor: IndexCursor,
    pub user: bool,
    pub text: String,
}

pub struct IndexReplay {
    pub active: Vec<IndexCursor>,
    pub messages: Vec<IndexText>,
    pub more: bool,
}

impl Store {
    /// Read a consistent page without holding the daemon's writer queue.
    /// Caller cursors are honored only for an exact active agent and epoch.
    pub fn index_replay(
        path: &Path,
        workspace: &str,
        cursors: &[IndexCursor],
    ) -> Result<IndexReplay> {
        let mut db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_secs(3))?;
        let tx = db.transaction()?;
        ensure!(
            tx.prepare("SELECT 1 FROM workspaces WHERE id=?1 AND archived=0")?
                .exists([workspace])?,
            "workspace is not active"
        );
        let positions: std::collections::HashMap<_, _> = cursors
            .iter()
            .map(|cursor| (cursor.agent_id.as_str(), (cursor.epoch, cursor.seq)))
            .collect();
        let mut list = tx.prepare(
            "SELECT id,epoch FROM agents WHERE workspace_id=?1 AND archived=0 ORDER BY id LIMIT ?2",
        )?;
        let active = list
            .query_map(params![workspace, (MAX_AGENTS + 1) as i64], |row| {
                let agent_id: String = row.get(0)?;
                let epoch: i64 = row.get(1)?;
                let seq = positions
                    .get(agent_id.as_str())
                    .filter(|(saved, _)| *saved == epoch)
                    .map_or(0, |(_, seq)| *seq);
                Ok(IndexCursor {
                    agent_id,
                    epoch,
                    seq,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ensure!(
            active.len() <= MAX_AGENTS,
            "workspace exceeds conversation index agent limit"
        );
        // A rewind preserves the public epoch but retires a suffix. A cursor
        // in that suffix invalidates this conversation, not the whole workspace.
        let mut active = active;
        let mut retired = tx.prepare_cached(
            "SELECT 1 FROM timeline WHERE agent_id=?1 AND seq=?2 AND retired_by IS NOT NULL",
        )?;
        for cursor in &mut active {
            if cursor.seq > 0 && retired.exists(params![cursor.agent_id, cursor.seq])? {
                cursor.seq = 0;
            }
        }
        let mut saved = tx.prepare_cached(
            "SELECT seq,kind,CASE WHEN json_type(data,'$.text')='text' THEN substr(json_extract(data,'$.text'),1,8192) END FROM timeline
             WHERE agent_id=?1 AND seq>?2 AND retired_by IS NULL AND kind IN ('user_message','assistant_message','text_delta')
             ORDER BY seq LIMIT ?3"
        )?;
        let mut messages = Vec::new();
        let mut more = false;
        'agents: for cursor in &active {
            let mut rows = saved.query(params![
                cursor.agent_id,
                cursor.seq,
                (MAX_ROWS + 1 - messages.len()) as i64
            ])?;
            while let Some(row) = rows.next()? {
                if messages.len() == MAX_ROWS {
                    more = true;
                    break 'agents;
                }
                let seq = row.get(0)?;
                let kind: String = row.get(1)?;
                let text: Option<String> = row.get(2)?;
                messages.push(IndexText {
                    cursor: IndexCursor {
                        agent_id: cursor.agent_id.clone(),
                        epoch: cursor.epoch,
                        seq,
                    },
                    user: kind == "user_message",
                    text: text.unwrap_or_default(),
                });
            }
        }
        Ok(IndexReplay {
            active,
            messages,
            more,
        })
    }
}

impl Store {
    pub fn index_scopes(&self, cwd: Option<&str>, limit: usize) -> Result<Vec<Workspace>> {
        let mut q = self.0.prepare(
            "SELECT * FROM workspaces WHERE archived=0 AND project_id IS NOT NULL AND (?1 IS NULL OR cwd=?1) ORDER BY id LIMIT ?2"
        )?;
        Ok(
            q.query_map(params![cwd, limit.min(32) as i64], records::workspace)?
                .collect::<rusqlite::Result<_>>()?,
        )
    }
}
