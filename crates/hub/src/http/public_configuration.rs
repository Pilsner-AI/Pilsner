//! Validate and install a bounded, project-backed Hub bundle subset.
use super::{AppState, background, bearer, public_validate as common};
use crate::store::PublicScope;
use crate::{
    model::{Agent, InputRule, runtime_ms, valid_slug, validate_step_prompt},
    project_grants::{MAX_ENVIRONMENTS, Project, ProjectGrants, bounded_aliases, valid_cwd},
    store::{
        Fault,
        projects::{
            Bundle as ProjectBundle, Install, Sequence, StepSpec,
            routing::{
                Destination, Routing, Selector, compile_pairs, compile_pairs_with_outputs,
                compile_pairs_with_values,
            },
        },
    },
};
use axum::{
    Extension, Json,
    body::{Body, to_bytes},
    extract::State,
    http::{Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use pilsner_hub_bundle::{MAX_PARTIALS, Prompt, valid_partial_path};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const DEFAULT_RUNTIME: &str = "2h";
const MAX_REQUEST: usize = 256 * 1024;
const MAX_FILE: usize = 128 * 1024;
const MAX_WORKFLOWS: usize = 32;
const MAX_STEPS: usize = 16;
const MAX_WORKFLOW_PROMPT_BYTES: usize = 512 * 1024;
const HUB_FILE: &str = ".paseo/hub.yml";
const FLOW_DIR: &str = ".paseo/workflows/";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Bundle {
    #[serde(default, deserialize_with = "optional_slug")]
    project_slug: Option<String>,
    files: Vec<File>,
}

fn optional_slug<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let s = String::deserialize(d)?;
    Ok(Some(s.trim().into()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    path: String,
    content: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hub {
    name: Option<String>,
    #[serde(deserialize_with = "bounded_aliases")]
    environments: BTreeMap<String, Environment>,
    #[serde(deserialize_with = "bounded_aliases")]
    agents: BTreeMap<String, Agent>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Environment {
    kind: String,
    daemon: String,
    cwd: String,
}

fn valid_agent(agent: &Agent) -> bool {
    let setting = |id: &str| {
        id.len() <= 128
            && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    valid_slug(&agent.provider)
        && agent.options.is_empty()
        && agent.mode.as_deref().is_none_or(setting)
        && agent.thinking_option_id.as_deref().is_none_or(setting)
        && agent.model.as_deref().is_none_or(|id| {
            id.len() <= 256
                && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_./:@+".contains(&b))
                && id.split('/').all(|part| !matches!(part, "" | "." | ".."))
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Workflow<S = Step<String, Selector>> {
    name: String,
    on: String,
    #[serde(default, deserialize_with = "workflow_inputs")]
    inputs: BTreeMap<String, InputRule>,
    #[serde(default, deserialize_with = "workflow_values")]
    values: BTreeMap<String, String>,
    max_runtime: Option<String>,
    steps: Vec<S>,
}

fn workflow_values<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    crate::project_grants::bounded_names::<D, serde_yaml::Value, 64>(input)?
        .into_iter()
        .map(|(name, raw)| match raw {
            serde_yaml::Value::String(source) if valid_slug(&name) => Ok((name, source)),
            _ => Err(serde::de::Error::custom(
                "Expected a named workflow expression.",
            )),
        })
        .collect()
}

fn workflow_inputs<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<BTreeMap<String, InputRule>, D::Error> {
    use serde::de::Error;
    let rules = crate::project_grants::bounded_names::<D, serde_yaml::Value, 128>(input)?;
    rules
        .into_iter()
        .map(|(name, raw)| {
            // Authored fields may be omitted. Explicit null must not disable a constraint.
            if !raw.is_mapping()
                || ["choices", "default"]
                    .iter()
                    .any(|key| raw.get(*key).is_some_and(serde_yaml::Value::is_null))
            {
                return Err(D::Error::custom("Invalid workflow input rule."));
            }
            let rule: InputRule = serde_yaml::from_value(raw).map_err(D::Error::custom)?;
            Ok((name, rule))
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step<P, S> {
    id: String,
    #[serde(rename = "if", default, deserialize_with = "condition_source")]
    condition: Option<String>,
    environment: S,
    agent: S,
    max_runtime: Option<String>,
    idle_timeout: Option<String>,
    prompt: P,
    #[serde(default, deserialize_with = "declared_output")]
    output: Option<DeclaredOutput>,
}

fn condition_source<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<String>, D::Error> {
    match serde_yaml::Value::deserialize(input)? {
        serde_yaml::Value::String(source) => Ok(Some(source)),
        _ => Err(serde::de::Error::custom("Expected a workflow expression.")),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeclaredOutput {
    schema: Value,
}

fn declared_output<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<DeclaredOutput>, D::Error> {
    DeclaredOutput::deserialize(input).map(Some)
}

#[derive(Debug)]
struct Issue {
    path: Value,
    message: &'static str,
}

fn issue(path: Value, message: &'static str) -> Issue {
    Issue { path, message }
}

fn parse_yaml<T: DeserializeOwned>(file: &File, message: &'static str) -> Result<T, Issue> {
    serde_yaml::from_str(&file.content).map_err(|_| issue(json!(["files", file.path]), message))
}

pub(super) async fn projects(
    State(state): State<AppState>,
    Extension(grants): Extension<ProjectGrants>,
    request: Request<Body>,
) -> Response {
    if request.method() != axum::http::Method::GET {
        return common::list_method_not_allowed(request.headers().clone()).await;
    }
    let id = common::correlation(request.headers());
    let key = match bearer(request.headers()) {
        Ok(key) => key.to_owned(),
        Err(fault) => {
            return common::authorization_problem_for(id, fault, PublicScope::Projects.name());
        }
    };
    match background(move || state.store.public_org(&key, PublicScope::Projects)).await {
        Ok(org) => common::correlated(
            id,
            Json(json!({"projects":grants.summaries(&org)})).into_response(),
        ),
        Err(fault) => common::authorization_problem_for(id, fault, PublicScope::Projects.name()),
    }
}

pub(super) async fn validate(
    State(state): State<AppState>,
    Extension(grants): Extension<ProjectGrants>,
    request: Request<Body>,
) -> Response {
    configure(state, grants, request, false).await
}

pub(super) async fn install(
    State(state): State<AppState>,
    Extension(grants): Extension<ProjectGrants>,
    request: Request<Body>,
) -> Response {
    configure(state, grants, request, true).await
}

async fn configure(
    state: AppState,
    grants: ProjectGrants,
    request: Request<Body>,
    install: bool,
) -> Response {
    let scope = PublicScope::configuration(install);
    let (parts, body) = request.into_parts();
    let id = common::correlation(&parts.headers);
    let key = match bearer(&parts.headers) {
        Ok(key) => key.to_owned(),
        Err(fault) => return common::authorization_problem_for(id, fault, scope.name()),
    };
    let store = state.store.clone();
    let auth = key.clone();
    let org = match background(move || store.public_org(&auth, scope)).await {
        Ok(org) => org,
        Err(fault) => return common::authorization_problem_for(id, fault, scope.name()),
    };
    if grants.is_empty() {
        return common::problem(
            id,
            StatusCode::SERVICE_UNAVAILABLE,
            "project_grants_unavailable",
            "Project configuration unavailable",
            "No project grants are configured.",
            None,
        );
    }
    if !parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
    {
        return common::invalid_json(id);
    }
    let Ok(body) = to_bytes(body, MAX_REQUEST).await else {
        return common::problem(
            id,
            StatusCode::PAYLOAD_TOO_LARGE,
            "invalid_request",
            "Request too large",
            "The JSON request is limited to 256 KiB.",
            None,
        );
    };
    if serde_json::from_slice::<Value>(&body).is_err() {
        return common::invalid_json(id);
    }
    let Ok(bundle) = serde_json::from_slice::<Bundle>(&body) else {
        return common::invalid_request(
            id,
            json!([]),
            "Provide only projectSlug (optional) and files.",
        );
    };
    if bundle
        .project_slug
        .as_deref()
        .is_some_and(|slug| !valid_slug(slug))
    {
        return common::invalid_request(
            id,
            json!(["projectSlug"]),
            "Use a lowercase project slug.",
        );
    }
    if bundle
        .project_slug
        .as_deref()
        .is_some_and(|slug| grants.get(&org, slug).is_none())
    {
        return not_found(id);
    }
    let (hub, workflows) = match compile(&bundle) {
        Ok(config) => config,
        Err(error) => {
            let code = if install {
                "invalid_configuration_bundle"
            } else {
                "invalid_bundle"
            };
            return invalid(id, code, error);
        }
    };
    let Some(slug) = bundle.project_slug.as_deref().or(hub.name.as_deref()) else {
        return common::invalid_request(
            id,
            json!(["projectSlug"]),
            "Identify a configured project.",
        );
    };
    let Some(project) = grants.get(&org, slug) else {
        return not_found(id);
    };
    if let Err(error) = check_environment_grants(&hub, project) {
        return invalid(id, "invalid_configuration", error);
    }
    let strict = {
        let mut headers = parts
            .headers
            .get_all("x-pilsner-validate-launch-contract")
            .iter();
        match (headers.next(), headers.next()) {
            (None, None) => false,
            (Some(value), None) if value == "1" => true,
            _ => {
                return common::invalid_request(
                    id,
                    json!([]),
                    "Invalid launch contract validation header.",
                );
            }
        }
    };
    let mut routes = Vec::new();
    for workflow in &workflows {
        for (index, step) in workflow.steps.iter().enumerate() {
            match step_routing(&hub, workflow, project, false, index, step) {
                Ok(route) => routes.push((index, route)),
                Err(error) => return invalid(id, "invalid_configuration", error),
            }
        }
    }
    let store = state.store.clone();
    let tenant = org.clone();
    match background(move || {
        store.check_launch_routes(&tenant, &routes, strict, crate::store::now_ms())
    })
    .await
    {
        Ok(Some((index, message))) => {
            return invalid(
                id,
                "unsupported_agent_launch",
                issue(json!(["steps", index, "agent"]), message),
            );
        }
        Ok(None) => (),
        Err(_) => {
            return common::problem(
                id,
                StatusCode::SERVICE_UNAVAILABLE,
                "infrastructure_unavailable",
                "Service unavailable",
                "Hub could not verify worker launch settings.",
                None,
            );
        }
    }
    if !install {
        return common::correlated(
            id,
            Json(json!({"projectSlug":slug,"valid":true})).into_response(),
        );
    }
    let compiled = match install_bundle(&bundle, slug, &hub, &workflows, project) {
        Ok(compiled) => compiled,
        Err(error) => return invalid(id, "invalid_configuration", error),
    };
    match background(move || state.store.install_project(&org, &key, compiled)).await {
        Ok(installed) => {
            common::correlated(id, (StatusCode::CREATED, Json(installed)).into_response())
        }
        Err(fault @ (Fault::Unauthorized | Fault::Forbidden)) => {
            common::authorization_problem_for(id, fault, scope.name())
        }
        Err(Fault::NotFound) => not_found(id),
        Err(Fault::Invalid(_)) => invalid(
            id,
            "invalid_configuration",
            issue(json!([]), "The configuration could not be installed."),
        ),
        Err(Fault::Conflict(_)) => common::problem(
            id,
            StatusCode::CONFLICT,
            "configuration_conflict",
            "Configuration conflict",
            "The project configuration conflicts with an existing installation.",
            None,
        ),
        Err(_) => common::problem(
            id,
            StatusCode::SERVICE_UNAVAILABLE,
            "infrastructure_unavailable",
            "Service unavailable",
            "The operation could not reach durable storage. Retry the request later.",
            None,
        ),
    }
}

fn install_bundle(
    bundle: &Bundle,
    slug: &str,
    hub: &Hub,
    workflows: &[Workflow],
    project: &Project,
) -> Result<ProjectBundle, Issue> {
    let authored = serde_json::to_string(
        &bundle
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.content.as_str()))
            .collect::<BTreeMap<_, _>>(),
    )
    .map_err(|_| issue(json!(["files"]), "The bundle could not be encoded."))?;
    let workflows = workflows
        .iter()
        .map(|workflow| install_spec(hub, workflow, project))
        .collect::<Result<_, _>>()?;
    Ok(ProjectBundle {
        project: slug.to_owned(),
        authored,
        workflows,
    })
}

fn install_spec(hub: &Hub, workflow: &Workflow, project: &Project) -> Result<Install, Issue> {
    let max_runtime = workflow.max_runtime.as_deref().unwrap_or(DEFAULT_RUNTIME);
    let mut steps = workflow.steps.iter().enumerate();
    let spec = |(index, step): (usize, &Step<String, Selector>)| {
        Ok::<_, Issue>(StepSpec {
            id: step.id.clone(),
            condition: step.condition.clone(),
            routing: step_routing(hub, workflow, project, true, index, step)?,
            prompt: step.prompt.clone(),
            max_runtime: step
                .max_runtime
                .as_deref()
                .unwrap_or(max_runtime)
                .to_owned(),
            idle_timeout: step.idle_timeout.clone(),
            output_schema: step.output.as_ref().map(|output| output.schema.clone()),
        })
    };
    let first = spec(steps.next().expect("compiler requires at least one step"))?;
    let sequence = if workflow.steps.len() == 1
        && !first.routing.computed()
        && !crate::model::requires_sequence(&first.prompt)
        && workflow.values.is_empty()
        && first.output_schema.is_none()
        && first.condition.is_none()
    {
        None
    } else {
        let steps = std::iter::once(Ok(StepSpec {
            id: first.id.clone(),
            condition: first.condition.clone(),
            routing: first.routing.clone(),
            prompt: first.prompt.clone(),
            max_runtime: first.max_runtime.clone(),
            idle_timeout: first.idle_timeout.clone(),
            output_schema: first.output_schema.clone(),
        }))
        .chain(steps.map(spec))
        .collect::<Result<_, _>>()?;
        Some(Sequence {
            values: workflow.values.clone(),
            max_runtime: max_runtime.to_owned(),
            steps,
        })
    };
    Ok(Install {
        trigger: workflow.name.clone(),
        inputs: workflow.inputs.clone(),
        routing: first.routing,
        prompt: first.prompt,
        max_runtime: first.max_runtime,
        idle_timeout: first.idle_timeout,
        sequence,
    })
}

fn compile(bundle: &Bundle) -> Result<(Hub, Vec<Workflow>), Issue> {
    if !(2..=1 + MAX_WORKFLOWS + MAX_PARTIALS).contains(&bundle.files.len())
        || bundle
            .files
            .iter()
            .any(|f| f.content.is_empty() || f.content.len() > MAX_FILE)
    {
        return Err(issue(
            json!(["files"]),
            "Provide a Hub file, 1 to 32 workflows, and their referenced partials, each up to 128 KiB.",
        ));
    }
    let mut files = BTreeMap::new();
    for file in &bundle.files {
        if files.insert(file.path.as_str(), file).is_some() {
            return Err(issue(json!(["files"]), "Bundle paths must be unique."));
        }
    }
    let Some(hub_file) = files.remove(HUB_FILE) else {
        return Err(issue(json!(["files"]), "Provide .paseo/hub.yml."));
    };
    let mut partials = BTreeMap::new();
    let mut workflow_files = Vec::new();
    for (path, file) in files {
        let Some(relative) = path.strip_prefix(FLOW_DIR) else {
            return Err(issue(json!(["files"]), "Unexpected bundle path."));
        };
        if relative.starts_with("partials/") && valid_partial_path(relative) {
            partials.insert(relative.to_owned(), file.content.as_str());
        } else if relative.strip_suffix(".yml").is_some_and(valid_slug) {
            workflow_files.push(file);
        } else {
            return Err(issue(
                json!(["files"]),
                "Provide direct workflow files and valid partial paths only.",
            ));
        }
    }
    if !(1..=MAX_WORKFLOWS).contains(&workflow_files.len()) || partials.len() > MAX_PARTIALS {
        return Err(issue(
            json!(["files"]),
            "Provide 1 to 32 workflows and at most 100 partials.",
        ));
    }
    let hub: Hub = parse_yaml(
        hub_file,
        "Only name, named daemon environments, and named provider agents are supported.",
    )?;
    if hub.name.as_deref().is_some_and(|name| !valid_slug(name))
        || !(1..=MAX_ENVIRONMENTS).contains(&hub.environments.len())
        || !(1..=MAX_ENVIRONMENTS).contains(&hub.agents.len())
        || hub.environments.iter().any(|(name, e)| {
            !valid_slug(name) || e.kind != "daemon" || !valid_slug(&e.daemon) || !valid_cwd(&e.cwd)
        })
        || hub
            .agents
            .iter()
            .any(|(name, a)| !valid_slug(name) || !valid_agent(a))
    {
        return Err(issue(
            json!(["files", HUB_FILE]),
            "Provide valid named agents and daemon environments with absolute workspace paths.",
        ));
    }
    let mut workflows = Vec::with_capacity(workflow_files.len());
    let mut used = BTreeSet::new();
    let mut names = BTreeSet::new();
    for file in workflow_files {
        let workflow = compile_workflow(file, &partials, &mut used)?;
        if !names.insert(workflow.name.clone()) {
            return Err(issue(
                json!(["files", file.path]),
                "Workflow names must be unique.",
            ));
        }
        workflows.push(workflow);
    }
    if partials.keys().any(|path| !used.contains(path)) {
        return Err(issue(
            json!(["files"]),
            "Every uploaded partial must be referenced.",
        ));
    }
    workflows.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok((hub, workflows))
}

fn compile_workflow(
    flow_file: &File,
    partials: &BTreeMap<String, &str>,
    used: &mut BTreeSet<String>,
) -> Result<Workflow, Issue> {
    let workflow: Workflow<serde_yaml::Value> =
        parse_yaml(flow_file, "Provide a manual workflow with ordered steps.")?;
    if workflow.on != "manual.run" || !valid_slug(&workflow.name) {
        return Err(issue(
            json!(["files", flow_file.path]),
            "Provide a named manual.run workflow.",
        ));
    }
    if !(1..=MAX_STEPS).contains(&workflow.steps.len()) {
        return Err(issue(
            json!(["files", flow_file.path, "steps"]),
            "Use 1 to 16 steps in a manual workflow.",
        ));
    }
    let limit =
        runtime_ms(workflow.max_runtime.as_deref().unwrap_or(DEFAULT_RUNTIME)).map_err(|_| {
            issue(
                json!(["files", flow_file.path, "max_runtime"]),
                "Invalid workflow runtime limit.",
            )
        })?;
    let mut ids = BTreeSet::new();
    let mut schemas = BTreeMap::new();
    let mut steps = Vec::with_capacity(workflow.steps.len());
    let mut prompt_bytes = 0;
    for (index, step) in workflow.steps.into_iter().enumerate() {
        let field = |name: &str, message| {
            issue(
                json!(["files", flow_file.path, "steps", index, name]),
                message,
            )
        };
        let Step {
            id,
            condition,
            environment,
            agent,
            max_runtime,
            idle_timeout,
            prompt,
            mut output,
        }: Step<Prompt, String> = serde_yaml::from_value(step).map_err(|_| {
            issue(
                json!(["files", flow_file.path, "steps", index]),
                "Use supported manual step fields and a string or prompt blocks.",
            )
        })?;
        if !valid_slug(&id) || !ids.insert(id.clone()) {
            return Err(field("id", "Each step needs a unique, valid ID."));
        }
        if let Some(source) = &condition {
            crate::model::condition::validate_with_values(
                source,
                &workflow.inputs,
                &schemas,
                &workflow.values,
            )
            .map_err(|message| field("if", message))?;
        }
        let prompt = prompt
            .resolve(partials, used)
            .map_err(|message| field("prompt", message))?;
        prompt_bytes += prompt.len();
        if prompt_bytes > MAX_WORKFLOW_PROMPT_BYTES {
            return Err(field(
                "prompt",
                "Expanded prompts in a workflow cannot exceed 512 KiB total.",
            ));
        }
        if prompt.trim().is_empty()
            || validate_step_prompt(&workflow.inputs, &prompt, &schemas, &workflow.values).is_err()
        {
            return Err(field("prompt", "Invalid step prompt or input reference."));
        }
        if let Some(output) = &mut output {
            // Keep the authored bundle for revision identity, but use one
            // resolved contract for selectors, prompts, claims and completion.
            output.schema = crate::step_output::normalize_schema(&output.schema)
                .map_err(|message| field("output", message))?;
            schemas.insert(id.clone(), output.schema.clone());
        }
        let step_runtime = max_runtime
            .as_deref()
            .map_or(Ok(limit), runtime_ms)
            .ok()
            .filter(|duration| *duration <= limit)
            .ok_or_else(|| {
                field(
                    "max_runtime",
                    "The step runtime must be valid and cannot exceed the workflow runtime.",
                )
            })?;
        if let Some(idle) = &idle_timeout
            && !runtime_ms(idle).is_ok_and(|duration| duration <= step_runtime)
        {
            return Err(field(
                "idle_timeout",
                "The idle timeout must be valid and cannot exceed the step runtime.",
            ));
        }
        let selector = |name: &str, source: &str| {
            Selector::parse(source).ok_or_else(|| {
                field(
                    name,
                    "Use a declared name or finite references to inputs or earlier outputs.",
                )
            })
        };
        steps.push(Step {
            id,
            condition,
            environment: selector("environment", &environment)?,
            agent: selector("agent", &agent)?,
            max_runtime,
            idle_timeout,
            prompt,
            output,
        });
    }
    crate::model::condition::validate_values(&workflow.values, &workflow.inputs, &schemas)
        .map_err(|message| issue(json!(["files", flow_file.path, "values"]), message))?;
    Ok(Workflow {
        name: workflow.name,
        on: workflow.on,
        inputs: workflow.inputs,
        values: workflow.values,
        max_runtime: workflow.max_runtime,
        steps,
    })
}

fn check_environment_grants(hub: &Hub, project: &Project) -> Result<(), Issue> {
    for (name, e) in &hub.environments {
        if project
            .environments
            .get(name)
            .is_none_or(|grant| grant.daemon != e.daemon || grant.cwd != e.cwd)
        {
            return Err(issue(
                json!(["environments"]),
                "An environment does not match a project grant.",
            ));
        }
    }
    Ok(())
}

fn step_routing(
    hub: &Hub,
    workflow: &Workflow,
    project: &Project,
    install: bool,
    index: usize,
    step: &Step<String, Selector>,
) -> Result<Routing, Issue> {
    let prior = step.environment.depends_on_outputs() || step.agent.depends_on_outputs();
    let computed = step.environment.computed() || step.agent.computed();
    let pairs = if prior || computed {
        let schemas = workflow.steps[..index]
            .iter()
            .filter_map(|step| Some((step.id.clone(), step.output.as_ref()?.schema.clone())))
            .collect();
        if computed {
            compile_pairs_with_values(
                &step.environment,
                &step.agent,
                &workflow.inputs,
                &schemas,
                &workflow.values,
            )
        } else {
            compile_pairs_with_outputs(&step.environment, &step.agent, &workflow.inputs, &schemas)
        }
    } else {
        compile_pairs(&step.environment, &step.agent, &workflow.inputs)
    }
    .map_err(|message| issue(json!(["steps", index]), message))?;
    let environment_names: BTreeSet<_> = pairs.iter().map(|(name, _)| name).collect();
    let agent_names: BTreeSet<_> = pairs.iter().map(|(_, name)| name).collect();
    let dynamic = step.environment.dynamic() || step.agent.dynamic();
    let mut routing = Routing {
        environment: step.environment.clone(),
        agent: step.agent.clone(),
        environments: BTreeMap::new(),
        agents: BTreeMap::new(),
        reachable: None,
    };
    for name in environment_names {
        if !hub.environments.contains_key(name) {
            return Err(issue(
                json!(["steps", index, "environment"]),
                "The step must select only declared environments.",
            ));
        }
        let grant = &project.environments[name];
        if (install || dynamic) && grant.workspace_id.is_none() {
            return Err(issue(
                json!(["steps", index, "environment"]),
                "The operator must set workspaceId in the grant for every selected environment.",
            ));
        }
        routing.environments.insert(
            name.clone(),
            Destination {
                daemon: grant.daemon.clone(),
                workspace: grant.workspace_id.clone().unwrap_or_default(),
                cwd: grant.cwd.clone(),
            },
        );
    }
    for name in agent_names {
        let agent = hub.agents.get(name).ok_or_else(|| {
            issue(
                json!(["steps", index, "agent"]),
                "The step must select only declared agents.",
            )
        })?;
        routing.agents.insert(name.clone(), agent.clone());
    }
    if pairs.iter().any(|(environment, agent)| {
        !project.environments[environment]
            .providers
            .contains(&routing.agents[agent].provider)
    }) {
        return Err(issue(
            json!(["steps", index, "agent"]),
            "An agent provider is not granted for an environment the step can select.",
        ));
    }
    if prior || computed || step.environment.composed() || step.agent.composed() {
        routing.reachable = Some(pairs);
    }
    Ok(routing)
}

fn not_found(id: axum::http::HeaderValue) -> Response {
    common::problem(
        id,
        StatusCode::NOT_FOUND,
        "project_not_found",
        "Project not found",
        "The project is not configured in this organization.",
        None,
    )
}

fn invalid(id: axum::http::HeaderValue, code: &str, error: Issue) -> Response {
    common::problem(
        id,
        StatusCode::UNPROCESSABLE_ENTITY,
        code,
        "Invalid configuration",
        "The bundle is invalid or uses unsupported configuration.",
        Some(json!([{"path":error.path,"message":error.message}])),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLOW: &str = ".paseo/workflows/check.yml";
    const HEADER: &str = "name: check\non: manual.run\nmax_runtime: 10m\nsteps:\n";
    const FIRST: &str = "  - id: review\n    environment: local\n    agent: reviewer\n    max_runtime: 1m\n    prompt: Review\n";
    const SECOND: &str = "  - id: publish\n    environment: remote\n    agent: publisher\n    idle_timeout: 15s\n    prompt: [{text: Publish}, {include: partials/shared.md}]\n";

    fn compile_steps(steps: &str, partial: &str) -> Result<Workflow, Issue> {
        compile_workflow(
            &File {
                path: FLOW.into(),
                content: format!("{HEADER}{steps}"),
            },
            &BTreeMap::from([("partials/shared.md".into(), partial)]),
            &mut BTreeSet::new(),
        )
    }

    fn bindings() -> (Hub, Project) {
        let hub = serde_yaml::from_str(concat!(
            "environments:\n",
            "  local: {kind: daemon, daemon: first, cwd: /fixture/one}\n",
            "  remote: {kind: daemon, daemon: second, cwd: /fixture/two}\n",
            "agents:\n",
            "  reviewer: {provider: codex}\n",
            "  publisher: {provider: claude}\n",
        ))
        .unwrap();
        let project = serde_json::from_value(json!({
            "organization": "fixture",
            "projectSlug": "fixture",
            "environments": {
                "local": {"daemon":"first","cwd":"/fixture/one","workspaceId":"ws_one","providers":["codex"]},
                "remote": {"daemon":"second","cwd":"/fixture/two","workspaceId":"ws_two","providers":["claude"]},
            }
        }))
        .unwrap();
        (hub, project)
    }

    #[test]
    fn installs_ordered_steps_with_separate_bindings_and_their_limits() {
        let (hub, project) = bindings();
        let workflow = compile_steps(&[FIRST, SECOND].concat(), "Fixture detail").unwrap();
        let install = install_spec(&hub, &workflow, &project).unwrap();
        assert_eq!(install.prompt, "Review");
        assert_eq!(install.max_runtime, "1m");
        assert_eq!(install.routing.environments["local"].daemon, "first");
        let sequence = install.sequence.unwrap();
        assert_eq!(sequence.max_runtime, "10m");
        assert_eq!(sequence.steps.len(), 2);
        assert_eq!(sequence.steps[0].id, "review");
        let second = &sequence.steps[1];
        assert_eq!(second.id, "publish");
        assert_eq!(second.prompt, "Publish\nFixture detail");
        assert_eq!(second.max_runtime, "10m");
        assert_eq!(second.idle_timeout.as_deref(), Some("15s"));
        assert_eq!(second.routing.environments["remote"].workspace, "ws_two");
        assert_eq!(second.routing.agents["publisher"].provider, "claude");

        let single = install_spec(&hub, &compile_steps(FIRST, "").unwrap(), &project).unwrap();
        assert!(single.sequence.is_none());
        assert_eq!(single.max_runtime, "1m");
    }

    #[test]
    fn rejects_invalid_later_steps_at_their_index() {
        for (second, path) in [
            (
                SECOND.replace("id: publish", "id: review"),
                json!(["files", FLOW, "steps", 1, "id"]),
            ),
            (
                format!("{SECOND}    output: {{schema: {{type: object}}}}\n"),
                json!(["files", FLOW, "steps", 1, "output"]),
            ),
            (
                format!("{SECOND}    unsupported: true\n"),
                json!(["files", FLOW, "steps", 1]),
            ),
            (
                SECOND.replace("Publish", "'${{ steps.review.outputs.result }}'"),
                json!(["files", FLOW, "steps", 1, "prompt"]),
            ),
            (
                SECOND.replace("15s", "11m"),
                json!(["files", FLOW, "steps", 1, "idle_timeout"]),
            ),
        ] {
            let error = compile_steps(&[FIRST, &second].concat(), "Synthetic partial")
                .err()
                .unwrap();
            assert_eq!(error.path, path);
        }
        let (hub, project) = bindings();
        let second = SECOND.replace("agent: publisher", "agent: reviewer");
        let workflow = compile_steps(&[FIRST, &second].concat(), "Synthetic partial").unwrap();
        let error = install_spec(&hub, &workflow, &project).err().unwrap();
        assert_eq!(error.path, json!(["steps", 1, "agent"]));
    }

    #[test]
    fn bounds_expanded_prompt_bytes_across_steps() {
        let steps = (0..=MAX_STEPS)
            .map(|index| {
                format!(
                    "  - id: step-{index}\n    environment: local\n    agent: reviewer\n    prompt: [{{include: partials/shared.md}}]\n"
                )
            })
            .collect::<Vec<_>>();
        let partial = "x".repeat(crate::model::MAX_PROMPT_BYTES);
        assert!(compile_steps(&steps[..8].concat(), &partial).is_ok());
        let error = compile_steps(&steps[..9].concat(), &partial).err().unwrap();
        assert_eq!(error.path, json!(["files", FLOW, "steps", 8, "prompt"]));
        assert!(compile_steps(&steps[..MAX_STEPS].concat(), "short").is_ok());
        let error = compile_steps(&steps.concat(), "short").err().unwrap();
        assert_eq!(error.path, json!(["files", FLOW, "steps"]));
    }
}
