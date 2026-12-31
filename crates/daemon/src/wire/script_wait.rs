//! Read the actual child outcome of an exact, already started workspace script.
use super::*;
use crate::access::Principal;
use pilsner_storage::Workspace;
use pilsner_terminal::{MAX_SCRIPT_WAIT_MS, ScriptRunResult, ScriptUnavailableReason};

pub(super) const REQUEST: &str = "workspace.script.wait.request";
pub(super) const RPC: &str = "script.wait";
const RESPONSE: &str = "workspace.script.wait.response";
const WORKER_OVERHEAD: Duration = Duration::from_secs(2);

pub(super) fn handles(m: &Value) -> bool {
    m["type"] == REQUEST || (m["type"] == "pilsner.request" && m["action"] == RPC)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Target {
    workspace_id: String,
    script_name: String,
    terminal_id: String,
    #[serde(default)]
    timeout_ms: u64,
}

impl Target {
    fn read(m: &Value, rpc: bool) -> Result<Self> {
        let input = if rpc {
            m["args"].clone()
        } else {
            let mut input = m.clone();
            let fields = input.as_object_mut().context("invalid script wait")?;
            fields.remove("type");
            fields.remove("requestId");
            input
        };
        let target: Self = serde_json::from_value(input).context("invalid script wait")?;
        let valid = |value: &str, max| {
            !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control)
        };
        ensure!(
            valid(&target.workspace_id, 256)
                && valid(&target.script_name, 128)
                && target.terminal_id.len() == 36
                && uuid::Uuid::parse_str(&target.terminal_id)
                    .is_ok_and(|id| id.to_string() == target.terminal_id),
            "invalid script run identity"
        );
        ensure!(
            target.timeout_ms <= MAX_SCRIPT_WAIT_MS,
            "script wait timeout must be between 0 and {MAX_SCRIPT_WAIT_MS} ms"
        );
        Ok(target)
    }

    async fn authorize(&self, host: &Host, principal: &Principal) -> Result<()> {
        let id = self.workspace_id.clone();
        let w: Workspace = host.db.call(move |db| db.workspace(&id)).await?;
        ensure!(!w.archived, "workspace is archived");
        let policy = host.policy.as_ref();
        principal.check(policy, "connect", &Value::Null)?;
        principal.check(
            policy,
            "workspace.get",
            &json!({"id":w.id,"workspaceId":w.id,"cwd":w.cwd}),
        )?;
        principal.check(
            policy,
            "terminal.capture",
            &json!({
                "id":self.terminal_id,"terminalId":self.terminal_id,
                "workspaceId":w.id,"cwd":w.cwd,"scriptName":self.script_name
            }),
        )
    }

    async fn result(&self, host: &Host) -> ScriptRunResult {
        let unavailable = |reason| ScriptRunResult::Unavailable { reason };
        let operation = async {
            let client = match host.existing_worker().await {
                Ok(Some(client)) => client,
                _ => return unavailable(ScriptUnavailableReason::WorkerUnavailable),
            };
            if !client.supports_script_wait() {
                return unavailable(ScriptUnavailableReason::OlderWorker);
            }
            client
                .wait_script(
                    &self.workspace_id,
                    &self.script_name,
                    &self.terminal_id,
                    self.timeout_ms,
                )
                .await
                .unwrap_or_else(|_| unavailable(ScriptUnavailableReason::WorkerUnavailable))
        };
        // A deadline on worker communication is not a run's pending timeout.
        tokio::time::timeout(
            Duration::from_millis(self.timeout_ms) + WORKER_OVERHEAD,
            operation,
        )
        .await
        .unwrap_or_else(|_| unavailable(ScriptUnavailableReason::WorkerUnavailable))
    }
}

pub(super) async fn reply(host: &Host, principal: &Principal, m: &Value) -> Value {
    let id = &m["requestId"];
    let rpc = m["type"] == "pilsner.request";
    let result: Result<Value> = async {
        let _slot = host
            .script_waits
            .try_acquire()
            .context("script waits are busy")?;
        let target = Target::read(m, rpc)?;
        target.authorize(host, principal).await?;
        let outcome = target.result(host).await;
        target.authorize(host, principal).await?;
        Ok(json!({
            "workspaceId":target.workspace_id, "scriptName":target.script_name,
            "terminalId":target.terminal_id,"result":outcome
        }))
    }
    .await;
    match result {
        Ok(result) if rpc => {
            session_frame("pilsner.response", json!({"requestId":id,"result":result}))
        }
        Ok(mut result) => {
            result["requestId"] = id.clone();
            session_frame(RESPONSE, result)
        }
        Err(error) => protocol_error(id, &error.to_string()),
    }
}
