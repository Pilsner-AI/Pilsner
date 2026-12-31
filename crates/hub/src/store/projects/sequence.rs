//! An ordered project workflow has one visible run and one lease identity per step.
use super::*;

#[cfg(test)]
mod tests;

#[derive(Deserialize, Serialize)]
pub(crate) struct Sequence {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, String>,
    pub max_runtime: String,
    pub steps: Vec<StepSpec>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct StepSpec {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    pub routing: Routing,
    pub prompt: String,
    pub max_runtime: String,
    pub idle_timeout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
}

struct Selected {
    binding: Binding,
    worker: String,
    spec: model::RunSpec,
}

struct Plan {
    id: String,
    job: Selected,
    routing: Option<Routing>,
    candidates: BTreeMap<String, String>,
    schema: Option<String>,
    deferred: Option<String>,
    condition: Option<String>,
}

// The legacy form remains a plain RunSpec. A result-dependent job can
// never deserialize as a runnable specification on an older reader.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum StoredSpec {
    Routed {
        routing: Box<Routing>,
        spec: model::RunSpec,
    },
    Fixed(model::RunSpec),
}

fn candidate(
    tx: &Transaction<'_>,
    org: &str,
    binding: &Binding,
    now: i64,
) -> Result<std::result::Result<String, Outcome>> {
    let row = tx.query_row(
        "SELECT w.id,w.workspaces FROM workers w JOIN project_worker_presence p
         ON p.worker=w.id WHERE w.org=?1 AND w.name=?2 AND w.revoked_ms IS NULL AND p.last_poll_ms>=?3",
        params![org,binding.daemon,now-60_000],
        |r|Ok((r.get::<String>(0)?,r.get::<String>(1)?))).optional()?;
    let Some((worker, allowed)) = row else {
        return Ok(Err(Outcome::DaemonOffline));
    };
    if !serde_json::from_str::<BTreeSet<String>>(&allowed)?.contains(&binding.workspace) {
        return Ok(Err(Outcome::GrantChanged));
    }
    Ok(Ok(worker))
}

pub(super) fn load(
    conn: &Connection,
    org: &str,
    project: &str,
    version: i64,
    name: &str,
) -> Result<Option<Sequence>> {
    let compiled: Option<String>=conn.query_row(
        "SELECT compiled FROM project_sequences WHERE org=?1 AND project=?2 AND version=?3 AND workflow=?4",
        params![org,project,version,name],|r|r.get(0)).optional()?;
    compiled
        .map(|raw| Ok(serde_json::from_str(&raw)?))
        .transpose()
}

pub(super) fn active_binding(conn: &Connection, org: &str, run: &str) -> Result<Option<Binding>> {
    let binding: Option<String> = conn
        .query_row(
            "SELECT s.binding FROM project_run_sequences q JOIN runs r ON r.id=q.run_id
             LEFT JOIN project_run_steps s ON s.run_id=q.run_id AND s.position=q.position
             WHERE r.org=?1 AND r.id=?2",
            params![org, run],
            |r| r.get(0),
        )
        .optional()?;
    binding
        .map(|raw| Ok(serde_json::from_str(&raw)?))
        .transpose()
}

pub(super) fn replay_permitted(
    conn: &Connection,
    run: &str,
    grants: &ProjectGrants,
    org: &str,
) -> Result<bool> {
    let bindings: Vec<(i64, i64, String)> = conn.query(
        "SELECT q.step_count,s.position,s.binding FROM project_run_sequences q
         LEFT JOIN project_run_steps s ON q.run_id=s.run_id WHERE q.run_id=?1 ORDER BY s.position",
        params![run],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    for (index, (count, position, raw)) in bindings.iter().enumerate() {
        if *count != bindings.len() as i64 || *position != index as i64 {
            return Err(Fault::Internal);
        }
        if !serde_json::from_str::<Binding>(raw)?.permits(grants, org) {
            return Ok(false);
        }
    }
    Ok(true)
}

impl Sequence {
    pub(super) fn permits(
        &self,
        template: &Binding,
        grants: &ProjectGrants,
        org: &str,
    ) -> Result<bool> {
        for step in &self.steps {
            let mut pairs = step.routing.pairs().peekable();
            if pairs.peek().is_none() {
                return Err(Fault::Internal);
            }
            for (environment, agent) in pairs {
                if !template
                    .routed(&step.routing, environment, agent)?
                    .permits(grants, org)
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    pub(super) fn admit(
        self,
        tx: &Transaction<'_>,
        input: &Dispatch<'_>,
        version: i64,
        trigger: Trigger,
        template: Binding,
    ) -> Result<Outcome> {
        let org = input.org;
        if !(1..=16).contains(&self.steps.len()) {
            return Err(Fault::Internal);
        }
        let Ok(inputs) = trigger.resolve_inputs(&input.event) else {
            return Ok(Outcome::InvalidInput);
        };
        let now = now_ms();
        let deadline = now + model::runtime_ms(&self.max_runtime).map_err(Fault::Invalid)?;
        let value_sources = (!self.values.is_empty())
            .then(|| serde_json::to_string(&self.values))
            .transpose()?;
        let mut needs_inputs = value_sources.is_some();
        let mut steps = Vec::with_capacity(self.steps.len());
        let mut bytes = 0;
        let mut renderer = trigger.clone();
        // Freeze all bindings and invocation input before reserving the receipt.
        for step in self.steps {
            let routed = step
                .routing
                .depends_on_outputs_with_values(&self.values)
                .map_err(|_| Fault::Internal)?;
            if routed && steps.is_empty() {
                return Err(Fault::Internal);
            }
            let mut candidates = BTreeMap::new();
            let pairs = if routed {
                step.routing.pairs().collect::<Vec<_>>()
            } else {
                vec![
                    step.routing
                        .resolve_with_values(&inputs, &BTreeMap::new(), &self.values)
                        .ok_or(Fault::Internal)?,
                ]
            };
            let &(env, agent) = pairs.first().ok_or(Fault::Internal)?;
            for &(environment, name) in &pairs {
                let bound = template.routed(&step.routing, environment, name)?;
                if !bound.permits(input.grants, org) {
                    return Ok(Outcome::GrantChanged);
                }
                if !candidates.contains_key(environment) {
                    let worker = match candidate(tx, org, &bound, now)? {
                        Ok(worker) => worker,
                        Err(outcome) => return Ok(outcome),
                    };
                    candidates.insert(environment.to_owned(), worker);
                }
            }
            let binding = template.routed(&step.routing, env, agent)?;
            let worker = candidates[env].clone();
            renderer.run.prompt = step.prompt;
            let Ok(prepared) = renderer.prepare_step_prompt(&input.event, &inputs) else {
                return Ok(Outcome::InvalidInput);
            };
            let inline = prepared.has_expressions();
            needs_inputs |= inline || routed || step.routing.computed() || step.condition.is_some();
            bytes += prepared.static_bytes();
            if bytes > 512 * 1024 {
                return Ok(Outcome::InvalidInput);
            }
            let (prompt, deferred) = if prepared.deferred() || step.condition.is_some() {
                if steps.is_empty() && prepared.deferred() && !inline && value_sources.is_none() {
                    return Err(Fault::Internal);
                }
                (String::new(), Some(serde_json::to_string(&prepared)?))
            } else {
                let prompt = prepared.render(&BTreeMap::new()).map_err(Fault::Invalid)?;
                if prompt.trim().is_empty() || prompt.contains('\0') {
                    return Ok(Outcome::InvalidInput);
                }
                (prompt, None)
            };
            let spec = model::RunSpec {
                experiment_schedule: None,
                swarm_schedule: None,
                require_launch_catalog: false,
                target: model::Target::Workspace {
                    workspace: binding.workspace.clone(),
                },
                agent: model::RunAgent::Static(step.routing.agents[agent].clone()),
                prompt,
                max_runtime: step.max_runtime,
                idle_timeout: step.idle_timeout,
                reply: false,
                notify: None,
                notify_events: Default::default(),
                outputs: Default::default(),
                tools: Default::default(),
                continuation: model::Continuation::Legacy(model::LegacyContinuation::New),
            };
            steps.push(Plan {
                id: step.id,
                job: Selected {
                    binding,
                    worker,
                    spec,
                },
                routing: routed.then_some(step.routing),
                candidates,
                schema: step.output_schema.map(|value| value.to_string()),
                deferred,
                condition: step.condition,
            });
        }
        let resolved_inputs = needs_inputs
            .then(|| serde_json::to_string(&inputs))
            .transpose()?;
        let (route, delivery) = manual_receipt_key(input);
        let receipt = id();
        let run = id();
        let guarded = steps[0].deferred.is_some();
        let first = &steps[0].job;
        let until = first.until(now, deadline)?;
        tx.execute(
            "INSERT INTO receipts(id,org,source,route,delivery_key,received_ms,request)
             VALUES(?1,?2,'manual.run',?3,?4,?5,?6)",
            params![
                receipt,
                org,
                route,
                delivery,
                now,
                serde_json::to_string(&input.event)?
            ],
        )?;
        tx.execute(
            "INSERT INTO runs(id,org,receipt,trigger_name,trigger_revision,workspace,agent,prompt,state,
             created_ms,deadline_ms,status_changed_ms,worker,continue_session,run_order)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'queued',?9,?10,?9,?11,FALSE,
             (SELECT COALESCE(MAX(run_order),0)+1 FROM runs))",
            params![run,org,receipt,trigger.name,version,first.binding.workspace,
                serde_json::to_string(&first.spec.agent)?,first.spec.prompt,now,until,
                (!guarded).then_some(first.worker.as_str())])?;
        tx.execute(
            "INSERT INTO project_run_workflows(run_id,org,project,version,workflow) VALUES(?1,?2,?3,?4,?5)",
            params![run,org,input.project,version,input.name])?;
        tx.execute(
            "INSERT INTO project_run_sequences(run_id,position,deadline_ms,step_count,prompt_bytes,resolved_inputs,value_sources)
             VALUES(?1,0,?2,?3,?4,?5,?6)",
            params![run, deadline, steps.len() as i64, bytes as i64, resolved_inputs, value_sources],
        )?;
        if !guarded {
            idle::register(tx, &run, &first.spec)?;
        }
        for (index, plan) in steps.into_iter().enumerate() {
            let state = if index == 0 && !guarded {
                "active"
            } else {
                "waiting"
            };
            let selected = plan.job;
            let job_id = id();
            let spec = if let Some(routing) = plan.routing {
                StoredSpec::Routed {
                    routing: Box::new(routing),
                    spec: selected.spec,
                }
            } else {
                StoredSpec::Fixed(selected.spec)
            };
            tx.execute("INSERT INTO project_run_steps(job_id,run_id,position,step_name,worker,workspace,binding,spec,state,output_schema,deferred_prompt,condition_source)
                        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",params![job_id,run,index as i64,plan.id,
                            selected.worker,selected.binding.workspace,serde_json::to_string(&selected.binding)?,
                            serde_json::to_string(&spec)?,state,plan.schema,plan.deferred,plan.condition])?;
            if let StoredSpec::Routed { routing, .. } = &spec {
                for (env, worker) in plan.candidates {
                    tx.execute(
                        "INSERT INTO project_step_candidates(job_id,environment,worker,workspace)
                                VALUES(?1,?2,?3,?4)",
                        params![job_id, env, worker, routing.environments[&env].workspace],
                    )?;
                }
            }
        }
        audit(tx, org, "project_dispatch", &run, now)?;
        if guarded {
            advance(tx, &run, org, input.grants, now, 0)?;
            let status: String =
                tx.query_row("SELECT state FROM runs WHERE id=?1", params![run], |r| {
                    r.get(0)
                })?;
            public_manual::outcome(receipt, run, &status)
        } else {
            public_manual::outcome(receipt, run, "queued")
        }
    }
}

impl Selected {
    fn until(&self, now: i64, deadline: i64) -> Result<i64> {
        Ok(now
            .saturating_add(model::runtime_ms(&self.spec.max_runtime).map_err(Fault::Invalid)?)
            .min(deadline))
    }
}

pub(in crate::store) struct WorkerJob {
    pub id: String,
    pub schema: Option<Value>,
    pub has_session: bool,
}

// The public run remains the lease owner in the existing scheduler. Only
// the worker sees the unique per-step ID, including after lease renewal.
pub(in crate::store) fn worker_job(conn: &Connection, run: &str) -> Result<Option<WorkerJob>> {
    conn.query_row(
        "SELECT s.job_id,s.output_schema,s.capability_session_id IS NOT NULL
             FROM project_run_sequences q JOIN runs r ON r.id=q.run_id
             LEFT JOIN project_run_steps s ON s.run_id=q.run_id AND s.position=q.position
               AND s.state='active' AND s.worker=r.worker AND s.workspace=r.workspace
             WHERE q.run_id=?1",
        params![run],
        |r| Ok((r.get(0)?, r.get::<Option<String>>(1)?, r.get(2)?)),
    )
    .optional()?
    .map(|(id, raw, has_session)| {
        Ok(WorkerJob {
            id,
            schema: raw.as_deref().map(serde_json::from_str).transpose()?,
            has_session,
        })
    })
    .transpose()
}

pub(in crate::store) enum Target {
    Single,
    Active(String),
    Replay,
}

fn fingerprint(report: &Report) -> Result<String> {
    let raw = serde_json::to_vec(&(
        &report.lease_token,
        &report.status,
        &report.output,
        &report.agent_id,
        report.session_available,
    ))?;
    Ok(base16ct::lower::encode_string(&Sha256::digest(raw)))
}

pub(in crate::store) fn report_target(
    conn: &Connection,
    org: &str,
    worker: &str,
    job: &str,
    report: &Report,
) -> Result<Target> {
    let row = conn
        .query_row(
            "SELECT s.run_id,s.state,s.completion,s.position=q.position FROM project_run_steps s
         JOIN project_run_sequences q ON q.run_id=s.run_id JOIN runs r ON r.id=s.run_id
         WHERE s.job_id=?1 AND s.worker=?2 AND r.org=?3",
            params![job, worker, org],
            |r| {
                Ok((
                    r.get::<String>(0)?,
                    r.get::<String>(1)?,
                    r.get::<Option<String>>(2)?,
                    r.get::<bool>(3)?,
                ))
            },
        )
        .optional()?;
    match row {
        Some((run, state, _, true)) if state == "active" => Ok(Target::Active(run)),
        Some((_, _, Some(key), _)) if key == fingerprint(report)? => Ok(Target::Replay),
        Some(_) => Err(Fault::Conflict(
            "step is not active or report changed".into(),
        )),
        None => Ok(Target::Single),
    }
}

pub(in crate::store) fn finish(
    tx: &Transaction<'_>,
    run: &str,
    org: &str,
    report: &Report,
    grants: &ProjectGrants,
    now: i64,
) -> Result<()> {
    let (position, count, schema, values): (i64, i64, Option<String>, bool) = tx.query_row(
        "SELECT q.position,q.step_count,s.output_schema,q.value_sources IS NOT NULL FROM project_run_sequences q
         JOIN project_run_steps s ON s.run_id=q.run_id AND s.position=q.position
         WHERE q.run_id=?1 AND s.state='active'",
        params![run],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?,r.get(3)?)),
    )?;
    let mut status = report.status.as_str();
    let mut result = None;
    if status == "succeeded"
        && let Some(schema) = schema
    {
        let schema = serde_json::from_str(&schema)?;
        match &report.output {
            Some(output) if crate::step_output::accepts(&schema, output) => {
                result = Some(output.to_string());
            }
            _ => status = "failed",
        }
    }
    if tx.execute(
        "UPDATE project_run_steps SET state=?3,completion=?4,output_json=?5
                   WHERE run_id=?1 AND position=?2 AND state='active'",
        params![run, position, status, fingerprint(report)?, result],
    )? != 1
    {
        return Err(Fault::Internal);
    }
    if status != report.status {
        return fail_resolution(tx, org, run, now, "step output did not match schema");
    }
    if status != "succeeded" {
        return skip_pending(tx, run);
    }
    if position + 1 == count && !values {
        return Ok(());
    }
    advance(tx, run, org, grants, now, position + 1)
}

// Admission and completion use the same transaction as the skip decisions.
// No waiting job can acquire a lease between evaluation and activation.
fn advance(
    tx: &Transaction<'_>,
    run: &str,
    org: &str,
    grants: &ProjectGrants,
    now: i64,
    start: i64,
) -> Result<()> {
    let (count, deadline, frozen, request, definitions) = tx.query_row(
        "SELECT q.step_count,q.deadline_ms,q.resolved_inputs,
                CASE WHEN q.resolved_inputs IS NOT NULL THEN e.request END,q.value_sources
         FROM project_run_sequences q JOIN runs r ON r.id=q.run_id
         JOIN receipts e ON e.id=r.receipt AND e.org=r.org
         WHERE q.run_id=?1 AND r.org=?2",
        params![run, org],
        |r| {
            Ok((
                r.get::<i64>(0)?,
                r.get::<i64>(1)?,
                r.get::<Option<String>>(2)?,
                r.get::<Option<String>>(3)?,
                r.get::<Option<String>>(4)?,
            ))
        },
    )?;
    if !(1..=16).contains(&count) || !(0..=count).contains(&start) {
        return Err(Fault::Internal);
    }
    let definitions: BTreeMap<String, String> = definitions
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default();
    let inputs: Option<BTreeMap<&str, Value>> =
        frozen.as_deref().map(serde_json::from_str).transpose()?;
    let event: Option<Event> = request.as_deref().map(serde_json::from_str).transpose()?;
    let outputs = prior_outputs(tx, run, start)?;
    for position in start..count {
        let next = tx
            .query_row(
                "SELECT worker,binding,spec,deferred_prompt,condition_source FROM project_run_steps
            WHERE run_id=?1 AND position=?2 AND state='waiting'",
                params![run, position],
                |r| {
                    Ok((
                        r.get::<String>(0)?,
                        r.get::<String>(1)?,
                        r.get::<String>(2)?,
                        r.get::<Option<String>>(3)?,
                        r.get::<Option<String>>(4)?,
                    ))
                },
            )
            .optional()?;
        let (worker, raw, spec, deferred, condition) = next.ok_or(Fault::Internal)?;
        if let Some(source) = condition {
            let inputs = inputs.as_ref().ok_or(Fault::Internal)?;
            let event = event.as_ref().ok_or(Fault::Internal)?;
            match model::condition::evaluate_with_values(
                &source,
                inputs,
                event,
                &outputs,
                &definitions,
            ) {
                Ok(true) => {}
                Ok(false) => {
                    transition(tx, run, position, "skipped")?;
                    continue;
                }
                Err(_) => {
                    transition(tx, run, position, "failed")?;
                    return fail_resolution(
                        tx,
                        org,
                        run,
                        now,
                        "step condition could not be resolved",
                    );
                }
            }
        }
        let template: Binding = serde_json::from_str(&raw)?;
        let mut step = match serde_json::from_str::<StoredSpec>(&spec)? {
            StoredSpec::Fixed(spec) => Selected {
                worker,
                binding: template,
                spec,
            },
            StoredSpec::Routed { routing, mut spec } => {
                if !routing
                    .depends_on_outputs_with_values(&definitions)
                    .map_err(|_| Fault::Internal)?
                {
                    return Err(Fault::Internal);
                }
                let Some((env, agent)) = routing.resolve_with_values(
                    inputs.as_ref().ok_or(Fault::Internal)?,
                    &outputs,
                    &definitions,
                ) else {
                    transition(tx, run, position, "failed")?;
                    return fail_resolution(tx, org, run, now, "step route could not be resolved");
                };
                let binding = template.routed(&routing, env, agent)?;
                let worker: String = tx.query_row(
                    "SELECT c.worker FROM project_step_candidates c JOIN project_run_steps s
                     ON s.job_id=c.job_id WHERE s.run_id=?1 AND s.position=?2
                     AND c.environment=?3 AND c.workspace=?4",
                    params![run, position, env, binding.workspace],
                    |r| r.get(0),
                )?;
                spec.target = model::Target::Workspace {
                    workspace: binding.workspace.clone(),
                };
                spec.agent = model::RunAgent::Static(routing.agents[agent].clone());
                Selected {
                    worker,
                    binding,
                    spec,
                }
            }
        };
        let binding = &step.binding;
        let allowed:Option<String>=tx.query_row(
        "SELECT workspaces FROM workers WHERE org=?1 AND id=?2 AND name=?3 AND revoked_ms IS NULL",
        params![org,step.worker,binding.daemon],|r|r.get(0)).optional()?;
        if !binding.permits(grants, org)
            || !allowed
                .map(|raw| serde_json::from_str::<BTreeSet<String>>(&raw))
                .transpose()?
                .is_some_and(|ids| ids.contains(&binding.workspace))
        {
            return interrupt_project(tx, org, run, now);
        }
        if step.spec.target.workspace() != Some(binding.workspace.as_str())
            || step
                .spec
                .agent
                .static_agent()
                .is_none_or(|agent| agent.provider != binding.provider)
        {
            return Err(Fault::Internal);
        }
        if let Some(raw) = deferred {
            let template: model::StepPrompt = serde_json::from_str(&raw)?;
            let rendered = if template.has_expressions() || !template.names().is_empty() {
                template.render_with_context(
                    inputs.as_ref().ok_or(Fault::Internal)?,
                    event.as_ref().ok_or(Fault::Internal)?,
                    &outputs,
                    &definitions,
                )
            } else {
                // Older output-only sequences did not persist typed inputs.
                template.render(&outputs)
            };
            let Some(prompt) = resolve_prompt(tx, run, template.static_bytes(), rendered)? else {
                transition(tx, run, position, "failed")?;
                return fail_resolution(tx, org, run, now, "step prompt could not be resolved");
            };
            step.spec.prompt = prompt;
        }
        if step.spec.prompt.trim().is_empty() {
            return Err(Fault::Internal);
        }
        let until = step.until(now, deadline)?;
        // Persist the finished receipt, retire its lease and make only its successor
        // eligible in this transaction. Never carry a local session into the next step.
        tx.execute(
            "UPDATE project_run_sequences SET position=?2 WHERE run_id=?1",
            params![run, position],
        )?;
        transition(tx, run, position, "active")?;
        tx.execute(
            "UPDATE project_run_steps SET worker=?3,workspace=?4,binding=?5,spec=?6
                    WHERE run_id=?1 AND position=?2",
            params![
                run,
                position,
                step.worker,
                binding.workspace,
                serde_json::to_string(binding)?,
                serde_json::to_string(&step.spec)?
            ],
        )?;
        tx.execute(
            "UPDATE runs SET worker=?2,workspace=?3,agent=?4,prompt=?5,state='queued',
                deadline_ms=?6,status_changed_ms=?7,attempts=0,details=NULL,lease_verifier=NULL,
                lease_until_ms=NULL,local_agent_id=NULL,resume_agent_id=NULL,session_available=FALSE
                WHERE id=?1",
            params![
                run,
                step.worker,
                binding.workspace,
                serde_json::to_string(&step.spec.agent)?,
                step.spec.prompt,
                until,
                now
            ],
        )?;
        idle::register(tx, run, &step.spec)?;
        return audit(tx, org, "project_step_advanced", run, now);
    }
    // Final values are an obligation even if no step consumed them.
    if !definitions.is_empty() {
        let Ok(values) = model::condition::project(
            definitions.keys().map(String::as_str),
            inputs.as_ref().ok_or(Fault::Internal)?,
            event.as_ref().ok_or(Fault::Internal)?,
            &outputs,
            &definitions,
        ) else {
            return fail_resolution(
                tx,
                org,
                run,
                now,
                "final workflow values could not be resolved",
            );
        };
        tx.execute(
            "UPDATE project_run_sequences SET final_values=?2 WHERE run_id=?1",
            params![run, serde_json::to_string(&values)?],
        )?;
        audit(tx, org, "project_values_composed", run, now)?;
    }
    if start == count {
        return Ok(());
    }
    // A workflow can succeed without executing any of its candidate jobs.
    tx.execute(
        "UPDATE runs SET state='succeeded',status_changed_ms=?2 WHERE id=?1",
        params![run, now],
    )?;
    audit(tx, org, "project_steps_skipped", run, now)
}

fn transition(tx: &Transaction<'_>, run: &str, position: i64, status: &str) -> Result<()> {
    if tx.execute(
        "UPDATE project_run_steps SET state=?3
         WHERE run_id=?1 AND position=?2 AND state='waiting'",
        params![run, position, status],
    )? != 1
    {
        return Err(Fault::Internal);
    }
    Ok(())
}

fn prior_outputs(tx: &Transaction<'_>, run: &str, start: i64) -> Result<BTreeMap<String, Value>> {
    let rows = tx.query(
        "SELECT step_name,output_json FROM project_run_steps
         WHERE run_id=?1 AND position<?2 AND state='succeeded' AND output_schema IS NOT NULL",
        params![run, start],
        |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?)),
    )?;
    let mut outputs = BTreeMap::new();
    for (name, json) in rows {
        outputs.insert(name, serde_json::from_str(&json)?);
    }
    Ok(outputs)
}

fn resolve_prompt(
    tx: &Transaction<'_>,
    run: &str,
    literal_bytes: usize,
    rendered: std::result::Result<String, String>,
) -> Result<Option<String>> {
    let Ok(prompt) = rendered else {
        return Ok(None);
    };
    if prompt.trim().is_empty() || prompt.contains('\0') {
        return Ok(None);
    }
    // Literal bytes were charged at admission. Only new substitutions count here.
    let extra = (prompt.len() - literal_bytes) as i64;
    if tx.execute(
        "UPDATE project_run_sequences SET prompt_bytes=prompt_bytes+?2
         WHERE run_id=?1 AND prompt_bytes+?2<=524288",
        params![run, extra],
    )? != 1
    {
        return Ok(None);
    }
    Ok(Some(prompt))
}

fn fail_resolution(
    tx: &Transaction<'_>,
    org: &str,
    run: &str,
    now: i64,
    reason: &'static str,
) -> Result<()> {
    tx.execute(
        "UPDATE runs SET state='failed',details=?2,session_available=FALSE WHERE id=?1",
        params![run, reason],
    )?;
    skip_pending(tx, run)?;
    audit(tx, org, "project_step_resolution_failed", run, now)
}

pub(in crate::store) fn skip_pending(conn: &Connection, run: &str) -> Result<()> {
    conn.execute(
        "UPDATE project_run_steps SET state='skipped' WHERE run_id=?1 AND state='waiting'",
        params![run],
    )?;
    Ok(())
}

// The scheduler uses the earlier deadline for the active job. If the whole
// workflow is still within budget, a step timeout is a workflow failure.
pub(in crate::store) fn expire_steps(conn: &Connection, now: i64) -> Result<bool> {
    let changed = conn.execute(
        "UPDATE runs SET state='failed',status_changed_ms=?1,details='step deadline reached'
         WHERE state IN ('queued','leased','running')
           AND (deadline_ms<=?1 OR id IN (SELECT run_id FROM run_idle WHERE idle_until_ms<=?1))
           AND id IN (SELECT run_id FROM project_run_sequences WHERE deadline_ms>?1)",
        params![now],
    )?;
    Ok(changed > 0)
}

pub(in crate::store) fn close_stopped(conn: &Connection) -> Result<()> {
    conn.execute(
        "UPDATE project_run_steps SET state=CASE WHEN state='waiting' THEN 'skipped'
          WHEN EXISTS(SELECT 1 FROM runs r WHERE r.id=project_run_steps.run_id AND r.state='interrupted')
          THEN 'interrupted' ELSE 'timed_out' END
         WHERE state IN ('active','waiting') AND EXISTS(
             SELECT 1 FROM runs r WHERE r.id=project_run_steps.run_id
               AND r.state IN ('failed','timed_out','interrupted'))",[])?;
    Ok(())
}
