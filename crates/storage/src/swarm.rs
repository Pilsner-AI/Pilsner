//! Durable DAG swarm definitions and runs.

use super::Store;
use anyhow::{Context, Result};
use pilsner_domain::swarm::{SwarmDefinition, SwarmNode, SwarmRun, SwarmRunStatus};
use rusqlite::params;

impl Store {
    pub fn swarm_workspace(&self, swarm_id: &str) -> Result<String> {
        Ok(self.0.query_row(
            "SELECT workspace_id FROM swarms WHERE id=?1",
            [swarm_id],
            |row| row.get(0),
        )?)
    }

    pub fn create_swarm(&mut self, definition: &SwarmDefinition) -> Result<SwarmDefinition> {
        definition.validate()?;
        let tx = self.0.transaction()?;
        tx.execute(
            "INSERT INTO swarms(id,workspace_id,owner_id,title,budget_json,policy_json,evaluator_required,created_at,updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?8)",
            params![
                definition.id,
                definition.workspace_id,
                definition.owner_id,
                definition.title,
                serde_json::to_string(&definition.budget)?,
                serde_json::json!({"autoApproveThrough": definition.auto_approve_through}).to_string(),
                definition.evaluator_required,
                definition.created_at,
            ],
        )?;
        for node in &definition.nodes {
            tx.execute(
                "INSERT INTO swarm_nodes(id,swarm_id,title,kind,risk_class,depends_on_json,max_attempts,agent_id,host_id,required_artifacts_json)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    node.id,
                    definition.id,
                    node.title,
                    serde_json::to_string(&node.kind)?.trim_matches('"'),
                    serde_json::to_string(&node.risk_class)?.trim_matches('"'),
                    serde_json::to_string(&node.depends_on)?,
                    node.max_attempts,
                    node.agent_id,
                    node.host_id,
                    serde_json::to_string(&node.required_artifacts)?,
                ],
            )?;
        }
        tx.commit()?;
        Ok(definition.clone())
    }

    pub fn list_swarms(&self, workspace_id: &str) -> Result<Vec<SwarmDefinition>> {
        let mut statement = self.0.prepare(
            "SELECT id,workspace_id,owner_id,title,budget_json,policy_json,evaluator_required,created_at,updated_at
             FROM swarms WHERE workspace_id=?1 ORDER BY updated_at DESC, id",
        )?;
        let rows = statement.query_map([workspace_id], |row| {
            let id: String = row.get(0)?;
            let budget: String = row.get(4)?;
            let policy: String = row.get(5)?;
            Ok((
                id,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                budget,
                policy,
                row.get::<_, bool>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
            ))
        })?;
        let mut result = Vec::new();
        for row in rows {
            let (id, workspace, owner, title, budget, policy, evaluator, created, updated) = row?;
            result.push(SwarmDefinition {
                nodes: self.swarm_nodes(&id)?,
                id,
                workspace_id: workspace,
                owner_id: owner,
                title,
                budget: serde_json::from_str(&budget)?,
                auto_approve_through:
                    serde_json::from_str::<serde_json::Value>(&policy)?["autoApproveThrough"]
                        .as_u64()
                        .unwrap_or(2) as u8,
                evaluator_required: evaluator,
                created_at: created,
                updated_at: updated,
            });
        }
        Ok(result)
    }

    fn swarm_nodes(&self, swarm_id: &str) -> Result<Vec<SwarmNode>> {
        let mut statement = self.0.prepare(
            "SELECT id,title,kind,risk_class,depends_on_json,max_attempts,agent_id,host_id,required_artifacts_json
             FROM swarm_nodes WHERE swarm_id=?1 ORDER BY rowid",
        )?;
        let rows = statement.query_map([swarm_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, u8>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, String>(8)?,
            ))
        })?;
        let mut nodes = Vec::new();
        for row in rows {
            let (id, title, kind, risk, dependencies, attempts, agent, host, artifacts) = row?;
            nodes.push(SwarmNode {
                id,
                title,
                kind: serde_json::from_value(serde_json::Value::String(kind))?,
                risk_class: serde_json::from_value(serde_json::Value::String(risk))?,
                depends_on: serde_json::from_str(&dependencies)?,
                max_attempts: attempts,
                agent_id: agent,
                host_id: host,
                required_artifacts: serde_json::from_str(&artifacts)?,
            });
        }
        Ok(nodes)
    }

    pub fn create_swarm_run(&mut self, run: &SwarmRun) -> Result<SwarmRun> {
        self.0.execute(
            "INSERT INTO swarm_runs(id,swarm_id,status,revision,started_at,finished_at,spent_seconds,spent_cents,active_children,created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                run.id,
                run.swarm_id,
                serde_json::to_string(&run.status)?.trim_matches('"'),
                run.revision,
                run.started_at,
                run.finished_at,
                run.spent_seconds as i64,
                run.spent_cents as i64,
                run.active_children,
                run.created_at,
            ],
        )?;
        Ok(run.clone())
    }

    pub fn swarm_runs(&self, swarm_id: &str) -> Result<Vec<SwarmRun>> {
        let mut statement = self.0.prepare(
            "SELECT id,swarm_id,status,revision,started_at,finished_at,spent_seconds,spent_cents,active_children,created_at
             FROM swarm_runs WHERE swarm_id=?1 ORDER BY created_at DESC, id",
        )?;
        Ok(statement
            .query_map([swarm_id], |row| {
                let status: String = row.get(2)?;
                Ok(SwarmRun {
                    id: row.get(0)?,
                    swarm_id: row.get(1)?,
                    status: serde_json::from_value(serde_json::Value::String(status))
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    revision: row.get(3)?,
                    started_at: row.get(4)?,
                    finished_at: row.get(5)?,
                    spent_seconds: row.get::<_, i64>(6)? as u64,
                    spent_cents: row.get::<_, i64>(7)? as u64,
                    active_children: row.get(8)?,
                    created_at: row.get(9)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_swarm_status(&mut self, swarm_id: &str, status: SwarmRunStatus) -> Result<SwarmRun> {
        let status_text = serde_json::to_string(&status)?.trim_matches('"').to_owned();
        self.0.execute(
            "UPDATE swarm_runs SET status=?, revision=revision+1 WHERE id=(SELECT id FROM swarm_runs WHERE swarm_id=? ORDER BY created_at DESC LIMIT 1)",
            rusqlite::params![status_text, swarm_id],
        )?;
        self.swarm_runs(swarm_id)?
            .into_iter()
            .next()
            .context("swarm run not found")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilsner_domain::swarm::{SwarmBudget, SwarmNodeKind, SwarmRiskClass};
    use pilsner_domain::{Workspace, id};
    use tempfile::tempdir;

    #[test]
    fn swarm_definition_and_run_round_trip() -> Result<()> {
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("host.sqlite"))?;
        let project = store.register("/tmp/swarm-project", "Swarm", false)?;
        let workspace = store.create_workspace(
            "workspace-create",
            Workspace {
                id: id("wks"),
                project_id: project.id,
                name: "Swarm".into(),
                cwd: "/tmp/swarm-project".into(),
                kind: "local".into(),
                archived: false,
                background: false,
            },
        )?;
        let definition = SwarmDefinition {
            id: id("swarm"),
            workspace_id: workspace.id.clone(),
            owner_id: "owner".into(),
            title: "Ship".into(),
            nodes: vec![SwarmNode {
                id: "analyze".into(),
                title: "Analyze".into(),
                kind: SwarmNodeKind::Analysis,
                depends_on: vec![],
                risk_class: SwarmRiskClass::R0,
                max_attempts: 3,
                agent_id: None,
                host_id: None,
                required_artifacts: vec!["summary".into()],
            }],
            budget: SwarmBudget::default(),
            auto_approve_through: 2,
            evaluator_required: true,
            created_at: "2026-12-28T00:00:00Z".into(),
            updated_at: "2026-12-28T00:00:00Z".into(),
        };
        store.create_swarm(&definition)?;
        assert_eq!(store.list_swarms(&workspace.id)?, vec![definition.clone()]);
        let run = SwarmRun {
            id: id("run"),
            swarm_id: definition.id,
            status: SwarmRunStatus::Queued,
            revision: 1,
            started_at: None,
            finished_at: None,
            spent_seconds: 0,
            spent_cents: 0,
            active_children: 0,
            created_at: "2026-12-28T00:00:00Z".into(),
        };
        store.create_swarm_run(&run)?;
        assert_eq!(store.swarm_runs(&run.swarm_id)?, vec![run]);
        Ok(())
    }
}
