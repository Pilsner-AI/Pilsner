//! Validate and install a bounded, project-backed Hub bundle subset.
use super::{AppState, background, bearer, public_validate as common};
use crate::store::PublicScope;
use crate::{
    model::{Agent, MAX_PROMPT_BYTES, runtime_ms, valid_slug},
    project_grants::{MAX_ENVIRONMENTS, Project, ProjectGrants, bounded_aliases, valid_cwd},
    store::{
        Fault,
        projects::{Bundle as ProjectBundle, Install},
    },
};
use axum::{
    Extension, Json,
    body::{Body, to_bytes},
    extract::State,
    http::{Request, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const DEFAULT_RUNTIME: &str = "2h";
const MAX_REQUEST: usize = 256 * 1024;
const MAX_FILE: usize = 128 * 1024;
const MAX_WORKFLOWS: usize = 32;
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
struct Workflow {
    name: String,
    on: String,
    max_runtime: Option<String>,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    id: String,
    environment: String,
    agent: String,
    max_runtime: Option<String>,
    idle_timeout: Option<String>,
    prompt: String,
}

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
    if let Err(error) = check_grants(&hub, &workflows, project) {
        return invalid(id, "invalid_configuration", error);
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
    let step = &workflow.steps[0];
    let grant = &project.environments[&step.environment];
    let workspace = grant.workspace_id.clone().ok_or_else(|| {
        issue(
            json!(["steps", 0, "environment"]),
            "The operator must set workspaceId in the grant for this environment.",
        )
    })?;
    Ok(Install {
        trigger: workflow.name.clone(),
        environment: step.environment.clone(),
        daemon: grant.daemon.clone(),
        workspace,
        cwd: grant.cwd.clone(),
        agent: hub.agents[&step.agent].clone(),
        prompt: step.prompt.clone(),
        max_runtime: step
            .max_runtime
            .as_ref()
            .or(workflow.max_runtime.as_ref())
            .map_or_else(|| DEFAULT_RUNTIME.to_owned(), Clone::clone),
        idle_timeout: step.idle_timeout.clone(),
    })
}

fn compile(bundle: &Bundle) -> Result<(Hub, Vec<Workflow>), Issue> {
    if !(2..=MAX_WORKFLOWS + 1).contains(&bundle.files.len())
        || bundle
            .files
            .iter()
            .any(|f| f.content.is_empty() || f.content.len() > MAX_FILE)
    {
        return Err(issue(
            json!(["files"]),
            "Provide a Hub file and 1 to 32 workflows, each up to 128 KiB.",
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
    if files.keys().any(|path| {
        !path
            .strip_prefix(FLOW_DIR)
            .and_then(|name| name.strip_suffix(".yml"))
            .is_some_and(valid_slug)
    }) {
        return Err(issue(
            json!(["files"]),
            "Use direct .paseo/workflows/<slug>.yml workflow files.",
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
    let mut workflows = Vec::with_capacity(files.len());
    let mut names = BTreeSet::new();
    for file in files.into_values() {
        let workflow = compile_workflow(file)?;
        if !names.insert(workflow.name.clone()) {
            return Err(issue(
                json!(["files", file.path]),
                "Workflow names must be unique.",
            ));
        }
        workflows.push(workflow);
    }
    workflows.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok((hub, workflows))
}

fn compile_workflow(flow_file: &File) -> Result<Workflow, Issue> {
    let workflow: Workflow = parse_yaml(
        flow_file,
        "Only one manual workflow step with a plain prompt is supported.",
    )?;
    if workflow.on != "manual.run" || !valid_slug(&workflow.name) || workflow.steps.len() != 1 {
        return Err(issue(
            json!(["files", flow_file.path]),
            "Use one manual.run workflow with exactly one step.",
        ));
    }
    let step = &workflow.steps[0];
    let limit = workflow.max_runtime.as_deref().map(runtime_ms).transpose();
    let step_runtime = step.max_runtime.as_deref().map(runtime_ms).transpose();
    let idle = step.idle_timeout.as_deref().map(runtime_ms).transpose();
    let durations_valid = match (limit, step_runtime, idle) {
        (Ok(limit), Ok(step), Ok(idle)) => {
            let limit = limit.unwrap_or(7_200_000);
            let step = step.unwrap_or(limit);
            step <= limit && idle.is_none_or(|idle| idle <= step)
        }
        _ => false,
    };
    if !valid_slug(&step.id)
        || !valid_slug(&step.agent)
        || !valid_slug(&step.environment)
        || step.prompt.trim().is_empty()
        || step.prompt.len() > MAX_PROMPT_BYTES
        || !durations_valid
    {
        return Err(issue(
            json!(["files", flow_file.path, "steps", 0]),
            "Invalid step, prompt, or runtime limits.",
        ));
    }
    Ok(workflow)
}

fn check_grants(hub: &Hub, workflows: &[Workflow], project: &Project) -> Result<(), Issue> {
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
    for workflow in workflows {
        check_workflow_grant(hub, workflow, project)?;
    }
    Ok(())
}

fn check_workflow_grant(hub: &Hub, workflow: &Workflow, project: &Project) -> Result<(), Issue> {
    let step = &workflow.steps[0];
    let agent = hub.agents.get(&step.agent);
    if !hub.environments.contains_key(&step.environment) || agent.is_none() {
        return Err(issue(
            json!(["steps", 0]),
            "The step must use a declared environment and agent.",
        ));
    }
    let allowed = &project.environments[&step.environment].providers;
    if agent.is_none_or(|agent| !allowed.contains(&agent.provider)) {
        return Err(issue(
            json!(["steps", 0, "agent"]),
            "The agent provider is not granted for this environment.",
        ));
    }
    Ok(())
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
