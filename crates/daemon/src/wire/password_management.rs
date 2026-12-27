//! Password administration is a local owner operation, even on hosts allowing password login.
use super::*;
use zeroize::Zeroizing;

pub(super) const REQUEST: &str = "daemon.auth.password.set.request";
const RESPONSE: &str = "daemon.auth.password.set.response";

#[derive(Clone, Copy)]
struct Failure(&'static str, &'static str);
type Edit<T> = std::result::Result<T, Failure>;
const FORBIDDEN: Failure = Failure("forbidden", "Local owner access is required");
const INVALID: Failure = Failure(
    "invalid_password",
    "Use 12 to 256 UTF-8 bytes without control characters or surrounding whitespace",
);
const BUSY: Failure = Failure("busy", "Another password operation is in progress");
#[cfg(unix)]
const EXTERNAL: Failure = Failure("managed_by_env", "The password is managed externally");
#[cfg(unix)]
const CONFLICT: Failure = Failure(
    "config_conflict",
    "The password configuration changed; reload before retrying",
);
#[cfg(unix)]
const FAILED: Failure = Failure(
    "handler_error",
    "Could not confirm the password update; check the saved configuration",
);

impl Failure {
    fn frame(self, id: &Value) -> Value {
        session_frame(
            "rpc_error",
            json!({"requestId":id,"requestType":REQUEST,"code":self.0,"error":self.1}),
        )
    }
}

fn authorized(h: &Host, actor: &access::Principal) -> bool {
    cfg!(unix)
        && !h.remote_listener
        && h.listen.ip().is_loopback()
        && matches!(
            actor.origin,
            Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
        )
        && actor.session.is_none()
        && actor
            .check(h.policy.as_ref(), REQUEST, &Value::Null)
            .is_ok()
}

pub(super) async fn update_info(h: &Host, actor: &access::Principal, info: &mut Value) {
    let allowed = authorized(h, actor);
    let config = h.config.read().await;
    info["passwordConfigured"] = json!(config.password_configured());
    info["passwordManagedByEnv"] = json!(config.launch_password.is_some());
    let enabled = allowed && config.password_file.is_none() && config.launch_password.is_none();
    info["features"]["daemonPasswordManagement"] = json!(enabled);
    info["features"]["pilsnerPasswordRules"] = json!(enabled);
}

pub(super) fn start(
    jobs: &mut tokio::task::JoinSet<Value>,
    h: &Arc<Host>,
    actor: &access::Principal,
    m: &Value,
    bytes: usize,
) -> Option<Value> {
    let id = &m["requestId"];
    if !id.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 512) {
        return Some(Failure("invalid_request", "Invalid password request ID").frame(&Value::Null));
    }
    if !authorized(h, actor) {
        return Some(FORBIDDEN.frame(id));
    }
    if bytes > 8192 {
        return Some(INVALID.frame(id));
    }
    if !jobs.is_empty() {
        return Some(BUSY.frame(id));
    }
    let proposed = match m.get("password") {
        Some(Value::Null) => None,
        Some(Value::String(input)) if password::valid(input) => Some(Zeroizing::new(input.clone())),
        _ => return Some(INVALID.frame(id)),
    };
    let previous = match m.get("currentPassword") {
        None => None,
        Some(Value::String(input)) if input.len() <= 256 => Some(Zeroizing::new(input.clone())),
        _ => return Some(INVALID.frame(id)),
    };
    let (host, actor, id) = (Arc::clone(h), actor.clone(), id.clone());
    jobs.spawn(async move {
        let configured = proposed.is_some();
        match save(host, actor, proposed, previous).await {
            Ok(count) => session_frame(
                RESPONSE,
                json!({
                    "requestId":id,"passwordConfigured":configured,"disconnectedSessionCount":count
                }),
            ),
            Err(error) => error.frame(&id),
        }
    });
    None
}

#[cfg(not(unix))]
async fn save(
    _: Arc<Host>,
    _: access::Principal,
    _: Option<Zeroizing<String>>,
    _: Option<Zeroizing<String>>,
) -> Edit<usize> {
    Err(FORBIDDEN)
}

#[cfg(unix)]
async fn save(
    h: Arc<Host>,
    actor: access::Principal,
    proposed: Option<Zeroizing<String>>,
    previous: Option<Zeroizing<String>>,
) -> Edit<usize> {
    let expected = {
        let config = h.config.read().await;
        if config.password_file.is_some() || config.launch_password.is_some() {
            return Err(EXTERNAL);
        }
        config.password_verifier.clone()
    };
    let permit = Arc::clone(&h.password_checks)
        .try_acquire_owned()
        .map_err(|_| BUSY)?;
    // If the caller disconnects during a write, the worker still publishes the
    // persisted verifier and revokes the previous generation before it returns.
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if let (Some(current), Some(input)) = (&expected, &previous)
            && !current.check(input)
        {
            return Err(Failure(
                "incorrect_password",
                "The current password is incorrect",
            ));
        }
        let replacement = proposed
            .as_ref()
            .map(|s| password::create_password_verifier(s).map_err(|_| FAILED))
            .transpose()?;
        drop((proposed, previous));
        commit(&h, &actor, expected.as_ref(), replacement)
    })
    .await
    .map_err(|_| FAILED)?
}

#[cfg(unix)]
fn commit(
    h: &Host,
    actor: &access::Principal,
    expected: Option<&password::Verifier>,
    replacement: Option<String>,
) -> Edit<usize> {
    let _reload = h.reload_lock.blocking_lock();
    let home = config_home::Home::open(&h.home)
        .map_err(|_| FAILED)?
        .ok_or(FAILED)?;
    let _lock = home.lock().map_err(|_| CONFLICT)?;
    let saved = home.read().map_err(|_| FAILED)?;
    let bytes = saved.as_deref().unwrap_or(b"{}");
    let disk: config::Config = serde_json::from_slice(bytes).map_err(|_| FAILED)?;
    let mut live = h.config.blocking_write();
    if *h.stop.borrow() || !authorized(h, actor) {
        return Err(FORBIDDEN);
    }
    if disk.password_file.is_some()
        || live.password_file.is_some()
        || live.launch_password.is_some()
    {
        return Err(EXTERNAL);
    }
    if live.password_verifier.as_ref() != expected || disk.password_verifier.as_ref() != expected {
        return Err(CONFLICT);
    }
    if replacement.is_none() {
        if disk.allow_remote || live.allow_remote || h.remote_listener {
            return Err(Failure(
                "password_required",
                "Disable remote access before removing the password",
            ));
        }
        if expected.is_none() {
            return Ok(0);
        }
    }
    let mut document: Value = serde_json::from_slice(bytes).map_err(|_| FAILED)?;
    let fields = document.as_object_mut().ok_or(FAILED)?;
    let verifier = if let Some(value) = replacement {
        let verifier = password::Verifier::try_from(value.clone()).map_err(|_| FAILED)?;
        fields.insert("passwordVerifier".into(), Value::String(value));
        Some(verifier)
    } else {
        fields.remove("passwordVerifier");
        None
    };
    let mut bytes = serde_json::to_vec_pretty(&document).map_err(|_| FAILED)?;
    bytes.push(b'\n');
    let confirmed = home.replace(&bytes).is_ok();
    // A directory sync can fail after the atomic rename. Revoke the previous
    // credential if the new file is visible, but don't claim durable success.
    if !confirmed && home.read().ok().flatten().as_ref() != Some(&bytes) {
        return Err(FAILED);
    }
    live.config.password_verifier = verifier;
    let count = h.password_sessions.revoke(None);
    let _ = h.events.send(json!({"passwordChanged":true}));
    confirmed.then_some(count).ok_or(FAILED)
}
