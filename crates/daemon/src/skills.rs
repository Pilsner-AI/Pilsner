//! Host-owned orchestration skills. Callers select names, never paths or content.
mod catalog;
mod files;
mod selection;

use crate::{
    Host,
    access::{Origin, Principal},
    wire::session_frame,
};
use anyhow::{Result, ensure};
use catalog::{Names, Selection, available};
use selection::Command;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::{Mutex, Semaphore};

const STATUS: &str = "agent.skills.get_status.request";
const RECONCILE: &str = "agent.skills.reconcile.request";
const UNINSTALL: &str = "agent.skills.uninstall.request";
const SAVE: &str = "agent.skills.save_selection.request";
const IMPORT: &str = "agent.skills.import_legacy_selection.request";

pub(crate) fn handles(method: &str) -> bool {
    matches!(method, STATUS | RECONCILE | UNINSTALL | SAVE | IMPORT)
}

pub(crate) struct Jobs {
    capacity: Arc<Semaphore>,
    serial: Arc<Mutex<()>>,
    user_home: Option<PathBuf>,
}

impl Default for Jobs {
    fn default() -> Self {
        Self {
            capacity: Arc::new(Semaphore::new(8)),
            serial: Default::default(),
            user_home: std::env::home_dir()
                .filter(|dir| dir.is_absolute() && dir.parent().is_some()),
        }
    }
}

fn authorize(host: &Host, actor: &Principal, owner: bool, method: &str) -> Result<()> {
    ensure!(
        owner
            && host.listen.ip().is_loopback()
            && matches!(actor.origin, Origin::Local | Origin::ManagedLocal)
            && actor.session.is_none()
            && !*host.stop.borrow()
            && host.skill_jobs.user_home.is_some(),
        "local owner required"
    );
    actor.check(host.policy.as_ref(), "connect", &Value::Null)?;
    actor.check(host.policy.as_ref(), method, &Value::Null)
}

pub(crate) fn enabled(host: &Host, actor: &Principal, owner: bool) -> bool {
    authorize(host, actor, owner, STATUS).is_ok()
}

fn parse(method: &str, request: &Value) -> Result<Command> {
    ensure!(
        request
            .as_object()
            .is_some_and(|record| record.keys().all(|field| {
                matches!(field.as_str(), "type" | "requestId")
                    || (matches!(method, IMPORT | SAVE) && field == "selection")
                    || (method == SAVE && field == "confirmedRemovals")
                    || (method == SAVE && field == "acknowledgedPreserved")
            })),
        "unexpected skill settings"
    );
    let selection = || serde_json::from_value::<Selection>(request["selection"].clone());
    Ok(match method {
        STATUS => Command::Status,
        RECONCILE => Command::Reconcile,
        UNINSTALL => Command::Uninstall,
        IMPORT => Command::Import(selection()?),
        SAVE => {
            let confirmed = request
                .get("confirmedRemovals")
                .cloned()
                .map(serde_json::from_value::<Names>)
                .transpose()?
                .unwrap_or_default();
            ensure!(confirmed.is_subset(&available()), "unknown removal");
            let acknowledged = request
                .get("acknowledgedPreserved")
                .cloned()
                .map(serde_json::from_value::<Names>)
                .transpose()?
                .unwrap_or_default();
            ensure!(
                acknowledged
                    .iter()
                    .all(|name| name == catalog::RETIRED || available().contains(name)),
                "unknown preserved skill"
            );
            let next = selection()?;
            next.desired()?;
            Command::Save(next, confirmed, acknowledged)
        }
        _ => anyhow::bail!("unsupported skill operation"),
    })
}

pub(crate) fn error(request: &Value, code: &str) -> Value {
    let message = match code {
        "busy" => "Skill settings are busy. Check their status and try again.",
        "invalid_request" => "Invalid skill selection.",
        "forbidden" => "Only an authorized local owner can manage bundled skills.",
        _ => "Could not apply skill settings. Check for local changes and refresh the skill list.",
    };
    session_frame(
        "rpc_error",
        json!({"requestType":request["type"],
        "requestId":request["requestId"].as_str().filter(|s| s.len() <= 512),
        "code":code,"error":message}),
    )
}

pub(crate) async fn handle(
    host: Arc<Host>,
    actor: Principal,
    owner: bool,
    request: Value,
) -> Value {
    let method = request["type"].as_str().expect("matched request");
    if authorize(&host, &actor, owner, method).is_err() {
        return error(&request, "forbidden");
    }
    let Ok(command) = parse(method, &request) else {
        return error(&request, "invalid_request");
    };
    let Ok(slot) = host.skill_jobs.capacity.clone().try_acquire_owned() else {
        return error(&request, "busy");
    };
    let lock = host.skill_jobs.serial.clone().lock_owned().await;
    let name = method.to_owned();
    let h = host.clone();
    let principal = actor.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _guards = (slot, lock);
        let home = h
            .skill_jobs
            .user_home
            .as_deref()
            .expect("authorized user home");
        selection::execute(&h.home, home, &h.server_id, command, || {
            authorize(&h, &principal, owner, &name)
        })
    })
    .await;
    if authorize(&host, &actor, owner, method).is_err() {
        return error(&request, "forbidden");
    }
    let Ok(Ok(mut snapshot)) = result else {
        return error(&request, "skill_operation_failed");
    };
    snapshot["requestId"] = request["requestId"].clone();
    session_frame(&method.replace(".request", ".response"), snapshot)
}
