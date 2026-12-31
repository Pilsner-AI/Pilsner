//! Fixed editor actions over one authorized file. The sandbox sees a snapshot,
//! never the owning checkout, its configuration, or adjacent files.
use super::{Host, protocol_error, session_frame};
use crate::access::{Origin, Principal};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const REQUEST: &str = "workspace.editor.action.request";
const RESPONSE: &str = "workspace.editor.action.response";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    request_id: String,
    workspace_id: String,
    path: String,
    action: Action,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", deny_unknown_fields)]
enum Action {
    Hover {
        line: u32,
        column: u32,
    },
    DebugNative {
        revision: String,
    },
    DebugNativeLine {
        revision: String,
    },
    DebugNativeBreakpoint {
        revision: String,
        source: SourceLocation,
    },
}

impl Action {
    fn revision(&self) -> Option<&str> {
        match self {
            Self::Hover { .. } => None,
            Self::DebugNative { revision }
            | Self::DebugNativeLine { revision }
            | Self::DebugNativeBreakpoint { revision, .. } => Some(revision),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase", tag = "status")]
enum Outcome {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    Hover {
        text: Option<String>,
    },
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    Debugged {
        entry: String,
        stepped: String,
        exit: DebugExit,
        output: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        registers: Option<Vec<RegisterComparison>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        locations: Option<Box<DebugLocations>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        step: Option<DebugStep>,
    },
    Unavailable,
    Denied,
    InvalidFile,
    Busy,
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    TimedOut,
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    Failed,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[derive(Serialize)]
struct RegisterComparison {
    name: &'static str,
    entry: String,
    stepped: String,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[derive(Serialize)]
struct DebugLocations {
    #[serde(skip_serializing_if = "Option::is_none")]
    entry: Option<SourceLocation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stepped: Option<SourceLocation>,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SourceLocation {
    path: String,
    line: u32,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum DebugStep {
    Instruction,
    SourceLine,
    SourceBoundary,
    BreakpointHit,
    BreakpointLimit,
    BreakpointExited,
    BreakpointInterrupted,
    BreakpointUnmapped,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[derive(Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "code")]
enum DebugExit {
    Exited(i32),
    Signaled(i32),
    ReplacedExecutable,
}

fn authorized(host: &Host, actor: &Principal, owner: bool) -> bool {
    owner
        && host.listen.ip().is_loopback()
        && matches!(
            actor.origin,
            Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
        )
        && actor
            .check(host.policy.as_ref(), "connect", &Value::Null)
            .is_ok()
}

pub(super) fn advertise(host: &Host, actor: &Principal, owner: bool, features: &mut Value) {
    if authorized(host, actor, owner)
        && actor
            .check(host.policy.as_ref(), REQUEST, &Value::Null)
            .is_ok()
    {
        if platform::available(false) {
            features["pilsnerEditorHover"] = json!(true);
        }
        if platform::available(true) {
            features["pilsnerEditorNativeDebug"] = json!(true);
            features["pilsnerEditorNativeSourceStep"] = json!(true);
            features["pilsnerEditorNativeSourceBreakpoint"] = json!(true);
        }
    }
}

fn read(message: &Value) -> Option<Request> {
    let mut input = message.clone();
    input.as_object_mut()?.remove("type");
    let request: Request = serde_json::from_value(input).ok()?;
    if let Some(revision) = request.action.revision() {
        let digest = revision.strip_prefix("sha256:")?;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return None;
        }
    }
    let valid =
        |value: &str, max| (1..=max).contains(&value.len()) && !value.chars().any(char::is_control);
    if let Action::DebugNativeBreakpoint { source, .. } = &request.action
        && (!valid(&source.path, 4096)
            || source.line == 0
            || source.path.contains([':', '\\'])
            || !source.path.ends_with(".rs")
            || source
                .path
                .split('/')
                .any(|part| matches!(part, "" | "." | "..")))
    {
        return None;
    }
    (valid(&request.request_id, 128)
        && valid(&request.workspace_id, 256)
        && valid(&request.path, 4096))
    .then_some(request)
}

fn frame(request: &Request, result: Outcome) -> Value {
    session_frame(
        RESPONSE,
        json!({
            "requestId": request.request_id,
            "workspaceId": request.workspace_id,
            "path": request.path,
            "action": request.action,
            "result": result,
        }),
    )
}

pub(super) fn busy(message: &Value) -> Value {
    match read(message) {
        Some(request) => frame(&request, Outcome::Busy),
        None => invalid(message),
    }
}

pub(super) fn invalid(message: &Value) -> Value {
    protocol_error(&message["requestId"], "Invalid editor action request")
}

pub(super) async fn reply(host: &Host, actor: &Principal, owner: bool, message: &Value) -> Value {
    let Some(request) = read(message) else {
        return invalid(message);
    };
    let result = if !authorized(host, actor, owner) {
        Outcome::Denied
    } else {
        platform::run(host, actor, &request).await
    };
    frame(&request, result)
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
mod platform {
    use super::*;
    pub(super) fn available(_: bool) -> bool {
        false
    }
    pub(super) async fn run(_: &Host, _: &Principal, _: &Request) -> Outcome {
        Outcome::Unavailable
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod platform;
