//! Explicit owner lookups only. The socket queue holds IDs, never question text.
use super::{Host, Origin, pairing, session_frame};
use crate::access::Principal;
use pilsner_runtime::{PermissionId, PermissionQuestions};
use serde_json::{Value, json};
use tokio::task::JoinSet;

pub(super) const REQUEST: &str = "permission.question.inspect.request";
const RESPONSE: &str = "permission.question.inspect.response";
const MAX_REQUESTS: usize = 4;

pub(super) fn authorized(h: &Host, actor: &Principal, local: bool, scope: &Value) -> bool {
    local
        && actor.origin == Origin::Local
        && actor.session.is_none()
        && h.listen.ip().is_loopback()
        && !h.remote_listener
        && !*h.stop.borrow()
        && [
            "connect",
            REQUEST,
            "permission.question.inspect",
            "permission.list",
            "agent.get",
        ]
        .iter()
        .all(|method| actor.check(h.policy.as_ref(), method, scope).is_ok())
}

#[derive(Default)]
pub(super) struct Requests(JoinSet<Reply>);

pub(super) struct Reply {
    input: Value,
    id: PermissionId,
    workspace: Option<String>,
}

fn response(input: &Value, result: Result<Value, &'static str>) -> Value {
    let (questions, error) = match result {
        Ok(questions) => (questions, Value::Null),
        Err(code) => {
            let message = match code {
                "invalid_request" => "Invalid question lookup.",
                "forbidden" => "Local owner access is required.",
                "busy" => "Too many question lookups.",
                _ => "This question is no longer available.",
            };
            (Value::Null, json!({"code":code,"message":message}))
        }
    };
    let bounded = |key: &str| {
        let id = &input[key];
        if pairing::valid_id(id) {
            id.clone()
        } else {
            Value::Null
        }
    };
    session_frame(
        RESPONSE,
        json!({
            "requestId":bounded("requestId"),"agentId":bounded("agentId"),
            "permissionId":bounded("permissionId"),"questions":questions,"error":error
        }),
    )
}

impl Requests {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) async fn next(&mut self) -> Option<Reply> {
        self.0.join_next().await?.ok()
    }

    pub(super) fn start(
        &mut self,
        h: &std::sync::Arc<Host>,
        actor: &Principal,
        local: bool,
        input: &Value,
        bytes: usize,
    ) -> Option<Value> {
        let reject = |code| Some(response(input, Err(code)));
        if bytes > 4096
            || !input.as_object().is_some_and(|o| o.len() == 4)
            || !pairing::valid_id(&input["requestId"])
            || !pairing::valid_id(&input["agentId"])
        {
            return reject("invalid_request");
        }
        let Some(id) = input["permissionId"]
            .as_str()
            .and_then(|s| s.parse::<PermissionId>().ok())
        else {
            return reject("invalid_request");
        };
        if !authorized(h, actor, local, &Value::Null) {
            return reject("forbidden");
        }
        if self.0.len() >= MAX_REQUESTS {
            return reject("busy");
        }
        let agent = input["agentId"].as_str()?.to_owned();
        let input = input.clone();
        let db = h.db.clone();
        self.0.spawn(async move {
            let workspace = db
                .call(move |store| {
                    let Some(agent) = store.visible_agent(&agent)? else {
                        return Ok(None);
                    };
                    Ok(
                        (!agent.archived && !store.workspace(&agent.workspace_id)?.archived)
                            .then_some(agent.workspace_id),
                    )
                })
                .await
                .unwrap_or_default();
            Reply {
                input,
                id,
                workspace,
            }
        });
        None
    }
}

impl Reply {
    pub(super) async fn deliver(self, h: &Host, actor: &Principal, local: bool) -> Value {
        let Some(workspace) = self.workspace else {
            return response(&self.input, Err("question_unavailable"));
        };
        let agent = self.input["agentId"].as_str().unwrap_or_default();
        let scope = json!({"id":agent,"agentId":agent,"workspaceId":workspace,"requestId":self.id});
        let pending = h.pending_permissions(agent).await;
        if !authorized(h, actor, local, &scope) {
            return response(&self.input, Err("forbidden"));
        }
        let questions = pending
            .into_iter()
            .find(|item| item.id == self.id)
            .and_then(|p| p.questions);
        match questions {
            Some(PermissionQuestions::Public(q)) => response(&self.input, Ok(json!(q))),
            _ => response(&self.input, Err("question_unavailable")),
        }
    }
}
