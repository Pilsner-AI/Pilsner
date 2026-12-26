//! Desktop ticket registrations and workspace-scoped tab inventory.
use super::*;
use access::Principal;
use std::{collections::BTreeMap, sync::Mutex};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

pub(super) const REGISTER: &str = "browser.host.register.request";
pub(super) const RESPONSE: &str = "browser.automation.execute.response";
pub(super) const LIST: &str = "browser.tabs.list.request";
const LIMIT: usize = 8;
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(crate) struct Broker(Mutex<BTreeMap<String, mpsc::Sender<Job>>>);

#[derive(Default)]
pub(super) struct Socket(Option<Registration>);

struct Registration {
    h: Arc<Host>,
    id: String,
    rx: mpsc::Receiver<Job>,
    active: BTreeMap<String, (Value, oneshot::Sender<Value>)>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.h.browser_hosts.0.lock().unwrap().remove(&self.id);
    }
}

pub(super) struct Job {
    request: Delivery,
    reply: oneshot::Sender<Value>,
}

pub(super) struct Delivery {
    request: String,
    workspace: String,
    binding: Value,
    subscription: String,
}

fn permitted(h: &Host, actor: &Principal, local: bool, method: &str, scope: &Value) -> bool {
    local
        && !h.remote_listener
        && !*h.stop.borrow()
        && actor.origin == Origin::Local
        && actor.session.is_none()
        && actor
            .check(h.policy.as_ref(), "connect", &Value::Null)
            .is_ok()
        && actor.check(h.policy.as_ref(), method, scope).is_ok()
}

fn error(kind: &str, id: &Value, code: &str) -> Value {
    let text = match code {
        "forbidden" => "Browser host access is forbidden.",
        "resource_limit" => "Browser host request limit reached.",
        "invalid_request" => "Invalid browser host request.",
        "unsupported_capability" => "This browser host must support tab inventory.",
        _ => "The desktop browser host is unavailable.",
    };
    catalog_error(kind, id, code, text)
}

pub(super) fn busy(m: &Value) -> Value {
    let id = &m["requestId"];
    if pairing::valid_id(id) {
        error(LIST, id, "resource_limit")
    } else {
        error(LIST, &Value::Null, "invalid_request")
    }
}

fn bounded(value: &Value, max: usize) -> Option<&str> {
    value
        .as_str()
        .filter(|v| !v.is_empty() && v.len() <= max && !v.chars().any(char::is_control))
}

impl Socket {
    pub(super) fn register(
        &mut self,
        h: &Arc<Host>,
        actor: &Principal,
        desktop: bool,
        m: &Value,
        len: usize,
    ) -> Value {
        let request = &m["requestId"];
        if !pairing::valid_id(request) || len > 4096 {
            return error(REGISTER, &Value::Null, "invalid_request");
        }
        if !permitted(h, actor, desktop, REGISTER, &Value::Null) {
            return error(REGISTER, request, "forbidden");
        }
        if bounded(&m["hostKind"], 160).is_none()
            || m.get("label").is_some_and(|v| bounded(v, 160).is_none())
            || m.get("instanceId").is_some_and(|v| {
                v.as_str()
                    .and_then(|id| uuid::Uuid::parse_str(id).ok())
                    .is_none()
            })
        {
            return error(REGISTER, request, "invalid_request");
        }
        if !m["supportedCommands"]
            .as_array()
            .is_some_and(|items| items.len() <= 32 && items.iter().any(|item| item == "list_tabs"))
        {
            return error(REGISTER, request, "unsupported_capability");
        }
        if let Some(current) = &self.0 {
            return session_frame(
                "browser.host.register.response",
                json!({"requestId":request,"subscriptionId":current.id}),
            );
        }
        let (tx, rx) = mpsc::channel(LIMIT);
        let id = pilsner_domain::id("sub");
        let mut hosts = h.browser_hosts.0.lock().unwrap();
        if hosts.len() >= LIMIT {
            return error(REGISTER, request, "resource_limit");
        }
        hosts.insert(id.clone(), tx);
        self.0 = Some(Registration {
            h: h.clone(),
            id: id.clone(),
            rx,
            active: BTreeMap::new(),
        });
        session_frame(
            "browser.host.register.response",
            json!({"requestId":request,"subscriptionId":id}),
        )
    }

    pub(super) fn release(&mut self, id: &str) {
        if self.0.as_ref().is_some_and(|host| host.id == id) {
            self.0 = None;
        }
    }

    pub(super) async fn next(&mut self) -> Delivery {
        let Some(host) = &mut self.0 else {
            return std::future::pending().await;
        };
        loop {
            let job = host
                .rx
                .recv()
                .await
                .expect("broker owns sender while registered");
            host.active.retain(|_, (_, reply)| !reply.is_closed());
            if job.reply.is_closed() || host.active.len() >= LIMIT {
                continue;
            }
            host.active.insert(
                job.request.request.clone(),
                (job.request.binding.clone(), job.reply),
            );
            return job.request;
        }
    }

    pub(super) fn respond(
        &mut self,
        h: &Host,
        actor: &Principal,
        desktop: bool,
        m: &Value,
        len: usize,
    ) {
        if len > 256 * 1024 || !permitted(h, actor, desktop, REGISTER, &Value::Null) {
            return;
        }
        let Some(host) = &mut self.0 else { return };
        let payload = &m["payload"];
        let Some(id) = bounded(&payload["requestId"], 128) else {
            return;
        };
        if let Some((binding, reply)) = host.active.remove(id)
            && actor
                .check(h.policy.as_ref(), "workspace.get", &binding)
                .is_ok()
        {
            let _ = reply.send(payload.clone());
        }
    }
}

impl Delivery {
    pub(super) fn frame(self, h: &Host, actor: &Principal, desktop: bool) -> Option<Value> {
        if !permitted(h, actor, desktop, REGISTER, &Value::Null)
            || actor
                .check(h.policy.as_ref(), "workspace.get", &self.binding)
                .is_err()
        {
            return None;
        }
        Some(json!({"type":"session","message":{
            "type":"browser.automation.execute.request","subscriptionId":self.subscription,
            "requestId":self.request,"workspaceId":self.workspace,
            "command":{"command":"list_tabs","args":{}}
        }}))
    }
}

pub(super) async fn list(h: Arc<Host>, actor: Principal, local: bool, m: Value) -> Value {
    let id = &m["requestId"];
    if !pairing::valid_id(id) {
        return error(LIST, &Value::Null, "invalid_request");
    }
    if !permitted(&h, &actor, local, LIST, &Value::Null) {
        return error(LIST, id, "forbidden");
    }
    let Some(workspace) = bounded(&m["workspaceId"], 128) else {
        return error(LIST, id, "invalid_request");
    };
    let workspace_id = workspace.to_owned();
    let Ok(state) = h.db.call(move |db| db.workspace(&workspace_id)).await else {
        return error(LIST, id, "forbidden");
    };
    let binding =
        json!({"id":state.id,"workspaceId":state.id,"projectId":state.project_id,"cwd":state.cwd});
    let allowed = || {
        permitted(&h, &actor, local, LIST, &binding)
            && actor
                .check(h.policy.as_ref(), "workspace.get", &binding)
                .is_ok()
    };
    if state.archived || !allowed() {
        return error(LIST, id, "forbidden");
    }
    let hosts = h
        .browser_hosts
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|(id, tx)| (id.clone(), tx.clone()))
        .collect::<Vec<_>>();
    if hosts.is_empty() {
        return error(LIST, id, "browser_no_host");
    }
    let mut replies = Vec::new();
    for (subscription, tx) in hosts {
        let (reply, rx) = oneshot::channel();
        let request = pilsner_domain::id("browser");
        let job = Job {
            request: Delivery {
                request,
                workspace: workspace.into(),
                binding: binding.clone(),
                subscription,
            },
            reply,
        };
        if tx.try_send(job).is_ok() {
            replies.push(rx);
        }
    }
    let collect = async {
        let mut tabs = Vec::new();
        let mut answered = false;
        for rx in replies {
            let Ok(result) = rx.await else { continue };
            if result["ok"] != true || result["result"]["command"] != "list_tabs" {
                continue;
            }
            if let Some(rows) = result["result"]["tabs"]
                .as_array()
                .filter(|rows| rows.len() <= 128)
            {
                answered = true;
                tabs.extend(rows.iter().filter_map(|tab| {
                    if tab["workspaceId"] != workspace {
                        return None;
                    }
                    Some(json!({
                        "browserId": bounded(&tab["browserId"], 128)?,
                        "workspaceId": workspace,
                        "title": bounded(&tab["title"], 512).unwrap_or_default(),
                        "url": bounded(&tab["url"], 4096).unwrap_or_default(),
                        "isActive":tab["isActive"] == true, "isLoading":tab["isLoading"] == true
                    }))
                }));
            }
        }
        answered.then_some(tabs)
    };
    let result = timeout(TIMEOUT, collect).await;
    let workspace_id = workspace.to_owned();
    let still_active = matches!(
        h.db.call(move |db| Ok(!db.workspace(&workspace_id)?.archived))
            .await,
        Ok(true)
    );
    if !still_active || !allowed() {
        return error(LIST, id, "forbidden");
    }
    match result {
        Ok(Some(tabs)) => session_frame(
            "browser.tabs.list.response",
            json!({"requestId":id,"workspaceId":workspace,"tabs":tabs}),
        ),
        Ok(None) => error(LIST, id, "browser_no_host"),
        Err(_) => error(LIST, id, "browser_timeout"),
    }
}
