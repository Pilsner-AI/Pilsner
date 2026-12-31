//! Present a narrow, live view of host configuration. Never serialize launch settings.
mod providers;

use super::*;
use crate::access::{Origin, Principal};
use tokio::sync::{OwnedSemaphorePermit, mpsc};

pub(super) const GET: &str = "get_daemon_config_request";
pub(super) const SET: &str = "set_daemon_config_request";
pub(super) const EVENT: &str = "status.daemon_config_changed";
const DENIED: Problem = Problem("forbidden", "Local owner settings access is required.");
const INVALID: Problem = Problem("invalid_request", "Unsupported or invalid host settings.");
const BUSY: Problem = Problem("busy", "Host settings are busy. Try again.");
#[cfg(unix)]
const RELAY_NOT_CONFIGURED: Problem = Problem(
    "relay_not_configured",
    "Set a Pilsner relayUrl locally and restart the daemon before enabling relay connections.",
);
#[cfg(unix)]
const TOOLS_UNAVAILABLE: Problem = Problem(
    "tools_unavailable",
    "Install pilsner and pilsner-mcp together to enable bundled agent tools.",
);
#[cfg(unix)]
const CONFLICT: Problem = Problem(
    "config_conflict",
    "The saved configuration changed. Reload before editing.",
);
const FAILED: Problem = Problem(
    "handler_error",
    "Could not confirm the settings change. Check the saved configuration.",
);

#[derive(Debug, Clone, Copy)]
struct Problem(&'static str, &'static str);
type Edit<T> = std::result::Result<T, Problem>;

impl Problem {
    fn frame(self, method: &str, id: &Value) -> Value {
        session_frame(
            "rpc_error",
            json!({"requestType":method,"requestId":id,
            "code":self.0,"error":self.1}),
        )
    }
}

fn reader(h: &Host, actor: &Principal) -> bool {
    !*h.stop.borrow()
        && ["connect", GET]
            .into_iter()
            .all(|method| actor.check(h.policy.as_ref(), method, &Value::Null).is_ok())
}

fn owner(h: &Host, actor: &Principal, local: bool) -> bool {
    local
        && h.listen.ip().is_loopback()
        && !h.remote_listener
        && actor.session.is_none()
        && matches!(actor.origin, Origin::Local | Origin::ManagedLocal)
        && reader(h, actor)
        && actor
            .check(h.policy.as_ref(), "provider.tools.profiles", &Value::Null)
            .is_ok()
}

pub(super) fn editable(h: &Host, actor: &Principal, local: bool) -> bool {
    cfg!(unix)
        && owner(h, actor, local)
        && actor.check(h.policy.as_ref(), SET, &Value::Null).is_ok()
}

pub(super) fn relay_editable(h: &Host, actor: &Principal, local: bool) -> bool {
    h.deployment.foreground_relay.is_none()
        && editable(h, actor, local)
        && pairing::authorized(h, actor, local)
}

async fn view(h: &Host, actor: &Principal, local: bool) -> Edit<Value> {
    let settings = h.config.read().await;
    if !reader(h, actor) {
        return Err(DENIED);
    }
    let mut result = json!({"mcp":{"injectIntoAgents":false}, "browserTools":{"enabled":false},
        // Older SDKs apply these defaults to correlated replies, but pass status events through.
        "appendSystemPrompt":"", "autoArchiveAfterMerge":settings.auto_archive_after_merge, "enableTerminalAgentHooks":false,
        "metadataGeneration":{"providers":[]}, "pluginsEnabled":false, "providers":{},
        "idleRuntimeCleanup": settings.idle_runtime_cleanup});
    if owner(h, actor, local) {
        if editable(h, actor, local) && matches!(actor.origin, Origin::Local) {
            use pilsner_storage::MobilePushTransport;
            let mode = if settings.mobile_push_delivery
                && settings.mobile_push_transport != MobilePushTransport::Expo
            {
                json!("socket")
            } else {
                json!("off")
            };
            let summary =
                h.db.call(|db| db.mobile_push_status(chrono::Utc::now().timestamp_millis()))
                    .await
                    .ok();
            result["mobilePush"] = json!({"mode":mode,"status":summary,
                "providerReceipts":settings.mobile_push_delivery &&
                    settings.mobile_push_transport == MobilePushTransport::SocketReceipts});
        }
        if h.supports_startup_recovery() {
            let prefs = startup_recovery::read(&h.home, &h.server_id);
            result["resumeOnStartup"] = json!(prefs.enabled());
            if let Some(prompt) = prefs.resume_prompt {
                result["resumePrompt"] = json!(prompt);
            }
        }
        result["providers"] = providers::project(&settings.config);
        result["agentProfiles"] = json!(settings.agent_profiles);
        result["metadataGeneration"] = json!(settings.metadata_generation);
        result["usage"] = json!(settings.usage);
        let (speech, mut overrides) = settings.features.view(&settings.config);
        if h.deployment.trusted_proxies.is_some() {
            overrides["trustedProxies"] = json!("PILSNER_TRUSTED_PROXIES");
        }
        if let Some(proxies) = h
            .deployment
            .trusted_proxies
            .as_ref()
            .or(settings.trusted_proxies.as_ref())
        {
            result["trustedProxies"] = json!(proxies);
        }
        result["features"] = speech;
        if overrides
            .as_object()
            .is_some_and(|fields| !fields.is_empty())
        {
            result["envOverrides"] = overrides;
        }
        if let Some(profiles) = &settings.terminal_profiles {
            result["terminalProfiles"] = json!(profiles);
        }
        result["mcp"]["injectIntoAgents"] = json!(settings.tools.enabled);
        result["tools"] = json!({
            "enabled": settings.tools.enabled,
            "groups": settings.tools.groups,
            "unsupportedGroups": ["browser"],
            "supportedAdapters": ["codex", "acp"],
        });
        if pairing::authorized(h, actor, local) {
            result["relay"] = json!({
                "enabled":h.pairing_issuer.borrow().is_some(),
                "configured":settings.relay_url.is_some(),
            });
        }
    }
    Ok(result)
}

pub(super) async fn read(h: &Host, actor: &Principal, local: bool, m: &Value) -> Value {
    let id = &m["requestId"];
    if !pairing::valid_id(id) {
        return INVALID.frame(GET, &Value::Null);
    }
    match view(h, actor, local).await {
        Ok(config) => session_frame(
            "get_daemon_config_response",
            json!({"requestId":id,"config":config}),
        ),
        Err(problem) => problem.frame(GET, id),
    }
}

pub(super) async fn changed(h: &Host, actor: &Principal, local: bool) -> Option<Value> {
    if !owner(h, actor, local) {
        return None;
    }
    let config = view(h, actor, local).await.ok()?;
    Some(session_frame(
        "status",
        json!({"status":"daemon_config_changed","config":config}),
    ))
}

struct Work {
    id: Value,
    patch: Value,
    slot: OwnedSemaphorePermit,
}

struct Completion {
    id: Value,
    outcome: Edit<()>,
    _slot: OwnedSemaphorePermit,
}

pub(super) struct Edits {
    send: Option<mpsc::Sender<Work>>,
    completed: mpsc::Receiver<Completion>,
    replies: mpsc::Sender<Completion>,
}

impl Default for Edits {
    fn default() -> Self {
        let (replies, completed) = mpsc::channel(4);
        Self {
            send: None,
            completed,
            replies,
        }
    }
}

impl Edits {
    pub(super) fn enqueue(
        &mut self,
        host: &Arc<Host>,
        actor: &Principal,
        local: bool,
        m: &Value,
        length: usize,
    ) -> Option<Value> {
        let id = &m["requestId"];
        if !pairing::valid_id(id) {
            return Some(INVALID.frame(SET, &Value::Null));
        }
        if !editable(host, actor, local) {
            return Some(DENIED.frame(SET, id));
        }
        if length > 256 * 1024
            || !m["config"].as_object().is_some_and(|patch| {
                !patch.is_empty()
                    && patch.keys().all(|key| {
                        matches!(
                            key.as_str(),
                            "agentProfiles"
                                | "metadataGeneration"
                                | "usage"
                                | "terminalProfiles"
                                | "providers"
                                | "removeProviders"
                                | "idleRuntimeCleanup"
                                | "mobilePush"
                                | "resumeOnStartup"
                                | "resumePrompt"
                                | "autoArchiveAfterMerge"
                                | "features"
                                | "tools"
                                | "mcp"
                                | "relay"
                        )
                    })
            })
            || !m.as_object().is_some_and(|map| map.len() == 3)
        {
            return Some(INVALID.frame(SET, id));
        }
        let Ok(slot) = host.settings_slots.clone().try_acquire_owned() else {
            return Some(BUSY.frame(SET, id));
        };
        // Serialize edits in arrival order on this socket. An admitted write
        // finishes its disk and live update even after the reply socket closes.
        let sender = self.send.get_or_insert_with(|| {
            let (tx, mut rx) = mpsc::channel::<Work>(4);
            let replies = self.replies.clone();
            let host = host.clone();
            let actor = actor.clone();
            tokio::spawn(async move {
                while let Some(Work { id, patch, slot }) = rx.recv().await {
                    let h = host.clone();
                    let p = actor.clone();
                    let outcome =
                        tokio::task::spawn_blocking(move || commit(&h, &p, local, &patch))
                            .await
                            .unwrap_or(Err(FAILED));
                    let _ = replies
                        .send(Completion {
                            id,
                            outcome,
                            _slot: slot,
                        })
                        .await;
                }
            });
            tx
        });
        sender
            .try_send(Work {
                id: id.clone(),
                patch: m["config"].clone(),
                slot,
            })
            .err()
            .map(|_| BUSY.frame(SET, id))
    }

    pub(super) async fn next(&mut self) -> Reply {
        Reply(self.completed.recv().await.expect("socket retains sender"))
    }
}

pub(super) struct Reply(Completion);

impl Reply {
    pub(super) async fn frame(self, host: &Host, actor: &Principal, local: bool) -> Value {
        let Completion { id, outcome, .. } = self.0;
        if !editable(host, actor, local) {
            return DENIED.frame(SET, &id);
        }
        if let Err(reason) = outcome {
            return reason.frame(SET, &id);
        }
        match view(host, actor, local).await {
            Ok(config) => session_frame(
                "set_daemon_config_response",
                json!({"requestId":id,"config":config}),
            ),
            Err(reason) => reason.frame(SET, &id),
        }
    }
}

#[cfg(not(unix))]
fn commit(_: &Host, _: &Principal, _: bool, _: &Value) -> Edit<()> {
    Err(DENIED)
}

#[cfg(unix)]
fn commit(h: &Host, actor: &Principal, local: bool, patch: &Value) -> Edit<()> {
    let _reload = h.reload_lock.blocking_lock();
    if !editable(h, actor, local) {
        return Err(DENIED);
    }
    let relay = patch
        .get("relay")
        .map(|patch| {
            if !relay_editable(h, actor, local) {
                return Err(DENIED);
            }
            patch
                .as_object()
                .filter(|fields| fields.len() == 1)
                .and_then(|fields| fields.get("enabled"))
                .and_then(Value::as_bool)
                .ok_or(INVALID)
        })
        .transpose()?;
    let home = config_home::Home::open(&h.home)
        .map_err(|_| FAILED)?
        .ok_or(FAILED)?;
    let _lock = home.lock().map_err(|_| BUSY)?;
    if patch.get("resumeOnStartup").is_some() || patch.get("resumePrompt").is_some() {
        if !h.supports_startup_recovery() {
            return Err(DENIED);
        }
        if !patch.as_object().is_some_and(|fields| {
            fields
                .keys()
                .all(|key| matches!(key.as_str(), "resumeOnStartup" | "resumePrompt"))
        }) {
            return Err(INVALID);
        }
        startup_recovery::edit(&home, &h.server_id, patch).map_err(|_| INVALID)?;
        let _ = h.events.send(json!({"daemonSettingsChanged":true}));
        return Ok(());
    }
    let saved = home.read().map_err(|_| FAILED)?;
    let bytes = saved.as_deref().unwrap_or(b"{}");
    let disk: config::Config = serde_json::from_slice(bytes).map_err(|_| FAILED)?;
    let mut document: Value = serde_json::from_slice(bytes).map_err(|_| FAILED)?;
    if let Some(profiles) = patch.get("agentProfiles") {
        document["agentProfiles"] = profiles.clone();
    }
    if let Some(changes) = patch.get("metadataGeneration") {
        document["metadataGeneration"] = json!(
            disk.metadata_generation
                .patched(changes)
                .map_err(|_| INVALID)?
        );
    }
    if let Some(profiles) = patch.get("terminalProfiles") {
        if !profiles.is_array() {
            return Err(INVALID);
        }
        document["terminalProfiles"] = profiles.clone();
    }
    if let Some(cleanup) = patch.get("idleRuntimeCleanup") {
        document["idleRuntimeCleanup"] = cleanup.clone();
    }
    if let Some(push) = patch.get("mobilePush") {
        if !matches!(actor.origin, Origin::Local) {
            return Err(DENIED);
        }
        let mode = push
            .as_object()
            .filter(|fields| {
                fields
                    .keys()
                    .all(|key| matches!(key.as_str(), "mode" | "providerReceipts"))
            })
            .and_then(|fields| fields.get("mode"))
            .and_then(Value::as_str)
            .ok_or(INVALID)?;
        if !matches!(mode, "off" | "socket") {
            return Err(INVALID);
        }
        let receipts = match push.get("providerReceipts") {
            Some(Value::Bool(enabled)) if mode == "socket" => *enabled,
            None => {
                mode == "socket"
                    && disk.mobile_push_delivery
                    && disk.mobile_push_transport
                        == pilsner_storage::MobilePushTransport::SocketReceipts
            }
            _ => return Err(INVALID),
        };
        document["mobilePushDelivery"] = json!(mode != "off");
        document["mobilePushTransport"] = json!(if receipts { "socketReceipts" } else { "socket" });
    }
    if let Some(archive) = patch.get("autoArchiveAfterMerge") {
        document["autoArchiveAfterMerge"] = archive.clone();
    }
    if let Some(usage) = patch.get("usage") {
        document["usage"] = usage.clone();
    }
    if let Some(speech) = patch.get("features") {
        document["features"] = json!(disk.features.patched(speech).map_err(|_| INVALID)?);
    }
    if let Some(entries) = patch.get("providers") {
        providers::apply(&mut document, entries).map_err(|_| INVALID)?;
    }
    if let Some(entries) = patch.get("removeProviders") {
        providers::remove(&mut document, entries, patch.get("providers")).map_err(|_| INVALID)?;
    }
    if patch.get("tools").is_some() || patch.get("mcp").is_some() {
        let tools = disk.tools.merge(patch).map_err(|_| INVALID)?;
        if tools.enabled {
            orchestration_tools::Tools::programs().map_err(|_| TOOLS_UNAVAILABLE)?;
        }
        document["tools"] = json!(tools);
    }
    if let Some(enabled) = relay {
        document["relayEnabled"] = json!(enabled);
    }
    let next: config::Config = serde_json::from_value(document.clone()).map_err(|_| INVALID)?;
    profiles::validate(&next.agent_profiles).map_err(|_| INVALID)?;
    config::validate_terminal_profiles(next.terminal_profiles.as_deref().unwrap_or_default())
        .map_err(|_| INVALID)?;
    let provider_change = next.providers != disk.providers;
    let catalog = provider_change
        .then(|| next.catalog())
        .transpose()
        .map_err(|_| INVALID)?;
    let mut live = h.config.blocking_write();
    if disk.providers != live.providers
        || disk.agent_profiles != live.agent_profiles
        || disk.metadata_generation != live.metadata_generation
        || disk.terminal_profiles != live.terminal_profiles
        || disk.idle_runtime_cleanup != live.idle_runtime_cleanup
        || disk.mobile_push_delivery != live.mobile_push_delivery
        || disk.mobile_push_transport != live.mobile_push_transport
        || disk.auto_archive_after_merge != live.auto_archive_after_merge
        || disk.usage != live.usage
        || disk.features != live.features
        || disk.tools != live.tools
        || (relay.is_some()
            && (disk.relay_url != live.relay_url || disk.relay_enabled != live.relay_enabled))
        || home.read().map_err(|_| FAILED)? != saved
    {
        return Err(CONFLICT);
    }
    if !editable(h, actor, local) || (relay.is_some() && !relay_editable(h, actor, local)) {
        return Err(DENIED);
    }
    let mut relay_update = None;
    if let Some(enabled) = relay {
        if enabled {
            let url = live.relay_url.as_deref().ok_or(RELAY_NOT_CONFIGURED)?;
            if h.pairing_issuer.borrow().is_none() {
                let issuer =
                    pairing::Issuer::open(&h.home, &h.server_id, url).map_err(|_| FAILED)?;
                relay_update = Some(Some(Arc::new(issuer)));
            }
        } else if h.pairing_issuer.borrow().is_some() {
            relay_update = Some(None);
        }
    }
    if !provider_change
        && next.agent_profiles == disk.agent_profiles
        && next.metadata_generation == disk.metadata_generation
        && next.terminal_profiles == disk.terminal_profiles
        && next.idle_runtime_cleanup == disk.idle_runtime_cleanup
        && next.mobile_push_delivery == disk.mobile_push_delivery
        && next.mobile_push_transport == disk.mobile_push_transport
        && next.auto_archive_after_merge == disk.auto_archive_after_merge
        && next.usage == disk.usage
        && next.features == disk.features
        && next.tools == disk.tools
        && next.relay_enabled == disk.relay_enabled
        && relay_update.is_none()
    {
        return Ok(());
    }
    let mut bytes = serde_json::to_vec_pretty(&document).map_err(|_| FAILED)?;
    let push_changed = next.mobile_push_delivery != disk.mobile_push_delivery
        || next.mobile_push_transport != disk.mobile_push_transport;
    bytes.push(b'\n');
    let confirmed = home.replace(&bytes).is_ok();
    // A directory sync can fail after publication. Keep the host consistent
    // with a visible replacement without acknowledging it as durable.
    if !confirmed && home.read().ok().flatten().as_ref() != Some(&bytes) {
        return Err(FAILED);
    }
    if push_changed {
        let transport = next.workflow_push_transport(!h.remote_listener);
        tokio::runtime::Handle::current()
            .block_on(h.db.call(move |db| {
                db.clear_pending_mobile_push()?;
                db.set_workflow_push_transport(transport)
            }))
            .map_err(|_| FAILED)?;
    }
    // Preserve the active listener, credential generation, and any tunnel
    // leases. Unrelated edits in the saved document still require reload.
    if provider_change || live.tools != next.tools {
        h.child_launches.invalidate();
    }
    if let Some(catalog) = catalog {
        h.usage_scopes.clear();
        live.config.providers = next.providers;
        live.catalog = catalog;
        live.launch_revision = Arc::new(());
    }
    live.config.agent_profiles = next.agent_profiles;
    live.config.metadata_generation = next.metadata_generation;
    live.config.terminal_profiles = next.terminal_profiles;
    live.config.idle_runtime_cleanup = next.idle_runtime_cleanup;
    live.config.mobile_push_delivery = next.mobile_push_delivery;
    live.config.mobile_push_transport = next.mobile_push_transport;
    live.config.auto_archive_after_merge = next.auto_archive_after_merge;
    if live.usage != next.usage {
        h.replace_usage_service(next.usage.enabled);
        live.config.usage = next.usage;
    }
    live.config.tools = next.tools;
    live.config.features = next.features;
    if relay.is_some() {
        live.config.relay_enabled = next.relay_enabled;
    }
    if let Some(issuer) = relay_update {
        h.pairing_issuer.send_replace(issuer);
    }
    h.publish_idle_runtime_cleanup(live.idle_runtime_cleanup);
    let _ = h
        .events
        .send(json!({"daemonSettingsChanged":true,"catalogChanged":provider_change}));
    confirmed.then_some(()).ok_or(FAILED)
}
