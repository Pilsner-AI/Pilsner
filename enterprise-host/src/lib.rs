//! Official managed-host composition. No dependency runs from Community into this package.
use anyhow::{Context, Result, bail, ensure};
use pilsner_daemon::access::{AccessPolicy, Origin};
use pilsner_enterprise::{
    gate::{Access, Action, Gate, ManagedRequest},
    hooks::{HookContext, HookEvent, HookOutcome, HookRequirement, HookRuntime, HookTrust},
    http::{hex32, utc_seconds},
    license::{LicenseReason, LicenseVerifier},
    policy::PolicyVerifier,
    store::Store,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    organization: String,
    machine: String,
    database: PathBuf,
    local_subject: String,
    #[serde(default)]
    repository: Option<String>,
    #[serde(default)]
    local_groups: BTreeSet<String>,
    license_keys: BTreeMap<String, String>,
    policy_keys: BTreeMap<String, String>,
    #[serde(default)]
    hook_keys: BTreeMap<String, String>,
    #[serde(default)]
    required_hooks: BTreeMap<HookEvent, Vec<HookRequirement>>,
    max_lease_seconds: Option<i64>,
}
pub struct Deployment {
    store: Store,
    binding: Binding,
    hooks: Option<Hooks>,
}

struct Hooks {
    runtime: HookRuntime,
    trust: HookTrust,
}

impl Hooks {
    fn configure(binding: &Binding) -> Result<Option<Self>> {
        if binding.required_hooks.is_empty() && binding.hook_keys.is_empty() {
            return Ok(None);
        }
        ensure!(
            binding.required_hooks.is_empty()
                || binding.repository.as_deref().is_some_and(resource_id),
            "required hooks need a trusted repository binding"
        );
        for requirements in binding.required_hooks.values() {
            let mut ids = BTreeSet::new();
            ensure!(
                !requirements.is_empty() && requirements.len() <= 64,
                "invalid required hook count"
            );
            ensure!(
                requirements
                    .iter()
                    .all(|hook| hook.is_valid() && ids.insert(&hook.hook_id)),
                "invalid or duplicate required hook"
            );
        }
        Ok(Some(Self {
            runtime: HookRuntime::new()?,
            trust: HookTrust::new(decode(&binding.hook_keys)?)?,
        }))
    }

    fn context(&self) -> HookContext<'_> {
        HookContext {
            runtime: &self.runtime,
            trust: &self.trust,
        }
    }
}
fn decode(keys: &BTreeMap<String, String>) -> Result<BTreeMap<String, [u8; 32]>> {
    keys.iter()
        .map(|(k, v)| Ok((k.clone(), hex32(v).context("invalid public verifier")?)))
        .collect()
}
impl Deployment {
    pub fn open(path: &Path) -> Result<Self> {
        let binding: Binding = serde_json::from_slice(&fs::read(path)?)?;
        ensure!(
            binding.database.is_absolute() && binding.database.is_file(),
            "preconfigure an absolute management database path"
        );
        let hooks = Hooks::configure(&binding)?;
        let store = Store::open(
            &binding.database,
            LicenseVerifier::new(decode(&binding.license_keys)?)?,
            PolicyVerifier::new(decode(&binding.policy_keys)?, binding.max_lease_seconds)?,
        )?;
        Ok(Self {
            store,
            binding,
            hooks,
        })
    }

    fn check(
        &self,
        now: i64,
        origin: Origin,
        session: Option<&str>,
        method: &str,
        args: &Value,
    ) -> Result<()> {
        let b = &self.binding;
        let status = self
            .store
            .license_status(&b.organization, &b.machine, now)?;
        if !status.is_enterprise() {
            ensure!(
                matches!(origin, Origin::Local | Origin::RecoveryLocal),
                "organization access is inactive; local owner recovery required"
            );
            ensure!(
                matches!(
                    status.reason,
                    LicenseReason::Expired
                        | LicenseReason::Revoked
                        | LicenseReason::Missing
                        | LicenseReason::NotYetValid
                ),
                "machine is not authorized for this installation"
            );
            return Ok(());
        }
        let (subject, groups) = match origin {
            Origin::Local | Origin::ManagedLocal => {
                (b.local_subject.clone(), b.local_groups.clone())
            }
            Origin::RecoveryLocal => bail!("management restored; reconnect to continue"),
            Origin::Device => (
                format!("device:{}", session.context("device identity missing")?),
                BTreeSet::new(),
            ),
            Origin::Organization => {
                let identity = self
                    .store
                    .session_identity(&b.organization, session.context("sign-in required")?, now)?
                    .context("sign-in expired or revoked")?;
                (identity.user.id, identity.groups)
            }
            Origin::Password => bail!("organization sign-in required"),
        };
        if method == "connect"
            || method == "status"
            || method == "session.events.set_subscription.request"
            || method == "subscription.release.request"
        {
            return Ok(());
        }
        if matches!(
            method,
            "daemon.stop" | "daemon.diagnostics" | "diagnostics.request" | "desktop.ticket"
        ) {
            ensure!(
                matches!(origin, Origin::Local | Origin::ManagedLocal),
                "local owner required"
            );
            return Ok(());
        }
        // Recurring work is executed later by the local scheduler identity.
        // A user session must not delegate a prompt to that identity.
        if matches!(
            method,
            "schedule/create" | "schedule/update" | "schedule/resume"
        ) {
            ensure!(
                matches!(origin, Origin::Local | Origin::ManagedLocal),
                "recurring automation requires the local execution identity"
            );
        }
        let permission = permission_callback(method, args)?;
        let action = match &permission {
            Some(reply) if reply.grants => Action::PermissionGrant,
            Some(_) => Action::ToolResult,
            None => classify(method).context("operation not classified for enterprise policy")?,
        };
        let gate = Gate::new(&self.store, &b.organization, &b.machine);
        let scope = if let Some(repo) = &b.repository {
            format!("repo/{repo}")
        } else {
            format!("machine/{}", b.machine)
        };
        let mut resource = format!("{scope}/{}", action.as_str());
        if let Some(reply) = &permission {
            resource.push_str(&format!("/{}/{}", reply.agent, reply.request));
        }
        let check = |action: Action, target: &str, approval: Option<&str>| -> Result<()> {
            let request = ManagedRequest {
                subject: &subject,
                groups: &groups,
                repository: b.repository.as_deref(),
                action,
                resource: target,
            };
            match gate.managed_with_approval(now, &request, approval) {
                Access::AllowManaged => Ok(()),
                Access::LiveApprovalRequired => {
                    bail!("live approval required by policy for {}", action.as_str())
                }
                _ => bail!("organization policy does not allow {}", action.as_str()),
            }
        };
        let config = match method {
            "agent.create" | "agent.turn" | "agent.configure.effective" | "agent.history.read" => {
                Some(args)
            }
            "agent.create.request" | "create_agent_request" => Some(&args["config"]),
            "workspace.create.request" if args["agent"].is_object() => {
                Some(&args["agent"]["config"])
            }
            _ => None,
        };
        if let Some(config) = config {
            if method == "workspace.create.request" {
                check(
                    Action::AgentCreate,
                    &format!("machine/{}/agent_create", b.machine),
                    None,
                )?;
            }
            let provider = config["provider"].as_str().context("provider required")?;
            check(
                Action::ProviderChoice,
                &format!("provider/{provider}"),
                None,
            )?;
            if let Some(model) = config["model"].as_str() {
                check(
                    Action::ModelChoice,
                    &format!("provider/{provider}/model/{model}"),
                    None,
                )?;
            }
        }
        let approval = permission
            .as_ref()
            .is_none_or(|reply| reply.grants)
            .then(|| args["approval"].as_str())
            .flatten();
        check(action, &resource, approval)?;
        if let Some(event) = hook_event(method)
            && let Some(required) = b.required_hooks.get(&event)
        {
            let hooks = self
                .hooks
                .as_ref()
                .context("required hook runtime is not configured")?;
            let request = ManagedRequest {
                subject: &subject,
                groups: &groups,
                repository: b.repository.as_deref(),
                action,
                resource: &resource,
            };
            for hook in required {
                let outcome = gate
                    .run_required_hook(hooks.context(), &request, hook, event, now)
                    .context("required managed hook could not run")?;
                ensure!(
                    outcome == HookOutcome::Passed,
                    "required managed hook blocked the operation"
                );
            }
        }
        Ok(())
    }
}
impl AccessPolicy for Deployment {
    fn bind(&self, origin: Origin) -> Result<Origin> {
        if origin != Origin::Local {
            return Ok(origin);
        }
        let status = self.store.license_status(
            &self.binding.organization,
            &self.binding.machine,
            utc_seconds(),
        )?;
        Ok(if status.is_enterprise() {
            Origin::ManagedLocal
        } else {
            Origin::RecoveryLocal
        })
    }
    fn authorize(
        &self,
        origin: Origin,
        session: Option<&str>,
        method: &str,
        input: &Value,
    ) -> Result<()> {
        self.check(utc_seconds(), origin, session, method, input)
    }
}
fn resource_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !matches!(id, "." | "..")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:@".contains(&byte))
}

fn hook_event(method: &str) -> Option<HookEvent> {
    Some(match method {
        "agent.turn" => HookEvent::BeforeAgentTurn,
        "script.run" | "service.start" => HookEvent::WorkspaceSetup,
        "worktree.create" | "worktree.copy_include" => HookEvent::WorktreeSetup,
        _ => return None,
    })
}

struct PermissionCallback<'a> {
    agent: &'a str,
    request: uuid::Uuid,
    grants: bool,
}

fn permission_callback<'a>(
    method: &str,
    args: &'a Value,
) -> Result<Option<PermissionCallback<'a>>> {
    let (agent, grants) = match method {
        "permission.resolve" => (
            &args["id"],
            match args["choice"].as_str() {
                Some("allow_once") => true,
                Some("deny" | "cancel") => false,
                _ => bail!("unsupported permission choice"),
            },
        ),
        "agent_permission_response" => {
            let reply = &args["response"];
            ensure!(
                reply.get("updatedInput").is_none() && reply.get("updatedPermissions").is_none(),
                "permission changes are not supported"
            );
            (
                &args["agentId"],
                match (
                    reply["behavior"].as_str(),
                    reply["selectedActionId"].as_str(),
                ) {
                    (Some("allow"), None | Some("allow_once")) => true,
                    (Some("deny"), None | Some("deny" | "cancel")) => false,
                    _ => bail!("unsupported permission response"),
                },
            )
        }
        _ => return Ok(None),
    };
    let agent = agent
        .as_str()
        .filter(|id| resource_id(id))
        .context("valid agent ID required")?;
    let request = args["requestId"]
        .as_str()
        .context("permission request ID required")?
        .parse()?;
    Ok(Some(PermissionCallback {
        agent,
        request,
        grants,
    }))
}

fn classify(method: &str) -> Option<Action> {
    Some(match method {
        "agent.create" | "agent.create.request" | "create_agent_request" => Action::AgentCreate,
        "agent.detach.request" => Action::AgentDetach,
        "agent.send"
        | "agent.provider.switch.request"
        | "send_agent_message_request"
        | "queue.promote"
        | "queue.edit"
        | "agent.queue.promote.request" => Action::AgentPrompt,
        "agent.stop"
        | "agent.close"
        | "cancel_agent_request"
        | "queue.remove"
        | "agent.queue.withdraw.request" => Action::AgentCancel,
        "project.create"
        | "project.clone"
        | "project.github.clone.request"
        | "project.add.request"
        | "project.create_directory.request"
        | "open_project_request"
        | "project.rename"
        | "project.rename.request"
        | "project.icon.set.request"
        | "workspace.create"
        | "workspace.create.request"
        | "workspace.update"
        | "workspace.base_branch.set.request"
        | "agent.update"
        | "workspace.rename"
        | "workspace.pin"
        | "workspace.title.set.request"
        | "workspace.pin.set.request"
        | "workspace.mark_unread.request"
        | "workspace.clear_attention.request"
        | "clear_agent_attention"
        | "workspace.metadata.update.request"
        | "agent.metadata.update.request"
        | "update_agent_request"
        | "workspace.label.assignment.set.request"
        | "workspace.label.update.request"
        | "workspace.label.delete.request" => Action::WorkspaceCreate,
        "workspace.archive"
        | "archive_workspace_request"
        | "agent.archive"
        | "archive_agent_request" => Action::WorkspaceArchive,
        "agent.restore"
        | "resume_agent_request"
        | "agent.reload"
        | "agent.history.read"
        | "refresh_agent_request"
        | "workspace.restore"
        | "workspace.archive.undo.request"
        | "workspace.recovery.restore.request"
        | "agent.rewind"
        | "agent.rewind.request"
        | "agent.rewind.keep-original" => Action::AgentResume,
        "agent.rewind.status" => Action::WorkspaceOpen,
        "agent.configure"
        | "agent.configure.effective"
        | "agent.config.apply.request"
        | "set_agent_thinking_request"
        | "set_agent_feature_request"
        | "set_agent_model_request"
        | "set_agent_mode_request" => Action::ModelChoice,
        "worktree.create" => Action::WorktreeCreate,
        "worktree.copy_include" => Action::WorktreeSetup,
        "worktree.remove" => Action::WorktreeArchive,
        "terminal.create" | "create_terminal_request" => Action::TerminalCreate,
        "terminal.input"
        | "terminal_input"
        | "terminal.resize"
        | "terminal.close"
        | "kill_terminal_request"
        | "terminal.rename.request" => Action::TerminalInput,
        "git.stage"
        | "git.fetch"
        | "git.unstage"
        | "git.switch"
        | "git.commit"
        | "checkout_commit_request"
        | "checkout.rename_branch.request"
        | "checkout.discard_changes.request"
        | "stash_save_request"
        | "stash_pop_request"
        | "checkout_switch_branch_request"
        | "checkout_merge_request"
        | "checkout_merge_from_base_request"
        | "checkout_pull_request"
        | "checkout_push_request"
        | "checkout_pr_create_request"
        | "checkout_pr_merge_request"
        | "checkout.forge.set_auto_merge.request"
        | "checkout.github.set_auto_merge.request"
        | "forge.edit"
        | "forge.close"
        | "forge.reopen" => Action::GitChange,
        "permission.list"
        | "forge.list"
        | "forge.current"
        | "forge.inspect"
        | "workspace.github.search_repositories.request"
        | "checkout_pr_status_request"
        | "pull_request_timeline_request"
        | "forge.search.request"
        | "github_search_request"
        | "checkout.forge.get_check_details.request"
        | "checkout.github.get_check_details.request" => Action::WorkspaceOpen,
        "script.run"
        | "script.start"
        | "script.stop"
        | "service.start"
        | "service.stop"
        | "workspace.script.start.request"
        | "workspace.script.stop.request"
        | "write_project_config_request"
        | "start_workspace_script_request" => Action::WorkspaceSetup,
        "reload"
        | "daemon.auth.password.set.request"
        | "daemon.get_pairing_offer.request"
        | "set_daemon_config_request"
        | "agent.skills.save_selection.request"
        | "agent.skills.import_legacy_selection.request"
        | "agent.skills.reconcile.request"
        | "agent.skills.uninstall.request"
        | "hub.management.daemon.connect.request"
        | "hub.workspace.grant"
        | "hub.management.daemon.permissions.update.request"
        | "hub.management.daemon.disconnect.request" => Action::PolicyChange,
        "file.upload.request"
        | "fs.file.write.request"
        | "file.write"
        | "file.mkdir"
        | "file.remove"
        | "file.rename" => Action::ToolRequest,
        "fs.entry.create.request"
        | "fs.entry.rename.request"
        | "fs.entry.duplicate.request"
        | "fs.entry.delete.request" => Action::ToolRequest,
        "provider.refresh" | "refresh_providers_snapshot_request" => Action::ProviderChoice,
        "provider.installation.update.request" => Action::ToolRequest,
        "voice.speak" | "voice.listen" | "voice.transcribe" => Action::ToolRequest,
        "agent.turn" => Action::AgentTurn,
        "schedule/create"
        | "schedule/update"
        | "schedule/delete"
        | "schedule/resume"
        | "schedule/pause"
        | "schedule/run-once"
        | "agent.background_work.stop.request" => Action::ScheduleDispatch,
        "schedule/list" | "schedule/inspect" | "schedule/logs" => Action::WorkspaceOpen,
        "tunnel.list"
        | "tunnel.status"
        | "tunnel.providers.list.request"
        | "tunnel.exposures.list.request"
        | "tunnel.exposure.changed" => Action::WorkspaceOpen,
        "open_in_editor_request"
        | "tunnel.open"
        | "tunnel.close"
        | "tunnel.exposure.open.request"
        | "tunnel.exposure.close.request"
        | "workspace.script.tunnel.open.request"
        | "workspace.script.tunnel.close.request"
        | "mcp.change_request.subscribe"
        | "mcp.change_request.unsubscribe" => Action::ToolRequest,
        "provider.list"
        | "provider.diagnostic"
        | "provider_diagnostic_request"
        | "provider.installation.inspect.request"
        | "provider.installation.check_updates.request"
        | "provider.installation.update.subscribe.request"
        | "provider.tools.list"
        | "provider.tools.profiles"
        | "hub.management.daemon.get_status.request"
        | "agent.skills.get_status.request"
        | "host.directory"
        | "provider.tools.models"
        | "provider.tools.inspect"
        | "project.list"
        | "workspace.list"
        | "workspace.get"
        | "list_available_editors_request"
        | "creation.subscribe.request"
        | "workspace.inspect"
        | "workspace.discover"
        | "agent.discover"
        | "agent.status"
        | "agent.activity"
        | "agent.list"
        | "agent.get"
        | "close_items_request"
        | "agent.logs"
        | "watch"
        | "queue.list"
        | "agent.queue.sync.request"
        | "terminal.list"
        | "terminal.capture"
        | "git.status"
        | "git.branches"
        | "git.diff"
        | "file.stat"
        | "file.list"
        | "file.read"
        | "service.list"
        | "script.list"
        | "workspace.script.list.request"
        | "get_daemon_config_request"
        | "project_icon_request"
        | "project.icon.get.request"
        | "project.list.request"
        | "read_project_config_request"
        | "fetch_agents_request"
        | "fetch_agent_request"
        | "wait_for_finish_request"
        | "fetch_agent_timeline_request"
        | "agent.background_work.list.request"
        | "agent.provider_subagents.list.request"
        | "agent.provider_subagents.timeline.get.request"
        | "agent.fork_context.request"
        | "fetch_agent_history_request"
        | "workspace.archive.list.request"
        | "workspace.recovery.inspect.request"
        | "workspace.archive.sync.request"
        | "agent.archive.sync.request"
        | "agent.timeline.set_subscription.request"
        | "agent.timeline.search.request"
        | "agent.timeline.list_prompts.request"
        | "checkout_status_request"
        | "checkout.refresh.request"
        | "stash_list_request"
        | "branch_suggestions_request"
        | "validate_branch_request"
        | "checkout.worktrees.list.request"
        | "workspace_setup_status_request"
        | "workspace.setup.subscribe.request"
        | "get_providers_snapshot_request"
        | "provider.usage"
        | "provider.usage.list.request"
        | "usage.list_reports.request"
        | "list_available_providers_request"
        | "provider.controls.list.request"
        | "list_provider_features_request"
        | "list_commands_request"
        | "list_provider_models_request"
        | "list_provider_modes_request"
        | "fetch_workspaces_request"
        | "fetch_workspace_request"
        | "workspace.label.list.request"
        | "workspace.label.delete.inspect.request"
        | "file_explorer_request"
        | "file_download_token_request"
        | "fs.file.subscribe.request"
        | "fs.file.unsubscribe.request"
        | "checkout.diff.get.request"
        | "checkout.commits.list.request"
        | "checkout.commits.file_diff.request"
        | "subscribe_checkout_diff_request"
        | "unsubscribe_checkout_diff_request"
        | "diff.subscribe.request"
        | "diff.unsubscribe.request"
        | "list_terminals_request"
        | "subscribe_terminals_request"
        | "unsubscribe_terminals_request"
        | "subscribe_terminal_request"
        | "unsubscribe_terminal_request"
        | "capture_terminal_request"
        | "directory_suggestions_request"
        | "index.search"
        | "index.quick_open"
        | "index.git"
        | "index.conversations"
        | "pilsner.index.search.request"
        | "pilsner.index.git.request"
        | "pilsner.index.quick_open.request"
        | "pilsner.index.conversations.request" => Action::WorkspaceOpen,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use pilsner_enterprise::{Domain, signed_envelope, signing_message};
    use serde_json::json;

    #[test]
    fn unknown_operations_never_inherit_read_authority() {
        for method in [
            "delete_agent_request",
            "access.grant.request",
            "unknown.get",
            "unknown.list",
            "fs.entry.future.request",
        ] {
            assert!(classify(method).is_none(), "{method}");
        }
        for method in ["voice.speak", "voice.listen", "voice.transcribe"] {
            assert_eq!(classify(method), Some(Action::ToolRequest));
        }
        assert_eq!(classify("fetch_agent_request"), Some(Action::WorkspaceOpen));
        assert_eq!(
            classify("read_project_config_request"),
            Some(Action::WorkspaceOpen)
        );
        assert_eq!(
            classify("write_project_config_request"),
            Some(Action::WorkspaceSetup)
        );
        assert_eq!(
            classify("fs.entry.delete.request"),
            Some(Action::ToolRequest)
        );
    }

    #[test]
    fn automation_workspace_tools_inherit_the_existing_read_and_write_policy() {
        for method in [
            "workspace.discover",
            "list_available_editors_request",
            "creation.subscribe.request",
            "tunnel.providers.list.request",
            "tunnel.exposures.list.request",
            "tunnel.exposure.changed",
            "workspace.github.search_repositories.request",
            "provider.diagnostic",
            "provider_diagnostic_request",
            "provider.installation.inspect.request",
            "provider.installation.check_updates.request",
            "provider.installation.update.subscribe.request",
            "provider.tools.profiles",
            "hub.management.daemon.get_status.request",
            "agent.skills.get_status.request",
            "host.directory",
            "workspace.inspect",
            "file_download_token_request",
            "stash_list_request",
            "checkout.refresh.request",
            "checkout.commits.list.request",
            "checkout.commits.file_diff.request",
            "agent.status",
            "agent.discover",
            "agent.provider_subagents.list.request",
            "agent.provider_subagents.timeline.get.request",
        ] {
            assert_eq!(classify(method), Some(Action::WorkspaceOpen), "{method}");
        }
        for method in [
            "workspace.update",
            "workspace.base_branch.set.request",
            "agent.update",
            "project.clone",
            "project.github.clone.request",
        ] {
            assert_eq!(classify(method), Some(Action::WorkspaceCreate), "{method}");
        }
        assert_eq!(
            classify("daemon.auth.password.set.request"),
            Some(Action::PolicyChange)
        );
        assert_eq!(
            classify("daemon.get_pairing_offer.request"),
            Some(Action::PolicyChange)
        );
        for method in [
            "hub.management.daemon.disconnect.request",
            "hub.management.daemon.permissions.update.request",
            "hub.management.daemon.connect.request",
            "hub.workspace.grant",
            "set_daemon_config_request",
            "agent.skills.save_selection.request",
            "agent.skills.import_legacy_selection.request",
            "agent.skills.reconcile.request",
            "agent.skills.uninstall.request",
        ] {
            assert_eq!(classify(method), Some(Action::PolicyChange), "{method}");
        }
        assert_eq!(classify("agent.close"), Some(Action::AgentCancel));
        assert_eq!(classify("resume_agent_request"), Some(Action::AgentResume));
        assert_eq!(classify("stash_save_request"), Some(Action::GitChange));
        assert_eq!(
            classify("checkout.rename_branch.request"),
            Some(Action::GitChange)
        );
        for method in [
            "stash_pop_request",
            "checkout.discard_changes.request",
            "checkout_merge_request",
            "checkout_merge_from_base_request",
            "checkout_pull_request",
            "checkout_push_request",
            "checkout_pr_create_request",
            "checkout_pr_merge_request",
            "checkout.forge.set_auto_merge.request",
            "checkout.github.set_auto_merge.request",
        ] {
            assert_eq!(classify(method), Some(Action::GitChange), "{method}");
        }
        assert_eq!(classify("agent.detach.request"), Some(Action::AgentDetach));
        assert_eq!(
            classify("provider.installation.update.request"),
            Some(Action::ToolRequest)
        );
        for method in [
            "mcp.change_request.subscribe",
            "mcp.change_request.unsubscribe",
            "workspace.script.tunnel.open.request",
            "workspace.script.tunnel.close.request",
            "tunnel.exposure.open.request",
            "tunnel.exposure.close.request",
            "open_in_editor_request",
        ] {
            assert_eq!(classify(method), Some(Action::ToolRequest), "{method}");
        }
    }

    #[test]
    fn paid_policy_failure_is_not_community_expiry() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let key = SigningKey::from_bytes(&[23; 32]);
        let signed = |domain: Domain, value: Value| -> Result<String> {
            let body = serde_json::to_vec(&value)?;
            let signature = key.sign(&signing_message(domain, "test", &body)?);
            Ok(signed_envelope("test", &body, &signature.to_bytes())?)
        };
        let trust = BTreeMap::from([("test".to_owned(), key.verifying_key().to_bytes())]);
        let store = Store::open(
            dir.path().join("policies.sqlite"),
            LicenseVerifier::new(trust.clone())?,
            PolicyVerifier::new(trust, None)?,
        )?;
        let terms = signed(
            Domain::License,
            json!({"schema":1,"license_id":"l","organization_id":"org","revision":1,
            "not_before":10,"expires_at":200,"max_machines":1,"machine_ids":["host"],"revoked":false}),
        )?;
        store.install_license("org", &terms, 11)?;
        let policy = signed(
            Domain::PolicyLease,
            json!({"schema":1,"organization_id":"org","machine_id":"host",
            "license_id":"l","license_revision":1,"revision":1,"issued_at":11,"expires_at":100,
            "rules":[{"subject":"member","action":"agent_prompt","effect":"allow","resource":"repo/alpha/*"}],
            "restrictions":[]}),
        )?;
        store.install_policy("org", "host", &policy, 12)?;
        let app = Deployment {
            store,
            binding: Binding {
                organization: "org".into(),
                machine: "host".into(),
                local_subject: "member".into(),
                local_groups: BTreeSet::new(),
                repository: Some("alpha".into()),
                database: dir.path().join("policies.sqlite"),
                license_keys: BTreeMap::new(),
                policy_keys: BTreeMap::new(),
                hook_keys: BTreeMap::new(),
                required_hooks: BTreeMap::new(),
                max_lease_seconds: None,
            },
            hooks: None,
        };
        let child = json!({"id":"child","agentId":"child","workspaceId":"workspace"});
        assert!(
            app.check(
                99,
                Origin::ManagedLocal,
                None,
                "agent.detach.request",
                &child
            )
            .is_err()
        );
        let revised = signed(
            Domain::PolicyLease,
            json!({"schema":1,"organization_id":"org","machine_id":"host",
            "license_id":"l","license_revision":1,"revision":2,"issued_at":13,"expires_at":100,
            "rules":[
                {"subject":"member","action":"agent_prompt","effect":"allow","resource":"repo/alpha/*"},
                {"subject":"member","action":"agent_detach","effect":"allow","resource":"repo/alpha/agent_detach"}
            ],"restrictions":[]}),
        )?;
        app.store.install_policy("org", "host", &revised, 14)?;
        app.check(
            99,
            Origin::ManagedLocal,
            None,
            "agent.detach.request",
            &child,
        )?;
        assert!(
            app.check(
                100,
                Origin::ManagedLocal,
                None,
                "agent.detach.request",
                &child
            )
            .is_err()
        );
        for method in ["agent.send", "send_agent_message_request"] {
            app.check(99, Origin::Local, None, method, &Value::Null)?;
            assert!(
                app.check(100, Origin::Local, None, method, &Value::Null)
                    .is_err()
            );
            assert!(
                app.check(199, Origin::Local, None, method, &Value::Null)
                    .is_err()
            );
            app.check(200, Origin::Local, None, method, &Value::Null)?;
            app.check(99, Origin::ManagedLocal, None, method, &Value::Null)?;
            assert!(
                app.check(200, Origin::ManagedLocal, None, method, &Value::Null)
                    .is_err()
            );
            app.check(200, Origin::RecoveryLocal, None, method, &Value::Null)?;
            assert!(
                app.check(99, Origin::RecoveryLocal, None, method, &Value::Null)
                    .is_err()
            );
            for origin in [Origin::Password, Origin::Organization, Origin::Device] {
                assert!(app.check(200, origin, None, method, &Value::Null).is_err());
            }
        }
        assert!(
            app.check(
                99,
                Origin::Local,
                None,
                "terminal.input",
                &json!({"subject":"member","action":"agent_prompt"})
            )
            .is_err()
        );
        assert!(
            app.check(
                99,
                Origin::Organization,
                Some("invalid"),
                "connect",
                &Value::Null
            )
            .is_err()
        );
        Ok(())
    }
}

#[cfg(test)]
mod managed_tests;
