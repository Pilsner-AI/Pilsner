use super::*;
use crate::access::Origin;
use crate::dispatch::Discovery;
mod agent_graph;
pub(super) mod agent_resume;
mod archive;
mod attention;
pub(super) mod background_work;
mod branches;
pub(super) mod browser_hosts;
mod capability_package_trust;
mod capability_worker;
mod checkout;
mod checkout_status;
pub(super) mod client_presence;
mod close_items;
pub(crate) mod creation;
mod daemon_settings;
mod daemon_update;
pub(super) mod directory;
mod directory_live;
pub(super) mod directory_sync;
mod directory_versions;
mod editors;
pub(crate) mod experiments;
mod file_stream;
mod finish;
pub(super) mod forge;
mod forge_write;
mod hello;
#[cfg(unix)]
pub(super) mod hub_execution;
#[cfg(unix)]
pub(super) mod hub_experiments;
#[cfg(unix)]
pub(super) mod hub_pickup;
mod hub_status;
#[cfg(unix)]
pub(super) mod hub_swarm;
mod labels;
mod legacy_worktrees;
mod lifecycle;
mod local_merge;
pub(super) mod managed;
pub(super) mod memory;
mod mobile_push;
mod onboarding;
mod paired_hosts;
pub(crate) mod workflow_attention;
pub(super) fn can_read_paired_hosts(host: &Host, principal: &crate::access::Principal) -> bool {
    paired_hosts::authorized(host, principal, true)
}
mod editor_tools;
pub(crate) mod paired_queue;
pub(crate) mod paired_read;
mod paired_workspace_membership;
pub(crate) mod paired_workspace_read;
pub(super) mod pairing;
mod password_management;
mod project_clone;
mod project_config;
mod project_folders;
mod project_icons;
mod project_identity;
mod project_suggestions;
mod provider_children;
mod provider_installation_wire;
mod provider_view;
mod questions;
mod queue;
mod repository_picker;
mod schedules;
mod script_wait;
pub(crate) mod socket;
mod stash;
mod subscriptions;
pub(crate) mod swarm;
pub(crate) mod swarm_agent;
mod timeline;
pub(crate) use timeline::TurnFooter;
mod tunnel_exposures;
use axum::extract::ws::Message;
use pilsner_catalog::compact::{self, Capabilities, Delivery, Scope};
use pilsner_storage::{Agent, Project, Workspace};
use pilsner_terminal_bridge::{Frame, TerminalBridge};
use provider_view::ProviderView;
use socket::WebSocket;
use std::collections::HashSet;
use subtle::ConstantTimeEq;

pub(super) fn session_frame(kind: &str, payload: Value) -> Value {
    json!({"type":"session","message":{"type":kind,"payload":payload}})
}
pub(super) async fn commit_project_deletion(
    h: &Host,
    actor: &access::Principal,
    id: &str,
    key: &str,
    graphical: bool,
) -> Result<()> {
    let scope = directory_sync::Scope::Projects;
    let mut index = scope.lock(h).await;
    let (id, key) = (id.to_owned(), key.to_owned());
    let policy = h.policy.clone();
    let actor = actor.clone();
    let events = h.events.clone();
    // The database job owns publication even if the caller disconnects.
    h.db.call(move |db| {
        project_delete::authorize(&actor, policy.as_ref(), &json!({"projectId":id}), graphical)?;
        if db.delete_empty_project(&key, &id)?
            && let Some(seq) = index.replace(&id, None)
        {
            let _ = events.send(json!({"projectRemoved":id,"seq":seq}));
        }
        Ok(())
    })
    .await
}

pub(super) async fn commit_project_retirement(
    h: &Host,
    actor: &access::Principal,
    id: &str,
    key: &str,
    plan: &pilsner_storage::ProjectRemovalPlan,
) -> Result<()> {
    let scope = directory_sync::Scope::Projects;
    let mut index = scope.lock(h).await;
    let (id, key, plan) = (id.to_owned(), key.to_owned(), plan.clone());
    let policy = h.policy.clone();
    let actor = actor.clone();
    let events = h.events.clone();
    let completion = h.completion.clone();
    h.db.call(move |db| {
        project_delete::authorize(&actor, policy.as_ref(), &json!({"projectId":id}), true)?;
        if db.project_removal_receipt(&key, &id, &plan)? {
            return Ok(());
        }
        let mut paths = std::collections::HashMap::new();
        for workspace in &plan.workspaces {
            let row = db.workspace(workspace)?;
            paths.insert(workspace.clone(), row.cwd);
        }
        let archived = db.retire_project(&key, &id, &plan, |workspace, agent| {
            let mut target = json!({"id":workspace,"workspaceId":workspace,
                "projectId":id,"cwd":paths.get(workspace)});
            let method = if let Some(agent) = agent {
                target["id"] = json!(agent);
                target["agentId"] = json!(agent);
                "agent.archive"
            } else {
                "workspace.archive"
            };
            actor.check(policy.as_ref(), method, &target)
        })?;
        for (workspace, agents) in archived {
            completion.archive_workspace(&workspace);
            let _ =
                events.send(json!({"workspaceChanged":workspace,"archiveChanged":"workspaces"}));
            for agent in agents {
                let _ = events.send(json!({"agentId":agent,"kind":"agent_archived"}));
            }
            let _ = events.send(json!({"workspaceChanged":workspace,"archiveChanged":"agents"}));
        }
        if let Some(seq) = index.replace(&id, None) {
            let _ = events.send(json!({"projectRemoved":id,"seq":seq}));
        }
        Ok(())
    })
    .await
}

const CATALOG_GET: &str = "get_providers_snapshot_request";
const CATALOG_REFRESH: &str = "refresh_providers_snapshot_request";

fn refresh_catalog_ack(id: &Value, admitted: bool) -> Value {
    session_frame(
        "refresh_providers_snapshot_response",
        json!({"requestId":id,"acknowledged":admitted}),
    )
}

fn catalog_error(method: &str, id: &Value, code: &str, message: &str) -> Value {
    session_frame(
        "rpc_error",
        json!({"requestId":id,"requestType":method,"code":code,"error":message}),
    )
}

fn unavailable_catalog(id: &Value) -> Value {
    catalog_error(
        CATALOG_GET,
        id,
        "provider_catalog_unavailable",
        "Provider catalog unavailable for this request.",
    )
}

fn catalog_frame(
    kind: &str,
    request: &Value,
    mut snapshot: pilsner_catalog::ProviderSnapshot,
    providers: ProviderView,
) -> Value {
    // A conditional request can only reuse the exact recipient's catalog.
    snapshot
        .entries
        .retain(|entry| providers.includes(&entry.provider));
    let scope = if request["cwd"].as_str().is_none_or(str::is_empty) {
        Scope::Global
    } else {
        Scope::Workspace
    };
    let delivery = if kind == "providers_snapshot_update" {
        Delivery::Update {
            subscription_id: None,
        }
    } else {
        Delivery::Get(request)
    };
    match compact::payload(&snapshot, providers.encoding, scope, delivery) {
        Ok(body) => session_frame(kind, body),
        Err(_) if kind == "get_providers_snapshot_response" => {
            unavailable_catalog(&request["requestId"])
        }
        Err(_) => protocol_error(&request["requestId"], "could not encode provider snapshot"),
    }
}
fn project(p: &Project) -> Value {
    let mut result = json!({"projectId":p.id,"projectDisplayName":p.name,"projectCustomName":p.custom_name,
        "projectCustomIconRevision":p.custom_icon_revision,
        "projectRootPath":p.root,"projectKind":p.kind,"projectKey":project_identity::key(p)});
    if let Some(revision) = &p.custom_icon_revision {
        result["projectIconRevision"] = json!(revision);
    }
    result
}
fn workspace(w: &Workspace, p: &Project) -> Value {
    let mut v = project(p);
    v.as_object_mut().unwrap().extend(json!({"id":w.id,"workspaceDirectory":w.cwd,"workspaceKind":w.kind,"name":w.name,"background":w.background,"activityAt":null,"status":"done","scripts":[],"gitRuntime":null,"githubRuntime":null,"agents":[]}).as_object().unwrap().clone());
    v
}
fn snapshot(a: &Agent, w: &Workspace) -> Value {
    let mut result = json!({"id":a.id,"cwd":w.cwd,"provider":a.provider,"workspaceId":a.workspace_id,"model":a.model,
       "title":a.title,"createdAt":a.created,"updatedAt":a.updated,"lastUserMessageAt":a.updated,"options":a.provider_options,
       "status":a.status,"background":a.background,"capabilities":{"supportsStreaming":true,
       "supportsRewindConversation":a.provider=="codex" && a.session_id.is_some(),
       "supportsSessionPersistence":true,"supportsDynamicModes":false,"supportsMcpServers":false,
       "supportsReasoningStream":true,"supportsToolInvocations":true},"currentModeId":a.mode_id,
       "thinkingOptionId":a.thinking_option_id,
       "availableModes":[],"pendingPermissions":[],"persistence":null,"labels":a.labels,"archivedAt":a.archived_at});
    if a.status == "initializing" && a.next_turn_pending {
        result["activeTurn"] = Value::Null;
        result["nextTurnPending"] = json!(true);
    }
    if let Some(usage) = &a.last_usage {
        result["lastUsage"] = usage.clone();
    }
    if let Some(reason) = &a.attention_reason {
        result["requiresAttention"] = json!(true);
        result["attentionReason"] = json!(reason);
        result["attentionTimestamp"] = json!(a.attention_timestamp);
    }
    result["metadata"] = json!(a.metadata);
    if let Some(labels) = result["labels"].as_object_mut() {
        labels.remove("paseo.parent-agent-id");
        labels.remove("paseo.parent-server-id");
        if let Some(parent) = &a.parent_id {
            labels.insert("paseo.parent-agent-id".into(), json!(parent));
        }
    }
    if let Some(parent) = &a.parent_id {
        result["parentAgentId"] = json!(parent);
    }
    result
}
pub(super) async fn automation_agent_snapshot(h: &Host, id: String) -> Result<Value> {
    timeline::snapshot_for(h, id).await
}

fn protocol_error(id: &Value, message: &str) -> Value {
    let mut payload = json!({"message":message,"error":message});
    if let Some(request_id) = id.as_str() {
        payload["requestId"] = json!(request_id);
    }
    session_frame("error", payload)
}

fn subscription_error(m: &Value, message: &str) -> Value {
    let Some(id) = m["requestId"].as_str() else {
        return session_frame("status", json!({"status":"error","message":message}));
    };
    session_frame(
        "rpc_error",
        json!({"requestId":id,"requestType":m["type"],"code":"unknown_schema","error":message}),
    )
}

async fn reload_reply(h: &Host, principal: &access::Principal, m: &Value) -> Value {
    let id = &m["requestId"];
    let rejected = |code: &str, message: &str| {
        session_frame(
            "rpc_error",
            json!({"requestId":id, "requestType":m["type"], "code":code, "error":message}),
        )
    };
    if !id
        .as_str()
        .is_some_and(|id| !id.is_empty() && id.len() <= 512)
    {
        return rejected("invalid_request", "Missing reload request ID");
    }
    if principal
        .check(h.policy.as_ref(), "reload", &json!({}))
        .is_err()
    {
        return rejected("access_denied", "Configuration reload denied");
    }
    match h.reload_config().await {
        Ok(mut report) => {
            report["requestId"] = id.clone();
            session_frame("daemon.config.reload.response", report)
        }
        Err(error) => rejected("handler_error", &error.to_string()),
    }
}

async fn send(ws: &mut WebSocket, mut frame: Value) -> Result<()> {
    if !ws.provider_requests {
        permissions::hide_live_requests(&mut frame);
    }
    if !ws.waiting_status {
        directory::legacy_status(&mut frame);
    }
    if !ws.reasoning_merge {
        timeline::legacy_merge_markers(&mut frame);
    }
    let bytes = serde_json::to_string(&frame)?;
    tokio::time::timeout(Duration::from_secs(10), ws.send_text(bytes)).await??;
    Ok(())
}
struct Admission {
    client_id: String,
    mobile: bool,
    providers: ProviderView,
    server_info: Value,
    password_socket: Option<Arc<()>>,
    capabilities: Value,
    origin: Origin,
    identity: Option<String>,
    desktop_issuer: bool,
    desktop_host: bool,
    local_owner: bool,
    password_lease: Option<password::Lease>,
    client_entry: Option<Value>,
}

async fn authenticate(
    ws: &mut WebSocket,
    host: &Host,
    upgrade: password::Upgrade,
    ingress: Option<&crate::tailscale::Ingress>,
) -> Result<Admission> {
    let hello = hello::receive(ws).await?;
    if hello["type"] == "tunnel_hello" {
        if ingress.is_none() && host.listen.ip().is_loopback() {
            crate::network_tunnel::accept(ws, host, hello).await;
        } else {
            hello::close(ws, 4401, "Tunnel unavailable").await;
        }
        anyhow::bail!("tunnel socket closed");
    }
    let tailnet = ingress.is_some();
    let auth = &hello["auth"];
    let runtime_owner = !tailnet
        && auth["kind"] == "localCredential"
        && auth["token"]
            .as_str()
            .is_some_and(|t| bool::from(t.as_bytes().ct_eq(host.token.as_bytes())));
    let loopback = host.listen.ip().is_loopback();
    let desktop_issuer = loopback && runtime_owner && hello["clientType"] == "cli";
    let grant = if !tailnet
        && loopback
        && hello["clientType"] == "browser"
        && auth["kind"] == "localCredential"
    {
        auth["token"].as_str().and_then(|token| {
            host.desktop_tickets
                .consume(token, std::time::Instant::now())
        })
    } else {
        None
    };
    let local = runtime_owner || grant.is_some();
    let local_owner = local && loopback;
    let configured = host.config.read().await.password_configured();
    let password_lease = if auth["kind"] == "password"
        && let Some(input) = auth["password"].as_str()
    {
        match upgrade {
            password::Upgrade::Verified(lease) => {
                let matches = ws
                    .protocol()
                    .and_then(|p| p.to_str().ok())
                    .and_then(|p| p.strip_prefix("paseo.bearer."))
                    .is_some_and(|p| bool::from(p.as_bytes().ct_eq(input.as_bytes())));
                (matches && matches!(lease.has_changed(), Ok(false))).then_some(lease)
            }
            // A rejected bearer is final for password auth on this socket.
            password::Upgrade::Refused => None,
            password::Upgrade::HelloOnly => host.password_login(input).await,
        }
    } else {
        None
    };
    let session = if auth["kind"] == "organization" {
        auth["token"].as_str().map(str::to_owned)
    } else {
        None
    };
    let origin = if session.is_some() {
        Origin::Organization
    } else if local {
        Origin::Local
    } else {
        Origin::Password
    };
    let origin = host.policy.bind(origin)?;
    let admitted = (local || password_lease.is_some() || session.is_some())
        && ingress.is_none_or(|ingress| ingress.active() && password_lease.is_some())
        && crate::desktop_tickets::matches_admission(grant, origin)
        && host
            .policy
            .authorize(origin, session.as_deref(), "connect", &Value::Null)
            .is_ok();
    if !admitted {
        let reason = if auth.is_null() {
            "password_required"
        } else {
            "incorrect_password"
        };
        hello::reject(ws, &hello, reason, configured).await;
        anyhow::bail!("admission refused");
    }
    if hello.get("sessionPermissions").is_some()
        || hello["routed"] == true
        || hello["hostLink"] == true
        || hello.get("producer").is_some()
    {
        hello::reject(ws, &hello, "unsupported_session", false).await;
        anyhow::bail!("restricted sessions require scoped credentials");
    }
    let (voice_output, dictation, voice_input, script_tunnels) = {
        let config = host.config.read().await;
        use crate::speech_settings::Kind;
        (
            config.speech_backend(Kind::VoiceOut).is_some(),
            config.speech_backend(Kind::Dictation).is_some(),
            config.speech_backend(Kind::VoiceIn).is_some(),
            config.tunnels.scripts_supported(),
        )
    };
    let mut features = json!({
        "binaryChunkingV1":true,
        "frameCodecs":["deflate-raw"],
        "pilsnerDesktopTickets":desktop_issuer,
        "pilsnerVoiceOutput":voice_output,
        "workspaceScriptTunnels":script_tunnels,
        "tunnelProviders":script_tunnels,
        "pilsnerScriptTunnelPicker":script_tunnels,
        "uploadedImageAttachments":cfg!(unix),
        "diffSubscription":hello["capabilities"]["binary_chunking_v1"]==true,
        "checkoutDiffAll":true,
        "checkoutDiscardChanges":true,
        "checkoutRefresh":true,
        "checkoutWorktreeList":true,
        "forgeSearch":true,
        "githubCheckDetails":true,
        "forgeCheckDetails":true,
        "checkoutForgeSetAutoMerge":true,
        "checkoutGithubSetAutoMerge":true,
        "workspaceBaseBranch":true,
        "commitsList":true,
        "commitBaseClassification":true,
        "workspaceSortTimes":true,
        "workspaceFileEditing":true,
        "fileByteWrites":true,
        "fileUploadCancel":cfg!(unix),
        "fsEntryOps":true,
        "fsEntryDuplicate":true,
        "canonicalSubmittedPrompts":true,
        "timelineRewindOperations":hello["capabilities"]["timeline_rewind_operations"]==true,
    });
    for name in [
        "pilsnerScheduleRelativeExpiry",
        "pilsnerPermissionInterrupt",
        "pilsnerPermissionOptions",
        "pilsnerPermissionQuestionInspect",
        "pilsnerAgentLifecycle",
        "pilsnerAgentReload",
        "daemonConfigReload",
        "pilsnerReloadReport",
        "agentDetach",
        "pilsnerScopedAgentSend",
        "pilsnerScopedAgentRun",
        "pilsnerRunWorkspace",
        "pilsnerRunEnvironment",
        "pilsnerTurnOutputSchema",
        "pilsnerHubTriggerMcp",
        "pilsnerSendOutcomes",
        "pilsnerScopedAgentLogs",
        "pilsnerProjectedLogActivity",
        "directorySync",
        "workspaceLabels",
        "workspaceScriptManagement",
        "workspaceScriptWait",
        "workspacePinning",
        "workspaceMarkUnread",
        "timelineFreshnessCheck",
        "agentTimelinePromptIndex",
        "agentForkContext",
        "agentForkContextCursor",
        "providerSwitching",
        "providerSwitchOrigin",
        "providerSubagents",
        "providerSubagentNesting",
        "projectedSubagentTimeline",
        "pilsnerFinishRecord",
        "agentActiveTurnBehaviors",
        "providerOptionControls",
        "providerInstallation",
        "fxProvider",
        "gooseProvider",
        "hopliteProvider",
        "agentConfigApply",
        "archiveHeads",
        "workspaceArchiveList",
        "workspaceRecovery",
        "workspaceArchiveUndo",
        "archivedAgentsFilter",
        "agentHistorySearch",
        "rewind",
        "ownedSubscriptions",
        "workspaceSetupObservation",
        "workspaceSetupRun",
        "explicitEventSubscriptions",
        "agentMessageQueue",
        "backgroundWorkspaces",
        "backgroundAgents",
        "agentBackgroundWork",
        "agentBackgroundWorkStop",
        "pilsnerHeartbeatSummaries",
        "nonAgentMessageQueue",
        "providerUsageList",
        "usageSources",
        "pilsnerTerminalCommands",
        "pilsnerWorkspaceProject",
        "pilsnerManagedWorktrees",
        "selectiveAgentTimeline",
        "wholeTurnTimeline",
        "workspaceMultiplicity",
        "creationLifecycle",
        "agentRequestReceipts",
        "projectList",
        "projectAdd",
        "projectCreateDirectory",
        "projectCustomIcon",
        "stableProjectIdentity",
        "pilsnerProjection",
        "providersSnapshot",
        "terminalCollection",
        "workspaceTerminals",
        "terminal-restore-modes",
    ] {
        features[name] = Value::Bool(true);
    }
    if project_suggestions::available(host, origin).await {
        features["projectSuggestions"] = Value::Bool(true);
    }
    if origin == Origin::Local && !host.remote_listener {
        features["projectRemove"] = Value::Bool(true);
        features["projectArchiveRemoval"] = Value::Bool(true);
        features["importSessionWorkspaceTarget"] = Value::Bool(true);
        features["importSessionWorkspaceScope"] = Value::Bool(true);
        features["pilsnerAgentDelete"] = Value::Bool(true);
        features["importSessionSearch"] = Value::Bool(true);
    }
    if crate::project_clone::SUPPORTED {
        features["projectGithubClone"] = Value::Bool(true);
        if host.config.read().await.forge.repository_search_enabled()
            && repository_picker::allowed(host, origin, session.as_deref())
        {
            features["workspaceGithubRepositorySearch"] = Value::Bool(true);
        }
    }
    let capabilities = json!({"voice":{
        "dictation":{"enabled":dictation,"reason":if dictation {""} else {"Dictation is not configured"}},
        "voice":{"enabled":voice_input,"reason":if voice_input {""} else {"Live voice conversations are not configured"}}
    }});
    let password_socket = password_lease
        .as_ref()
        .map(|lease| host.password_sessions.register(lease))
        .transpose()?;
    let mut info = json!({"status":"server_info","protocolVersion":1,"serverId":host.server_id,
        "experimentLaunchReceipts":1,
        "pairedSwarmPlacement":1,
        "pairedSwarmRunCreation":1,
        "experimentSweeps":1,
        "swarmCommands":1,
        "hostname":"Pilsner","version":env!("CARGO_PKG_VERSION"),"localCredentialAuth":local,
        "pilsnerManagedLocal":desktop_issuer && origin == Origin::ManagedLocal,
        "passwordConfigured":configured,"capabilities":capabilities,"features":features});
    let actor = access::Principal {
        origin,
        session: session.as_deref().map(Into::into),
    };
    editor_tools::advertise(host, &actor, local_owner, &mut info["features"]);
    if workflow_attention::available(host, &actor, local_owner) {
        info["workflowAttention"] = json!(1);
    }
    if experiments::bun_owner(&actor, local_owner) && crate::experiment_evaluator::bun_available() {
        info["features"]["experimentBunEvaluator"] = json!(true);
    }
    if crate::projectless_workspace::supported(host, &actor, local_owner) {
        info["features"]["pilsnerFolderWorkspaces"] = json!(true);
    }
    if experiments::schedule_owner(host, &actor) {
        info["features"]["experimentSchedules"] = json!(true);
    }
    if local_owner && swarm::schedule::owner(host, &actor) {
        info["swarmSchedules"] = json!(1);
    }
    if local_owner
        && !host.remote_listener
        && actor.session.is_none()
        && matches!(actor.origin, Origin::Local | Origin::ManagedLocal)
    {
        info["swarmReviewLock"] = json!(1);
    }
    #[cfg(unix)]
    if hub_pickup::available(host, &actor, local_owner) {
        info["hubExperimentPickup"] = json!(1);
        info["swarmHubMeasurements"] = json!(1);
        if hub_swarm::available(host, &actor, local_owner) {
            info["swarmHubSchedules"] = json!(1);
        }
        if actor.origin == Origin::Local && paired_hosts::authorized(host, &actor, local_owner) {
            info["pairedHubMeasurements"] = json!(1);
        }
    }
    if local_owner {
        if swarm::managed_research_source(host, &actor, local_owner) {
            info["managedResearchDestinations"] = json!(1);
        }
        if swarm::managed_hub_source(host, &actor, local_owner) {
            info["managedHubResearchSource"] = json!(1);
        }
        if cfg!(unix)
            && actor.origin == Origin::ManagedLocal
            && actor.session.is_none()
            && !host.remote_listener
            && host.listen.ip().is_loopback()
            && actor
                .check(
                    host.policy.as_ref(),
                    "research.hub-placement.offer",
                    &Value::Null,
                )
                .is_ok()
        {
            info["managedHubResearchOffer"] = json!(1);
        }
        if cfg!(unix)
            && actor.origin == Origin::ManagedLocal
            && actor.session.is_none()
            && !host.remote_listener
            && host.listen.ip().is_loopback()
            && actor
                .check(
                    host.policy.as_ref(),
                    "research.placement.offer",
                    &Value::Null,
                )
                .is_ok()
        {
            info["managedResearchOffer"] = json!(1);
        }
        info["features"]["agentMessageProvenance"] = json!(true);
        if paired_hosts::routes::permitted(host, &actor, true) {
            info["pairedSwarmMeasurements"] = json!(1);
            info["pairedSwarmAgents"] = json!(1);
        } else if swarm::managed_source(host, &actor, local_owner) {
            info["managedSwarmDestinations"] = json!(1);
            info["pairedSwarmAgents"] = json!(1);
        }
        if cfg!(unix)
            && actor.origin == Origin::ManagedLocal
            && actor.session.is_none()
            && !host.remote_listener
            && host.listen.ip().is_loopback()
            && !*host.stop.borrow()
            && actor
                .check(host.policy.as_ref(), "swarm.placement.offer", &Value::Null)
                .is_ok()
        {
            info["managedSwarmOffers"] = json!(1);
        }
    }
    if grant.is_some()
        && local_owner
        && host.network_tunnel.available()
        && crate::network_tunnel::allowed(host, origin)
    {
        info["features"]["networkTunnel"] = json!(true);
    }
    let mobile = hello["clientType"] == "mobile";
    if mobile_push::authorized(host, &actor, mobile) {
        info["features"]["pushNotificationPreferences"] = json!(true);
        info["features"]["pushTokenRevocation"] = json!(true);
        info["features"]["pilsnerNativePushTokens"] = json!(true);
        if workflow_attention::available(host, &actor, local_owner) {
            info["features"]["pilsnerWorkflowReviewPush"] = json!(true);
        }
    }
    if tunnel_exposures::available(host, &actor, local_owner).await {
        info["features"]["tunnelExposures"] = Value::Bool(true);
    }
    if local_owner && permissions::supports_policy(host, &actor) {
        info["features"]["toolPolicyEvaluation"] = json!(true);
    }
    if questions::authorized(host, &actor, local_owner, &Value::Null) {
        info["features"]["pilsnerGraphicalQuestions"] = json!(true);
    }
    if paired_hosts::authorized(host, &actor, local_owner) {
        info["features"]["pilsnerPairedHosts"] = json!(true);
        if paired_hosts::routes::permitted(host, &actor, local_owner) {
            info["features"]["pilsnerPairedHostRoutes"] = json!(true);
        }
        if paired_hosts::probe::permitted(host, &actor, local_owner) {
            info["features"]["pilsnerPairedHostProbe"] = json!(true);
        }
        if paired_hosts::join::permitted(host, &actor, local_owner) {
            info["features"]["pilsnerPairedHostJoin"] = json!(true);
        }
    }
    if pairing::authorized(host, &actor, local_owner) {
        info["features"]["pilsnerPairingInvitations"] = json!(true);
        if runtime_owner {
            info["pilsnerPairingRelayFingerprint"] = json!(
                host.pairing_issuer
                    .borrow()
                    .as_ref()
                    .map(|issuer| issuer.relay_fingerprint())
            );
        }
    }
    if pairing::interact_available(host, &actor, local_owner) {
        info["features"]["pilsnerInteractPairing"] = json!(true);
    }
    if paired_workspace_membership::available(host, &actor, local_owner) {
        info["features"]["pairedWorkspaceMembership"] = json!(true);
    }
    info["features"]["workspaceAgentGraphLive"] = json!(true);
    info["features"]["terminal-size-ownership"] = json!(true);
    // A worker that survived an upgrade can still speak the older protocol.
    // Never start a PTY worker just to answer a client handshake.
    if let Ok(worker) = host.existing_worker().await {
        if worker
            .as_ref()
            .is_none_or(|client| client.supports_grapheme_widths())
        {
            info["features"]["terminal-grapheme-widths"] = json!(true);
        }
        if worker
            .as_ref()
            .is_none_or(|client| client.supports_input_mode_replay())
        {
            info["features"]["terminal-input-mode-replay"] = json!(true);
        }
        if worker
            .as_ref()
            .is_none_or(|client| client.supports_palette())
        {
            info["features"]["terminal-palette-ownership"] = json!(true);
        }
    }
    if lifecycle::authorized(host, &actor, local_owner) {
        info["features"]["pilsnerShutdownKeepTerminals"] = json!(true);
    }
    let can_read_status = daemon_status::readable(host, &actor, &json!({"includeProviders":false}));
    if can_read_status {
        info["features"]["daemonStatusRpc"] = json!(true);
        if cfg!(unix) && (local_owner || tailnet) {
            info["features"]["tailscale"] = json!(true);
        }
    }
    if can_read_status
        && host.supervisor.is_some()
        && lifecycle::restart_authorized(host, &actor, local_owner)
    {
        info["features"]["pilsnerRestartKeepTerminals"] = json!(true);
        if lifecycle::supports_teardown(host, &actor, local_owner) {
            info["features"]["terminalsSurviveRestart"] = json!(true);
        }
    }
    if actor
        .check(host.policy.as_ref(), close_items::REQUEST, &Value::Null)
        .is_ok()
    {
        info["features"]["pilsnerCloseItems"] = json!(true);
    }
    if daemon_settings::editable(host, &actor, local_owner) {
        for feature in [
            "pilsnerDaemonSettings",
            "agentProfiles",
            "metadataGenerationInstructions",
            "daemonToolsConfig",
            "usageSetting",
            "idleRuntimeCleanupSetting",
            "speechSettings",
            "providerRemoval",
        ] {
            info["features"][feature] = json!(true);
        }
    }
    if host.supports_startup_recovery() && daemon_settings::editable(host, &actor, local_owner) {
        info["features"]["resumeOnStartupSetting"] = json!(true);
    }
    if daemon_settings::relay_editable(host, &actor, local_owner) {
        info["features"]["relayConfig"] = json!(true);
    }
    #[cfg(target_os = "linux")]
    if crate::skills::enabled(host, &actor, local_owner) {
        info["features"]["skillManagement"] = json!(true);
        info["features"]["pilsnerManagedSkills"] = json!(true);
    }
    if hub_status::authorized(host, &actor, local_owner) {
        info["features"]["hubRelationship"] = json!(true);
        info["features"]["pilsnerHubStatus"] = json!(true);
    }
    if hub_status::advertise_disconnect(host, &actor, local_owner) {
        info["features"]["pilsnerHubDisconnectAfterStatus"] = json!(true);
    }
    if hub_status::advertise_revoke(host, &actor, local_owner) {
        info["features"]["pilsnerHubRevokeExecutionAfterStatus"] = json!(true);
    }
    if hub_status::advertise_enroll(host, &actor, local_owner) {
        info["features"]["pilsnerHubEnrollAfterStatus"] = json!(true);
    }
    if hub_status::advertise_grant(host, &actor, local_owner) {
        info["features"]["pilsnerHubGrantWorkspacesAfterStatus"] = json!(true);
    }
    if client_presence::authorized(host, &actor, local_owner) {
        info["features"]["connectedClients"] = json!(true);
    }
    if host.updater.is_some() && daemon_update::authorized(host, &actor, local_owner) {
        info["features"]["daemonSelfUpdate"] = json!(true);
    }
    password_management::update_info(host, &actor, &mut info).await;
    send(ws, session_frame("status", info.clone())).await?;
    ws.negotiate(&hello["capabilities"]);
    Ok(Admission {
        providers: ProviderView::negotiate(&hello),
        mobile,
        client_id: hello["clientId"]
            .as_str()
            .context("missing client ID")?
            .to_owned(),
        server_info: info,
        password_socket,
        capabilities: hello["capabilities"].clone(),
        origin,
        identity: session,
        desktop_issuer,
        desktop_host: grant.is_some(),
        local_owner,
        password_lease,
        client_entry: client_presence::entry(&hello, local_owner, origin).map(|mut entry| {
            if tailnet {
                entry["transport"] = json!("tailscale");
            }
            entry
        }),
    })
}
#[derive(Clone, Copy, Default)]
struct RequestCapabilities {
    local_owner: bool,
    providers: ProviderView,
    timeline_items: timeline::ItemCapabilities,
    background_agents: bool,
    agent_behaviors: bool,
    rewind: bool,
}

async fn handle(
    h: &Arc<Host>,
    principal: &access::Principal,
    m: &Value,
    watch: &mut HashSet<String>,
    capabilities: RequestCapabilities,
) -> Result<Value> {
    if let Some(frame) = h.index_wire(m).await? {
        return Ok(frame);
    }
    let req = &m["requestId"];
    let kind = m["type"].as_str().context("missing type")?;
    let key = m["idempotencyKey"]
        .as_str()
        .or_else(|| req.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| pilsner_domain::id("op"));
    // An RPC can start a provider on this poll. Keep unrelated session
    // handlers off that stack, including for requests from the local CLI.
    if kind == "pilsner.request" {
        let action = m["action"].as_str().context("missing action")?;
        if action == "agent.delete" {
            ensure!(
                project_delete::valid_wire_id(req)
                    && project_delete::valid_wire_id(&m["idempotencyKey"]),
                "agent deletion requires a request ID and operation key"
            );
        }
        let result = match action {
            "daemon.stop" => json!({"stopping":true}),
            "watch" => {
                let id = super::dispatch::string(&m["args"], "id")?;
                ensure!(
                    watch.len() < 1024 || watch.contains(&id),
                    "watch limit reached"
                );
                principal.check(h.policy.as_ref(), "agent.logs", &json!({"id":id}))?;
                let aid = id.clone();
                h.db.call(move |db| db.timeline_binding(&aid)).await?;
                watch.insert(id);
                json!({"subscribed":true})
            }
            _ => {
                if let Some(kind) = schedules::mcp_kind(action) {
                    schedules::mcp(h, principal, kind, &m["args"], key).await?
                } else if workspace_actions::handles(action) {
                    h.workspace_action(principal, action, m["args"].clone(), key)
                        .await?
                } else {
                    h.dispatch(principal, action, m["args"].clone(), key)
                        .await?
                }
            }
        };
        return Ok(session_frame(
            "pilsner.response",
            json!({"requestId":req,"result":result}),
        ));
    }
    handle_session(h, principal, m, capabilities, kind, key).await
}

async fn handle_session(
    h: &Arc<Host>,
    principal: &access::Principal,
    m: &Value,
    capabilities: RequestCapabilities,
    kind: &str,
    key: String,
) -> Result<Value> {
    let req = &m["requestId"];
    let frame = |typ: &str, mut payload: Value| {
        payload["requestId"] = req.clone();
        session_frame(typ, payload)
    };
    match kind {
        "workspace.collaboration.invite.create.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let workspace_id = m["workspaceId"]
                .as_str()
                .context("missing collaboration workspace ID")?
                .to_owned();
            let role =
                collaboration_role(m["role"].as_str().context("missing collaboration role")?)?;
            let actor_id = collaboration_actor_id(principal, capabilities)?;
            let actor_role =
                collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            anyhow::ensure!(
                actor_role.can_manage_members(),
                "workspace membership management requires admin role"
            );
            let now = chrono::Utc::now();
            let expires = now + chrono::Duration::minutes(10);
            let invited_by = actor_id;
            let invitation = format!("pilsner-invite-v1.{}", pilsner_domain::id("collaboration"));
            let token = invitation.clone();
            let created_at = now.to_rfc3339();
            let expires_at = expires.to_rfc3339();
            let result =
                h.db.call(move |db| {
                    let invite = db.create_collaboration_invite(
                        &workspace_id,
                        &invited_by,
                        role,
                        &token,
                        &created_at,
                        &expires_at,
                    )?;
                    Ok(json!({
                        "workspaceId": invite.workspace_id,
                        "inviteId": invite.id,
                        "invitation": token,
                        "role": role,
                        "expiresAt": invite.expires_at,
                    }))
                })
                .await?;
            Ok(frame(
                "workspace.collaboration.invite.create.response",
                result,
            ))
        }
        "workspace.collaboration.invite.accept.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let actor_id = collaboration_actor_id(principal, capabilities)?;
            let subject_id = m["subjectId"]
                .as_str()
                .context("missing collaboration subject ID")?
                .to_owned();
            if !capabilities.local_owner {
                anyhow::ensure!(
                    subject_id == actor_id,
                    "invite subject does not match authenticated principal"
                );
            }
            let subject_kind = collaboration_subject_kind(
                m["subjectKind"]
                    .as_str()
                    .context("missing collaboration subject kind")?,
            )?;
            let token = m["invitation"]
                .as_str()
                .context("missing collaboration invitation")?
                .to_owned();
            let accepted_at = chrono::Utc::now().to_rfc3339();
            let membership =
                h.db.call(move |db| {
                    db.accept_collaboration_invite(&token, &subject_id, subject_kind, &accepted_at)
                })
                .await?;
            Ok(frame(
                "workspace.collaboration.invite.accept.response",
                json!({"membership": membership}),
            ))
        }
        "workspace.collaboration.presence.update.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let mut lease: pilsner_domain::collaboration::PresenceLease =
                serde_json::from_value(m["lease"].clone())
                    .context("invalid collaboration presence lease")?;
            let actor_id = collaboration_actor_id(principal, capabilities)?;
            if !capabilities.local_owner {
                anyhow::ensure!(
                    lease.subject_id == actor_id,
                    "presence subject does not match authenticated principal"
                );
                let membership =
                    collaboration_role_for(h, principal, capabilities, &lease.workspace_id).await?;
                lease.role = membership;
            }
            h.db.call(move |db| {
                db.upsert_collaboration_presence(&lease)?;
                Ok(())
            })
            .await?;
            Ok(frame(
                "workspace.collaboration.presence.update.response",
                json!({"accepted":true}),
            ))
        }
        "workspace.collaboration.snapshot.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let workspace_id = m["workspaceId"]
                .as_str()
                .context("missing collaboration workspace ID")?
                .to_owned();
            let _ = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64;
            let result = h
                .db
                .call(move |db| {
                    Ok(json!({
                        "workspaceId": workspace_id,
                        "revision": db.collaboration_revision(&workspace_id)?,
                        "memberships": serde_json::to_value(db.collaboration_memberships(&workspace_id)?)?,
                        "presence": serde_json::to_value(db.collaboration_presence(&workspace_id, now_ms)?)?,
                    }))
                })
                .await?;
            Ok(frame("workspace.collaboration.snapshot.response", result))
        }
        "workspace.collaboration.membership.update.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let workspace_id = m["workspaceId"]
                .as_str()
                .context("missing collaboration workspace ID")?
                .to_owned();
            let subject_id = m["subjectId"]
                .as_str()
                .context("missing collaboration subject ID")?
                .to_owned();
            let role =
                collaboration_role(m["role"].as_str().context("missing collaboration role")?)?;
            let expected_revision = m["expectedRevision"]
                .as_i64()
                .context("missing collaboration revision")?;
            let actor_id = collaboration_actor_id(principal, capabilities)?;
            let actor_role =
                collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            anyhow::ensure!(
                actor_role.can_manage_members(),
                "workspace membership management requires admin role"
            );
            let at = chrono::Utc::now().to_rfc3339();
            let membership =
                h.db.call(move |db| {
                    db.update_collaboration_membership(
                        &workspace_id,
                        &subject_id,
                        expected_revision,
                        role,
                        &actor_id,
                        &at,
                    )
                })
                .await?;
            Ok(frame(
                "workspace.collaboration.membership.response",
                json!({"membership": membership}),
            ))
        }
        "workspace.collaboration.membership.revoke.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let workspace_id = m["workspaceId"]
                .as_str()
                .context("missing collaboration workspace ID")?
                .to_owned();
            let subject_id = m["subjectId"]
                .as_str()
                .context("missing collaboration subject ID")?
                .to_owned();
            let expected_revision = m["expectedRevision"]
                .as_i64()
                .context("missing collaboration revision")?;
            let actor_id = collaboration_actor_id(principal, capabilities)?;
            let actor_role =
                collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            anyhow::ensure!(
                actor_role.can_manage_members(),
                "workspace membership management requires admin role"
            );
            let at = chrono::Utc::now().to_rfc3339();
            let membership =
                h.db.call(move |db| {
                    db.revoke_collaboration_membership(
                        &workspace_id,
                        &subject_id,
                        expected_revision,
                        &actor_id,
                        &at,
                    )
                })
                .await?;
            Ok(frame(
                "workspace.collaboration.membership.response",
                json!({"membership": membership}),
            ))
        }
        "workspace.collaboration.subscribe.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let workspace_id = m["workspaceId"]
                .as_str()
                .context("missing collaboration workspace ID")?
                .to_owned();
            let _ = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            let subscription_id = m["subscriptionId"]
                .as_str()
                .context("missing collaboration subscription ID")?
                .to_owned();
            let after_revision = m["afterRevision"].as_i64().unwrap_or(0);
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64;
            let result = h.db.call(move |db| {
                let revision = db.collaboration_revision(&workspace_id)?;
                if revision <= after_revision { return Ok(None); }
                Ok(Some(json!({
                    "subscriptionId": subscription_id,
                    "workspaceId": workspace_id,
                    "revision": revision,
                    "kind": "membership",
                    "data": {"memberships": db.collaboration_memberships(&workspace_id)?, "presence": db.collaboration_presence(&workspace_id, now_ms)?}
                })))
            }).await?;
            if let Some(payload) = result {
                return Ok(frame("workspace.collaboration.changed", payload));
            }
            Ok(frame(
                "workspace.collaboration.changed",
                json!({
                    "subscriptionId": m["subscriptionId"], "workspaceId": m["workspaceId"], "revision": after_revision,
                    "kind": "presence", "data": {"unchanged": true}
                }),
            ))
        }
        "workspace.collaboration.comment.create.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let workspace_id = m["workspaceId"]
                .as_str()
                .context("missing collaboration workspace ID")?
                .to_owned();
            let role = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            anyhow::ensure!(role.can_comment(), "commenting requires participant role");
            let actor_id = collaboration_actor_id(principal, capabilities)?;
            let now = chrono::Utc::now().to_rfc3339();
            let comment = pilsner_domain::collaboration::CollaborationComment {
                id: pilsner_domain::id("comment"),
                workspace_id,
                author_id: actor_id,
                body: m["body"]
                    .as_str()
                    .context("missing comment body")?
                    .to_owned(),
                anchor_kind: m["anchorKind"]
                    .as_str()
                    .context("missing comment anchor kind")?
                    .to_owned(),
                anchor_id: m["anchorId"]
                    .as_str()
                    .context("missing comment anchor ID")?
                    .to_owned(),
                created_at: now.clone(),
                updated_at: now,
                deleted: false,
            };
            let stored =
                h.db.call(move |db| db.create_collaboration_comment(&comment))
                    .await?;
            Ok(frame(
                "workspace.collaboration.comment.create.response",
                json!({"comment": stored}),
            ))
        }
        "workspace.collaboration.comments.list.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let workspace_id = m["workspaceId"]
                .as_str()
                .context("missing collaboration workspace ID")?
                .to_owned();
            let _ = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            let comments =
                h.db.call(move |db| db.collaboration_comments(&workspace_id))
                    .await?;
            Ok(frame(
                "workspace.collaboration.comments.list.response",
                json!({"comments": comments}),
            ))
        }
        "workspace.collaboration.action.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let workspace_id = m["workspaceId"]
                .as_str()
                .context("missing collaboration workspace ID")?
                .to_owned();
            let role = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            anyhow::ensure!(role.can_run_agent(), "agent actions require editor role");
            let actor_id = collaboration_actor_id(principal, capabilities)?;
            let agent_id = m["agentId"]
                .as_str()
                .context("missing collaboration agent ID")?
                .to_owned();
            let action = m["action"]
                .as_str()
                .context("missing collaboration action")?
                .to_owned();
            anyhow::ensure!(
                matches!(
                    action.as_str(),
                    "queue_prompt" | "steer" | "terminal" | "git"
                ),
                "invalid collaboration action"
            );
            let idempotency_key = m["idempotencyKey"]
                .as_str()
                .context("missing collaboration idempotency key")?
                .to_owned();
            let existing =
                h.db.call({
                    let workspace_id = workspace_id.clone();
                    let idempotency_key = idempotency_key.clone();
                    move |db| db.collaboration_action_receipt(&workspace_id, &idempotency_key)
                })
                .await?;
            if let Some(receipt) = existing {
                return Ok(frame(
                    "workspace.collaboration.action.response",
                    json!({"idempotencyKey": idempotency_key, "status": receipt.status, "receiptId": receipt.id}),
                ));
            }
            let receipt = pilsner_domain::collaboration::CollaborationActionReceipt {
                id: pilsner_domain::id("action"),
                workspace_id,
                actor_id,
                agent_id,
                action,
                idempotency_key: idempotency_key.clone(),
                status: "accepted".into(),
                created_at: chrono::Utc::now().to_rfc3339(),
            };
            let stored =
                h.db.call(move |db| db.create_collaboration_action_receipt(&receipt))
                    .await?;
            Ok(frame(
                "workspace.collaboration.action.response",
                json!({"idempotencyKey": idempotency_key, "status": stored.status, "receiptId": stored.id}),
            ))
        }
        "workspace.workflow.attention.request" => Ok(frame(
            "workspace.workflow.attention.response",
            workflow_attention::list(h, principal, capabilities.local_owner).await?,
        )),
        "workspace.swarm.list.request"
        | "workspace.swarm.measurements.request"
        | "workspace.swarm.hub-target.request"
        | "workspace.swarm.managed-hub-target.request"
        | "workspace.swarm.agents.request"
        | "workspace.swarm.destinations.request"
        | "workspace.swarm.research-destinations.request"
        | "workspace.swarm.research-offers.request"
        | "workspace.swarm.create.request"
        | "workspace.swarm.inspect.request"
        | "workspace.swarm.policy.update.request"
        | "workspace.swarm.approval.decide.request"
        | "workspace.swarm.node.request"
        | "workspace.swarm.control.request" => {
            Ok(match swarm::request(h, principal, capabilities, m).await {
                Ok(payload) => frame(&kind.replace(".request", ".response"), payload),
                Err(error) => frame(
                    "rpc_error",
                    json!({
                        "requestType":kind,"code":"swarm_request_refused","error":error.to_string()
                    }),
                ),
            })
        }
        "workspace.experiment.placement-offer.request"
        | "workspace.experiment.hub-placement-offer.request" => Ok(
            match experiments::manage_research_offer(h, principal, capabilities.local_owner, m)
                .await
            {
                Ok(payload) => frame(&kind.replace(".request", ".response"), payload),
                Err(_) => frame(
                    "rpc_error",
                    json!({"requestType":kind,"code":"research_offer_refused",
                "error":"This Research placement offer is unavailable."}),
                ),
            },
        ),
        "workspace.experiment.list.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let workspace_id = m["workspaceId"]
                .as_str()
                .context("missing experiment workspace ID")?
                .to_owned();
            let _ = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            let (host, actor, request) = (Arc::clone(h), principal.clone(), m.clone());
            let experiments =
                h.db.call(move |db| {
                    if actor.origin == access::Origin::Device {
                        experiments::check_paired_workspace(
                            db,
                            &host,
                            &actor,
                            &request,
                            &db.workspace(&workspace_id)?,
                        )?;
                    }
                    db.list_experiments(&workspace_id)
                })
                .await?;
            Ok(frame(
                "workspace.experiment.list.response",
                json!({"workspaceId": m["workspaceId"], "experiments": experiments}),
            ))
        }
        "workspace.experiment.create.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let mut definition: pilsner_domain::experiment::ExperimentDefinition =
                serde_json::from_value(m["definition"].clone())
                    .context("invalid experiment definition")?;
            let workspace =
                h.db.call({
                    let id = definition.workspace_id.clone();
                    move |db| db.workspace(&id)
                })
                .await?;
            let mut checked = m.clone();
            checked["workspaceId"] = json!(workspace.id);
            principal.check(h.policy.as_ref(), kind, &checked)?;
            principal.check(
                h.policy.as_ref(),
                "workspace.get",
                &json!({
                    "id": workspace.id, "workspaceId": workspace.id,
                    "projectId": workspace.project_id, "cwd": workspace.cwd
                }),
            )?;
            let role = collaboration_role_for(h, principal, capabilities, &definition.workspace_id)
                .await?;
            anyhow::ensure!(role.can_edit(), "experiment creation requires editor role");
            if principal.origin == access::Origin::Device {
                anyhow::ensure!(
                    definition.topology == pilsner_domain::experiment::ExperimentHostTarget::Local
                        && definition.target_host_id.as_deref() == Some(h.server_id.as_str())
                        && definition.evaluator.command == "pilsner:source-bytes",
                    "paired evaluator unavailable"
                );
                let (host, actor, request, workspace) = (
                    Arc::clone(h),
                    principal.clone(),
                    m.clone(),
                    workspace.clone(),
                );
                h.db.call(move |db| {
                    experiments::check_paired_workspace(db, &host, &actor, &request, &workspace)
                })
                .await?;
            }
            if definition.topology == pilsner_domain::experiment::ExperimentHostTarget::Local
                && let Some(expected) = &definition.target_host_id
            {
                anyhow::ensure!(
                    expected == &h.server_id,
                    "experiment destination host does not match this connection"
                );
            }
            definition.owner_id = collaboration_actor_id(principal, capabilities)?;
            experiments::check_bun_access(
                principal,
                capabilities.local_owner,
                &h.server_id,
                &definition,
            )?;
            if definition.topology == pilsner_domain::experiment::ExperimentHostTarget::Local {
                experiments::validate_adapter(&definition)?;
                definition.baseline_commit = crate::experiment_evaluator::pin_baseline(
                    std::path::Path::new(&workspace.cwd),
                    &definition.baseline_commit,
                )
                .await?;
            }
            let now = chrono::Utc::now().to_rfc3339();
            definition.created_at.clone_from(&now);
            definition.updated_at = now;
            let (host, actor, request) = (Arc::clone(h), principal.clone(), m.clone());
            let stored =
                h.db.call(move |db| {
                    let current = db.workspace(&definition.workspace_id)?;
                    experiments::check_paired_workspace(db, &host, &actor, &request, &current)?;
                    anyhow::ensure!(
                        !current.archived && current.cwd == workspace.cwd,
                        "experiment workspace changed"
                    );
                    db.create_experiment(&definition)
                })
                .await?;
            Ok(frame(
                "workspace.experiment.create.response",
                json!({"experiment": stored}),
            ))
        }
        "workspace.experiment.inspect.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let selected_run = m
                .get("runId")
                .map(|v| {
                    v.as_str()
                        .filter(|id| !id.is_empty() && id.len() <= 256)
                        .map(str::to_owned)
                        .context("invalid experiment run ID")
                })
                .transpose()?;
            let experiment_id = m["experimentId"]
                .as_str()
                .context("missing experiment ID")?
                .to_owned();
            let workspace_id =
                h.db.call({
                    let id = experiment_id.clone();
                    move |db| db.experiment_workspace(&id)
                })
                .await?;
            let _ = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            let (host, actor, request) = (Arc::clone(h), principal.clone(), m.clone());
            let snapshot =
                h.db.call(move |db| {
                    let definition = db.experiment(&experiment_id)?;
                    let has_paired_runs = db.has_paired_measurement_runs(&definition.id)?;
                    if actor.origin == access::Origin::Device {
                        experiments::check_paired_workspace(
                            db,
                            &host,
                            &actor,
                            &request,
                            &db.workspace(&definition.workspace_id)?,
                        )?;
                    } else if has_paired_runs {
                        experiments::authorize_destination_reviewer(
                            db,
                            host.policy.as_ref(),
                            &actor,
                            capabilities,
                            &request,
                            &db.workspace(&definition.workspace_id)?,
                        )?;
                    }
                    if has_paired_runs {
                        db.expire_paired_experiment(&definition.id)?;
                    }
                    let (runs, history) = experiments::research_runs(db, &actor, &definition.id)?;
                    let run_id = if let Some(id) = selected_run {
                        anyhow::ensure!(
                            runs.iter().any(|r| r.id == id),
                            "run does not belong to this experiment"
                        );
                        Some(id)
                    } else {
                        runs.first().map(|run| run.id.clone())
                    };
                    let review_reason = run_id
                        .as_deref()
                        .map(|id| db.experiment_review_reason(id))
                        .transpose()?
                        .flatten();
                    let (attempts, metrics, artifacts) = if let Some(ref run_id) = run_id {
                        (
                            db.experiment_attempts(run_id)?,
                            db.experiment_metrics(run_id)?,
                            db.experiment_artifacts(run_id)?,
                        )
                    } else {
                        (Vec::new(), Vec::new(), Vec::new())
                    };
                    Ok::<_, anyhow::Error>((
                        definition,
                        runs,
                        attempts,
                        metrics,
                        artifacts,
                        history,
                        review_reason,
                        run_id,
                    ))
                })
                .await?;
            Ok(frame(
                "workspace.experiment.inspect.response",
                json!({"definition": snapshot.0, "runs": snapshot.1, "attempts": snapshot.2, "metrics": snapshot.3, "artifacts": snapshot.4,
                    "metricHistory": snapshot.5, "reviewReason": snapshot.6, "inspectedRunId":snapshot.7}),
            ))
        }
        "workspace.experiment.control.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let experiment_id = m["experimentId"]
                .as_str()
                .context("missing experiment ID")?
                .to_owned();
            let action = m["action"]
                .as_str()
                .context("missing experiment action")?
                .to_owned();
            let workspace_id =
                h.db.call({
                    let id = experiment_id.clone();
                    move |db| db.experiment_workspace(&id)
                })
                .await?;
            let workspace =
                h.db.call({
                    let id = workspace_id.clone();
                    move |db| db.workspace(&id)
                })
                .await?;
            let mut checked = m.clone();
            checked["workspaceId"] = json!(workspace.id);
            principal.check(h.policy.as_ref(), kind, &checked)?;
            principal.check(
                h.policy.as_ref(),
                "workspace.get",
                &json!({
                    "id": workspace.id, "workspaceId": workspace.id,
                    "projectId": workspace.project_id, "cwd": workspace.cwd
                }),
            )?;
            let role = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            anyhow::ensure!(role.can_edit(), "experiment control requires editor role");
            let target = if m.get("targetHostId").is_some() {
                let target = m["targetHostId"]
                    .as_str()
                    .context("invalid experiment host")?;
                anyhow::ensure!(
                    target == h.server_id,
                    "experiment destination host does not match this connection"
                );
                Some(h.server_id.clone())
            } else {
                None
            };
            let receipt = if action == "launch" && target.is_some() {
                let token =
                    uuid::Uuid::parse_str(req.as_str().context("missing launch receipt key")?)
                        .context("invalid launch receipt key")?;
                anyhow::ensure!(!token.is_nil(), "invalid launch receipt key");
                Some(format!("exprun_{token}"))
            } else {
                None
            };
            let requested_run = m["runId"].as_str().map(str::to_owned);
            let revision = m["expectedRevision"].as_i64();
            let host = Arc::clone(h);
            let runtime = tokio::runtime::Handle::current();
            let actor = principal.clone();
            let request = m.clone();
            let result =
                h.db.call(move |db| {
                    let definition = db.experiment(&experiment_id)?;
                    anyhow::ensure!(
                        definition.topology
                            == pilsner_domain::experiment::ExperimentHostTarget::Local,
                        "experiment topology requires a destination transport adapter"
                    );
                    if let Some(scheduled_host) = &definition.target_host_id {
                        anyhow::ensure!(
                            target.as_ref() == Some(scheduled_host),
                            "experiment requires its recorded destination host"
                        );
                    } else {
                        anyhow::ensure!(
                            target.is_none(),
                            "create a host-bound experiment before selecting a destination"
                        );
                    }
                    let workspace = db.workspace(&workspace_id)?;
                    experiments::check_paired_workspace(db, &host, &actor, &request, &workspace)?;
                    anyhow::ensure!(!workspace.archived, "experiment workspace is archived");
                    let now = chrono::Utc::now().to_rfc3339();
                    if let Some(key) = &receipt
                        && let Ok(previous) = db.experiment_run(key)
                    {
                        anyhow::ensure!(
                            previous.experiment_id == definition.id,
                            "experiment launch receipt already used"
                        );
                        return Ok(previous);
                    }
                    let starts = matches!(action.as_str(), "launch" | "resume" | "retry");
                    let slot = if starts {
                        experiments::validate_adapter(&definition)?;
                        experiments::check_bun_access(
                            &actor,
                            capabilities.local_owner,
                            &host.server_id,
                            &definition,
                        )?;
                        if definition.evaluator.command.starts_with("python3 ") {
                            anyhow::ensure!(
                                capabilities.local_owner,
                                "Python evaluation requires the destination host owner"
                            );
                        }
                        Some(
                            Arc::clone(&host.experiment_slots)
                                .try_acquire_owned()
                                .context("all experiment slots are busy")?,
                        )
                    } else {
                        None
                    };
                    let run = if action == "launch" {
                        let run_id = receipt.unwrap_or_else(|| pilsner_domain::id("exprun"));
                        db.launch_local_experiment(
                            &definition.id,
                            &run_id,
                            &pilsner_domain::id("expattempt"),
                            &now,
                        )?
                        .0
                    } else {
                        let run_id = requested_run.context("select a run before controlling it")?;
                        anyhow::ensure!(
                            !run_id.starts_with("exprun_swarm_")
                                || matches!(action.as_str(), "cancel" | "emergencyStop"),
                            "control this experiment from its swarm"
                        );
                        if db.paired_measurement_receipt_for_run(&run_id)?.is_some() {
                            anyhow::ensure!(
                                actor.origin != access::Origin::Device
                                    && matches!(action.as_str(), "cancel" | "emergencyStop"),
                                "control this experiment from its paired swarm"
                            );
                        }
                        let latest = db
                            .experiment_runs(&definition.id)?
                            .into_iter()
                            .next()
                            .context("no experiment run")?;
                        anyhow::ensure!(latest.id == run_id, "stale experiment run");
                        db.control_experiment(
                            &run_id,
                            revision.context("missing experiment revision")?,
                            &action,
                            &now,
                        )?
                    };
                    if let Some(slot) = slot {
                        let attempt = db
                            .experiment_attempts(&run.id)?
                            .pop()
                            .context("missing experiment attempt")?;
                        let claimed = db
                            .claim_experiment_attempt(&run, &attempt.id)?
                            .context("stale experiment attempt")?;
                        // Hand off on the database actor so a disconnected launcher
                        // cannot strand an accepted run before execution starts.
                        let job = experiments::Job {
                            principal: actor,
                            capabilities,
                            definition,
                            run: claimed.clone(),
                            attempt: attempt.id,
                            cwd: workspace.cwd,
                        };
                        runtime.spawn(job.execute(host, slot));
                        return Ok(claimed);
                    }
                    db.reconcile_swarm_experiment(&run.id, &now)?;
                    Ok::<_, anyhow::Error>(run)
                })
                .await?;
            Ok(frame(
                "workspace.experiment.control.response",
                json!({"experimentId": m["experimentId"], "accepted": true, "run": result}),
            ))
        }
        "workspace.experiment.decision.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let run_id = m["runId"]
                .as_str()
                .context("missing experiment run ID")?
                .to_owned();
            let workspace_id =
                h.db.call({
                    let id = run_id.clone();
                    move |db| db.experiment_run_workspace(&id)
                })
                .await?;
            let role = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            anyhow::ensure!(role.can_edit(), "experiment decisions require editor role");
            let record = pilsner_domain::experiment::ExperimentDecisionRecord {
                id: pilsner_domain::id("expdecision"),
                run_id,
                decision: serde_json::from_value(serde_json::Value::String(
                    m["decision"]
                        .as_str()
                        .context("missing experiment decision")?
                        .to_owned(),
                ))?,
                reason: m["reason"]
                    .as_str()
                    .context("missing experiment decision reason")?
                    .to_owned(),
                actor_id: collaboration_actor_id(principal, capabilities)?,
                idempotency_key: m["idempotencyKey"]
                    .as_str()
                    .context("missing experiment idempotency key")?
                    .to_owned(),
                created_at: chrono::Utc::now().to_rfc3339(),
            };
            let (host, actor, request) = (Arc::clone(h), principal.clone(), m.clone());
            let decided =
                h.db.call(move |db| {
                    if actor.origin == access::Origin::Device {
                        let workspace =
                            db.workspace(&db.experiment_run_workspace(&record.run_id)?)?;
                        experiments::check_paired_workspace(
                            db, &host, &actor, &request, &workspace,
                        )?;
                    }
                    let run = db.experiment_run(&record.run_id)?;
                    let definition = db.experiment(&run.experiment_id)?;
                    experiments::check_paired_measurement_decision(
                        db,
                        &host,
                        &actor,
                        capabilities,
                        &request,
                        &run,
                        &record,
                    )?;
                    if run.status == pilsner_domain::experiment::ExperimentRunStatus::Paused
                        && record.decision == pilsner_domain::experiment::ExperimentDecision::Keep
                    {
                        let issuer = host.pairing_issuer.borrow().clone();
                        let workspace = db.workspace(&definition.workspace_id)?;
                        experiments::check_swarm_dispatch_grant(
                            db,
                            issuer.as_deref(),
                            &workspace,
                            &record.run_id,
                        )?;
                    }
                    if definition.sweep.is_some()
                        && record.decision == pilsner_domain::experiment::ExperimentDecision::Keep
                    {
                        let attempts = db.experiment_attempts(&record.run_id)?;
                        let result = attempts
                            .iter()
                            .find(|attempt| attempt.attempt == run.attempt_count)
                            .and_then(|attempt| attempt.sweep_result.as_ref())
                            .context("no completed parameter sweep to review")?;
                        result.validate(&definition)?;
                        anyhow::ensure!(
                            result.selected > 0
                                && request["sweepDigest"].as_str()
                                    == Some(&result.trials[result.selected].digest),
                            "confirm the exact winning candidate before keeping this sweep"
                        );
                    } else {
                        anyhow::ensure!(
                            request.get("sweepDigest").is_none(),
                            "unexpected sweep digest"
                        );
                    }
                    let decision = db.decide_experiment(&record)?;
                    db.reconcile_swarm_experiment(&record.run_id, &record.created_at)?;
                    Ok(decision)
                })
                .await?;
            Ok(frame(
                "workspace.experiment.decision.response",
                json!({"decision": decided.0, "applied": decided.1}),
            ))
        }
        "workspace.experiment.add_to_swarm.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let experiment_id = m["experimentId"]
                .as_str()
                .context("missing experiment ID")?
                .to_owned();
            let swarm_id = m["swarmId"]
                .as_str()
                .context("missing swarm ID")?
                .to_owned();
            let workspace_id =
                h.db.call({
                    let id = experiment_id.clone();
                    move |db| db.experiment_workspace(&id)
                })
                .await?;
            let role = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            anyhow::ensure!(
                role.can_edit(),
                "adding an experiment to a swarm requires editor role"
            );
            let requested_node_id = m["nodeId"].as_str().map(str::to_owned);
            let destination = h.server_id.clone();
            let node_id =
                h.db.call(move |db| {
                    db.attach_experiment_to_swarm(
                        &swarm_id,
                        &experiment_id,
                        requested_node_id.as_deref(),
                        &destination,
                    )
                })
                .await?;
            Ok(frame(
                "workspace.experiment.add_to_swarm.response",
                json!({"swarmId": m["swarmId"], "experimentId": m["experimentId"], "nodeId": node_id}),
            ))
        }
        "workspace.experiment.metric.record.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let metric: pilsner_domain::experiment::ExperimentMetric =
                serde_json::from_value(m["metric"].clone()).context("invalid experiment metric")?;
            let workspace_id =
                h.db.call({
                    let id = metric.run_id.clone();
                    move |db| db.experiment_run_workspace(&id)
                })
                .await?;
            let role = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            anyhow::ensure!(
                role.can_edit(),
                "experiment metric publication requires editor role"
            );
            let stored =
                h.db.call(move |db| db.record_experiment_metric(&metric))
                    .await?;
            Ok(frame(
                "workspace.experiment.metric.record.response",
                json!({"metric": stored}),
            ))
        }
        "workspace.experiment.artifact.record.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let artifact: pilsner_domain::experiment::ExperimentArtifact =
                serde_json::from_value(m["artifact"].clone())
                    .context("invalid experiment artifact")?;
            let workspace_id =
                h.db.call({
                    let id = artifact.run_id.clone();
                    move |db| db.experiment_run_workspace(&id)
                })
                .await?;
            let role = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            anyhow::ensure!(
                role.can_edit(),
                "experiment artifact publication requires editor role"
            );
            let stored =
                h.db.call(move |db| db.record_experiment_artifact(&artifact))
                    .await?;
            Ok(frame(
                "workspace.experiment.artifact.record.response",
                json!({"artifact": stored}),
            ))
        }
        "workspace.memory.access.request"
        | "workspace.memory.create.request"
        | "workspace.memory.search.request"
        | "workspace.memory.promote.request"
        | "workspace.memory.delete.request"
        | "workspace.memory.compact.request"
        | "workspace.memory.export.request"
        | "workspace.memory.retention.preview.request"
        | "workspace.memory.retention.apply.request" => {
            let (response, payload) = memory::handle(h, principal, m, kind, capabilities).await?;
            Ok(frame(response, payload))
        }
        "workspace.agent_graph.messages.list.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let workspace_id = m["workspaceId"]
                .as_str()
                .context("missing graph workspace ID")?
                .to_owned();
            let _ = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            let run_id = m["runId"].as_str().map(str::to_owned);
            let limit = m["limit"]
                .as_u64()
                .map(|value| u32::try_from(value).context("graph subscription limit is too large"))
                .transpose()?
                .unwrap_or(100);
            anyhow::ensure!(limit > 0, "graph subscription limit must be positive");
            let messages = h
                .db
                .call(move |db| db.agent_graph_messages(&workspace_id, run_id.as_deref(), limit))
                .await?;
            Ok(frame(
                "workspace.agent_graph.messages.list.response",
                json!({"workspaceId": m["workspaceId"], "messages": messages}),
            ))
        }
        "workspace.agent_graph.message.send.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let message: pilsner_domain::agent_graph::AgentGraphMessage =
                serde_json::from_value(m["message"].clone()).context("invalid graph message")?;
            let mut scoped = m.clone();
            scoped["workspaceId"] = json!(message.workspace_id);
            principal.check(h.policy.as_ref(), kind, &scoped)?;
            let role =
                collaboration_role_for(h, principal, capabilities, &message.workspace_id).await?;
            anyhow::ensure!(
                role.can_run_agent(),
                "graph message sending requires an agent-capable role"
            );
            let actor = collaboration_actor_id(principal, capabilities)?;
            anyhow::ensure!(
                actor == message.sender_id || role.can_edit(),
                "graph sender identity does not match the principal"
            );
            let events = h.events.clone();
            let stored =
                h.db.call(move |db| {
                    let stored = db.create_agent_graph_message(&message)?;
                    if stored.1 {
                        let _ = events.send(json!({"agentGraphChanged":stored.0.workspace_id}));
                    }
                    Ok(stored)
                })
                .await?;
            Ok(frame(
                "workspace.agent_graph.message.send.response",
                json!({"message": stored.0, "accepted": true}),
            ))
        }
        "capability_packages.python.request" => Ok(frame(
            "capability_packages.python.response",
            serde_json::to_value(
                capability_worker::dispatch(h, principal, capabilities, kind, m).await?,
            )?,
        )),
        "capability_packages.signers.request" => Ok(frame(
            "capability_packages.signers.response",
            capability_package_trust::signers(h, principal, capabilities, kind, m).await?,
        )),
        "capability_packages.list.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let _ = collaboration_actor_id(principal, capabilities)?;
            let enabled_only = m["enabledOnly"].as_bool().unwrap_or(false);
            let workspace_id = m["workspaceId"].as_str().map(str::to_owned);
            if let Some(workspace_id) = &workspace_id {
                let _ = collaboration_role_for(h, principal, capabilities, workspace_id).await?;
            } else {
                anyhow::ensure!(
                    capabilities.local_owner,
                    "listing organization capability packages requires host admin"
                );
            }
            let can_manage_signers = capability_worker::owner(principal, capabilities);
            let packages =
                h.db.call(move |db| {
                    let packages = match workspace_id {
                        Some(workspace_id) => {
                            db.list_capability_packages_for_workspace(enabled_only, &workspace_id)
                        }
                        None => db.list_capability_packages(enabled_only),
                    }?;
                    packages
                        .into_iter()
                        .map(|package| capability_package_trust::present(db, package))
                        .collect::<Result<Vec<_>>>()
                })
                .await?;
            Ok(frame(
                "capability_packages.list.response",
                json!({"packages": packages, "canManageSigners": can_manage_signers}),
            ))
        }
        "capability_packages.install.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let package: pilsner_domain::capability_package::CapabilityPackageManifest =
                serde_json::from_value(m["package"].clone())
                    .context("invalid capability package manifest")?;
            anyhow::ensure!(
                !capability_worker::reserved(&package.id)
                    && !package
                        .capabilities
                        .iter()
                        .any(|cap| cap == "worker:python"),
                "use the Python package approval flow"
            );
            if let Some(workspace_id) = &package.workspace_id {
                let role = collaboration_role_for(h, principal, capabilities, workspace_id).await?;
                anyhow::ensure!(
                    role.can_edit(),
                    "capability package installation requires editor role"
                );
            } else {
                anyhow::ensure!(
                    capabilities.local_owner,
                    "organization capability package installation requires host admin"
                );
            }
            let stored =
                h.db.call(move |db| {
                    let package = db.install_capability_package(&package)?;
                    capability_package_trust::present(db, package)
                })
                .await?;
            Ok(frame(
                "capability_packages.install.response",
                json!({"package": stored}),
            ))
        }
        "capability_packages.enable.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let id = m["id"]
                .as_str()
                .context("missing capability package ID")?
                .to_owned();
            let version = m["version"]
                .as_str()
                .context("missing capability package version")?
                .to_owned();
            let enabled = m["enabled"]
                .as_bool()
                .context("missing capability package enabled state")?;
            anyhow::ensure!(
                !capability_worker::reserved(&id)
                    || capability_worker::owner(principal, capabilities),
                "Python package changes require the local host owner"
            );
            let workspace_id = m["workspaceId"].as_str().map(str::to_owned);
            if let Some(workspace_id) = &workspace_id {
                let role = collaboration_role_for(h, principal, capabilities, workspace_id).await?;
                anyhow::ensure!(
                    role.can_edit(),
                    "capability package changes require editor role"
                );
            } else {
                anyhow::ensure!(
                    capabilities.local_owner,
                    "organization capability package changes require host admin"
                );
            }
            let package =
                h.db.call(move |db| {
                    let package = db.set_capability_package_enabled(
                        &id,
                        &version,
                        workspace_id.as_deref(),
                        enabled,
                    )?;
                    capability_package_trust::present(db, package)
                })
                .await?;
            Ok(frame(
                "capability_packages.enable.response",
                json!({"package": package}),
            ))
        }
        "capability_packages.lock.get.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let workspace_id = m["workspaceId"]
                .as_str()
                .context("missing workspace ID")?
                .to_owned();
            let _ = collaboration_role_for(h, principal, capabilities, &workspace_id).await?;
            let lock =
                h.db.call(move |db| db.capability_package_lock(&workspace_id))
                    .await?;
            Ok(frame(
                "capability_packages.lock.get.response",
                json!({"lock": lock}),
            ))
        }
        "capability_packages.lock.write.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let lock: pilsner_domain::capability_package::CapabilityPackageLock =
                serde_json::from_value(m["lock"].clone())
                    .context("invalid capability package lock")?;
            let role =
                collaboration_role_for(h, principal, capabilities, &lock.workspace_id).await?;
            anyhow::ensure!(
                role.can_edit(),
                "capability package lock changes require editor role"
            );
            let expected = m["expectedRevision"].as_i64();
            let host_owner = capability_worker::owner(principal, capabilities);
            let stored =
                h.db.call(move |db| {
                    if !host_owner {
                        let old = db.capability_package_lock(&lock.workspace_id)?;
                        capability_worker::check_lock_edit(old.as_ref(), &lock)?;
                    }
                    db.write_capability_package_lock(&lock, expected)
                })
                .await?;
            Ok(frame(
                "capability_packages.lock.write.response",
                json!({"lock": stored}),
            ))
        }
        "capability_packages.rollback.request" => {
            principal.check(h.policy.as_ref(), kind, m)?;
            let id = m["id"]
                .as_str()
                .context("missing capability package ID")?
                .to_owned();
            let version = m["version"]
                .as_str()
                .context("missing capability package version")?
                .to_owned();
            anyhow::ensure!(
                !capability_worker::reserved(&id)
                    || capability_worker::owner(principal, capabilities),
                "Python package rollback requires the local host owner"
            );
            let workspace_id = m["workspaceId"].as_str().map(str::to_owned);
            if let Some(workspace_id) = &workspace_id {
                let role = collaboration_role_for(h, principal, capabilities, workspace_id).await?;
                anyhow::ensure!(
                    role.can_edit(),
                    "capability package rollback requires editor role"
                );
            } else {
                anyhow::ensure!(
                    capabilities.local_owner,
                    "organization capability package rollback requires host admin"
                );
            }
            let package =
                h.db.call(move |db| {
                    let package =
                        db.rollback_capability_package(&id, &version, workspace_id.as_deref())?;
                    capability_package_trust::present(db, package)
                })
                .await?;
            Ok(frame(
                "capability_packages.rollback.response",
                json!({"package": package}),
            ))
        }
        "update_agent_request" => {
            let request = m.clone();
            let result =
                h.db.call(move |db| {
                    db.update_agent(&crate::dispatch::string(&request, "agentId")?, &request)
                })
                .await;
            if result.is_ok() {
                let _ = h
                    .events
                    .send(json!({"agentId":m["agentId"],"kind":"agent_configured"}));
            }
            Ok(frame(
                "update_agent_response",
                json!({"agentId":m["agentId"],"accepted":result.is_ok(),
                "error":result.err().map(|e|e.to_string())}),
            ))
        }
        "agent.detach.request" => {
            let result = agent_lifecycle::detach(h, principal, m).await;
            Ok(frame(
                "agent.detach.response",
                json!({"agentId":m["agentId"],"accepted":result.is_ok(),
                       "error":result.err().map(|error| error.to_string())}),
            ))
        }
        "workspace.title.set.request"
        | "workspace.pin.set.request"
        | "workspace.metadata.update.request"
        | "agent.metadata.update.request" => Ok(frame(
            &kind.replace(".request", ".response"),
            labels::annotate(h, m).await,
        )),
        name if schedules::handles(name) => Ok(schedules::handle(h, principal, m).await),
        "set_agent_mode_request" => {
            let result = h.configure_agent_mode(principal, m).await;
            let notice = matches!(result, Ok(true))
                .then(|| json!({"type":"info","message":"Mode change applies to the next turn."}));
            Ok(frame(
                "set_agent_mode_response",
                json!({"agentId":m["agentId"],"accepted":result.is_ok(),
                       "error":result.err().map(|e|e.to_string()),"notice":notice}),
            ))
        }
        "set_agent_model_request"
        | "set_agent_thinking_request"
        | "set_agent_feature_request"
        | "agent.config.apply.request" => Ok(frame(
            &kind.replace("request", "response"),
            h.configure_agent_wire(principal, m).await,
        )),
        "workspace.folder.request" => {
            ensure!(
                project_delete::valid_wire_id(req),
                "invalid folder request ID"
            );
            let result = h
                .projectless_workspace_request(principal, m, capabilities.local_owner)
                .await?;
            Ok(frame("workspace.folder.response", json!({"result":result})))
        }
        "subscription.release.request" => Ok(frame(
            "subscription.release.response",
            json!({"subscriptionId":m["subscriptionId"]}),
        )),
        "diagnostics.request" => {
            let summary = h.diagnostics(principal).await?;
            Ok(frame(
                "diagnostics.response",
                json!({"diagnostic":serde_json::to_string_pretty(&summary)?}),
            ))
        }
        "workspace.script.list.request"
        | "workspace.script.start.request"
        | "workspace.script.stop.request"
        | "start_workspace_script_request" => {
            let response = kind.replace("request", "response");
            let mut payload = match h
                .script_action(principal, kind, m, m["idempotencyKey"].as_str())
                .await
            {
                Ok(data) => data,
                Err(e) => json!({"workspaceId":m["workspaceId"],"error":format!("{e:#}")}),
            };
            if kind != "workspace.script.list.request" {
                payload["scriptName"] = m["scriptName"].clone();
            }
            if kind == "start_workspace_script_request" && payload.get("terminalId").is_none() {
                payload["terminalId"] = Value::Null;
            }
            Ok(frame(&response, payload))
        }
        "agent.timeline.search.request" | "agent.timeline.list_prompts.request" => {
            let id = super::dispatch::string(m, "agentId")?;
            let path = h.home.join("data/pilsner.db");
            let cursor = m["cursor"].as_i64().unwrap_or(0).max(0);
            let query = if kind == "agent.timeline.search.request" {
                Some(super::dispatch::string(m, "query")?)
            } else {
                None
            };
            let result = tokio::task::spawn_blocking(move || {
                Store::find_for(&path, &id, query.as_deref(), cursor, capabilities.rewind)
            })
            .await??;
            Ok(frame(&kind.replace(".request", ".response"), result))
        }
        "agent.fork_context.request" => {
            let mut result = match timeline::fork(h, principal, m, capabilities.rewind).await {
                Ok(value) => value,
                Err(e) => {
                    json!({"attachment":null,"itemCount":0,"boundaryCursor":m["boundaryCursor"],
                    "boundaryMessageId":m["boundaryMessageId"],"error":e.to_string()})
                }
            };
            result["agentId"] = m["agentId"].clone();
            if result.get("error").is_none() {
                result["error"] = Value::Null;
            }
            Ok(frame("agent.fork_context.response", result))
        }
        "agent.rewind.request" => {
            let args = json!({"id":m["agentId"],"messageId":m["messageId"],"mode":m["mode"]});
            let result = h.rewind(principal, "agent.rewind", &args, &key).await;
            Ok(frame(
                "agent.rewind.response",
                json!({"agentId":m["agentId"],"ok":result.is_ok(),"error":result.err().map(|e|e.to_string())}),
            ))
        }
        "fetch_agent_timeline_request" => {
            let mut items = capabilities.timeline_items;
            items.claude_plans &= m["agentId"]
                .as_str()
                .is_some_and(|id| h.plan_visible_to(principal, id));
            let mut history = timeline::history(h, m, items, capabilities.rewind).await;
            // The embedded agent replaces the live permission view on reconnect.
            if m["logActivity"] != true {
                h.reveal_pending_plans(principal, &mut history["agent"])
                    .await;
            }
            Ok(frame("fetch_agent_timeline_response", history))
        }
        "provider_diagnostic_request" => {
            let provider = super::dispatch::string(m, "provider")?;
            let report = h.provider_diagnostic(&provider).await?;
            principal.check(h.policy.as_ref(), kind, m)?;
            Ok(frame("provider_diagnostic_response", report))
        }
        "list_available_providers_request"
        | "list_provider_models_request"
        | "list_provider_modes_request" => {
            let snapshot = h.provider_snapshot(m, Discovery::Cached).await?;
            let now = &snapshot.generated_at;
            if kind == "list_available_providers_request" {
                let providers = snapshot.entries.iter()
                    .filter(|entry| capabilities.providers.includes(&entry.provider))
                    .map(|p|json!({"provider":p.provider,"available":p.enabled && p.status!=pilsner_catalog::Status::Unavailable})).collect::<Vec<_>>();
                return Ok(frame(
                    "list_available_providers_response",
                    json!({"providers":providers,"fetchedAt":now,"error":null}),
                ));
            }
            let entry = snapshot
                .entries
                .iter()
                .find(|p| m["provider"] == p.provider)
                .context("unknown provider")?;
            let mut result = json!({"provider":entry.provider,"fetchedAt":entry.fetched_at.as_ref().unwrap_or(now),"error":entry.error});
            if kind == "list_provider_models_request" {
                result["models"] = json!(entry.models);
            } else {
                result["modes"] = serde_json::to_value(compact::modes_for_client(
                    &entry.modes,
                    capabilities.providers.encoding.custom_mode_icons,
                ))?;
            }
            Ok(frame(&kind.replace("_request", "_response"), result))
        }
        "workspace.archive.list.request" => {
            let permit = h
                .archive_queries
                .clone()
                .try_acquire_owned()
                .context("archive search busy; retry")?;
            let path = h.home.join("data/pilsner.db");
            let request = m.clone();
            let payload = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                Store::archived_workspaces(&path, &request)
            })
            .await??;
            principal.check(h.policy.as_ref(), kind, m)?;
            Ok(frame("workspace.archive.list.response", payload))
        }
        "workspace.recovery.inspect.request" => {
            let id = super::dispatch::string(m, "workspaceId")?;
            principal.check(h.policy.as_ref(), kind, m)?;
            let state = archive::inspect(h, principal, &id).await?;
            principal.check(h.policy.as_ref(), kind, m)?;
            Ok(frame(
                "workspace.recovery.inspect.response",
                json!({"state":state}),
            ))
        }
        "archive_workspace_request"
        | "workspace.archive.undo.request"
        | "workspace.recovery.restore.request" => {
            let id = super::dispatch::string(m, "workspaceId")?;
            let archive = kind == "archive_workspace_request";
            let method = if archive {
                "workspace.archive"
            } else {
                "workspace.restore"
            };
            let outcome = h.dispatch(principal, method, json!({"id":id}), key).await;
            let mut payload =
                json!({"workspaceId":id,"error":outcome.as_ref().err().map(|e|e.to_string())});
            if archive {
                payload["archivedAt"] = outcome.ok().unwrap_or_default()["archivedAt"].clone();
                payload["removedDirectory"] = json!(false);
            } else {
                payload["accepted"] = json!(outcome.is_ok());
            }
            Ok(frame(&kind.replace("request", "response"), payload))
        }
        "fetch_recent_provider_sessions_request" => {
            let mut fields = m
                .as_object()
                .context("Invalid session list request")?
                .clone();
            fields.remove("requestId");
            fields.remove("type");
            Ok(
                match h
                    .recent_sessions(principal, Value::Object(fields), true)
                    .await
                {
                    Ok(result) => frame("fetch_recent_provider_sessions_response", result),
                    Err(_) => frame(
                        "rpc_error",
                        json!({
                            "requestType":kind,"code":"session_listing_failed",
                            "error":"Could not list saved sessions. Open a registered workspace on the local host and retry."
                        }),
                    ),
                },
            )
        }
        "import_agent_request" => {
            let result: Result<Value> = async {
                let mut fields = m.as_object().context("Invalid import request")?.clone();
                for name in ["requestId", "idempotencyKey", "type"] {
                    fields.remove(name);
                }
                let agent = h.import_agent(principal, Value::Object(fields), key, true).await?;
                let id = agent.id.clone();
                let count = h.db.call(move |db| agent_reload::projected_len(db, &id)).await?;
                let agent = timeline::snapshot_for(h, agent.id).await?;
                Ok(json!({"status":"agent_resumed","agentId":agent["id"],"agent":agent,"timelineSize":count}))
            }.await;
            Ok(match result {
                Ok(body) => frame("status", body),
                Err(_) => frame(
                    "status",
                    json!({"status":"agent_create_failed",
                    "errorCode":"AGENT_IMPORT_FAILED",
                    "error":"Could not confirm the import. Check that the session belongs to this workspace and is not already attached."}),
                ),
            })
        }
        "refresh_agent_request" => {
            let result = h
                .reload_agent(principal, json!({"args":{"id":m["agentId"]}}), true)
                .await;
            Ok(match result {
                Ok(mut receipt) => {
                    receipt["status"] = json!("agent_refreshed");
                    frame("status", receipt)
                }
                Err(e) => frame(
                    "rpc_error",
                    json!({"requestType":kind,"code":"agent_refresh_failed","error":e.to_string()}),
                ),
            })
        }
        "delete_agent_request" => {
            let valid = project_delete::valid_wire_id(req)
                && m.get("idempotencyKey")
                    .is_none_or(project_delete::valid_wire_id)
                && m.as_object().is_some_and(|fields| {
                    fields.keys().all(|k| {
                        matches!(
                            k.as_str(),
                            "type" | "requestId" | "agentId" | "idempotencyKey"
                        )
                    })
                });
            if valid
                && h.delete_agent(principal, &json!({"id":m["agentId"]}), key, true)
                    .await
                    .is_ok()
            {
                Ok(frame("agent_deleted", json!({"agentId":m["agentId"]})))
            } else {
                Ok(frame(
                    "rpc_error",
                    json!({"requestType":kind,"code":"agent_delete_failed",
                    "error":"Could not remove the agent. Check local access, pending work and dependencies."}),
                ))
            }
        }
        "archive_agent_request" => {
            let id = super::dispatch::string(m, "agentId")?;
            let result = h
                .dispatch(principal, "agent.archive", json!({"id":id}), key)
                .await;
            Ok(match result {
                Ok(receipt) => frame(
                    "agent_archived",
                    json!({"agentId":id, "archivedAt":receipt["archivedAt"], "requestId":m["requestId"]}),
                ),
                Err(e) => frame(
                    "rpc_error",
                    json!({"requestType":kind,"error":e.to_string()}),
                ),
            })
        }
        "fetch_agent_history_request" => {
            let request = m.clone();
            let result = h.db.call(move |db| db.history(&request)).await;
            let history = match result {
                Ok(page) => page,
                Err(e) => {
                    return Ok(frame(
                        "rpc_error",
                        json!({"requestType":kind,"error":e.to_string()}),
                    ));
                }
            };
            let mut entries = Vec::with_capacity(history.entries.len());
            for row in history.entries {
                entries.push(directory::agent_item(h, row).await);
            }
            principal.check(h.policy.as_ref(), kind, m)?;
            Ok(frame(
                "fetch_agent_history_response",
                json!({"entries":entries,
                "pageInfo":{"hasMore":history.next.is_some(),"nextCursor":history.next,"prevCursor":null}}),
            ))
        }
        "resume_agent_request" => Ok(agent_resume::resume_reply(h, principal, m).await),
        "cancel_agent_request" => Ok(agent_resume::cancel_reply(h, principal, m).await),
        "fetch_agent_request" => {
            let id = super::dispatch::string(m, "agentId")?;
            let mut agent = timeline::snapshot_for(h, id.clone()).await?;
            h.reveal_pending_plans(principal, &mut agent).await;
            Ok(frame(
                "fetch_agent_response",
                json!({"agentId":id,"agent":agent,"error":null}),
            ))
        }
        "agent.create.request" | "create_agent_request" => {
            let result = directory::create(h, principal, m, m["workspaceId"].as_str(), &key).await;
            Ok(match (kind, result) {
                ("create_agent_request", Ok(agent)) => frame(
                    "status",
                    json!({"status":"agent_created","agentId":agent["id"],"agent":agent}),
                ),
                ("create_agent_request", Err(e)) => frame(
                    "status",
                    json!({"status":"agent_create_failed","error":e.to_string()}),
                ),
                (_, Ok(agent)) => {
                    frame("agent.create.response", json!({"agent":agent,"error":null}))
                }
                (_, Err(e)) => frame(
                    "agent.create.response",
                    json!({"agent":null,"error":e.to_string()}),
                ),
            })
        }
        "workspace.setup.run.request" => {
            let id = super::dispatch::string(m, "workspaceId")?;
            ensure!(
                req.as_str()
                    .is_some_and(|s| !s.is_empty() && s.len() <= 512)
                    && !id.is_empty()
                    && id.len() <= 256,
                "invalid workspace setup request"
            );
            let result = h
                .start_workspace_setup(principal, &id, capabilities.local_owner)
                .await;
            Ok(frame(
                "workspace.setup.run.response",
                json!({
                    "workspaceId":id, "started":matches!(result, Ok(true)),
                    "error":result.err().map(|_| "Setup requires a blocked managed worktree, trusted source and checkout, and permission to run scripts.")
                }),
            ))
        }
        "workspace_setup_status_request" | "workspace.setup.subscribe.request" => {
            let kind = if kind == "workspace_setup_status_request" {
                "workspace_setup_status_response"
            } else {
                "workspace.setup.subscribe.response"
            };
            Ok(frame(kind, managed::setup(h, m).await?))
        }
        "workspace.create.request" => {
            let mut result = creation::provision(h, principal, m, &key).await.unwrap_or_else(
                |error| json!({"workspace":null,"setupTerminalId":null,"error":error.to_string()}),
            );
            if m["agent"].is_object()
                && result["error"].is_null()
                && result["setupSkippedReason"].is_null()
                && let Some(id) = result["workspace"]["id"].as_str()
            {
                principal.check(h.policy.as_ref(), "agent.create.request", &m["agent"])?;
                let initial_key = if m["source"]["kind"] == "worktree" {
                    format!("initial-{}", managed::operation_key(&key)?)
                } else {
                    key
                };
                match directory::create(h, principal, &m["agent"], Some(id), &initial_key).await {
                    Ok(agent) => result["agent"] = agent,
                    Err(error) => result["error"] = json!(error.to_string()),
                }
            }
            Ok(frame("workspace.create.response", result))
        }
        "agent.provider.switch.request" => {
            let mut payload = match h.switch_provider(principal, m).await {
                Ok(receipt) => receipt,
                Err(e) => json!({"agentId":m["agentId"],"accepted":false,"error":e.to_string()}),
            };
            if let Some(id) = payload["agentId"].as_str()
                && payload["accepted"] == true
                && let Ok(agent) = timeline::snapshot_for(h, id.to_owned()).await
            {
                payload["agent"] = agent;
            }
            Ok(frame("agent.provider.switch.response", payload))
        }
        "send_agent_message_request" => {
            let source = m.get("sourceAgentId").is_some();
            let behavior = match (
                source,
                capabilities.agent_behaviors,
                m.get("activeTurnBehavior"),
            ) {
                (true, false, Some(request)) if request == "steer" => json!("queue"),
                (_, _, Some(request)) => request.clone(),
                (true, true, None) => json!("steer"),
                (true, false, None) => json!("queue"),
                (false, _, None) => json!("interrupt"),
            };
            let mut args = json!({"id":m["agentId"],"prompt":m["text"],"clientMessageId":m["messageId"],
                "activeTurnBehavior":behavior,"images":m["images"],"attachments":m["attachments"]});
            for field in ["sourceAgentId", "sourceAgentServerId", "sessionMode"] {
                if let Some(value) = m.get(field) {
                    args[field] = value.clone();
                }
            }
            let result = h
                .dispatch(
                    principal,
                    "agent.send",
                    args,
                    m["messageId"].as_str().map(str::to_owned).unwrap_or(key),
                )
                .await;
            let result = match result {
                Ok(value) => value,
                Err(e) => {
                    return Ok(frame(
                        "send_agent_message_response",
                        json!({"agentId":m["agentId"],"accepted":false,"error":e.to_string()}),
                    ));
                }
            };
            let mut reply = json!({"agentId":m["agentId"],"accepted":true,"messageId":m.get("messageId").unwrap_or(&result["messageId"]),"error":null});
            if source && result["deliveryStatus"] == "queued" {
                reply["guidance"] = json!(
                    "Queued for the recipient. Check the queue before retrying or promoting the message."
                );
            }
            for field in ["deliveryStatus", "activeTurnBehavior"] {
                if let Some(value) = result.get(field) {
                    reply[field] = value.clone();
                }
            }
            Ok(frame("send_agent_message_response", reply))
        }
        "project.remove.preview.request" => {
            let id = super::dispatch::string(m, "projectId")?;
            ensure!(
                project_delete::valid_wire_id(&json!(id)),
                "invalid project ID"
            );
            let result = h.preview_project_retirement(principal, &id).await;
            Ok(frame(
                "project.remove.preview.response",
                json!({
                    "projectId":id, "plan":result.as_ref().ok(),
                    "error":result.err().map(|error| error.to_string()),
                }),
            ))
        }
        "project.remove.request" => {
            let id = &m["projectId"];
            let result = if project_delete::valid_wire_id(id)
                && project_delete::valid_wire_id(req)
                && m.get("idempotencyKey")
                    .is_none_or(project_delete::valid_wire_id)
            {
                if let Some(input) = m.get("plan") {
                    let plan = serde_json::from_value::<pilsner_storage::ProjectRemovalPlan>(
                        input.clone(),
                    )?;
                    ensure!(
                        plan.workspaces.len() <= 64
                            && plan.agents.len() <= 256
                            && plan.running.len() <= 256
                            && plan.terminals.len() <= 256,
                        "invalid project removal plan"
                    );
                    h.retire_project(principal, id.as_str().unwrap(), &key, plan)
                        .await
                        .map(|ids| json!({"removedWorkspaceIds":ids}))
                } else {
                    h.delete_project(principal, &json!({"projectId":id}), &key, true)
                        .await
                }
            } else {
                return Ok(protocol_error(
                    &Value::Null,
                    "Invalid project removal request",
                ));
            };
            Ok(frame(
                "project.remove.response",
                json!({
                    "projectId":id,"accepted":result.is_ok(),
                    "removedWorkspaceIds":result.as_ref().ok()
                        .map(|result| result["removedWorkspaceIds"].clone()).unwrap_or_else(||json!([])),
                    "error":result.err().map(|error|error.to_string()),
                }),
            ))
        }
        "project.rename.request" => {
            let result = h.rename_project(m).await;
            let payload = match result {
                Ok(name) => {
                    json!({"projectId":m["projectId"],"customName":name,"accepted":true,"error":null})
                }
                Err(e) => {
                    json!({"projectId":m["projectId"],"customName":null,"accepted":false,"error":e.to_string()})
                }
            };
            Ok(frame("project.rename.response", payload))
        }
        "fetch_workspace_request" | "fetch_workspaces_request" | "fetch_agents_request" => {
            let payload = directory::fetch_for(
                h,
                m,
                capabilities.background_agents,
                capabilities.providers.all,
            )
            .await;
            principal.check(h.policy.as_ref(), kind, m)?;
            Ok(match payload {
                Ok(data) => frame(&kind.replace("request", "response"), data),
                Err(e) => frame(
                    "rpc_error",
                    json!({"requestType":kind,"error":e.to_string()}),
                ),
            })
        }
        _ => anyhow::bail!("unsupported request {kind}"),
    }
}

fn collaboration_actor_id(
    principal: &access::Principal,
    capabilities: RequestCapabilities,
) -> Result<String> {
    if capabilities.local_owner {
        return Ok("local-owner".to_owned());
    }
    principal
        .session
        .as_deref()
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("collaboration requires an authenticated subject"))
}

async fn collaboration_role_for(
    h: &Arc<Host>,
    principal: &access::Principal,
    capabilities: RequestCapabilities,
    workspace_id: &str,
) -> Result<pilsner_domain::collaboration::CollaborationRole> {
    if capabilities.local_owner {
        return Ok(pilsner_domain::collaboration::CollaborationRole::Admin);
    }
    let subject_id = collaboration_actor_id(principal, capabilities)?;
    let workspace_id = workspace_id.to_owned();
    let membership =
        h.db.call(move |db| db.collaboration_membership(&workspace_id, &subject_id))
            .await?;
    live_collaboration_role(membership)
}

fn collaboration_role_in_store(
    db: &pilsner_storage::Store,
    principal: &access::Principal,
    capabilities: RequestCapabilities,
    workspace_id: &str,
) -> Result<pilsner_domain::collaboration::CollaborationRole> {
    if capabilities.local_owner {
        return Ok(pilsner_domain::collaboration::CollaborationRole::Admin);
    }
    let subject_id = collaboration_actor_id(principal, capabilities)?;
    live_collaboration_role(db.collaboration_membership(workspace_id, &subject_id)?)
}

fn live_collaboration_role(
    membership: Option<pilsner_domain::collaboration::WorkspaceMembership>,
) -> Result<pilsner_domain::collaboration::CollaborationRole> {
    let membership = membership.context("workspace collaboration membership required")?;
    anyhow::ensure!(
        !membership.revoked,
        "workspace collaboration membership revoked"
    );
    if let Some(expires_at) = membership.expires_at.as_deref() {
        let expiry = chrono::DateTime::parse_from_rfc3339(expires_at)
            .context("invalid collaboration membership expiry")?;
        anyhow::ensure!(
            expiry > chrono::Utc::now(),
            "workspace collaboration membership expired"
        );
    }
    Ok(membership.role)
}

fn collaboration_role(value: &str) -> Result<pilsner_domain::collaboration::CollaborationRole> {
    match value {
        "viewer" => Ok(pilsner_domain::collaboration::CollaborationRole::Viewer),
        "participant" => Ok(pilsner_domain::collaboration::CollaborationRole::Participant),
        "editor" => Ok(pilsner_domain::collaboration::CollaborationRole::Editor),
        "admin" => Ok(pilsner_domain::collaboration::CollaborationRole::Admin),
        "agent" => Ok(pilsner_domain::collaboration::CollaborationRole::Agent),
        _ => anyhow::bail!("invalid collaboration role"),
    }
}

fn collaboration_subject_kind(
    value: &str,
) -> Result<pilsner_domain::collaboration::CollaborationSubjectKind> {
    match value {
        "person" => Ok(pilsner_domain::collaboration::CollaborationSubjectKind::Person),
        "agent" => Ok(pilsner_domain::collaboration::CollaborationSubjectKind::Agent),
        "device" => Ok(pilsner_domain::collaboration::CollaborationSubjectKind::Device),
        _ => anyhow::bail!("invalid collaboration subject kind"),
    }
}

pub(super) async fn session(
    socket: axum::extract::ws::WebSocket,
    h: Arc<Host>,
    upgrade: password::Upgrade,
    browser_origin: Option<axum::http::HeaderValue>,
    mut ingress: Option<crate::tailscale::Ingress>,
) {
    let mut ws = WebSocket::new(socket);
    let mut stop = h.stop.subscribe();
    if *stop.borrow() {
        return;
    }
    let Ok(Admission {
        client_id,
        mobile,
        providers: catalog_caps,
        mut server_info,
        password_socket: _password_socket,
        capabilities,
        origin,
        identity,
        desktop_issuer,
        desktop_host,
        local_owner,
        mut password_lease,
        client_entry,
    }) = authenticate(&mut ws, &h, upgrade, ingress.as_ref()).await
    else {
        return;
    };
    let principal = access::Principal {
        origin,
        session: identity.as_deref().map(Into::into),
    };
    ws.provider_requests = principal.can_review_provider_requests();
    let tailnet = ingress.is_some();
    let (_tunnel_owner, tunnel_lease) = tokio::sync::watch::channel(());
    let mut push = mobile_push::Socket::new(password_lease.clone(), ingress.clone());
    let mut terminals: Option<TerminalBridge> = None;
    let mut files = pilsner_workspace_bridge::Session::default();
    let mut transfers = file_stream::Transfers::default();
    let mut managed_files = pilsner_workspace_bridge::Session::default();
    let mut queues = queue::Queues::default();
    let mut incoming = upload_frames::Uploads::default();
    let mut creations = creation::Requests::new();
    let mut waits = finish::Waits::default();
    let mut script_waits = tokio::task::JoinSet::new();
    let mut script_wait_ids = HashSet::new();
    let mut archives = archive::Archives::default();
    let mut agent_graph = agent_graph::Socket::default();
    let mut graph_tick = tokio::time::interval(Duration::from_millis(10));
    graph_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut browser_host = browser_hosts::Socket::default();
    let mut browser_requests = tokio::task::JoinSet::new();
    let mut refresh = tokio::time::interval(Duration::from_secs(2));
    let mut watched_checkout_status = checkout_status::Watches::default();
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut revalidate = tokio::time::interval(Duration::from_secs(5));
    let authorized = |method: &str, input: &Value| {
        h.policy
            .authorize(origin, identity.as_deref(), method, input)
    };
    let mut updates = h.events.subscribe();
    let mut client_changes = h.presence.1.subscribe();
    let client_entry = client_entry.and_then(|entry| h.presence.1.connect(entry));
    let mut client_observation = client_presence::Observation::default();
    let mut speaker = voice::Listener::default();
    let mut dictation = dictation::Session::default();
    let mut tunnel_exposures = tunnel_exposures::Socket::default();
    let mut speech = tokio::task::JoinSet::<Value>::new();
    let mut probes = tokio::task::JoinSet::<(Arc<()>, Value)>::new();
    let mut refresh_admissions =
        tokio::task::JoinSet::<(Value, Result<dispatch::ProviderRefresh>)>::new();
    let mut catalog_dirty = false;
    let mut project_requests = tokio::task::JoinSet::<Value>::new();
    let mut question_requests = questions::Requests::default();
    let mut close_requests = tokio::task::JoinSet::<Value>::new();
    let mut paired = paired_hosts::Socket::default();
    let mut host_probes = paired_hosts::probe::Probes::default();
    let mut host_join = paired_hosts::join::Join::default();
    let mut routes = paired_hosts::routes::Routes::default();
    let mut hub_requests = hub_status::Requests::default();
    let mut settings_edits = daemon_settings::Edits::default();
    let mut forge_reads = tokio::task::JoinSet::<Result<forge::Read, Value>>::new();
    let mut reloads = tokio::task::JoinSet::<Value>::new();
    let mut project_list = tokio::task::JoinSet::<Value>::new();
    let icon_snapshots = project_icons::Snapshots::default();
    let mut status_requests = tokio::task::JoinSet::<(Value, Value)>::new();
    let mut provider_queries = tokio::task::JoinSet::<(Value, Value)>::new();
    let mut usage = tokio::task::JoinSet::<Vec<Value>>::new();
    let mut watches = HashSet::new();
    let presence = h.presence.connect(mobile);
    let request_caps = RequestCapabilities {
        local_owner,
        providers: catalog_caps,
        timeline_items: timeline::ItemCapabilities::from_client(&capabilities),
        agent_behaviors: capabilities["agent_active_turn_behaviors"] == true,
        background_agents: capabilities["background_agents"] == true,
        rewind: capabilities["timeline_rewind_operations"] == true,
    };
    let mut subs = subscriptions::Subscriptions {
        owned: capabilities["owned_subscriptions"] == true,
        selective: capabilities["selective_agent_timeline"] == true,
        explicit_events: capabilities["explicit_event_subscriptions"] == true,
        project_updates: capabilities["project_updates"] == true,
        rewind: request_caps.rewind,
        timeline_items: request_caps.timeline_items,
        background_agents: request_caps.background_agents,
        all_providers: catalog_caps.all,
        setup_observation: capabilities["workspace_setup_observation"] == true,
        setup_blocked: capabilities["workspace_setup_blocked"] == true,
        ..Default::default()
    };
    let mut daemon_update = daemon_update::Operation::default();
    let mut interact_pairing = pairing::InteractReview::default();
    #[cfg(unix)]
    let mut pickup_review = hub_pickup::Review::default();
    #[cfg(unix)]
    let mut swarm_review = hub_swarm::Review::default();
    loop {
        if password_lease
            .as_ref()
            .is_some_and(|lease| lease.has_changed().unwrap_or(true))
        {
            hello::close(&mut ws, 4401, "Password changed").await;
            break;
        }
        tokio::select! {
            _=stop.changed()=>break,
            event=daemon_update.next()=>{
                match daemon_update.deliver(&h,&principal,local_owner,&mut ws,event).await {
                    Ok(false)=>{},
                    Ok(true)|Err(_)=>break,
                }
            },
            _=async {
                if let Some(ingress) = &mut ingress { ingress.closed().await; }
                else { std::future::pending::<()>().await; }
            }=>break,
            changed=client_changes.changed(),if client_observation.observing()=>{
                if changed.is_err(){break;}
                let allowed=client_presence::authorized(&h,&principal,local_owner);
                if let Some(frame)=client_observation.changed(&h.presence.1,client_entry.as_ref(),allowed)
                    && send(&mut ws,frame).await.is_err(){break;}
            },
            Some(frame)=transfers.next(),if !transfers.idle()=>{
                if output(&mut ws,frame).await.is_err(){break;}
            },
            _=password::revoked(&mut password_lease)=>{
                hello::close(&mut ws, 4401, "Password changed").await;
                break;
            },
            changed=tunnel_exposures.next()=>{
                if tunnel_exposures.deliver(&h,&principal,&mut ws,changed).await.is_err(){break;}
            },
            transcript=dictation.next()=>{
                if let Some(reply)=transcript.response(&h,&principal).await
                    && send(&mut ws,reply).await.is_err(){break;}
            }
            arrival=speaker.incoming()=>{
                let frame = match arrival {
                    voice::Arrival::Playback(audio) => match speaker.deliver(&principal,*audio).await {
                        Ok(data)=>session_frame("audio_output",data),
                        Err(_)=>continue,
                    },
                    voice::Arrival::Transcript(result)=>match speaker.spoken(&principal,result).await {
                        Ok(data)=>session_frame("transcription_result",data),
                        Err(_)=>protocol_error(&Value::Null,"Voice input could not be delivered"),
                    }
                };
                if send(&mut ws,frame).await.is_err(){break;}
            },
            result=speech.join_next(),if !speech.is_empty()=>{
                let Some(Ok(frame))=result else{break};
                if send(&mut ws,frame).await.is_err(){break;}
            },
            _=waits.deadline()=>{
                if waits.expire(&h,&principal,&mut ws).await.is_err(){break;}
            },
            result=provider_queries.join_next(),if !provider_queries.is_empty()=>{
                let Some(Ok((request,frame)))=result else{break};
                if authorized(request["type"].as_str().unwrap_or_default(),&request).is_err(){break;}
                if send(&mut ws,frame).await.is_err(){break;}
            },
            result=usage.join_next(),if !usage.is_empty()=>{
                let Some(Ok(frames))=result else{break};
                if authorized("usage.list_reports.request",&Value::Null).is_err(){break;}
                for message in frames {
                    if send(&mut ws,json!({"type":"session","message":message})).await.is_err(){return;}
                }
            },
            result=status_requests.join_next(),if !status_requests.is_empty()=>{
                let Some(Ok((request,mut frame)))=result else{break};
                if frame["message"]["type"]=="daemon.get_status.response"
                    && !daemon_status::readable(&h,&principal,&request) {
                    frame=daemon_status::error(&request,"access_denied","Daemon status denied");
                }
                if send(&mut ws,frame).await.is_err(){break;}
            },
            result=question_requests.next(),if !question_requests.is_empty()=>{
                let Some(reply)=result else{break};
                let frame = reply.deliver(&h,&principal,local_owner).await;
                if send(&mut ws, frame).await.is_err(){break;}
            },
            result=project_list.join_next(),if !project_list.is_empty()=>{
                let Some(Ok(frame))=result else{break};
                if authorized("project.list.request",&Value::Null).is_err() || send(&mut ws,frame).await.is_err(){break;}
            },
            result=forge_reads.join_next(),if !forge_reads.is_empty()=>{
                let Some(Ok(reply))=result else{break};
                let frame = match reply {
                    Ok(reply) => reply.deliver(&h,&principal,password_lease.as_ref()).await,
                    Err(problem) => problem,
                };
                if authorized("connect",&Value::Null).is_err() || send(&mut ws,frame).await.is_err(){break;}
            },
            frame=creations.next()=>{
                if !creation::may_deliver(&h,&principal,&frame) || send(&mut ws,frame).await.is_err(){break;}
            }
            reply=settings_edits.next()=>{
                let frame = reply.frame(&h,&principal,local_owner).await;
                if send(&mut ws,frame).await.is_err(){break;}
            },
            result=paired.next(&h,&principal,local_owner,!subs.paired_hosts.is_empty())=>{
                let Some(reply)=result else{break};
                if paired.deliver(&h,&principal,local_owner,&mut subs,&mut ws,reply).await.is_err(){break;}
            },
            reply=host_probes.next(&h,&principal,local_owner)=>{
                let Some(frame)=reply else{break};
                if send(&mut ws,frame).await.is_err(){break;}
            },
            frame=host_join.next(&h,&principal,local_owner)=>{
                if send(&mut ws,frame).await.is_err(){break;}
            },
            frame=routes.next(&h,&principal,local_owner)=>{
                use paired_hosts::routes::RoutedOutput;
                let result = match frame {
                    RoutedOutput::Json(frame) => send(&mut ws,frame).await,
                    RoutedOutput::Binary(bytes) => match tokio::time::timeout(
                        Duration::from_secs(10), ws.send(Message::Binary(bytes.into())),
                    ).await {
                        Ok(result) => result,
                        Err(error) => Err(error.into()),
                    },
                };
                if result.is_err(){break;}
            },
            job=browser_host.next()=>{
                if let Some(frame)=job.frame(&h,&principal,desktop_host)
                    && send(&mut ws,frame).await.is_err(){break;}
            },
            result=browser_requests.join_next(),if !browser_requests.is_empty()=>{
                if let Some(Ok(reply))=result
                    && (authorized("connect",&Value::Null).is_err() || send(&mut ws,reply).await.is_err()){break;}
            },
            result=hub_requests.jobs.join_next(),if !hub_requests.jobs.is_empty()=>{
                let Some(Ok(reply))=result else{break};
                if hub_requests.deliver(&h,&principal,local_owner,&mut ws,reply).await.is_err(){break;}
            },
            result=close_requests.join_next(),if !close_requests.is_empty()=>{
                let Some(Ok(frame))=result else{break};
                if authorized("connect",&Value::Null).is_err()
                    || password_lease.as_ref().is_some_and(|lease| !matches!(lease.has_changed(),Ok(false)))
                {break;}
                let frame=if authorized(close_items::REQUEST,&Value::Null).is_err() {
                    close_items::denied(&frame["message"]["payload"]["requestId"])
                } else {frame};
                if send(&mut ws,frame).await.is_err(){break;}
            },
            result=project_requests.join_next(),if !project_requests.is_empty()=>{
                let Some(Ok(frame))=result else{break};
                if authorized("connect", &Value::Null).is_err() || send(&mut ws,frame).await.is_err(){break;}
            },
            result=script_waits.join_next(),if !script_waits.is_empty()=>{
                let Some(Ok((id, frame)))=result else{break};
                script_wait_ids.remove(&id);
                if authorized("connect",&Value::Null).is_err()
                    || password_lease.as_ref().is_some_and(|lease| !matches!(lease.has_changed(),Ok(false)))
                    || send(&mut ws,frame).await.is_err()
                {break;}
            },
            result=reloads.join_next(),if !reloads.is_empty()=>{
                let Some(Ok(frame))=result else{break};
                if authorized("connect", &Value::Null).is_err() || send(&mut ws,frame).await.is_err(){break;}
            },
            _=std::future::ready(()),if catalog_dirty && probes.len()<8=>{
                catalog_dirty=false;
                if subs.listeners("providers_snapshot_update").next().is_some()
                    && authorized("get_providers_snapshot_request",&Value::Null).is_ok() {
                    let host=h.clone();
                    probes.spawn(async move {
                        let revision=host.config.read().await.launch_revision.clone();
                        let request=json!({});
                        let frame=match host.provider_snapshot(&request,Discovery::Cached).await {
                            Ok(snapshot)=>catalog_frame("providers_snapshot_update",&request,snapshot,catalog_caps),
                            Err(_)=>protocol_error(&Value::Null,"Could not read the updated provider catalog"),
                        };
                        (revision,frame)
                    });
                }
            },
            admission=refresh_admissions.join_next(),if !refresh_admissions.is_empty()=>{
                let Some(Ok((request, admission)))=admission else{break};
                let id=&request["requestId"];
                if authorized("connect",&Value::Null).is_err(){break;}
                if authorized(CATALOG_REFRESH,&request).is_err(){
                    if send(&mut ws,catalog_error(CATALOG_REFRESH,id,"forbidden","Provider refresh is not allowed.")).await.is_err(){break;}
                    continue;
                }
                let Ok((context, selected))=admission else{
                    if send(&mut ws,catalog_error(CATALOG_REFRESH,id,"provider_catalog_unavailable","Provider catalog unavailable for this request.")).await.is_err(){break;}
                    continue;
                };
                let (revision,catalog)={
                    let settings=h.config.read().await;
                    (settings.launch_revision.clone(),settings.catalog.clone())
                };
                // Acknowledge admitted discovery before launching a provider or publishing its result.
                if send(&mut ws,refresh_catalog_ack(id,true)).await.is_err(){break;}
                probes.spawn(async move {
                    let snapshot=catalog.refresh_selected(&context,request["requestId"].as_str().unwrap_or_default().to_owned(),selected.as_deref()).await;
                    (revision,catalog_frame("providers_snapshot_update",&request,snapshot,catalog_caps))
                });
            },
            result=probes.join_next(),if !probes.is_empty()=>{
                let Some(Ok((revision,frame)))=result else{break};
                if authorized("get_providers_snapshot_request",&Value::Null).is_err(){break;}
                // A slow discovery using a replaced catalog must not undo a later settings edit.
                if !Arc::ptr_eq(&revision,&h.config.read().await.launch_revision) {
                    if frame["message"]["type"]=="providers_snapshot_update" {
                        catalog_dirty=true;
                    } else if send(&mut ws,catalog_error(CATALOG_GET,&frame["message"]["payload"]["requestId"],"provider_catalog_changed",
                        "Provider configuration changed; retry the request")).await.is_err(){break;}
                    continue;
                }
                if (subs.owned || subs.explicit_events) && frame["message"]["type"]=="providers_snapshot_update" {
                    for sub in subs.event_targets("providers_snapshot_update") {
                        if subscriptions::deliver(&mut ws,frame.clone(),sub).await.is_err(){return;}
                    }
                } else if send(&mut ws,frame).await.is_err(){break;}
            },
            _=revalidate.tick()=>{
                agent_graph.changed(None);
                incoming.expire();
                if authorized("connect",&Value::Null).is_err(){break;}
            },
            _=refresh.tick(),if !files.is_idle() || !managed_files.is_idle()=>{
                let Ok((roots,managed))=file_roots(&h).await else {break;};
                let mut reports=h.files.refresh(&mut files,&roots,std::slice::from_ref(&h.home)).await;
                reports.extend(h.files.refresh(&mut managed_files,&managed,&[]).await);
                if file_frames(&mut ws,reports).await.is_err(){break}
                if subs.listeners("checkout_status_update").next().is_some() {
                    watched_checkout_status.poll(&h,&principal,password_lease.as_ref(),
                        files.diff_checkouts().chain(managed_files.diff_checkouts())).await;
                }
            },
            next=async {terminals.as_mut().expect("guarded").recv().await}, if terminals.is_some()=>{
                let Some(frame)=next else{break};
                if output(&mut ws,frame).await.is_err(){break;}
            },
            _=graph_tick.tick(),if agent_graph.pending()=>{
                if agent_graph.drain(&h,&principal,request_caps,&mut ws).await.is_err(){break;}
            },
            next=updates.recv()=>{
                let Ok(ev)=next else{break};
                if let Some(workspace)=ev["agentGraphChanged"].as_str(){
                    agent_graph.changed(Some(workspace));
                    continue;
                }
                if let Some(event)=ev.get("providerInstallationUpdate") {
                    if provider_installation_wire::deliver(&h,&principal,&mut subs,&mut ws,event).await.is_err(){break;}
                    continue;
                }
                if let Some(progress)=ev.get("creationProgress") {
                    if subs.creations.publish(&h,&principal,&mut ws,progress).await.is_err(){break;}
                    continue;
                }
                if ev["daemonSettingsChanged"] == true {
                    if subs.listeners(daemon_settings::EVENT).next().is_some()
                        && let Some(frame)=daemon_settings::changed(&h,&principal,local_owner).await {
                        for id in subs.event_targets(daemon_settings::EVENT) {
                            if subscriptions::deliver(&mut ws,frame.clone(),id).await.is_err(){return;}
                        }
                    }
                    catalog_dirty |= ev["catalogChanged"] == true;
                    continue;
                }
                if ev["passwordChanged"] == true {
                    if subs.listeners("status.server_info").next().is_some(){
                        if authorized("connect",&Value::Null).is_err(){break;}
                        password_management::update_info(&h,&principal,&mut server_info).await;
                        for sub in subs.event_targets("status.server_info") {
                            if subscriptions::deliver(&mut ws,session_frame("status",server_info.clone()),sub).await.is_err(){return;}
                        }
                    }
                    continue;
                }
                if let Some(workspaces)=ev["workspaceHeartbeatsChanged"].as_array() {
                    if subs.directories.watches(false) {
                        for id in workspaces.iter().filter_map(Value::as_str) {
                            if subs.directories.workspace(&h,&principal,&mut ws,id).await.is_err(){return;}
                        }
                    }
                    continue;
                }
                if let Some(owners)=ev["backgroundChanged"].as_array() {
                    if subs.background_work(&h,&principal,password_lease.as_ref(),&mut ws,owners).await.is_err(){break;}
                    continue;
                }
                if ev.get("providerChild").is_some() {
                    if subs.provider_child(&h,&principal,password_lease.as_ref(),&mut ws,&ev,&capabilities).await.is_err(){break;}
                    continue;
                }
                if ev.get("checkoutChanged").is_some(){
                    if files.is_idle() && managed_files.is_idle()
                        && subs.listeners("checkout_status_update").next().is_none(){continue;}
                    if let Some(status)=forge::for_subscriber(&h,&principal,password_lease.as_ref(),&ev).await{
                        if !files.is_idle() || !managed_files.is_idle() {refresh.reset_immediately();}
                        for sub in subs.event_targets("checkout_status_update"){
                            if subscriptions::deliver(&mut ws,session_frame("checkout_status_update",status.clone()),sub).await.is_err(){return;}
                        }
                    }
                    continue;
                }
                if let Some(change) = ev.get("workspaceLabelChange") {
                    if subs.label_change(&h,&principal,&mut ws,change).await.is_err() {break;}
                    continue;
                }
                if let Some(id) = ev["terminalAttention"].as_str() {
                    let scoped = terminals.as_ref().is_some_and(|bridge| bridge.watches_terminal(id));
                    if subs.terminal_attention(&h,&principal,&mut ws,&presence,scoped,&ev).await.is_err(){break;}
                    continue;
                }
                if let Some(id) = ev["attentionRaised"].as_str() {
                    if subs.attention(&h, &principal, &mut ws, &presence, id, &ev).await.is_err(){break;}
                    // Permission attention is process-local and has no durable directory
                    // sequence. Terminal attention is already reconciled by the committed
                    // timeline event below, so forcing it here would duplicate the upsert.
                    let force_attention = ev["reason"] == "permission";
                    if subs.directories.watches(true)
                        && (if force_attention {
                            subs.directories
                                .attention_agent(&h, &principal, &mut ws, id, subs.owned)
                                .await
                        } else {
                            subs.directories
                                .agent(&h, &principal, &mut ws, id, subs.owned)
                                .await
                        })
                            .is_err()
                    {
                        return;
                    }
                    if subs.directories.watches(false)
                        && let Some(workspace_id) = ev["workspaceId"].as_str()
                        && subs
                            .directories
                            .workspace(&h, &principal, &mut ws, workspace_id)
                            .await
                            .is_err()
                    {
                        return;
                    }
                    continue;
                }
                if let Some(agents) = ev["attentionChanged"].as_array() {
                    if subs.directories.watches(true) {
                        for id in agents.iter().filter_map(Value::as_str) {
                            if subs.directories.agent(&h,&principal,&mut ws,id,subs.owned).await.is_err(){return;}
                        }
                    }
                    if subs.directories.watches(false) && let Some(workspaces) = ev["workspaceIds"].as_array() {
                        for id in workspaces.iter().filter_map(Value::as_str) {
                            if subs.directories.workspace(&h,&principal,&mut ws,id).await.is_err(){return;}
                        }
                    }
                    continue;
                }
                if (ev["projectRemoved"].is_string() || ev["projectChanged"].is_string())
                    && !project_list.is_empty() {
                    let Some(Ok(frame))=project_list.join_next().await else{break};
                    if authorized("project.list.request",&Value::Null).is_err() || send(&mut ws,frame).await.is_err(){break;}
                }
                if let (Some(id),Some(seq))=(ev["projectRemoved"].as_str(),ev["seq"].as_u64()) {
                    icon_snapshots.lock().unwrap_or_else(|e| e.into_inner()).invalidate(id);
                    if subs.project_removed(&h,&principal,&mut ws,id,seq).await.is_err(){break;}
                    continue;
                }
                if let Some(id) = ev["projectChanged"].as_str() {
                    let registered = ev["registered"]==true;
                    if ev["iconReset"] == true {
                        icon_snapshots.lock().unwrap_or_else(|e| e.into_inner()).invalidate(id);
                    }
                    if subs.project_changed(&h,&principal,&mut ws,id,registered,&icon_snapshots).await.is_err() ||
                        (!registered && archives.update(&h,&principal,&mut ws,None).await.is_err()) {break;}
                    continue;
                }
                if let Some(ids)=ev["workspaceLabelMembers"].as_array() {
                    for id in ids.iter().filter_map(Value::as_str) {
                        if subs.directories.workspace(&h,&principal,&mut ws,id).await.is_err(){return;}
                    }
                    continue;
                }
                if let Some(id)=ev["workspaceChanged"].as_str(){
                    if subs.directories.workspace(&h,&principal,&mut ws,id).await.is_err(){break;}
                    if let Some(caller)=ev["completionCaller"].as_str()
                        && subs.directories.agent(&h,&principal,&mut ws,caller,subs.owned).await.is_err(){break;}
                    if ev["archiveChanged"]=="workspaces" && subs.directories.workspace_members(&h,&principal,&mut ws,id,subs.owned).await.is_err(){break;}
                    if let Some(scope)=ev["archiveChanged"].as_str()
                        && archives.update(&h,&principal,&mut ws,(scope=="agents").then_some(id)).await.is_err(){break;}
                    continue;
                }
                if let Some(id)=ev["setupChanged"].as_str(){
                    let updates = subs.setup_updates(id,&ev["snapshot"],|input| {
                        authorized("workspace.setup.subscribe.request",input).is_ok()
                    });
                    for (sub,frame) in updates {
                        if subscriptions::deliver(&mut ws,frame,&sub).await.is_err(){return;}
                    }
                    continue;
                }
                if let Some(id)=ev["scriptChanged"].as_str(){
                    for sub in subs.event_targets("script_status_update"){
                        if authorized("workspace.script.list.request",&json!({"workspaceId":id})).is_ok()
                          && let Ok(list)=h.script_inventory(&principal,id.to_owned()).await
                          && subscriptions::deliver(&mut ws,session_frame("script_status_update",json!({"workspaceId":id,"scripts":list["scripts"]})),sub).await.is_err(){return;}
                    }
                    continue;
                }
                if let Some(id) = ev["agentRemoved"].as_str() {
                    for heads in subs.timelines.values_mut() { heads.remove(id); }
                    queues.forget_agent(id);
                    if waits.update(&h,&principal,&mut ws,id).await.is_err()
                        || subs.directories.agent(&h,&principal,&mut ws,id,subs.owned).await.is_err() { break; }
                    if watches.remove(id) && (authorized("agent.get",&json!({"id":id})).is_err()
                        || send(&mut ws,session_frame("pilsner.event",json!({"agentId":id,"kind":"agent_deleted"}))).await.is_err()) { break; }
                    continue;
                }
                if let Some(id)=ev["queueChanged"].as_str(){
                    if waits.update(&h,&principal,&mut ws,id).await.is_err(){break;}
                    if watches.contains(id) && (authorized("agent.get",&json!({"id":id})).is_err()
                        || send(&mut ws,session_frame("pilsner.event",json!({"agentId":id,"kind":"queue_changed"}))).await.is_err()){break;}
                    if queues.watches(id) && (authorized("agent.queue.sync.request",&json!({"args":{"agentId":id}})).is_err()
                        || queues.updates(&h,id,&mut ws).await.is_err()){break;}
                    continue;
                }
                if let Some(id)=ev["agentId"].as_str(){
                    if (ev.get("permission").is_some() || matches!(ev["kind"].as_str(),Some("completed"|"failed"|"cancelled"|"interrupted")))
                        && waits.update(&h,&principal,&mut ws,id).await.is_err(){break;}
                    if subs.agent(&h,&principal,&mut ws,id,&ev).await.is_err(){break;}
                    if ev.get("permission").is_some(){continue;}
                    if watches.contains(id) && (authorized("agent.logs",&json!({"id":id})).is_err()
                        || send(&mut ws,session_frame("pilsner.event",ev)).await.is_err()){break}
                }
            },
            next=ws.recv()=>{
                let message = match next {
                    Some(Ok(message)) => message,
                    Some(Err(_)) => {
                        hello::close(&mut ws, 1002, "Invalid transport frame").await;
                        break;
                    }
                    None => break,
                };
                match message{
                    Message::Text(text)=>{
                        let Ok(v)=serde_json::from_str::<Value>(&text) else{break};
                        if v["type"]=="hello"{hello::close(&mut ws,4002,"Unexpected hello").await;break;}
                        if v["type"]=="ping"{
                            if send(&mut ws,json!({"type":"pong"})).await.is_err(){break}
                            continue;
                        }
                        if v["type"]!="session"{continue;}
                        let m=&v["message"];
                        if m["type"]=="client_heartbeat"{
                            if let Some(id) = presence.heartbeat(m) {
                                let _ = h.clear_terminal_badges(&principal,None,Some(&id)).await;
                            }
                            continue;
                        }
                        if m["type"]=="ping" {
                            // Unpaced mobile senders wait for a correlated pong before
                            // sending their next window of file chunks.
                            let received=chrono::Utc::now().timestamp_millis();
                            let Some(id)=m["requestId"].as_str().filter(|s|s.len()<=1024) else {break;};
                            if authorized("connect",&Value::Null).is_err(){break;}
                            let mut response=json!({"requestId":id,"serverReceivedAt":received,
                                "serverSentAt":chrono::Utc::now().timestamp_millis().max(received)});
                            if let Some(sent)=m["clientSentAt"].as_i64(){response["clientSentAt"]=json!(sent);}
                            if send(&mut ws,session_frame("pong",response)).await.is_err(){break;}
                            continue;
                        }
                        if m["type"].as_str().is_some_and(dictation::handles) {
                            if let Some(reply)=dictation.receive(&h,&principal,m).await
                                && send(&mut ws,reply).await.is_err(){break;}
                            continue;
                        }
                        match m["type"].as_str() {
                            Some(kind) if paired_workspace_membership::handles(kind) => {
                                let reply=paired_workspace_membership::reply(&h,&principal,local_owner,m,text.len()).await;
                                if send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some(kind) if provider_installation_wire::handles(kind) => {
                                let reply=provider_installation_wire::reply(&h,&principal,local_owner,&mut subs,m,text.len()).await;
                                if send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some(mobile_push::REGISTER | mobile_push::UNREGISTER) => {
                                if let Some(reply)=push.receive(&h,&principal,mobile,&client_id,m,text.len()).await
                                    && send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some(forge_write::PULL | forge_write::PUSH | forge_write::CREATE | forge_write::MERGE | forge_write::AUTO | forge_write::LEGACY_AUTO) => {
                                let id=&m["requestId"];
                                if !id.as_str().is_some_and(|id| !id.is_empty() && id.len()<=256) || text.len()>80*1024 {
                                    if send(&mut ws,protocol_error(&Value::Null,"Invalid pull request operation")).await.is_err(){break;}
                                } else if project_requests.len()>=4 {
                                    if send(&mut ws,forge_write::busy(m)).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(forge_write::reply(h.clone(),principal.clone(),password_lease.clone(),m.clone()));
                                }
                                continue;
                            }
                            Some(kind) if pilsner_forge::ForgeBridge::handles_wire(kind) => {
                                let id=&m["requestId"];
                                if !id.as_str().is_some_and(|s| !s.is_empty() && s.len()<=512) {
                                    if send(&mut ws,protocol_error(&Value::Null,"Invalid forge request ID")).await.is_err(){break;}
                                } else if text.len()>32*1024 || forge_reads.len()>=8 {
                                    if send(&mut ws,protocol_error(id,"Forge request too large or busy")).await.is_err(){break;}
                                } else {
                                    forge_reads.spawn(forge::read(h.clone(),principal.clone(),password_lease.clone(),m.clone()));
                                }
                                continue;
                            }
                            Some(kind) if tunnel_exposures::handles(kind) => {
                                if tunnel_exposures.request(&h,&principal,local_owner,&mut ws,m,text.len()).await.is_err(){break;}
                                continue;
                            }
                            Some(scripts::TUNNEL_PROVIDERS) => {
                                let id=&m["requestId"];
                                if !id.as_str().is_some_and(|id| !id.is_empty() && id.len()<=256) || text.len()>8192 {
                                    if send(&mut ws,protocol_error(&Value::Null,"Invalid tunnel provider request")).await.is_err(){break;}
                                } else if project_requests.len()>=4 {
                                    let reply=session_frame("rpc_error",json!({"requestId":id,"requestType":scripts::TUNNEL_PROVIDERS,"code":"busy","error":"Tunnel discovery is busy"}));
                                    if send(&mut ws,reply).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(h.clone().tunnel_providers(principal.clone(),password_lease.clone(),m.clone()));
                                }
                                continue;
                            }
                            Some(kind @ (scripts::TUNNEL_OPEN | scripts::TUNNEL_CLOSE)) => {
                                let id=&m["requestId"];
                                if !id.as_str().is_some_and(|id| !id.is_empty() && id.len()<=256) || text.len()>8192 {
                                    if send(&mut ws,protocol_error(&Value::Null,"Invalid workspace service tunnel request")).await.is_err(){break;}
                                } else if project_requests.len()>=4 {
                                    let reply=scripts::tunnel_reply(m,Err(anyhow::anyhow!("Workspace service tunnels are busy")));
                                    if send(&mut ws,reply).await.is_err(){break;}
                                } else {
                                    let host=h.clone();
                                    let actor=principal.clone();
                                    let request=m.clone();
                                    let lease=password_lease.clone();
                                    let opening=kind==scripts::TUNNEL_OPEN;
                                    project_requests.spawn(async move {
                                        let method=if opening {scripts::TUNNEL_OPEN} else {scripts::TUNNEL_CLOSE};
                                        let result=host.script_tunnel_action(&actor,method,&request,lease.as_ref()).await;
                                        scripts::tunnel_reply(&request,result)
                                    });
                                }
                                continue;
                            }
                            Some(background_work::LIST | background_work::STOP) => {
                                if !m["requestId"].as_str().is_some_and(|s| !s.is_empty() && s.len()<=256) || text.len()>8192 {
                                    if send(&mut ws,protocol_error(&Value::Null,"Invalid background work request")).await.is_err(){break;}
                                } else if project_requests.len()>=4 {
                                    if send(&mut ws,background_work::refused(m)).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(background_work::reply(h.clone(),principal.clone(),password_lease.clone(),m.clone()));
                                }
                                continue;
                            }
                            Some(provider_children::LIST | provider_children::HISTORY) => {
                                let id=&m["requestId"];
                                if !id.as_str().is_some_and(|s| !s.is_empty() && s.len()<=256) || text.len()>8192 {
                                    if send(&mut ws,protocol_error(&Value::Null,"Invalid child request")).await.is_err(){break;}
                                } else if m["type"]==provider_children::HISTORY && capabilities["projected_subagent_timeline"]!=true {
                                    if send(&mut ws,provider_children::refused(m,"Update the client to read child conversations")).await.is_err(){break;}
                                } else if project_requests.len()>=4 {
                                    if send(&mut ws,provider_children::refused(m,"Child requests busy")).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(provider_children::reply(h.clone(),principal.clone(),password_lease.clone(),m.clone()));
                                }
                                continue;
                            }
                            Some(legacy_worktrees::CREATE | legacy_worktrees::LIST | legacy_worktrees::ARCHIVE) => {
                                if !m["requestId"].as_str().is_some_and(|id| !id.is_empty() && id.len()<=256) || text.len()>64*1024 {
                                    if send(&mut ws,protocol_error(&Value::Null,"Invalid worktree request")).await.is_err(){break;}
                                } else if project_requests.len()>=4 {
                                    if send(&mut ws,legacy_worktrees::busy(m)).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(legacy_worktrees::reply(h.clone(),principal.clone(),password_lease.clone(),m.clone()));
                                }
                                continue;
                            }
                            Some(local_merge::TO | local_merge::FROM) => {
                                let id=&m["requestId"];
                                if !id.as_str().is_some_and(|id| !id.is_empty() && id.len()<=256) || text.len()>16*1024 {
                                    if send(&mut ws,protocol_error(&Value::Null,"Invalid merge request")).await.is_err(){break;}
                                } else if project_requests.len()>=4 {
                                    if send(&mut ws,local_merge::busy(m)).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(local_merge::reply(h.clone(),principal.clone(),password_lease.clone(),m.clone()));
                                }
                                continue;
                            }
                            Some(branches::REFRESH | branches::RENAME | branches::BASE) => {
                                if !m["requestId"].as_str().is_some_and(|id| !id.is_empty() && id.len()<=256) || text.len()>16*1024 {
                                    if send(&mut ws,protocol_error(&Value::Null,"Invalid checkout request")).await.is_err(){break;}
                                } else if project_requests.len()>=4 {
                                    if send(&mut ws,branches::problem(m,"Checkout requests are busy")).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(branches::reply(h.clone(), principal.clone(), password_lease.clone(), m.clone()));
                                }
                                continue;
                            }
                            Some(stash::LIST | stash::SAVE | stash::POP | stash::DISCARD) => {
                                if !m["requestId"].as_str().is_some_and(|id| !id.is_empty() && id.len()<=256) || text.len()>32*1024 {
                                    if send(&mut ws, protocol_error(&Value::Null,"Invalid stash request")).await.is_err(){break;}
                                } else if project_requests.len()>=4 {
                                    if send(&mut ws,stash::busy(m)).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(stash::reply(h.clone(), principal.clone(), password_lease.clone(), m.clone()));
                                }
                                continue;
                            }
                            Some(checkout_status::REQUEST) => {
                                let id=&m["requestId"];
                                if !id.as_str().is_some_and(|id| !id.is_empty() && id.len()<=512) || text.len()>16*1024 {
                                    if send(&mut ws,protocol_error(&Value::Null,"Invalid checkout status request")).await.is_err(){break;}
                                } else if project_requests.len()>=4 {
                                    if send(&mut ws,protocol_error(id,"Checkout status busy")).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(checkout_status::reply(h.clone(),principal.clone(),password_lease.clone(),m.clone()));
                                }
                                continue;
                            }
                            Some(checkout::LIST | checkout::FILE) => {
                                if !m["requestId"].as_str().is_some_and(|id| !id.is_empty() && id.len()<=512) || text.len()>32*1024 {
                                    if send(&mut ws, protocol_error(&Value::Null,"Invalid history request")).await.is_err(){break;}
                                } else if project_requests.len()>=4 {
                                    if send(&mut ws,checkout::unavailable(m, "Checkout history is busy")).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(checkout::history(h.clone(), principal.clone(), m.clone()));
                                }
                                continue;
                            }
                            Some(downloads::REQUEST) => {
                                let id = &m["requestId"];
                                if !id.as_str().is_some_and(|id| !id.is_empty() && id.len() <= 512) {
                                    if send(&mut ws, protocol_error(&Value::Null,"Invalid download request ID")).await.is_err(){break;}
                                } else if text.len() > 32 * 1024 || project_requests.len() >= 4 {
                                    if send(&mut ws, protocol_error(id,"Download request too large or busy")).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(downloads::reply(
                                        h.clone(), principal.clone(), password_lease.clone(), browser_origin.clone(), m.clone()
                                    ));
                                }
                                continue;
                            }
                            Some("set_voice_mode") => {
                                let response=speaker.mode(&h,&principal,m).await;
                                if m["requestId"].is_string()
                                    && send(&mut ws,session_frame("set_voice_mode_response",response)).await.is_err(){break;}
                                continue;
                            }
                            #[cfg(target_os = "linux")]
                            Some(kind) if crate::skills::handles(kind) => {
                                if text.len()>8192 || !pairing::valid_id(&m["requestId"]) {
                                    if send(&mut ws,crate::skills::error(m,"invalid_request")).await.is_err(){break;}
                                } else if project_requests.len()>=4 {
                                    if send(&mut ws,crate::skills::error(m,"busy")).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(crate::skills::handle(h.clone(),principal.clone(),local_owner,m.clone()));
                                }
                                continue;
                            }
                            Some(close_items::REQUEST) => {
                                if !close_requests.is_empty() || text.len()>close_items::MAX_BYTES {
                                    if send(&mut ws,close_items::refused(m,text.len())).await.is_err(){break;}
                                } else {
                                    let host=h.clone();
                                    let actor=principal.clone();
                                    let lease=password_lease.clone();
                                    let request=m.clone();
                                    let size=text.len();
                                    close_requests.spawn(async move {
                                        close_items::reply(&host,&actor,lease.as_ref(),&request,size).await
                                    });
                                }
                                continue;
                            }
                            Some(daemon_update::REQUEST) => {
                                if daemon_update.start(&h,&principal,local_owner,&mut ws,m,text.len()).await.is_err(){break;}
                                continue;
                            }
                            Some(lifecycle::SHUTDOWN | lifecycle::RESTART) => {
                                match lifecycle::request(&h,&principal,local_owner,&client_id,&mut ws,m,text.len()).await {
                                    Ok(false) => continue,
                                    Ok(true) | Err(_) => break,
                                }
                            }
                            Some(daemon_settings::GET) => {
                                let reply=daemon_settings::read(&h,&principal,local_owner,m).await;
                                if send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some(daemon_settings::SET) => {
                                if let Some(reply)=settings_edits.enqueue(&h,&principal,local_owner,m,text.len())
                                    && send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some(hub_status::REQUEST | hub_status::DISCONNECT | hub_status::PERMISSIONS | hub_status::CONNECT) => {
                                if let Some(reply)=hub_requests.start(&h,&principal,local_owner,m,text.len())
                                    && send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some(kind) if paired_hosts::join::handles(kind) => {
                                if let Some(reply)=host_join.start(&h,&principal,local_owner,m,text.len())
                                    && send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some(paired_hosts::probe::REQUEST) => {
                                if let Some(reply)=host_probes.start(&h,&principal,local_owner,m,text.len())
                                    && send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some(questions::REQUEST) => {
                                if let Some(reply)=question_requests.start(&h,&principal,local_owner,m,text.len())
                                    && send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some(kind) if paired_hosts::routes::handles(kind) => {
                                if let Some(reply)=routes.handle(&h,&principal,local_owner,m,text.len()).await
                                    && send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some(browser_hosts::REGISTER) => {
                                let reply=browser_host.register(&h,&principal,desktop_host,m,text.len());
                                if send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some(browser_hosts::RESPONSE) => {
                                browser_host.respond(&h,&principal,desktop_host,m,text.len());
                                continue;
                            }
                            Some(kind @ (browser_hosts::LIST | browser_hosts::AUTOMATION)) => {
                                if browser_requests.len()>=4 || text.len()>4096 {
                                    if send(&mut ws,browser_hosts::busy(m)).await.is_err(){break;}
                                } else {
                                    let caller = local_owner && (kind == browser_hosts::LIST || !desktop_host);
                                    browser_requests.spawn(browser_hosts::request(h.clone(),principal.clone(),caller,m.clone()));
                                }
                                continue;
                            }
                            Some(kind) if paired_hosts::handles(kind) => {
                                if let Some(reply)=paired.start(&h,&principal,local_owner,m,text.len())
                                    && send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            #[cfg(unix)]
                            Some("schedule/swarm-hub-get" | "schedule/swarm-hub-set") => {
                                let reply=swarm_review.reply(&h,&principal,local_owner,m,text.len()).await;
                                if send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            #[cfg(unix)]
                            Some("schedule/hub-get" | "schedule/hub-set") => {
                                let reply=pickup_review.reply(&h,&principal,local_owner,m,text.len()).await;
                                if send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some(pairing::INTERACT_REVIEW | pairing::INTERACT_CREATE) => {
                                let reply = interact_pairing.reply(&h, &principal, local_owner, m, text.len()).await;
                                if send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some(pairing::REQUEST) => {
                                let reply = if text.len() > 4096 || !pairing::valid_id(&m["requestId"]) {
                                    protocol_error(&Value::Null, "Invalid pairing invitation request")
                                } else {
                                    pairing::reply(&h, &principal, local_owner, m).await
                                };
                                if send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some("pilsner.request") if m["action"]=="desktop.ticket" => {
                                let req = &m["requestId"];
                                let ticket = if desktop_issuer && req.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 512)
                                    && (m["args"]["managedOnly"] != true || crate::desktop_tickets::managed_binding(h.policy.as_ref(), origin))
                                    && authorized("desktop.ticket",&Value::Null).is_ok() {
                                    h.desktop_tickets.issue(origin, std::time::Instant::now())
                                } else { None };
                                let reply = match ticket {
                                    Some(ticket) => session_frame("pilsner.response",json!({"requestId":req,"result":{"ticket":ticket}})),
                                    None => protocol_error(req,"Desktop ticket unavailable"),
                                };
                                if send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some(crate::network_tunnel::REQUEST) => {
                                let req = &m["requestId"];
                                let ticket = if desktop_host && local_owner && text.len() <= 4096
                                    && req.as_str().is_some_and(|id| !id.is_empty() && id.len() <= 512)
                                    && authorized(crate::network_tunnel::REQUEST, &Value::Null).is_ok()
                                {
                                    h.network_tunnel.issue(origin, tunnel_lease.clone(), std::time::Instant::now())
                                } else { None };
                                let reply = match ticket {
                                    Some((ticket, expires)) => session_frame("network.tunnel.create_ticket.response",
                                        json!({"requestId":req,"ticket":ticket,"expiresAtMs":expires})),
                                    None => protocol_error(req,"Browser tunnel unavailable"),
                                };
                                if send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some("workspace.clear_attention.request" | "workspace.mark_unread.request" | "clear_agent_attention") => {
                                if let Some(reply)=attention::handle(&h,&principal,m,text.len()).await
                                    && send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some("project_icon_request" | "project.icon.get.request" | "project.icon.set.request") => {
                                if let Some(reply) = project_icons::reject(m, text.len(), project_requests.len()) {
                                    if send(&mut ws,reply).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(project_icons::reply(h.clone(), principal.clone(), m.clone(), icon_snapshots.clone()));
                                }
                                continue;
                            }
                            Some(project_folders::REQUEST) if local_owner && origin == Origin::Local
                                && !h.remote_listener && project_folders::global(m) => {
                                if let Some(reply) = project_folders::reject(m, text.len(), project_requests.len()) {
                                    if send(&mut ws,reply).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(project_folders::reply(h.clone(), principal.clone(), m.clone()));
                                }
                                continue;
                            }
                            Some(repository_picker::REQUEST) => {
                                if let Some(reply) = repository_picker::reject(m, text.len(), project_requests.len()) {
                                    if send(&mut ws,reply).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(repository_picker::reply(h.clone(), principal.clone(), m.clone()));
                                }
                                continue;
                            }
                            Some(_) if project_clone::handles(m) => {
                                let id = &m["requestId"];
                                if !id.as_str().is_some_and(|id| !id.is_empty() && id.len() <= 256) {
                                    if send(&mut ws,protocol_error(&Value::Null,"Invalid project clone request")).await.is_err(){break;}
                                } else if text.len() > 32 * 1024 {
                                    if send(&mut ws,protocol_error(id,"Project clone request too large")).await.is_err(){break;}
                                } else if project_requests.len() >= 4 {
                                    if send(&mut ws,protocol_error(id,"Project registration is busy")).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(project_clone::reply(h.clone(), principal.clone(), m.clone()));
                                }
                                continue;
                            }
                            Some("project.add.request" | "open_project_request" | "project.create_directory.request") => {
                                if let Some(reply) = onboarding::reject(m, text.len(), project_requests.len()) {
                                    if send(&mut ws,reply).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(onboarding::reply(h.clone(), principal.clone(), m.clone()));
                                }
                                continue;
                            }
                            Some("read_project_config_request" | "write_project_config_request") => {
                                if let Some(reply) = project_config::reject(m, text.len(), project_requests.len()) {
                                    if send(&mut ws,reply).await.is_err(){break;}
                                } else {
                                    project_requests.spawn(project_config::reply(h.clone(), principal.clone(), m.clone()));
                                }
                                continue;
                            }
                            Some(editors::LIST | editors::OPEN) => {
                                if text.len() > 16 * 1024 || project_requests.len() >= 4 {
                                    let reply = editors::failure(m, "Editor request limit reached");
                                    if send(&mut ws, reply).await.is_err() { break; }
                                } else {
                                    let host = h.clone();
                                    let principal = principal.clone();
                                    let request = m.clone();
                                    project_requests.spawn(async move {
                                        editors::reply(&host, &principal, local_owner, &request).await
                                    });
                                }
                                continue;
                            }
                            Some(editor_tools::REQUEST) => {
                                if text.len() > 8192 || project_requests.len() >= 4 {
                                    let reply = if text.len() > 8192 { editor_tools::invalid(m) }
                                        else { editor_tools::busy(m) };
                                    if send(&mut ws, reply).await.is_err() { break; }
                                } else {
                                    let host = h.clone();
                                    let principal = principal.clone();
                                    let request = m.clone();
                                    project_requests.spawn(async move {
                                        editor_tools::reply(&host, &principal, local_owner, &request).await
                                    });
                                }
                                continue;
                            }
                            Some("project.suggestions.request") => {
                                if text.len() > 16 * 1024 || project_requests.len() >= 4 {
                                    let reply = project_suggestions::error(m, "busy", "Project suggestions request limit reached");
                                    if send(&mut ws, reply).await.is_err() { break; }
                                } else {
                                    let host = h.clone();
                                    let principal = principal.clone();
                                    let request = m.clone();
                                    project_requests.spawn(async move {
                                        project_suggestions::reply(&host, &principal, &request).await
                                    });
                                }
                                continue;
                            }
                            Some("daemon.get_status.request") => {
                                if text.len() > 4096 {
                                    let reply = daemon_status::error(m, "invalid_request", "Daemon status request is too large");
                                    if send(&mut ws, reply).await.is_err() { break; }
                                } else if m["includeProviders"] == false && !local_owner && !tailnet {
                                    let reply = daemon_status::reply(&h, &principal, m, false, false).await;
                                    if send(&mut ws, reply).await.is_err() { break; }
                                } else if status_requests.len() >= 2 {
                                    let reply = daemon_status::error(m, "busy", "The daemon status catalog is busy");
                                    if send(&mut ws, reply).await.is_err() { break; }
                                } else {
                                    let host = h.clone();
                                    let principal = principal.clone();
                                    let request = m.clone();
                                    status_requests.spawn(async move {
                                        let reply=daemon_status::reply(&host, &principal, &request, local_owner, tailnet).await;
                                        (request,reply)
                                    });
                                }
                                continue;
                            }
                            Some(crate::tailscale::REQUEST) => {
                                if text.len() > 4096 { break; }
                                let mut reply=crate::tailscale::reply(&h,&principal,local_owner,tailnet,m).await;
                                let frame=std::mem::take(&mut reply.frame);
                                if send(&mut ws,frame).await.is_err(){break;}
                                drop(reply);
                                continue;
                            }
                            Some("pilsner.request") if tailnet && m["action"] == "daemon.stop" => {
                                if send(&mut ws,protocol_error(&m["requestId"],"Daemon shutdown requires the local owner")).await.is_err(){break;}
                                continue;
                            }
                            Some(client_presence::LIST) => {
                                let allowed=text.len() <= 4096 && client_presence::authorized(&h,&principal,local_owner);
                                client_changes.borrow_and_update();
                                let frame=client_observation.reply(&h.presence.1,client_entry.as_ref(),m,allowed);
                                if send(&mut ws,frame).await.is_err(){break;}
                                continue;
                            }
                            Some(creation::SUBSCRIBE) => {
                                if text.len() > 8192 || !creation::valid_request(m) {
                                    if send(&mut ws,protocol_error(&Value::Null,"Invalid creation subscription")).await.is_err(){break;}
                                } else {
                                    let full=subs.full();
                                    let reply=subs.creations.subscribe(&h,&principal,m,full).await;
                                    if send(&mut ws,reply).await.is_err(){break;}
                                }
                                continue;
                            }
                            Some(password_management::REQUEST) => {
                                if let Some(frame)=password_management::start(&mut reloads,&h,&principal,m,text.len())
                                    && send(&mut ws,frame).await.is_err(){break;}
                                continue;
                            }
                            Some("daemon.config.reload.request") => {
                                let reply = reload_reply(&h, &principal, m).await;
                                if send(&mut ws,reply).await.is_err(){break;}
                                continue;
                            }
                            Some("audio_played") => {
                                speaker.played(m["id"].as_str());
                                continue;
                            }
                            Some("abort_request") => {
                                if speaker.interrupt(&principal).await.is_err()
                                    && send(&mut ws,protocol_error(&Value::Null,"Voice interruption failed")).await.is_err(){break;}
                                continue;
                            }
                            Some("voice_audio_chunk") => {
                                match speaker.chunk(&principal,m).await {
                                    Ok(states)=>for speaking in states {
                                        if send(&mut ws,session_frame("voice_input_state",json!({"isSpeaking":speaking}))).await.is_err(){return;}
                                    },
                                    Err(_)=>if send(&mut ws,protocol_error(&Value::Null,"Voice input rejected")).await.is_err(){break;}
                                }
                                continue;
                            }
                            Some("pilsner.request") if m["action"]=="voice.speak" => {
                                if !speech.is_empty() || text.len()>128*1024 {
                                    if send(&mut ws,protocol_error(&m["requestId"],"speech request limit reached")).await.is_err(){break;}
                                    continue;
                                }
                                let host=h.clone();
                                let caller=principal.clone();
                                let id=m["requestId"].clone();
                                let args=m["args"].clone();
                                // A socket may both speak and play. Keep its reader available
                                // for audio_played, abort_request and disconnection.
                                speech.spawn(async move {
                                    match host.speak(caller,args).await {
                                        Ok(result)=>session_frame("pilsner.response",json!({"requestId":id,"result":result})),
                                        Err(error)=>protocol_error(&id,&error.to_string()),
                                    }
                                });
                                continue;
                            }
                            _ => {}
                        }
                        let (method,input)=if m["type"]=="pilsner.request"{(m["action"].as_str().unwrap_or(""),&m["args"])}else{(m["type"].as_str().unwrap_or(""),m)};
                        if script_wait::handles(m) {
                            let id = &m["requestId"];
                            if !id.as_str().is_some_and(|id| !id.is_empty() && id.len()<=256) || text.len()>4096 {
                                if send(&mut ws,protocol_error(id,"Invalid script wait request")).await.is_err(){break;}
                            } else if script_wait_ids.len()>=4 || script_wait_ids.contains(id.as_str().unwrap_or_default()) {
                                if send(&mut ws,protocol_error(id,"Script wait request limit reached or duplicate request ID")).await.is_err(){break;}
                            } else {
                                let h = h.clone();
                                let principal = principal.clone();
                                let request = m.clone();
                                let id = id.as_str().unwrap_or_default().to_owned();
                                script_wait_ids.insert(id.clone());
                                script_waits.spawn(async move {
                                    (id, script_wait::reply(&h,&principal,&request).await)
                                });
                            }
                            continue;
                        }
                        if m["type"]=="file.upload.cancel" {
                            // Only this socket's incomplete transfer can be discarded.
                            if let Some(id)=m["requestId"].as_str().filter(|id| (1..=255).contains(&id.len())) {
                                incoming.cancel(id);
                            }
                            continue;
                        }
                        if m["type"]=="file.upload.request" {
                            let result=authorized(method,input).and_then(|_|uploads::announce(&mut incoming,m));
                            if let Err(e)=result {
                                let id=m["requestId"].as_str().unwrap_or_default();
                                incoming.cancel(id);
                                if send(&mut ws,upload_reply(id,Err(e))).await.is_err(){break;}
                            }
                            continue;
                        }
                        // These RPCs authorize the resolved resource in dispatch.
                        let rpc = m["type"] == "pilsner.request";
                        let resolves_resource = rpc && (agent_lifecycle::handles(method) || matches!(method, "agent.status" | "agent.update" | "agent.activity" | "agent.logs.resolve" | "agent.send.scoped" | "agent.reload")
                            || matches!(method, "agent.run" | "agent.import" | "agent.sessions" | "agent.delete" | "project.delete") || terminals::handles(method) || mcp_create::handles(method)
                            || mcp_actions::handles(method) || mcp_permissions::handles(method)
                            || mcp_swarm_parent::handles(method)
                            || change_request_watches::handles(method)
                            || workspace_actions::handles(method) || schedules::mcp_resolves_resource(method));
                        // MCP schedule aliases use the same checks as graphical requests.
                        let policy_method = if rpc { schedules::mcp_kind(method).unwrap_or(method) } else { method };
                        // Swarm administration validates membership and revisions before consuming an approval.
                        let resolved_on_wire = !rpc && (swarm::is_admin_change(m) || matches!(method, "agent.detach.request" | "workspace.setup.run.request" | "refresh_agent_request" | "resume_agent_request" | "cancel_agent_request" | "import_agent_request" | "fetch_recent_provider_sessions_request" | "delete_agent_request" | "project.remove.request" | "project.remove.preview.request"));
                        if !resolves_resource && !resolved_on_wire && let Err(e)=authorized(policy_method,input){
                            let frame=if !rpc && matches!(policy_method, CATALOG_GET | CATALOG_REFRESH) {
                                catalog_error(policy_method,&m["requestId"],"forbidden","Provider catalog access is not allowed.")
                            } else if rpc && method == "mcp.host.read" {
                                protocol_error(&m["requestId"], "paired host read unavailable")
                            } else if rpc && method == "mcp.host.queue" {
                                protocol_error(&m["requestId"], "paired queue admission not confirmed")
                            } else {protocol_error(&m["requestId"],&e.to_string())};
                            if send(&mut ws,frame).await.is_err(){break;}
                            continue;
                        }
                        let kind=m["type"].as_str().unwrap_or("");
                        if matches!(kind,creation::WORKSPACE | creation::AGENT) && m.get("idempotencyKey").is_some() {
                            if let Some(frame)=creations.start(&h,&principal,m)
                                && send(&mut ws,frame).await.is_err(){break;}
                            continue;
                        }
                        // A provider history read must not block this socket's
                        // subscriptions, control replies or heartbeat.
                        let importing = kind=="import_agent_request" || (rpc && method=="agent.import");
                        let listing = kind=="fetch_recent_provider_sessions_request" || (rpc && method=="agent.sessions");
                        if importing || listing || matches!(kind,"refresh_agent_request"|"resume_agent_request") || (rpc && method=="agent.reload") {
                            let id = &m["requestId"];
                            let limit = if importing { 80 * 1024 } else if listing { 20 * 1024 } else { 8192 };
                            if !id.as_str().is_some_and(|id| !id.is_empty() && id.len()<=256) || text.len()>limit {
                                if send(&mut ws,protocol_error(&Value::Null,"Invalid agent history request")).await.is_err(){break;}
                            } else if reloads.len()>=4 {
                                if send(&mut ws,protocol_error(id,"Agent history requests are busy")).await.is_err(){break;}
                            } else {
                                let h = h.clone();
                                let principal = principal.clone();
                                let request = m.clone();
                                reloads.spawn(async move {
                                    handle(&h,&principal,&request,&mut HashSet::new(),request_caps).await
                                        .unwrap_or_else(|e|protocol_error(&request["requestId"], &e.to_string()))
                                });
                            }
                            continue;
                        }
                        if kind=="wait_for_finish_request" {
                            if waits.register(&h,&principal,&mut ws,m).await.is_err(){break;}
                            continue;
                        }
                        if kind=="agent_permission_response" {
                            let result:Result<()>=async {
                                ensure!(principal.can_review_provider_requests(), "Provider approvals are unavailable on this connection.");
                                let agent=super::dispatch::string(m,"agentId")?;
                                let request=super::dispatch::string(m,"requestId")?.parse()?;
                                let decision=permissions::response(m)?;
                                if m["response"]["interrupt"] == true {
                                    h.interrupt_permission(&principal,&agent,request,decision).await
                                } else {
                                    h.resolve(&agent,request,decision).await
                                }
                            }.await;
                            if let Err(e)=result && send(&mut ws,protocol_error(&m["requestId"],&e.to_string())).await.is_err(){break;}
                            continue;
                        }
                        if matches!(kind,"usage.list_reports.request"|"provider.usage.list.request") {
                            if usage.len()>=4 {
                                if send(&mut ws,protocol_error(&m["requestId"],"too many concurrent usage requests")).await.is_err(){break;}
                                continue;
                            }
                            let host=h.clone();
                            let request=m.clone();
                            usage.spawn(async move {
                                host.usage_messages(&request).await.unwrap_or_else(|e|{
                                    vec![json!({"type":"rpc_error","payload":{"requestId":request["requestId"],"error":e.to_string()}})]
                                })
                            });
                            continue;
                        }
                        if matches!(kind,"provider.controls.list.request"|"list_provider_features_request"|"list_commands_request"){
                            if provider_queries.len()>=8 || text.len()>128*1024 {
                                if send(&mut ws,protocol_error(&m["requestId"],"provider request limit reached")).await.is_err(){break;}
                                continue;
                            }
                            let host=h.clone();
                            let actor=principal.clone();
                            let request=m.clone();
                            provider_queries.spawn(async move{
                                let reply=host.option_response(&actor,&request).await;
                                (request,reply)
                            });
                            continue;
                        }
                        if kind=="get_providers_snapshot_request" {
                            if probes.len() >= 8 {
                                if send(&mut ws,catalog_error(CATALOG_GET,&m["requestId"],"provider_catalog_busy","Provider catalog busy.")).await.is_err(){break;}
                                continue;
                            }
                            let host = h.clone();
                            let msg = m.clone();
                            // Preserve read-only access when policy disallows new discovery.
                            let discovery = if authorized("refresh_providers_snapshot_request",m).is_ok() {
                                Discovery::WarmConfigured
                            } else { Discovery::Cached };
                            probes.spawn(async move {
                                let revision=host.config.read().await.launch_revision.clone();
                                let frame=match host.provider_snapshot(&msg,discovery).await {
                                    Ok(snapshot)=>catalog_frame("get_providers_snapshot_response",&msg,snapshot,catalog_caps),
                                    Err(_)=>unavailable_catalog(&msg["requestId"]),
                                };
                                (revision,frame)
                            });
                            continue;
                        }
                        if kind==CATALOG_REFRESH {
                            if probes.len()+refresh_admissions.len()>=2 {
                                if send(&mut ws,refresh_catalog_ack(&m["requestId"],false)).await.is_err(){break;}
                            } else {
                                let host=h.clone();
                                let request=m.clone();
                                refresh_admissions.spawn(async move {
                                    let admission=host.prepare_provider_refresh(&request).await;
                                    (request,admission)
                                });
                            }
                            continue;
                        }
                        if archive::Archives::handles(kind) {
                            let reply=archives.request(&h,&principal,m).await;
                            if send(&mut ws,reply).await.is_err(){break;}
                            continue;
                        }
                        if kind==agent_graph::SUBSCRIBE {
                            let reply=agent_graph.subscribe(&h,&principal,request_caps,m).await
                                .unwrap_or_else(|error|protocol_error(&m["requestId"],&error.to_string()));
                            if send(&mut ws,reply).await.is_err(){break;}
                            continue;
                        }
                        if labels::handles(kind) {
                            let reply = subs.label_request(&h,m).await;
                            if send(&mut ws,reply).await.is_err(){break;}
                            continue;
                        }
                        if matches!(kind,"agent.queue.sync.request"|"agent.queue.promote.request"|"agent.queue.withdraw.request"){
                            let reply=queues.request(&h,&principal,m).await;
                            if send(&mut ws,reply).await.is_err(){break;}
                            continue;
                        }
                        if kind=="subscription.release.request" && (!m["requestId"].is_string() || !m["subscriptionId"].is_string()) {
                            if send(&mut ws,subscription_error(m,"Invalid subscription release")).await.is_err(){break;}
                            continue;
                        }
                        if let Some(id)=m["subscriptionId"].as_str(){
                            if kind=="subscription.release.request"{
                                routes.release(id);
                                browser_host.release(id);
                                subs.release(id);
                                agent_graph.release(id);
                                client_observation.release(id);
                                presence.enable(subs.wants_alerts(),subs.wants_terminal_alerts());
                            }
                            if kind=="subscription.release.request"{queues.release(id);}
                            if kind=="subscription.release.request"{archives.release(id);tunnel_exposures.release(id);}
                            // Typed unsubscribe frames omit cwd, so check both root sets.
                            files.release_typed(kind,id);
                            managed_files.release_typed(kind,id);
                        }
                        if kind=="file_explorer_request" && m["path"].as_str().is_some_and(|path|
                            std::path::Path::new(path).starts_with(h.home.join("uploads"))) {
                            let frames=uploads::preview(&h,&principal,m,capabilities["binary_chunking_v1"]==true).await
                                .unwrap_or_else(|_|vec![pilsner_workspace_bridge::Frame::Json(session_frame("file_explorer_response",
                                    json!({"requestId":m["requestId"],"cwd":m["cwd"],"path":m["path"],"mode":m["mode"],
                                        "directory":null,"file":null,"error":"Uploaded file unavailable"})))]);
                            if file_frames(&mut ws,frames).await.is_err(){break;}
                            continue;
                        }
                        if kind=="file_explorer_request" && capabilities["binary_chunking_v1"]==true
                            && file_stream::requested(m) {
                            if let Some(frame)=transfers.start(&h,&principal,m,text.len())
                                && send(&mut ws,frame).await.is_err(){break;}
                            continue;
                        }
                        if kind.starts_with("fs.")||kind.starts_with("diff.")||kind.contains("checkout_diff")||matches!(kind,"file_explorer_request"|"checkout.diff.get.request"|"checkout_commit_request"|"branch_suggestions_request"|"validate_branch_request"|"checkout.worktrees.list.request"|"checkout_switch_branch_request"){
                            let Ok((roots,managed))=file_roots(&h).await else {break;};
                            let (session,roots,blocked)=if m["cwd"].as_str().is_some_and(|s|managed.contains(&PathBuf::from(s))){
                                (&mut managed_files,&managed,&[] as &[PathBuf])
                            }else{(&mut files,&roots,std::slice::from_ref(&h.home))};
                            let protected;
                            let blocked = if kind.starts_with("fs.entry.") {
                                let cwd = PathBuf::from(m["cwd"].as_str().unwrap_or_default());
                                let Ok(mut nested) = h.db.call(move |db| db.nested_checkout_roots(&cwd)).await else {
                                    if send(&mut ws,protocol_error(&m["requestId"],"Could not verify workspace boundaries")).await.is_err(){break;}
                                    continue;
                                };
                                nested.extend_from_slice(blocked);
                                protected = nested;
                                protected.as_slice()
                            } else { blocked };
                            if let Some(frames)=h.files.handle(session,roots,blocked,m,capabilities["binary_chunking_v1"]==true).await{
                                if kind.starts_with("fs.entry.")
                                    && let Some(pilsner_workspace_bridge::Frame::Json(reply)) = frames.first()
                                    && reply["message"]["payload"]["success"] == true
                                    && let Some(cwd) = m["cwd"].as_str()
                                {
                                    let payload = &reply["message"]["payload"];
                                    let paths = match kind {
                                        "fs.entry.rename.request" => [m["path"].as_str(), payload["renamedPath"].as_str()],
                                        "fs.entry.duplicate.request" => [payload["duplicatedPath"].as_str(), None],
                                        "fs.entry.create.request" => [payload["path"].as_str(), None],
                                        _ => [m["path"].as_str(), None],
                                    }.into_iter().flatten().map(PathBuf::from).collect();
                                    // Apply the committed delta before the client's response-triggered requery.
                                    if h.index.workspace_files_changed(PathBuf::from(cwd), paths).await.is_err() {
                                        tracing::debug!("Workspace file index delta was not applied");
                                    }
                                }
                                let changed=matches!(kind,"checkout_commit_request"|"checkout_switch_branch_request") && matches!(frames.first(),Some(pilsner_workspace_bridge::Frame::Json(v)) if v["message"]["payload"]["success"]==true);
                                if file_frames(&mut ws,frames).await.is_err(){break;}
                                if changed && let Ok(event)=checkout_status::edit_event(&h,&principal,m).await{
                                    let status=&event["checkoutChanged"];
                                    if kind=="checkout_switch_branch_request" && let Some(branch)=status["currentBranch"].as_str(){
                                        let cwd=status["cwd"].as_str().unwrap_or_default().to_owned();
                                        let branch=branch.to_owned();
                                        if let Ok(ids)=h.db.call(move|db|db.update_checkout_branch(&cwd,&branch)).await{
                                            for id in ids{let _=h.events.send(json!({"workspaceChanged":id}));}
                                        }
                                    }
                                    if !subs.owned
                                        && let Some(status)=forge::for_subscriber(&h,&principal,password_lease.as_ref(),&event).await
                                        && send(&mut ws,session_frame("checkout_status_update",status)).await.is_err(){break;}
                                    let _=h.events.send(event);
                                }
                                continue;
                            }
                        }
                        if TerminalBridge::json_access(m).is_some() && (m["type"]!="subscription.release.request" ||
                           terminals.as_ref().is_some_and(|t|t.owns_subscription(m["subscriptionId"].as_str().unwrap_or("")))){
                            let burst = if kind == "terminal_input" && local_owner && origin == Origin::Local {
                                ws.input_burst(m, |next| authorized("terminal_input",next).is_ok())
                            } else { None };
                            let frames=terminal_request(&h,&mut terminals,burst.as_ref().unwrap_or(m),capabilities["terminal_chunked_replay"]==true).await
                                .unwrap_or_else(|e| {
                                    // No bridge means no subscription was created. A typed
                                    // refusal lets the client retain every other live feed.
                                    let error = if terminals.is_none() && m["requestId"].is_string()
                                        && matches!(kind, "subscribe_terminals_request" | "subscribe_terminal_request") {
                                        session_frame("rpc_error",json!({
                                            "requestId":m["requestId"],"requestType":kind,
                                            "code":"terminal_unavailable","error":e.to_string()
                                        }))
                                    } else { protocol_error(&m["requestId"], &e.to_string()) };
                                    vec![Frame::Json(error)]
                                });
                            for frame in frames{if output(&mut ws,frame).await.is_err(){return;}}
                            continue;
                        }
                        if kind=="workspace.setup.subscribe.request" && !(subs.owned && subs.setup_observation) {
                            if send(&mut ws,protocol_error(&m["requestId"],"workspace setup observation requires owned subscriptions")).await.is_err(){break;}
                            continue;
                        }
                        if kind=="session.events.set_subscription.request" {
                            let reply = if !subs.event_capacity() {
                                protocol_error(&m["requestId"],"subscription limit reached")
                            } else { match subs.subscribe_events(m) {
                                Ok(reply) => {
                                    presence.enable(subs.wants_alerts(),subs.wants_terminal_alerts());
                                    reply
                                }
                                Err(e) => subscription_error(m, &e.to_string()),
                            }};
                            if send(&mut ws,reply).await.is_err(){break;}
                            continue;
                        }
                        if subs.full() && (matches!(kind,"agent.timeline.set_subscription.request"|"provider.installation.update.subscribe.request"|"workspace.setup.subscribe.request") || m["subscribe"].is_object()){
                            if send(&mut ws,protocol_error(&m["requestId"],"subscription limit reached")).await.is_err(){break;}
                            continue;
                        }
                        if m["type"]=="agent.timeline.set_subscription.request"{
                            let frame = subs.subscribe_timelines(&h,&principal,m).await
                                .unwrap_or_else(|e|protocol_error(&m["requestId"],&e.to_string()));
                            if send(&mut ws,frame).await.is_err(){break;}
                            continue;
                        }
                        if kind=="project.list.request" {
                            if !project_list.is_empty() || text.len()>128*1024 {
                                if send(&mut ws,protocol_error(&m["requestId"],"Project list unavailable; retry")).await.is_err(){break;}
                            } else {
                                project_list.spawn(project_icons::list(h.clone(),principal.clone(),m.clone(),icon_snapshots.clone()));
                            }
                            continue;
                        }
                        if m.get("sync").is_some() && matches!(kind,"fetch_workspaces_request"|"fetch_agents_request") {
                            let reply = match directory_sync::read_for(&h,m,subs.background_agents,subs.all_providers).await {
                                Ok((mut data,seed)) => {
                                    if authorized(kind,m).is_err() { break; }
                                    if m["subscribe"].is_object() {
                                        subs.directories.install(m,&mut data,subs.owned,seed);
                                    }
                                    session_frame(&kind.replace("request","response"),data)
                                }
                                Err(e) => session_frame("rpc_error",json!({"requestId":m["requestId"],"requestType":kind,"code":"invalid_request","error":e.to_string()})),
                            };
                            if send(&mut ws,reply).await.is_err(){break;}
                            continue;
                        }
                        let mut reply=match handle(&h,&principal,m,&mut watches,request_caps).await{
                            Ok(v)=>v,
                            Err(e) if matches!(e.downcast_ref::<pilsner_terminal::TerminalError>(),
                                Some(pilsner_terminal::TerminalError::NotFound(_))) => {
                                let mut reply = protocol_error(&m["requestId"],&e.to_string());
                                reply["message"]["payload"]["code"] = json!("TERMINAL_NOT_FOUND");
                                reply
                            }
                            Err(e)=>protocol_error(&m["requestId"],&e.to_string())
                        };
                        if kind=="workspace.setup.subscribe.request" && let Err(e)=authorized(kind,m) {
                            if send(&mut ws,protocol_error(&m["requestId"],&e.to_string())).await.is_err(){break;}
                            continue;
                        }
                        if kind=="cancel_agent_request" && reply.is_null(){continue;}
                        if !matches!(reply["message"]["type"].as_str(),Some("error"|"rpc_error"))
                            && subs.register(m,&mut reply).is_err(){break;}
                        let terminate=m["type"]=="pilsner.request"&&m["action"]=="daemon.stop";
                        let ok=send(&mut ws,reply).await.is_ok();
                        if terminate{h.request_stop();break}
                        if !ok{break}
                    },
                    Message::Binary(bytes)=>{
                        if bytes.first()==Some(&pilsner_host_links::route_frame::HOST_ROUTE_OPCODE){
                            if let Some(reply)=routes.binary(&h,&principal,local_owner,&bytes)
                                && send(&mut ws,reply).await.is_err(){break;}
                            continue;
                        }
                        let Ok(id)=upload_frames::decode_id(&bytes) else{break;};
                        if let Some(id)=id {
                            if !incoming.contains(id){continue;}
                            let result=match incoming.receive(&bytes){
                                Ok(None)=>continue,
                                Ok(Some(file))=>uploads::publish(&h,&principal,file).await,
                                Err(e)=>Err(e),
                            };
                            if send(&mut ws,upload_reply(id,result)).await.is_err(){break;}
                            continue;
                        }
                        if authorized("terminal.input",&Value::Null).is_err(){break;}
                        if TerminalBridge::binary_access(&bytes).is_some() && let Some(bridge)=&mut terminals
                            && bridge.handle_binary(&bytes).await.is_err(){break}
                    },
                    Message::Close(_)=>{
                        // Tungstenite queues its close reply on read. Dropping the
                        // socket without flushing makes clients report an abnormal EOF.
                        let _ = tokio::time::timeout(
                            Duration::from_secs(2), ws.flush(),
                        ).await;
                        break;
                    },
                    Message::Ping(b)=>if ws.send(Message::Pong(b)).await.is_err(){break},
                    _=>{}
                }
            }
        }
    }
}
fn upload_reply(id: &str, result: Result<Value>) -> Value {
    let body = match result {
        Ok(file) => json!({"requestId":id,"file":file,"error":null}),
        Err(e) => json!({"requestId":id,"file":null,"error":e.to_string()}),
    };
    session_frame("file.upload.response", body)
}

async fn output(ws: &mut WebSocket, frame: Frame) -> Result<()> {
    match frame {
        Frame::Json(v) => send(ws, v).await,
        Frame::Binary(bytes) => {
            tokio::time::timeout(
                Duration::from_secs(10),
                ws.send(Message::Binary(bytes.into())),
            )
            .await??;
            Ok(())
        }
    }
}
async fn terminal_request(
    host: &Host,
    t: &mut Option<TerminalBridge>,
    m: &Value,
    chunked: bool,
) -> Result<Vec<Frame>> {
    // Hold admission from the workspace lookup through creation so retirement
    // cannot miss a terminal that is being bound to an active workspace.
    let _admission = if m["type"] == "create_terminal_request" && m["workspaceId"].is_string() {
        Some(host.script_ports.lock().await)
    } else {
        None
    };
    let cwd = if let Some(w) = m["workspaceId"].as_str() {
        let id = w.to_owned();
        let ws = host.db.call(move |db| db.workspace(&id)).await?;
        ensure!(!ws.archived, "workspace archived");
        Some(PathBuf::from(ws.cwd))
    } else {
        None
    };
    if t.is_none() {
        *t = Some(TerminalBridge::new(
            host.terminal().await?,
            host.terminals.clone(),
            chunked,
        ));
    }
    t.as_mut()
        .context("terminal worker unavailable")?
        .handle_json(m, cwd.as_deref())
        .await
}
async fn file_roots(host: &Host) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let home = host.home.clone();
    host.db
        .call(move |db| {
            let mut outside = Vec::new();
            let mut managed = Vec::new();
            for w in db.workspaces(false)? {
                if managed::is_managed(&home, &w) {
                    managed.push(PathBuf::from(w.cwd));
                } else if !std::path::Path::new(&w.cwd).starts_with(&home) {
                    outside.push(PathBuf::from(w.cwd));
                }
            }
            Ok((outside, managed))
        })
        .await
}
async fn file_frames(
    ws: &mut WebSocket,
    frames: Vec<pilsner_workspace_bridge::Frame>,
) -> Result<()> {
    use pilsner_workspace_bridge::Frame as FileFrame;
    for frame in frames {
        match frame {
            FileFrame::Json(v) => send(ws, v).await?,
            FileFrame::Binary(bytes) => output(ws, Frame::Binary(bytes)).await?,
        }
    }
    Ok(())
}
