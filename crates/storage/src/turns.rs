use super::*;
use serde_json::json;

fn append(tx: &Transaction<'_>, agent: &str, kind: &str, data: &Value) -> Result<Event> {
    let event=tx.query_row("INSERT INTO timeline(agent_id,seq,kind,data) VALUES (?1,1+coalesce((SELECT max(seq) FROM timeline WHERE agent_id=?1),0),?2,?3) RETURNING *",params![agent,kind,data.to_string()],records::event)?;
    tx.execute(
        "UPDATE agents SET updated=?1 WHERE id=?2",
        params![event.at, agent],
    )?;
    Ok(event)
}

impl Store {
    pub fn agents(&self, archive: bool) -> Result<Vec<Agent>> {
        let mut q = self
            .0
            .prepare("SELECT * FROM agents WHERE archived=?1 ORDER BY updated DESC,id")?;
        Ok(q.query_map([archive], records::agent)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn agent(&self, id: &str) -> Result<Agent> {
        self.0
            .query_row("SELECT * FROM agents WHERE id=?1", [id], records::agent)
            .context("agent not found")
    }

    pub fn create_agent(
        &mut self,
        key: &str,
        agent: Agent,
        initial: Option<&str>,
    ) -> Result<(Agent, bool)> {
        let tx = self.0.transaction()?;
        let (id, new) = receipt(&tx, "agent", key, &json!([agent, initial]), "agt")?;
        if new {
            ensure!(
                tx.prepare("SELECT 1 FROM workspaces WHERE id=?1 AND archived=0")?
                    .exists([&agent.workspace_id])?,
                "unknown or archived workspace"
            );
            tx.execute("INSERT INTO agents(id,workspace_id,provider,model,title,status,parent_id,background) VALUES(?1,?2,?3,?4,?5,'idle',?6,?7)",params![id,agent.workspace_id,agent.provider,agent.model,agent.title,agent.parent_id,agent.background])?;
            if let Some(text) = initial {
                ensure!(!text.trim().is_empty(), "prompt is empty");
                tx.execute(
                    "INSERT INTO queue(id,agent_id,prompt) VALUES(?1,?2,?3)",
                    params![pilsner_domain::id("msg"), id, text],
                )?;
                tx.execute("UPDATE agents SET status='initializing' WHERE id=?1", [&id])?;
            }
            tx.execute(
                "UPDATE operations SET phase='created' WHERE kind='agent' AND key=?1",
                [key],
            )?;
        }
        tx.commit()?;
        Ok((self.agent(&id)?, new))
    }

    pub fn enqueue(&mut self, agent: &str, key: &str, prompt: &str) -> Result<(String, bool)> {
        ensure!(!prompt.trim().is_empty(), "prompt is empty");
        let tx = self.0.transaction()?;
        let (id, new) = receipt(&tx, "message", key, &json!([agent, prompt]), "msg")?;
        if new {
            ensure!(tx.prepare("SELECT 1 FROM agents a JOIN workspaces w ON a.workspace_id=w.id WHERE a.id=?1 AND a.archived=0 AND w.archived=0")?.exists([agent])?,"inactive agent or workspace");
            ensure!(
                tx.query_row(
                    "SELECT count(*) FROM queue WHERE agent_id=?1",
                    [agent],
                    |r| r.get::<_, i64>(0)
                )? < 128,
                "queue full"
            );
            tx.execute(
                "INSERT INTO queue(id,agent_id,prompt) VALUES(?1,?2,?3)",
                params![id, agent, prompt],
            )?;
            tx.execute(
                "UPDATE queue SET held=0 WHERE agent_id=?1 AND dispatch='pending'",
                [agent],
            )?;
            tx.execute(
                "UPDATE agents SET status='initializing' WHERE id=?1 AND status!='running'",
                [agent],
            )?;
        }
        tx.commit()?;
        Ok((id, new))
    }
    pub fn pending(&self, agent: &str) -> Result<Vec<Pending>> {
        let mut q=self.0.prepare("SELECT id,agent_id,prompt,held FROM queue WHERE agent_id=?1 AND dispatch='pending' ORDER BY ordinal")?;
        Ok(q.query_map([agent], |r| {
            Ok(Pending {
                id: r.get(0)?,
                agent_id: r.get(1)?,
                prompt: r.get(2)?,
                held: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }
    pub fn update_pending(
        &mut self,
        agent: &str,
        msg: &str,
        change: &str,
        text: Option<&str>,
    ) -> Result<()> {
        let tx = self.0.transaction()?;
        ensure!(
            tx.prepare("SELECT 1 FROM queue WHERE agent_id=?1 AND id=?2 AND dispatch='pending'")?
                .exists(params![agent, msg])?,
            "message is no longer queued"
        );
        match change {
            "edit" => {
                let text = text
                    .filter(|v| !v.trim().is_empty())
                    .context("empty prompt")?;
                tx.execute("UPDATE queue SET prompt=?1 WHERE id=?2", params![text, msg])?;
            }
            "remove" => {
                tx.execute("DELETE FROM queue WHERE id=?1", [msg])?;
            }
            "promote" => {
                tx.execute("UPDATE queue SET ordinal=(SELECT min(ordinal) FROM queue)-1,held=0 WHERE id=?1",[msg])?;
            }
            _ => anyhow::bail!("unknown queue action"),
        }
        tx.commit()?;
        Ok(())
    }
    pub fn hold(&mut self, agent: &str) -> Result<()> {
        self.0.execute(
            "UPDATE queue SET held=1 WHERE agent_id=?1 AND dispatch='pending'",
            [agent],
        )?;
        Ok(())
    }

    pub fn claim(&mut self, agent: &str) -> Result<Option<(String, Event)>> {
        let tx = self.0.transaction()?;
        if tx
            .prepare("SELECT 1 FROM queue WHERE agent_id=?1 AND dispatch='started'")?
            .exists([agent])?
        {
            return Ok(None);
        }
        let Some((msg,prompt))=tx.query_row("SELECT id,prompt FROM queue WHERE agent_id=?1 AND held=0 AND dispatch='pending' ORDER BY ordinal LIMIT 1",[agent],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()? else{return Ok(None)};
        tx.execute("UPDATE queue SET dispatch='started' WHERE id=?1", [&msg])?;
        tx.execute("UPDATE agents SET status='running' WHERE id=?1", [agent])?;
        let event = append(
            &tx,
            agent,
            "user_message",
            &json!({"text":prompt,"clientMessageId":msg}),
        )?;
        tx.commit()?;
        Ok(Some((prompt, event)))
    }

    pub fn record(&mut self, agent: &str, kind: &str, data: Value) -> Result<Event> {
        let tx = self.0.transaction()?;
        let ev = append(&tx, agent, kind, &data)?;
        match kind {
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
                tx.execute(
                    "DELETE FROM queue WHERE agent_id=?1 AND dispatch='started'",
                    [agent],
                )?;
                if kind != "completed" {
                    tx.execute("UPDATE queue SET held=1 WHERE agent_id=?1", [agent])?;
                }
                let next = tx
                    .prepare("SELECT 1 FROM queue WHERE agent_id=?1 AND held=0")?
                    .exists([agent])?;
                let status = if next {
                    "initializing"
                } else if kind == "failed" || kind == "interrupted" {
                    "error"
                } else {
                    "idle"
                };
                tx.execute(
                    "UPDATE agents SET status=?1 WHERE id=?2",
                    params![status, agent],
                )?;
            }
            _ => {}
        }
        tx.commit()?;
        Ok(ev)
    }
    pub fn timeline(&self, agent: &str, after: i64, limit: usize) -> Result<Vec<Event>> {
        let mut q = self.0.prepare_cached(
            "SELECT * FROM timeline WHERE agent_id=?1 AND seq>?2 ORDER BY seq LIMIT ?3",
        )?;
        Ok(q.query_map(
            params![agent, after, limit.clamp(1, 1000) as i64],
            records::event,
        )?
        .collect::<rusqlite::Result<_>>()?)
    }
    pub fn recover(&mut self) -> Result<usize> {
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
    pub fn archive_agent(&mut self, agent: &str, archived: bool) -> Result<()> {
        ensure!(self.0.execute("UPDATE agents SET archived=?1 WHERE id=?2 AND status NOT IN ('running','initializing')",params![archived,agent])?==1,"agent is busy or missing");
        Ok(())
    }
}
