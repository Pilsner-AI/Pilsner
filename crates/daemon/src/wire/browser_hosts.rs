//! Desktop ticket registrations and workspace-scoped browser requests.
use super::*;
use access::Principal;
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{collections::BTreeMap, sync::Mutex};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

pub(super) const REGISTER: &str = "browser.host.register.request";
pub(super) const RESPONSE: &str = "browser.automation.execute.response";
pub(super) const LIST: &str = "browser.tabs.list.request";
pub(super) const AUTOMATION: &str = "browser.automation.request";
const LIMIT: usize = 8;
const TIMEOUT: Duration = Duration::from_secs(15);
const SCREENSHOT_PNG_LIMIT: usize = 180 * 1024;

#[derive(Default)]
pub(crate) struct Broker(Mutex<BTreeMap<String, BrowserHost>>);

struct BrowserHost {
    tx: mpsc::Sender<Job>,
    snapshot: bool,
    wait: bool,
    click: bool,
    screenshot: bool,
}

impl BrowserHost {
    fn supports(&self, name: &str) -> bool {
        match name {
            "list_tabs" => true,
            "snapshot" => self.snapshot,
            "wait" => self.wait,
            "click" => self.click,
            "screenshot" => self.screenshot,
            _ => false,
        }
    }
}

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
    command: Value,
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
        "browser_tab_not_found" => "Select the browser tab in its workspace first.",
        "browser_timeout" => "The desktop browser did not respond before the deadline.",
        "screenshot_no_frame" => {
            "The selected browser tab returned no image within capture limits."
        }
        "browser_unknown_error" => "The selected browser tab could not complete the request.",
        "browser_stale_ref" => "Take a fresh snapshot before clicking that browser element.",
        "browser_denied" => "The selected tab cannot receive browser input right now.",
        _ => "The desktop browser host is unavailable.",
    };
    catalog_error(kind, id, code, text)
}

pub(super) fn busy(m: &Value) -> Value {
    let id = &m["requestId"];
    let kind = request_kind(m);
    if pairing::valid_id(id) {
        error(kind, id, "resource_limit")
    } else {
        error(kind, &Value::Null, "invalid_request")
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
        let Some(commands) = m["supportedCommands"]
            .as_array()
            .filter(|items| items.len() <= 32 && items.iter().any(|item| item == "list_tabs"))
        else {
            return error(REGISTER, request, "unsupported_capability");
        };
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
        hosts.insert(
            id.clone(),
            BrowserHost {
                tx,
                snapshot: commands.iter().any(|item| item == "snapshot"),
                wait: commands.iter().any(|item| item == "wait"),
                click: commands.iter().any(|item| item == "click"),
                screenshot: commands.iter().any(|item| item == "screenshot"),
            },
        );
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
            "command":self.command
        }}))
    }
}

fn request_kind(m: &Value) -> &'static str {
    if m["type"] == AUTOMATION {
        AUTOMATION
    } else {
        LIST
    }
}

fn browser_id(value: &Value) -> bool {
    value.as_str().is_some_and(|id| {
        id.len() == 36
            && uuid::Uuid::parse_str(id).is_ok_and(|id| {
                id.get_version_num() == 4 && id.get_variant() == uuid::Variant::RFC4122
            })
    })
}

fn automation_command(command: &Value) -> Option<Value> {
    let name = command["command"].as_str()?;
    let args = command["args"].as_object()?;
    if command.as_object()?.len() != 2 || !args.get("browserId").is_some_and(browser_id) {
        return None;
    }
    match name {
        "snapshot" if args.len() == 1 => Some(command.clone()),
        "click" if args.len() == 2 && valid_ref(&command["args"]["ref"]) => Some(command.clone()),
        "screenshot"
            if args.len() == 1
                || (args.len() == 2
                    && args.get("fullPage").and_then(Value::as_bool) == Some(false)) =>
        {
            Some(command.clone())
        }
        "wait" => {
            let count = ["text", "url"]
                .into_iter()
                .filter(|key| {
                    args.get(*key)
                        .and_then(|value| bounded(value, 512))
                        .is_some()
                })
                .count();
            let timeout = args.get("timeoutMs");
            if count != 1
                || args.len() != 2 + usize::from(timeout.is_some())
                || timeout.is_some_and(|v| !v.as_u64().is_some_and(|n| (1..=5000).contains(&n)))
            {
                return None;
            }
            Some(command.clone())
        }
        _ => None,
    }
}

fn valid_ref(value: &Value) -> bool {
    bounded(value, 12)
        .and_then(|value| value.strip_prefix("@e"))
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

pub(super) async fn request(h: Arc<Host>, actor: Principal, local: bool, m: Value) -> Value {
    let id = &m["requestId"];
    let kind = request_kind(&m);
    if !pairing::valid_id(id) {
        return error(kind, &Value::Null, "invalid_request");
    }
    if !permitted(&h, &actor, local, kind, &Value::Null) {
        return error(kind, id, "forbidden");
    }
    let Some(workspace) = bounded(&m["workspaceId"], 128) else {
        return error(kind, id, "invalid_request");
    };
    let command = if kind == AUTOMATION {
        let Some(command) = automation_command(&m["command"]) else {
            return error(kind, id, "invalid_request");
        };
        command
    } else {
        json!({"command":"list_tabs","args":{}})
    };
    let name = command["command"].as_str().expect("validated command name");
    let workspace_id = workspace.to_owned();
    let Ok(state) = h.db.call(move |db| db.workspace(&workspace_id)).await else {
        return error(kind, id, "forbidden");
    };
    let binding =
        json!({"id":state.id,"workspaceId":state.id,"projectId":state.project_id,"cwd":state.cwd});
    let allowed = || {
        permitted(&h, &actor, local, kind, &binding)
            && actor
                .check(h.policy.as_ref(), "workspace.get", &binding)
                .is_ok()
    };
    if state.archived || !allowed() {
        return error(kind, id, "forbidden");
    }
    let hosts = h
        .browser_hosts
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, host)| host.supports(name))
        .map(|(id, host)| (id.clone(), host.tx.clone()))
        .collect::<Vec<_>>();
    if hosts.is_empty() {
        return error(kind, id, "browser_no_host");
    }
    // Observation may fan out. An input action must only reach one desktop, even if
    // several opt-in windows claim an identical target.
    if name == "click" && hosts.len() != 1 {
        return error(kind, id, "browser_tab_not_found");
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
                command: command.clone(),
            },
            reply,
        };
        if tx.try_send(job).is_ok() {
            replies.push(rx);
        }
    }
    let result = if kind == AUTOMATION {
        timeout(TIMEOUT, collect_automation(replies, &command, workspace)).await
    } else {
        timeout(TIMEOUT, async {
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
            answered
                .then_some(Value::Array(tabs))
                .ok_or("browser_no_host")
        })
        .await
    };
    let workspace_id = workspace.to_owned();
    let still_active = matches!(
        h.db.call(move |db| Ok(!db.workspace(&workspace_id)?.archived))
            .await,
        Ok(true)
    );
    if !still_active || !allowed() {
        return error(kind, id, "forbidden");
    }
    match result {
        Ok(Ok(tabs)) if kind == LIST => session_frame(
            "browser.tabs.list.response",
            json!({"requestId":id,"workspaceId":workspace,"tabs":tabs}),
        ),
        Ok(Ok(result)) => session_frame(
            "browser.automation.response",
            json!({"requestId":id,"workspaceId":workspace,"result":result}),
        ),
        Ok(Err(code)) => error(kind, id, code),
        Err(_) => error(kind, id, "browser_timeout"),
    }
}

async fn collect_automation(
    replies: Vec<oneshot::Receiver<Value>>,
    command: &Value,
    workspace: &str,
) -> Result<Value, &'static str> {
    let name = command["command"].as_str().expect("validated command name");
    let browser = &command["args"]["browserId"];
    let mut matched = None;
    let mut failure = "browser_no_host";
    for rx in replies {
        let Ok(payload) = rx.await else { continue };
        if payload["ok"] != true {
            match payload["error"]["code"].as_str() {
                Some("browser_timeout") => failure = "browser_timeout",
                Some("screenshot_no_frame")
                    if name == "screenshot" && failure != "browser_timeout" =>
                {
                    failure = "screenshot_no_frame";
                }
                Some("browser_tab_not_found" | "browser_tab_closed")
                    if failure == "browser_no_host" =>
                {
                    failure = "browser_tab_not_found";
                }
                Some("browser_unknown_error") if failure != "browser_timeout" => {
                    failure = "browser_unknown_error";
                }
                Some("browser_denied") if name == "click" => failure = "browser_denied",
                Some("browser_stale_ref") if name == "click" => failure = "browser_stale_ref",
                _ => {}
            }
            continue;
        }
        let result = &payload["result"];
        if result["command"] != name || result["browserId"] != *browser {
            continue;
        }
        let clean = if name == "wait" {
            let condition = if command["args"].get("text").is_some() {
                "text"
            } else {
                "url"
            };
            if result["matched"] != condition {
                continue;
            }
            json!({"command":name,"browserId":browser,"matched":condition})
        } else if name == "click" {
            let reference = &command["args"]["ref"];
            if result["ref"] != *reference {
                continue;
            }
            json!({"command":name,"browserId":browser,"ref":reference})
        } else if name == "screenshot" {
            let Some(clean) = screenshot_result(result, browser) else {
                continue;
            };
            clean
        } else {
            let Some(snapshot) = result["snapshot"]
                .as_str()
                .filter(|text| text.len() <= 160_000)
            else {
                continue;
            };
            if result["workspaceId"] != workspace || result["format"] != "aria-yaml" {
                continue;
            }
            let mut stats = serde_json::Map::new();
            for field in [
                "nodeCount",
                "refCount",
                "textLength",
                "iframeCount",
                "maxDepth",
            ] {
                if let Some(value) = result["stats"][field].as_u64().filter(|n| *n <= 160_000) {
                    stats.insert(field.into(), json!(value));
                }
            }
            if !["nodeCount", "refCount", "textLength"]
                .iter()
                .all(|field| stats.contains_key(*field))
            {
                continue;
            }
            json!({"command":name,"browserId":browser,"workspaceId":workspace,"format":"aria-yaml",
                "title": bounded(&result["title"], 512).unwrap_or_default(),
                "url": bounded(&result["url"], 4096).unwrap_or_default(),
                "snapshot":snapshot,"truncated":result["truncated"] == true,"stats":stats})
        };
        if matched.replace(clean).is_some() {
            return Err("browser_tab_not_found");
        }
    }
    matched.ok_or(failure)
}

fn screenshot_result(result: &Value, browser: &Value) -> Option<Value> {
    if result["mimeType"] != "image/png" {
        return None;
    }
    let width = result["width"]
        .as_u64()
        .filter(|n| (1..=4096).contains(n))?;
    let height = result["height"]
        .as_u64()
        .filter(|n| (1..=4096).contains(n))?;
    if width * height > 4_194_304 {
        return None;
    }
    let data = result["dataBase64"]
        .as_str()
        .filter(|s| s.len() <= SCREENSHOT_PNG_LIMIT * 4 / 3)?;
    let png = STANDARD.decode(data).ok()?;
    if !png.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR")
        || png.get(16..20)? != (width as u32).to_be_bytes()
        || png.get(20..24)? != (height as u32).to_be_bytes()
    {
        return None;
    }
    Some(
        json!({"command":"screenshot","browserId":browser,"mimeType":"image/png",
        "dataBase64":data,"width":width,"height":height}),
    )
}
