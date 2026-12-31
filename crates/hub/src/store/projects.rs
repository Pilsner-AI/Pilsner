//! Installed project workflows are never matched by organization-wide intake.
use super::*;
use crate::project_grants::ProjectGrants;
use public_manual::{Dispatch, Outcome};

pub(crate) mod routing;
pub(super) mod sequence;
use routing::Routing;
pub(crate) use sequence::{Sequence, StepSpec};

pub(crate) struct Bundle {
    pub project: String,
    pub authored: String,
    pub workflows: Vec<Install>,
}

pub(crate) struct Install {
    pub trigger: String,
    pub inputs: BTreeMap<String, model::InputRule>,
    pub routing: Routing,
    pub prompt: String,
    pub max_runtime: String,
    pub idle_timeout: Option<String>,
    pub sequence: Option<Sequence>,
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

#[derive(PartialEq, Eq, Deserialize, Serialize)]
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
    fn read(row: &database::Row<'_>) -> database::Result<Self> {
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

    fn routed(&self, routing: &Routing, environment: &str, agent: &str) -> Result<Self> {
        if !routing.allows(environment, agent) {
            return Err(Fault::Internal);
        }
        let destination = routing
            .environments
            .get(environment)
            .ok_or(Fault::Internal)?;
        let agent = routing.agents.get(agent).ok_or(Fault::Internal)?;
        Ok(Self {
            project: self.project.clone(),
            environment: environment.to_owned(),
            daemon: destination.daemon.clone(),
            workspace: destination.workspace.clone(),
            cwd: destination.cwd.clone(),
            provider: agent.provider.clone(),
            workflow: self.workflow.clone(),
        })
    }
}

pub(super) fn for_run(conn: &Connection, org: &str, run: &str) -> Result<Option<Binding>> {
    if let Some(binding) = sequence::active_binding(conn, org, run)? {
        return Ok(Some(binding));
    }
    let stored = conn
        .query_row(
            "SELECT p.project,p.environment,p.daemon,p.workspace,p.cwd,p.provider,p.workflow,
                    q.compiled,s.environment,s.agent
             FROM project_run_workflows j JOIN project_workflows p
               ON p.org=j.org AND p.project=j.project AND p.version=j.version AND p.workflow=j.workflow
             LEFT JOIN project_workflow_routing q
               ON q.org=p.org AND q.project=p.project AND q.version=p.version AND q.workflow=p.workflow
             LEFT JOIN project_run_routing s ON s.run_id=j.run_id
             WHERE j.org=?1 AND j.run_id=?2",
            params![org, run],
            |row| Ok((
                Binding::read(&row)?,
                row.get::<Option<String>>(7)?,
                row.get::<Option<String>>(8)?,
                row.get::<Option<String>>(9)?,
            )),
        )
        .optional()?;
    match stored {
        Some((binding, Some(compiled), Some(environment), Some(agent))) => binding
            .routed(&serde_json::from_str(&compiled)?, &environment, &agent)
            .map(Some),
        Some((binding, None, None, None)) => Ok(Some(binding)),
        None => Ok(None),
        _ => Err(Fault::Internal),
    }
}

fn workflow(
    conn: &Connection,
    org: &str,
    project: &str,
    version: i64,
    name: &str,
) -> Result<Option<(Binding, String, Option<Routing>)>> {
    let row = conn
        .query_row(
            "SELECT p.project,p.environment,p.daemon,p.workspace,p.cwd,p.provider,p.workflow,p.compiled,q.compiled
             FROM project_workflows p LEFT JOIN project_workflow_routing q
               ON q.org=p.org AND q.project=p.project AND q.version=p.version AND q.workflow=p.workflow
             WHERE p.org=?1 AND p.project=?2 AND p.version=?3 AND p.workflow=?4",
            params![org, project, version, name],
            |row| Ok((Binding::read(&row)?, row.get(7)?, row.get::<Option<String>>(8)?)),
        )
        .optional()?;
    row.map(|(binding, compiled, routing)| {
        Ok((
            binding,
            compiled,
            routing.as_deref().map(serde_json::from_str).transpose()?,
        ))
    })
    .transpose()
}

struct InstalledWorkflow<'a> {
    source: &'a Install,
    // Static rows retain their binding; routed rows use this only for the legacy columns.
    representative: Binding,
    routing: Option<String>,
    sequence: Option<String>,
    agent: &'a Agent,
}

impl<'a> InstalledWorkflow<'a> {
    fn prepare(project: &str, source: &'a Install) -> Result<Self> {
        let routing = &source.routing;
        let (environment, agent) = routing.pairs().next().ok_or(Fault::Internal)?;
        let agent = &routing.agents[agent];
        let destination = &routing.environments[environment];
        Ok(Self {
            source,
            representative: Binding {
                project: project.to_owned(),
                environment: environment.to_owned(),
                daemon: destination.daemon.clone(),
                workspace: destination.workspace.clone(),
                cwd: destination.cwd.clone(),
                provider: agent.provider.clone(),
                workflow: source.trigger.clone(),
            },
            routing: (routing.environment.dynamic() || routing.agent.dynamic())
                .then(|| serde_json::to_string(routing))
                .transpose()?,
            sequence: source
                .sequence
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            agent,
        })
    }
}

fn same_bindings(
    conn: &Connection,
    org: &str,
    project: &str,
    version: i64,
    workflows: &[InstalledWorkflow<'_>],
) -> Result<bool> {
    let saved = conn.query(
        "SELECT p.project,p.environment,p.daemon,p.workspace,p.cwd,p.provider,p.workflow,q.compiled,s.compiled
         FROM project_workflows p LEFT JOIN project_workflow_routing q
           ON q.org=p.org AND q.project=p.project AND q.version=p.version AND q.workflow=p.workflow
         LEFT JOIN project_sequences s
           ON s.org=p.org AND s.project=p.project AND s.version=p.version AND s.workflow=p.workflow
         WHERE p.org=?1 AND p.project=?2 AND p.version=?3",
        params![org, project, version],
        |row| Ok((Binding::read(&row)?, row.get::<Option<String>>(7)?,row.get::<Option<String>>(8)?)),
    )?;
    Ok(saved.len() == workflows.len()
        && workflows.iter().all(|flow| {
            saved.iter().any(|(binding, routing, sequence)| {
                binding == &flow.representative
                    && routing == &flow.routing
                    && sequence == &flow.sequence
            })
        }))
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
                    p.compiled,t.public_id,t.active_revision,q.compiled,sq.compiled
             FROM project_workflows p JOIN triggers t ON t.org=p.org
                AND t.name=?3 AND t.active_revision=p.version
             LEFT JOIN project_workflow_routing q
               ON q.org=p.org AND q.project=p.project AND q.version=p.version AND q.workflow=p.workflow
             LEFT JOIN project_sequences sq
               ON sq.org=p.org AND sq.project=p.project AND sq.version=p.version AND sq.workflow=p.workflow
             WHERE p.org=?1 AND p.project=?2 AND t.enabled
                AND NOT EXISTS (SELECT 1 FROM triggers s WHERE s.org=p.org AND s.name=p.workflow)
             ORDER BY p.workflow LIMIT 33",
            params![org, project, format!("project:{project}")],
            |row| {
                let compiled: String = row.get(7)?;
                let id: String = row.get(8)?;
                let version: i64 = row.get(9)?;
                let routing: Option<String> = row.get(10)?;
                Ok((Binding::read(&row)?, compiled, revision_id(&id, version), routing, row.get::<Option<String>>(11)?))
            },
        )?;
        if rows.len() > 32 {
            return Err(Fault::Internal);
        }
        let mut summaries = Vec::with_capacity(rows.len());
        for (binding, compiled, revision_id, routing, sequence) in rows {
            // The public catalog exposes all original choices at this exact revision.
            let permitted = if let Some(sequence) = sequence {
                serde_json::from_str::<Sequence>(&sequence)?.permits(&binding, grants, org)?
            } else if let Some(routing) = routing {
                let routing: Routing = serde_json::from_str(&routing)?;
                let mut pairs = routing.pairs().peekable();
                if pairs.peek().is_none() {
                    return Err(Fault::Internal);
                }
                let mut permitted = true;
                for (environment, agent) in pairs {
                    if !binding
                        .routed(&routing, environment, agent)?
                        .permits(grants, org)
                    {
                        permitted = false;
                        break;
                    }
                }
                permitted
            } else {
                binding.permits(grants, org)
            };
            if permitted {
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
        if !bound.permits(input.grants, org)
            || !sequence::replay_permitted(tx, &run, input.grants, org)?
        {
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
        let Some((mut bound, compiled, routing)) =
            workflow(tx, org, input.project, version, input.name)?
        else {
            return Ok(Outcome::TriggerMissing);
        };
        if routing.is_none() && !bound.permits(input.grants, org) {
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
        let trigger: Trigger = serde_json::from_str(&compiled)?;
        let base_agent = trigger.run.agent.static_agent().ok_or(Fault::Internal)?;
        if trigger.run.target.workspace() != Some(bound.workspace.as_str())
            || base_agent.provider != bound.provider
            || trigger.name != name
            || !trigger.matches(&input.event)
        {
            return Err(Fault::Internal);
        }
        if let Some(sequence) = sequence::load(tx, org, input.project, version, input.name)? {
            return sequence.admit(tx, input, version, trigger, bound);
        }
        let mut selected = None;
        let mut routed_inputs = None;
        let mut agent = base_agent;
        if let Some(routing) = &routing {
            let Ok(inputs) = trigger.resolve_inputs(&input.event) else {
                return Ok(Outcome::InvalidInput);
            };
            let (environment, agent_name) = routing.resolve(&inputs).ok_or(Fault::Internal)?;
            bound = bound.routed(routing, environment, agent_name)?;
            if !bound.permits(input.grants, org) {
                return Ok(Outcome::GrantChanged);
            }
            agent = &routing.agents[agent_name];
            selected = Some((environment, agent_name));
            routed_inputs = Some(inputs);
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
        let prompt = match &routed_inputs {
            Some(inputs) => trigger.render_with_inputs(&input.event, inputs),
            None => trigger.render(&input.event),
        };
        let Ok(prompt) = prompt else {
            return Ok(Outcome::InvalidInput);
        };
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
            params![run,org,receipt,name,version,bound.workspace,serde_json::to_string(agent)?,prompt,now,deadline,worker])?;
        tx.execute(
            "INSERT INTO project_run_workflows(run_id,org,project,version,workflow) VALUES(?1,?2,?3,?4,?5)",
            params![run,org,input.project,version,input.name],
        )?;
        if let Some((environment, agent)) = selected {
            tx.execute(
                "INSERT INTO project_run_routing(run_id,environment,agent) VALUES(?1,?2,?3)",
                params![run, environment, agent],
            )?;
        }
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
        let workflows = source
            .workflows
            .iter()
            .map(|workflow| InstalledWorkflow::prepare(&source.project, workflow))
            .collect::<Result<Vec<_>>>()?;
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
            && same_bindings(&tx, org, &source.project, old.version, &workflows)?
        {
            return Ok(reply(&old.id, old.version));
        }
        // An unguarded retry of an older revision must not silently roll back edits.
        if tx.query_row("SELECT 1 FROM trigger_revisions WHERE org=?1 AND name=?2 AND authored=?3 AND version<>?4 LIMIT 1",
            params![org,name,source.authored,head.as_ref().map_or(0,|h|h.version)], |_|Ok(())).optional()?.is_some() {
            return Err(Fault::Conflict("stale configuration".into()));
        }
        let mut compiled = Vec::with_capacity(source.workflows.len());
        for flow in &workflows {
            let trigger = Trigger {
                name: name.clone(),
                enabled: true,
                on: BTreeMap::from([("manual.run".into(), model::EventRule::default())]),
                inputs: flow.source.inputs.clone(),
                run: model::RunSpec {
                    experiment_schedule: None,
                    swarm_schedule: None,
                    require_launch_catalog: false,
                    target: model::Target::Workspace {
                        workspace: flow.representative.workspace.clone(),
                    },
                    agent: model::RunAgent::Static(flow.agent.clone()),
                    prompt: flow.source.prompt.clone(),
                    max_runtime: flow.source.max_runtime.clone(),
                    idle_timeout: flow.source.idle_timeout.clone(),
                    reply: false,
                    notify: None,
                    notify_events: Default::default(),
                    outputs: Default::default(),
                    tools: Default::default(),
                    continuation: model::Continuation::Legacy(model::LegacyContinuation::New),
                },
            };
            if let Some(sequence) = &flow.source.sequence {
                model::validate_step_prompt(
                    &trigger.inputs,
                    &trigger.run.prompt,
                    &BTreeMap::new(),
                    &sequence.values,
                )
                .map_err(Fault::Invalid)?;
            } else {
                model::validate_workflow_prompt(&trigger.inputs, &trigger.run.prompt)
                    .map_err(Fault::Invalid)?;
            }
            compiled.push(trigger);
        }
        // Keep the existing project identity and version chain. Dispatch always
        // selects by workflow name, including on pre-migration revisions.
        let first = &workflows.first().ok_or(Fault::Internal)?.representative;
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
                first.workflow,
                first.environment,
                first.daemon,
                first.workspace,
                first.cwd,
                first.provider
            ],
        )?;
        for (flow, trigger) in workflows.iter().zip(compiled) {
            let binding = &flow.representative;
            tx.execute(
                "INSERT INTO project_workflows
                 (org,project,version,workflow,environment,daemon,workspace,cwd,provider,compiled)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    org,
                    source.project,
                    version,
                    binding.workflow,
                    binding.environment,
                    binding.daemon,
                    binding.workspace,
                    binding.cwd,
                    binding.provider,
                    serde_json::to_string(&trigger)?
                ],
            )?;
            if let Some(routing) = &flow.routing {
                tx.execute(
                    "INSERT INTO project_workflow_routing(org,project,version,workflow,compiled)
                     VALUES(?1,?2,?3,?4,?5)",
                    params![org, source.project, version, binding.workflow, routing],
                )?;
            }
            if let Some(spec) = &flow.sequence {
                tx.execute(
                    "INSERT INTO project_sequences(org,project,version,workflow,compiled)
                     VALUES(?1,?2,?3,?4,?5)",
                    params![org, source.project, version, binding.workflow, spec],
                )?;
            }
        }
        audit(&tx, org, "install_project", &source.project, now_ms())?;
        tx.commit()?;
        Ok(reply(&key, version))
    }
}
