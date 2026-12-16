//! Installed project workflows are never matched by organization-wide intake.
use super::*;
use crate::project_grants::ProjectGrants;
use public_manual::{Dispatch, Outcome};

pub(crate) struct Bundle {
    pub project: String,
    pub authored: String,
    pub workflows: Vec<Install>,
}

pub(crate) struct Install {
    pub trigger: String,
    pub inputs: BTreeMap<String, model::InputRule>,
    pub environment: String,
    pub daemon: String,
    pub workspace: String,
    pub cwd: String,
    pub agent: Agent,
    pub prompt: String,
    pub max_runtime: String,
    pub idle_timeout: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InstalledProject {
    project_slug: String,
    version_id: String,
    version: i64,
    active: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkflowSummary {
    name: String,
    revision_id: Uuid,
    inputs: BTreeMap<String, InputSummary>,
}

// Keep the public list independent of prompt text, host bindings and future
// fields in the stored trigger. Only these input fields can leave the store.
#[derive(Deserialize, Serialize)]
struct InputSummary {
    #[serde(rename = "type")]
    kind: model::InputKind,
    required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    default: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    choices: Option<Vec<Value>>,
}

#[derive(Deserialize)]
struct Declarations {
    inputs: BTreeMap<String, InputSummary>,
}

pub(super) struct Binding {
    project: String,
    environment: String,
    daemon: String,
    workspace: String,
    pub cwd: String,
    provider: String,
    workflow: String,
}

impl Binding {
    pub fn permits_job(&self, grants: &ProjectGrants, org: &str, job: &Job) -> bool {
        self.workspace == job.workspace
            && self.provider == job.agent.provider
            && self.permits(grants, org)
    }
    fn read(row: database::Row<'_>) -> database::Result<Self> {
        Ok(Self {
            project: row.get(0)?,
            environment: row.get(1)?,
            daemon: row.get(2)?,
            workspace: row.get(3)?,
            cwd: row.get(4)?,
            provider: row.get(5)?,
            workflow: row.get(6)?,
        })
    }

    pub fn permits(&self, grants: &ProjectGrants, org: &str) -> bool {
        grants
            .get(org, &self.project)
            .and_then(|p| p.environments.get(&self.environment))
            .is_some_and(|grant| {
                grant.daemon == self.daemon
                    && grant.cwd == self.cwd
                    && grant.workspace_id.as_ref() == Some(&self.workspace)
                    && grant.providers.contains(&self.provider)
            })
    }

    fn matches(&self, source: &Install) -> bool {
        self.environment == source.environment
            && self.daemon == source.daemon
            && self.workspace == source.workspace
            && self.cwd == source.cwd
            && self.provider == source.agent.provider
            && self.workflow == source.trigger
    }
}

pub(super) fn for_run(conn: &Connection, org: &str, run: &str) -> Result<Option<Binding>> {
    Ok(conn
        .query_row(
            "SELECT p.project,p.environment,p.daemon,p.workspace,p.cwd,p.provider,p.workflow
        FROM project_run_workflows j JOIN project_workflows p
         ON p.org=j.org AND p.project=j.project AND p.version=j.version AND p.workflow=j.workflow
         WHERE j.org=?1 AND j.run_id=?2",
            params![org, run],
            Binding::read,
        )
        .optional()?)
}

fn workflow(
    conn: &Connection,
    org: &str,
    project: &str,
    version: i64,
    name: &str,
) -> Result<Option<(Binding, String)>> {
    Ok(conn
        .query_row(
            "SELECT project,environment,daemon,workspace,cwd,provider,workflow,compiled
         FROM project_workflows WHERE org=?1 AND project=?2 AND version=?3 AND workflow=?4",
            params![org, project, version, name],
            |row| {
                let compiled = row.get(7)?;
                Ok((Binding::read(row)?, compiled))
            },
        )
        .optional()?)
}

fn same_bindings(conn: &Connection, org: &str, version: i64, source: &Bundle) -> Result<bool> {
    let saved = conn.query(
        "SELECT project,environment,daemon,workspace,cwd,provider,workflow
         FROM project_workflows WHERE org=?1 AND project=?2 AND version=?3",
        params![org, source.project, version],
        Binding::read,
    )?;
    Ok(saved.len() == source.workflows.len()
        && source
            .workflows
            .iter()
            .all(|flow| saved.iter().any(|row| row.matches(flow))))
}

fn manual_receipt_key(input: &Dispatch<'_>) -> (String, String) {
    (
        format!("project-manual:{}:{}", input.project, input.name),
        base16ct::lower::encode_string(&digest(input.delivery)),
    )
}

impl Store {
    pub(crate) fn project_workflows(
        &self,
        org: &str,
        project: &str,
        grants: &ProjectGrants,
    ) -> Result<Vec<WorkflowSummary>> {
        if grants.get(org, project).is_none() {
            return Ok(Vec::new());
        }
        // Dispatch looks up a standalone trigger first, including disabled
        // definitions. Never offer a project choice that would select it.
        let rows = self.lock()?.query(
            "SELECT p.project,p.environment,p.daemon,p.workspace,p.cwd,p.provider,p.workflow,
                    p.compiled,t.public_id,t.active_revision
             FROM project_workflows p JOIN triggers t ON t.org=p.org
                AND t.name=?3 AND t.active_revision=p.version
             WHERE p.org=?1 AND p.project=?2 AND t.enabled
                AND NOT EXISTS (SELECT 1 FROM triggers s WHERE s.org=p.org AND s.name=p.workflow)
             ORDER BY p.workflow LIMIT 33",
            params![org, project, format!("project:{project}")],
            |row| {
                let compiled: String = row.get(7)?;
                let id: String = row.get(8)?;
                let version: i64 = row.get(9)?;
                Ok((Binding::read(row)?, compiled, revision_id(&id, version)))
            },
        )?;
        if rows.len() > 32 {
            return Err(Fault::Internal);
        }
        let mut summaries = Vec::with_capacity(rows.len());
        for (binding, compiled, revision_id) in rows {
            if binding.permits(grants, org) {
                let declarations: Declarations = serde_json::from_str(&compiled)?;
                summaries.push(WorkflowSummary {
                    name: binding.workflow,
                    revision_id,
                    inputs: declarations.inputs,
                });
            }
        }
        Ok(summaries)
    }

    pub(super) fn replay_project(
        tx: &Transaction<'_>,
        input: &Dispatch<'_>,
    ) -> Result<Option<Outcome>> {
        let (route, delivery) = manual_receipt_key(input);
        let org = input.org;
        let name = format!("project:{}", input.project);
        let original = tx
            .query_row(
                "SELECT t.id,t.request,r.id,r.trigger_revision,r.state,g.public_id
                 FROM receipts t JOIN runs r ON t.org=r.org AND t.id=r.receipt
                 JOIN triggers g ON g.org=r.org AND g.name=r.trigger_name
                 WHERE t.org=?1 AND t.route=?2 AND t.source='manual.run'
                   AND t.delivery_key=?3 AND r.trigger_name=?4",
                params![org, route, delivery, name],
                |row| {
                    Ok((
                        row.get::<String>(0)?,
                        row.get::<String>(1)?,
                        row.get::<String>(2)?,
                        row.get::<i64>(3)?,
                        row.get::<String>(4)?,
                        row.get::<String>(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((receipt, previous, run, version, state, id)) = original else {
            return Ok(None);
        };
        if input.grants.get(org, input.project).is_none() {
            return Ok(Some(Outcome::ProjectMissing));
        }
        let bound = for_run(tx, org, &run)?.ok_or(Fault::Internal)?;
        if bound.project != input.project {
            return Err(Fault::Internal);
        }
        if !bound.permits(input.grants, org) {
            return Ok(Some(Outcome::GrantChanged));
        }
        if bound.workflow != input.name {
            return Ok(Some(Outcome::TriggerMissing));
        }
        if input
            .expected
            .is_some_and(|guard| guard != revision_id(&id, version))
        {
            return Ok(Some(Outcome::ConfigurationChanged));
        }
        if previous != serde_json::to_string(&input.event)? {
            return Ok(Some(Outcome::Conflict));
        }
        public_manual::outcome(receipt, run, &state).map(Some)
    }

    pub(super) fn dispatch_project(tx: &Transaction<'_>, input: &Dispatch<'_>) -> Result<Outcome> {
        let org = input.org;
        if input.grants.get(org, input.project).is_none() {
            return Ok(Outcome::ProjectMissing);
        }
        let name = format!("project:{}", input.project);
        let Some(head) = Self::trigger_head(tx, org, &name, "")? else {
            return Ok(Outcome::ConfigurationMissing);
        };
        let version = head.version;
        let Some((bound, compiled)) = workflow(tx, org, input.project, version, input.name)? else {
            return Ok(Outcome::TriggerMissing);
        };
        if !bound.permits(input.grants, org) {
            return Ok(Outcome::GrantChanged);
        }
        if bound.workflow != input.name {
            return Ok(Outcome::TriggerMissing);
        }
        if input
            .expected
            .is_some_and(|guard| guard != revision_id(&head.id, version))
        {
            return Ok(Outcome::ConfigurationChanged);
        }
        let body = serde_json::to_string(&input.event)?;
        let (route, delivery) = manual_receipt_key(input);
        let now = now_ms();
        let worker = tx
            .query_row(
                "SELECT w.id,w.workspaces FROM workers w JOIN project_worker_presence p
                 ON p.worker=w.id WHERE w.org=?1 AND w.name=?2 AND w.revoked_ms IS NULL AND p.last_poll_ms>=?3",
                params![org, bound.daemon, now - 60_000],
                |row| Ok((row.get::<String>(0)?, row.get::<String>(1)?)),
            )
            .optional()?;
        let Some((worker, allowed)) = worker else {
            return Ok(Outcome::DaemonOffline);
        };
        if !serde_json::from_str::<BTreeSet<String>>(&allowed)?.contains(&bound.workspace) {
            return Ok(Outcome::GrantChanged);
        }
        let trigger: Trigger = serde_json::from_str(&compiled)?;
        let Ok(prompt) = trigger.render(&input.event) else {
            return Ok(Outcome::InvalidInput);
        };
        if trigger.run.target.workspace != bound.workspace
            || trigger.run.agent.provider != bound.provider
            || trigger.name != name
            || !trigger.matches(&input.event)
        {
            return Err(Fault::Internal);
        }
        let receipt = id();
        let run = id();
        let deadline = now + model::runtime_ms(&trigger.run.max_runtime).map_err(Fault::Invalid)?;
        tx.execute(
            "INSERT INTO receipts(id,org,source,route,delivery_key,received_ms,request)
            VALUES(?1,?2,'manual.run',?3,?4,?5,?6)",
            params![receipt, org, route, delivery, now, body],
        )?;
        tx.execute("INSERT INTO runs(id,org,receipt,trigger_name,trigger_revision,workspace,agent,prompt,state,
            created_ms,deadline_ms,status_changed_ms,worker,continue_session,run_order)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'queued',?9,?10,?9,?11,FALSE,
                (SELECT COALESCE(MAX(run_order),0)+1 FROM runs))",
            params![run,org,receipt,name,version,bound.workspace,serde_json::to_string(&trigger.run.agent)?,prompt,now,deadline,worker])?;
        tx.execute(
            "INSERT INTO project_run_workflows(run_id,org,project,version,workflow) VALUES(?1,?2,?3,?4,?5)",
            params![run,org,input.project,version,input.name],
        )?;
        idle::register(tx, &run, &trigger.run)?;
        audit(tx, org, "project_dispatch", &run, now)?;
        public_manual::outcome(receipt, run, "queued")
    }

    pub(crate) fn install_project(
        &self,
        org: &str,
        auth: &str,
        source: Bundle,
    ) -> Result<InstalledProject> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        if Self::public_org_from(&tx, auth, PublicScope::Install)? != org {
            return Err(Fault::Unauthorized);
        }
        let name = format!("project:{}", source.project);
        let head = Self::trigger_head(&tx, org, &name, &source.authored)?;
        let reply = |key: &str, version| InstalledProject {
            project_slug: source.project.clone(),
            version_id: revision_id(key, version).to_string(),
            version,
            active: true,
        };
        if let Some(old) = &head
            && old.same_document
            && same_bindings(&tx, org, old.version, &source)?
        {
            return Ok(reply(&old.id, old.version));
        }
        // An unguarded retry of an older revision must not silently roll back edits.
        if tx.query_row("SELECT 1 FROM trigger_revisions WHERE org=?1 AND name=?2 AND authored=?3 AND version<>?4 LIMIT 1",
            params![org,name,source.authored,head.as_ref().map_or(0,|h|h.version)], |_|Ok(())).optional()?.is_some() {
            return Err(Fault::Conflict("stale configuration".into()));
        }
        let mut compiled = Vec::with_capacity(source.workflows.len());
        for flow in &source.workflows {
            let trigger = Trigger {
                name: name.clone(),
                enabled: true,
                on: BTreeMap::from([("manual.run".into(), model::EventRule::default())]),
                inputs: flow.inputs.clone(),
                run: model::RunSpec {
                    target: model::Target {
                        workspace: flow.workspace.clone(),
                    },
                    agent: flow.agent.clone(),
                    prompt: flow.prompt.clone(),
                    max_runtime: flow.max_runtime.clone(),
                    idle_timeout: flow.idle_timeout.clone(),
                    reply: false,
                    continuation: model::Continuation::New,
                },
            };
            model::validate_workflow_prompt(&trigger.inputs, &trigger.run.prompt)
                .map_err(Fault::Invalid)?;
            compiled.push(trigger);
        }
        // Keep the existing project identity and version chain. Dispatch always
        // selects by workflow name, including on pre-migration revisions.
        let first = source.workflows.first().ok_or(Fault::Internal)?;
        let (version, key) =
            Self::save_trigger_revision(&tx, org, &compiled[0], &source.authored, head)?;
        tx.execute(
            "INSERT INTO project_revisions
            (org,project,version,runtime_name,workflow,environment,daemon,workspace,cwd,provider)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                org,
                source.project,
                version,
                name,
                first.trigger,
                first.environment,
                first.daemon,
                first.workspace,
                first.cwd,
                first.agent.provider
            ],
        )?;
        for (flow, trigger) in source.workflows.iter().zip(compiled) {
            tx.execute(
                "INSERT INTO project_workflows
                 (org,project,version,workflow,environment,daemon,workspace,cwd,provider,compiled)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    org,
                    source.project,
                    version,
                    flow.trigger,
                    flow.environment,
                    flow.daemon,
                    flow.workspace,
                    flow.cwd,
                    flow.agent.provider,
                    serde_json::to_string(&trigger)?
                ],
            )?;
        }
        audit(&tx, org, "install_project", &source.project, now_ms())?;
        tx.commit()?;
        Ok(reply(&key, version))
    }
}
