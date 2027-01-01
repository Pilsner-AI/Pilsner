//! Device-local host links. Only the native adapter supplies the private directory.
use pilsner_host_links::{
    LinkClient, Operation, OperationRefused, PairingReview, RegistrationSummary, Registry, Scope,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[cfg(test)]
mod tests;

const MAX_REQUEST: usize = 96 * 1024;
const MAX_RESULT: usize = 3 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(30);
const REVIEW_TTL: Duration = Duration::from_secs(120);
const INVALID: &str = "invalid";
const UNAVAILABLE: &str = "unavailable";
const UNCERTAIN: &str = "uncertain";
const HOST_ERROR: &str = "hostError";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Deserialize)]
#[serde(
    tag = "op",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Request {
    List,
    Review {
        invitation: String,
    },
    Dismiss {
        review_id: Uuid,
    },
    Join {
        review_id: Uuid,
        device_name: String,
        label: Option<String>,
    },
    Enable {
        registration_id: String,
        enabled: bool,
    },
    Forget {
        registration_id: String,
    },
    Agents {
        registration_id: String,
        cursor: Option<String>,
    },
    Workspaces {
        registration_id: String,
        cursor: Option<String>,
    },
    Research {
        registration_id: String,
        request: Value,
    },
    Memory {
        registration_id: String,
        request: Value,
    },
    PackageInventory {
        registration_id: String,
        request: Value,
    },
    SwarmHandoffs {
        registration_id: String,
        request: Value,
    },
    Swarm {
        registration_id: String,
        request: Value,
    },
    Timeline {
        registration_id: String,
        agent_id: String,
        direction: String,
        cursor: Option<Cursor>,
    },
    Queue {
        registration_id: String,
        agent_id: String,
        message_id: String,
        prompt: String,
    },
}

#[derive(serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    epoch: String,
    seq: u64,
}

struct Pending {
    directory: PathBuf,
    id: Uuid,
    deadline: Instant,
    review: PairingReview,
}

static REVIEW: Mutex<Option<Pending>> = Mutex::new(None);
static RUNTIME: LazyLock<Option<tokio::runtime::Runtime>> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .max_blocking_threads(4)
        .thread_name("pilsner-link")
        .enable_all()
        .build()
        .ok()
});

fn now_ms() -> Result<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| UNAVAILABLE)?
        .as_millis()
        .try_into()
        .map_err(|_| UNAVAILABLE)
}

fn review(directory: &Path, token: &str) -> Result<Value> {
    let review = PairingReview::parse(token).map_err(|_| INVALID)?;
    let id = Uuid::new_v4();
    let now = now_ms()?;
    let expires = review.expires_ms().min(now + REVIEW_TTL.as_millis() as i64);
    if expires <= now {
        return Err(INVALID);
    }
    let ttl = Duration::from_millis((expires - now) as u64);
    let result = json!({"reviewId":id,"serverId":review.server_id(),
        "relayOrigin":review.relay_origin(),"expiresAt":expires});
    *REVIEW.lock().map_err(|_| UNAVAILABLE)? = Some(Pending {
        directory: directory.to_owned(),
        id,
        deadline: Instant::now() + ttl,
        review,
    });
    tokio::spawn(async move {
        tokio::time::sleep(ttl).await;
        if let Ok(mut slot) = REVIEW.lock()
            && slot.as_ref().is_some_and(|v| v.id == id)
        {
            *slot = None;
        }
    });
    Ok(result)
}

fn consume(directory: &Path, id: Uuid) -> Result<PairingReview> {
    let mut slot = REVIEW.lock().map_err(|_| UNAVAILABLE)?;
    let pending = slot
        .take_if(|v| v.directory == directory && v.id == id)
        .ok_or(INVALID)?;
    if pending.deadline <= Instant::now() || pending.review.expires_ms() <= now_ms()? {
        return Err(INVALID);
    }
    Ok(pending.review)
}

fn summary(value: RegistrationSummary) -> Value {
    json!({"registrationId":value.registration_id,"serverId":value.server_id,
           "label":value.label,"enabled":value.enabled})
}

async fn connect(registry: &Registry, registration: &str) -> Result<(LinkClient, Value)> {
    let mut link = registry
        .connect_registration(registration)
        .await
        .map_err(|_| UNAVAILABLE)?;
    let status = link
        .request(Operation::Status)
        .await
        .map_err(|_| UNAVAILABLE)?;
    if status["serverId"] != link.host().id || status["status"] != "running" {
        return Err(UNAVAILABLE);
    }
    Ok((link, status))
}

fn can_queue(link: &LinkClient, status: &Value) -> bool {
    link.host().scope == Scope::Interact && status["pairedQueuePrompt"] == true
}

async fn read(
    registry: &Registry,
    registration: &str,
    mut request: Value,
) -> Result<(Value, bool)> {
    let id = Uuid::new_v4().to_string();
    request["requestId"] = json!(id);
    let response = request["type"]
        .as_str()
        .ok_or(INVALID)?
        .replace("_request", "_response");
    let op = Operation::directory_read(request).map_err(|_| INVALID)?;
    let (mut link, status) = connect(registry, registration).await?;
    let can_queue = can_queue(&link, &status);
    let mut reply = link.request(op).await.map_err(|_| UNAVAILABLE)?;
    let payload = reply
        .pointer_mut("/message/payload")
        .ok_or(UNAVAILABLE)?
        .take();
    if reply["type"] != "session"
        || reply["message"]["type"] != response
        || payload["requestId"] != id
        || !payload["error"].is_null()
    {
        return Err(UNAVAILABLE);
    }
    Ok((payload, can_queue))
}

async fn workspaces(
    registry: &Registry,
    registration: &str,
    cursor: Option<String>,
) -> Result<Value> {
    const PAGE: usize = 24;
    let mut request = json!({"type":"fetch_workspaces_request","page":{"limit":PAGE}});
    if let Some(ref value) = cursor {
        request["page"]["cursor"] = json!(value);
    }
    let (payload, _) = read(registry, registration, request).await?;
    let entries = payload["entries"]
        .as_array()
        .filter(|rows| rows.len() <= PAGE)
        .ok_or(UNAVAILABLE)?;
    let mut rows = Vec::new();
    for entry in entries {
        let id = entry["id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 128)
            .ok_or(UNAVAILABLE)?;
        let name = entry["name"]
            .as_str()
            .ok_or(UNAVAILABLE)?
            .chars()
            .take(256)
            .collect::<String>();
        rows.push(json!({"id":id,"name":name}));
    }
    let page = &payload["pageInfo"];
    let next = if page["hasMore"] == true {
        Some(
            page["nextCursor"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 2048 && Some(*s) != cursor.as_deref())
                .ok_or(UNAVAILABLE)?,
        )
    } else {
        None
    };
    Ok(json!({"workspaces":rows,"nextCursor":next}))
}

fn research_write(request: &Value) -> bool {
    matches!(
        request["type"].as_str(),
        Some(
            "workspace.experiment.create.request"
                | "workspace.experiment.control.request"
                | "workspace.experiment.decision.request"
        )
    )
}

fn swarm_write(request: &Value) -> bool {
    matches!(
        request["type"].as_str(),
        Some(
            "workspace.swarm.control.request"
                | "workspace.swarm.node.request"
                | "workspace.swarm.draft.request"
        )
    )
}

async fn workspace_operation(
    registry: &Registry,
    registration: &str,
    request: Value,
    swarm: bool,
) -> Result<Value> {
    let kind = request["type"].as_str().ok_or(INVALID)?;
    let response = format!("{}.response", kind.strip_suffix(".request").ok_or(INVALID)?);
    let id = request["requestId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(INVALID)?
        .to_owned();
    let write = research_write(&request) || swarm_write(&request);
    let decision = !swarm && kind == "workspace.experiment.decision.request";
    let needs_retry = swarm && request["action"] == "retry";
    let needs_dispatch = swarm && kind == "workspace.swarm.node.request";
    let needs_run_creation = swarm && request["action"] == "run";
    let needs_draft_creation = swarm && kind == "workspace.swarm.draft.request";
    let needs_sweep =
        request["definition"].get("sweep").is_some() || request.get("sweepDigest").is_some();
    let op = if swarm {
        Operation::swarm(request)
    } else {
        Operation::experiment(request)
    }
    .map_err(|_| INVALID)?;
    let (mut link, status) = connect(registry, registration).await?;
    let capability = if swarm {
        status["pairedSwarm"] == 1
            && (!needs_retry || status["pairedSwarmRetry"] == 1)
            && (!needs_dispatch || status["pairedSwarmDispatch"] == 1)
            && (!needs_run_creation || status["pairedSwarmRunCreation"] == 1)
            && (!needs_draft_creation || status["pairedSwarmDraftCreation"] == 1)
    } else {
        status["pairedExperiments"] == true
            && (!needs_sweep || status["pairedExperimentSweeps"] == 1)
    };
    if link.host().scope != Scope::Interact || !capability {
        return Err(UNAVAILABLE);
    }
    let failure = if write { UNCERTAIN } else { UNAVAILABLE };
    let mut result = link.request(op).await.map_err(|error| {
        // A negative reply confirms the host reported an error, not that a write rolled back.
        if decision && error.is::<OperationRefused>() {
            HOST_ERROR
        } else {
            failure
        }
    })?;
    let message = result.pointer_mut("/message").ok_or(failure)?.take();
    if result["type"] != "session"
        || message["type"] != response
        || message["payload"]["requestId"] != id
        || !message["payload"]["error"].is_null()
    {
        return Err(failure);
    }
    Ok(message)
}

enum WorkspaceRead {
    Memory,
    PackageInventory,
    SwarmHandoffs,
}

async fn workspace_read(
    registry: &Registry,
    registration: &str,
    request: Value,
    read: WorkspaceRead,
) -> Result<Value> {
    let expected = request["type"]
        .as_str()
        .and_then(|kind| kind.strip_suffix(".request"))
        .map(|kind| format!("{kind}.response"))
        .ok_or(INVALID)?;
    let id = request["requestId"].clone();
    let workspace = request["workspaceId"].clone();
    let handoff_scope = matches!(read, WorkspaceRead::SwarmHandoffs).then(|| {
        (
            request["swarmId"].clone(),
            request["runId"].clone(),
            request["expectedRunRevision"].clone(),
        )
    });
    let (op, capability) = match read {
        WorkspaceRead::PackageInventory => (
            Operation::package_inventory(request),
            "pairedPackageInventory",
        ),
        WorkspaceRead::Memory => (Operation::memory(request), "pairedSharedMemory"),
        WorkspaceRead::SwarmHandoffs => (Operation::swarm_handoffs(request), "pairedSwarmHandoffs"),
    };
    let op = op.map_err(|_| INVALID)?;
    let (mut link, status) = connect(registry, registration).await?;
    if link.host().scope != Scope::Interact || status[capability] != 1 {
        return Err(UNAVAILABLE);
    }
    let mut result = link.request(op).await.map_err(|_| UNAVAILABLE)?;
    let message = result.pointer_mut("/message").ok_or(UNAVAILABLE)?.take();
    if result["type"] != "session"
        || message["type"] != expected
        || message["payload"]["requestId"] != id
        || message["payload"]["workspaceId"] != workspace
        || !message["payload"]["error"].is_null()
        || handoff_scope.is_some_and(|(swarm, run, revision)| {
            let payload = &message["payload"];
            payload["swarmId"] != swarm
                || payload["runId"] != run
                || payload["revision"] != revision
        })
    {
        return Err(UNAVAILABLE);
    }
    Ok(message)
}

async fn agents(registry: &Registry, registration: &str, cursor: Option<String>) -> Result<Value> {
    const PAGE: usize = 12;
    let mut request = json!({"type":"fetch_agents_request","scope":"active",
        "filter":{"includeArchived":false},"page":{"limit":PAGE}});
    if let Some(ref value) = cursor {
        request["page"]["cursor"] = json!(value);
    }
    let (payload, can_queue) = read(registry, registration, request).await?;
    let entries = payload["entries"]
        .as_array()
        .filter(|a| a.len() <= PAGE)
        .ok_or(UNAVAILABLE)?;
    let mut rows = Vec::new();
    for entry in entries {
        let agent = &entry["agent"];
        if !agent["archivedAt"].is_null() {
            continue;
        }
        let id = agent["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 128)
            .ok_or(UNAVAILABLE)?;
        let title = agent["title"]
            .as_str()
            .map(|s| s.chars().take(256).collect::<String>());
        let status = agent["status"]
            .as_str()
            .filter(|s| s.len() <= 64)
            .ok_or(UNAVAILABLE)?;
        rows.push(json!({"id":id,"title":title,"status":status}));
    }
    let page = &payload["pageInfo"];
    let next = if page["hasMore"] == true {
        Some(
            page["nextCursor"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 2048 && Some(*s) != cursor.as_deref())
                .ok_or(UNAVAILABLE)?,
        )
    } else {
        None
    };
    Ok(json!({"agents":rows,"nextCursor":next,"canQueue":can_queue}))
}

async fn timeline(
    registry: &Registry,
    registration: &str,
    agent_id: &str,
    direction: &str,
    cursor: Option<Cursor>,
) -> Result<Value> {
    const PAGE: usize = 24;
    let mut request = json!({"type":"fetch_agent_timeline_request","agentId":agent_id,
        "direction":direction,"projection":"projected","limit":PAGE});
    if let Some(ref value) = cursor {
        request["cursor"] = json!(value);
    }
    let (payload, can_queue) = read(registry, registration, request).await?;
    let epoch = payload["epoch"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 152)
        .ok_or(UNAVAILABLE)?;
    if payload["agentId"] != agent_id
        || payload["projection"] != "projected"
        || payload["direction"] != direction
        || ["gap", "reset", "staleCursor"]
            .iter()
            .any(|k| payload[*k] != false)
        || cursor.as_ref().is_some_and(|v| v.epoch != epoch)
    {
        return Err(UNAVAILABLE);
    }
    let position = |flag: &str, field: &str| -> Result<Value> {
        if !payload[flag].as_bool().ok_or(UNAVAILABLE)? {
            return Ok(Value::Null);
        }
        let value: Cursor =
            serde_json::from_value(payload[field].clone()).map_err(|_| UNAVAILABLE)?;
        if value.epoch != epoch
            || value.seq > 9_007_199_254_740_991
            || cursor.as_ref().is_some_and(|v| {
                if direction == "before" {
                    value.seq >= v.seq
                } else {
                    value.seq <= v.seq
                }
            })
        {
            return Err(UNAVAILABLE);
        }
        Ok(json!(value))
    };
    let mut lines = Vec::new();
    for entry in payload["entries"]
        .as_array()
        .filter(|a| a.len() <= PAGE)
        .ok_or(UNAVAILABLE)?
    {
        let item = &entry["item"];
        let role = match item["type"].as_str() {
            Some("user_message") => "user",
            Some("assistant_message") => "assistant",
            _ => continue,
        };
        let text = item["text"].as_str().ok_or(UNAVAILABLE)?;
        lines.push(json!({"role":role,"text":text}));
    }
    Ok(
        json!({"lines":lines,"earlier":position("hasOlder","startCursor")?,
        "newer":position("hasNewer","endCursor")?,"canQueue":can_queue}),
    )
}

async fn dispatch(directory: &Path, request: Request) -> Result<Value> {
    let open = || Registry::open(directory).map_err(|_| UNAVAILABLE);
    match request {
        Request::List => {
            let rows = Registry::summaries(directory).map_err(|_| UNAVAILABLE)?;
            Ok(Value::Array(rows.into_iter().map(summary).collect()))
        }
        Request::Review { invitation } => review(directory, &invitation),
        Request::Dismiss { review_id } => {
            let _ = consume(directory, review_id);
            Ok(Value::Null)
        }
        Request::Join {
            review_id,
            device_name,
            label,
        } => {
            let review = consume(directory, review_id)?;
            let value = open()?
                .add_reviewed(review, &device_name, label.as_deref(), |_| Ok(()))
                .await
                .map_err(|_| UNCERTAIN)?;
            Ok(summary(value))
        }
        Request::Enable {
            registration_id,
            enabled,
        } => {
            open()?
                .edit_registration(&registration_id, None, None, Some(enabled), |_| Ok(()))
                .map_err(|_| UNAVAILABLE)?
                .ok_or(UNAVAILABLE)?;
            Ok(Value::Null)
        }
        Request::Forget { registration_id } => {
            open()?
                .forget_registration(&registration_id, |_| Ok(()))
                .map_err(|_| UNAVAILABLE)?;
            Ok(Value::Null)
        }
        Request::Agents {
            registration_id,
            cursor,
        } => agents(&open()?, &registration_id, cursor).await,
        Request::Workspaces {
            registration_id,
            cursor,
        } => workspaces(&open()?, &registration_id, cursor).await,
        Request::Research {
            registration_id,
            request,
        } => workspace_operation(&open()?, &registration_id, request, false).await,
        Request::Memory {
            registration_id,
            request,
        } => workspace_read(&open()?, &registration_id, request, WorkspaceRead::Memory).await,
        Request::PackageInventory {
            registration_id,
            request,
        } => {
            workspace_read(
                &open()?,
                &registration_id,
                request,
                WorkspaceRead::PackageInventory,
            )
            .await
        }
        Request::SwarmHandoffs {
            registration_id,
            request,
        } => {
            workspace_read(
                &open()?,
                &registration_id,
                request,
                WorkspaceRead::SwarmHandoffs,
            )
            .await
        }
        Request::Swarm {
            registration_id,
            request,
        } => workspace_operation(&open()?, &registration_id, request, true).await,
        Request::Timeline {
            registration_id,
            agent_id,
            direction,
            cursor,
        } => timeline(&open()?, &registration_id, &agent_id, &direction, cursor).await,
        Request::Queue {
            registration_id,
            agent_id,
            prompt,
            message_id,
        } => {
            let expected = json!({"accepted":true,"agentId":agent_id,"messageId":message_id,"activeTurnBehavior":"queue"});
            let op = Operation::queue_prompt(agent_id, prompt, message_id).map_err(|_| INVALID)?;
            let (mut link, status) = connect(&open()?, &registration_id).await?;
            if !can_queue(&link, &status) {
                return Err(UNAVAILABLE);
            }
            let result = link.request(op).await.map_err(|error| {
                // A correlated host failure does not undo an earlier admission.
                if error.is::<OperationRefused>() {
                    HOST_ERROR
                } else {
                    UNCERTAIN
                }
            })?;
            if result != expected {
                return Err(UNCERTAIN);
            }
            Ok(json!({"accepted":true}))
        }
    }
}

fn process(directory: &Path, input: &[u8]) -> Result<Value> {
    if !directory.is_absolute() || input.is_empty() || input.len() > MAX_REQUEST {
        return Err(INVALID);
    }
    let request: Request = serde_json::from_slice(input).map_err(|_| INVALID)?;
    let timeout = if matches!(request, Request::Queue { .. } | Request::Join { .. })
        || matches!(&request, Request::Research { request, .. } if research_write(request))
        || matches!(&request, Request::Swarm { request, .. } if swarm_write(request))
    {
        UNCERTAIN
    } else {
        UNAVAILABLE
    };
    RUNTIME.as_ref().ok_or(UNAVAILABLE)?.block_on(async {
        tokio::time::timeout(DEADLINE, dispatch(directory, request))
            .await
            .map_err(|_| timeout)?
    })
}

/// Exchange one bounded, credential-free result on a native background thread.
/// No network operation holds the projection engine's session lock.
///
/// # Safety
/// The caller must supply two readable, non-overlapping byte buffers with the
/// given lengths, and a separate writable buffer of at least MAX_RESULT bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pilsner_mobile_link(
    directory: *const u8,
    directory_len: usize,
    input: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> usize {
    if directory.is_null()
        || input.is_null()
        || output.is_null()
        || !(1..=4096).contains(&directory_len)
        || !(1..=MAX_REQUEST).contains(&length)
        || capacity < MAX_RESULT
    {
        return 0;
    }
    std::panic::catch_unwind(|| {
        // SAFETY: lengths are bounded above and the buffers are owned by the caller.
        let path = unsafe { std::slice::from_raw_parts(directory, directory_len) };
        let input = unsafe { std::slice::from_raw_parts(input, length) };
        let Ok(path) = std::str::from_utf8(path) else {
            return 0;
        };
        let response = match process(Path::new(path), input) {
            Ok(value) => json!({"ok":true,"result":value}),
            Err(code) => json!({"ok":false,"error":code}),
        };
        let Ok(bytes) = serde_json::to_vec(&response) else {
            return 0;
        };
        if bytes.len() > MAX_RESULT {
            return 0;
        }
        // SAFETY: output capacity was checked before any side effects.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
        bytes.len()
    })
    .unwrap_or_default()
}
