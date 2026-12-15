//! Socket-owned waits use the existing event stream; no task or polling loop per caller.
use super::*;
use crate::access::Principal;
use tokio::time::Instant;

#[derive(Default)]
pub(super) struct Waits(HashMap<String, Wait>);

struct Wait {
    agent: String,
    deadline: Option<Instant>,
    record: bool,
}

fn error(id: &Value, message: &str) -> Value {
    session_frame(
        "wait_for_finish_response",
        json!({"requestId":id,"status":"error",
        "error":message,"lastMessage":null,"final":null}),
    )
}

impl Waits {
    pub async fn deadline(&self) {
        match self.0.values().filter_map(|w| w.deadline).min() {
            Some(at) => tokio::time::sleep_until(at).await,
            None => std::future::pending().await,
        }
    }

    pub async fn expire(
        &mut self,
        host: &Host,
        actor: &Principal,
        ws: &mut WebSocket,
    ) -> Result<()> {
        let now = Instant::now();
        let due: HashSet<_> = self
            .0
            .values()
            .filter(|w| w.deadline.is_some_and(|at| at <= now))
            .map(|w| w.agent.clone())
            .collect();
        for id in due {
            self.update(host, actor, ws, &id).await?;
        }
        Ok(())
    }

    pub async fn register(
        &mut self,
        host: &Host,
        actor: &Principal,
        ws: &mut WebSocket,
        m: &Value,
    ) -> Result<()> {
        let result: Result<_> = async {
            let req = dispatch::string(m, "requestId")?;
            ensure!(req.len() <= 512, "invalid wait request ID");
            ensure!(!self.0.contains_key(&req), "duplicate wait request ID");
            ensure!(self.0.len() < 16, "too many outstanding waits");
            let identifier = dispatch::string(m, "agentId")?;
            ensure!(identifier.len() <= 1024, "agent identifier is too long");
            let deadline = if let Some(raw) = m.get("timeoutMs") {
                let ms = raw
                    .as_u64()
                    .filter(|x| *x > 0)
                    .context("invalid wait timeout")?;
                Some(
                    Instant::now()
                        .checked_add(Duration::from_millis(ms))
                        .context("wait timeout is too long")?,
                )
            } else {
                None
            };
            let agent = host
                .db
                .call(move |db| db.resolve_agent_id(&identifier))
                .await?;
            let record = m["pilsnerRecord"] == true;
            if record {
                actor.check(host.policy.as_ref(), "agent.get", &json!({"id":agent}))?;
            }
            actor.check(
                host.policy.as_ref(),
                "wait_for_finish_request",
                &json!({"agentId":agent}),
            )?;
            self.0.insert(
                req,
                Wait {
                    agent: agent.clone(),
                    deadline,
                    record,
                },
            );
            Ok(agent)
        }
        .await;
        match result {
            Ok(agent) => self.update(host, actor, ws, &agent).await,
            Err(e) => send(ws, error(&m["requestId"], &e.to_string())).await,
        }
    }

    pub async fn update(
        &mut self,
        host: &Host,
        actor: &Principal,
        ws: &mut WebSocket,
        id: &str,
    ) -> Result<()> {
        if !self.0.values().any(|w| w.agent == id) {
            return Ok(());
        }
        // Event delivery and registration share this socket loop. Check current
        // durable state, not the event: another queued turn can already own it.
        let target = id.to_owned();
        let result = host
            .db
            .call(move |db| {
                let state = db.finish_state(&target)?;
                let w = db.workspace(&state.agent.workspace_id)?;
                Ok((state, w))
            })
            .await;
        let (state, workspace) = match result {
            Ok(v) => v,
            Err(e) => {
                let keys: Vec<_> = self
                    .0
                    .iter()
                    .filter(|(_, w)| w.agent == id)
                    .map(|(k, _)| k.clone())
                    .collect();
                for key in keys {
                    self.0.remove(&key);
                    send(ws, error(&json!(key), &e.to_string())).await?;
                }
                return Ok(());
            }
        };
        let mut final_state = snapshot(&state.agent, &workspace);
        host.decorate(&mut final_state).await;
        let status = if final_state["attentionReason"] == "permission" {
            Some("permission")
        } else {
            match state.agent.status.as_str() {
                "running" | "initializing" => None,
                "error" => Some("error"),
                _ => Some("idle"),
            }
        };
        let now = Instant::now();
        let ready: Vec<_> = self
            .0
            .iter()
            .filter(|(_, w)| {
                w.agent == id && (status.is_some() || w.deadline.is_some_and(|t| now >= t))
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in ready {
            let Some(wait) = self.0.remove(&key) else {
                continue;
            };
            let mut agent = final_state.clone();
            if wait.record {
                if let Err(e) = actor.check(host.policy.as_ref(), "agent.get", &json!({"id":id})) {
                    send(ws, error(&json!(key), &e.to_string())).await?;
                    continue;
                }
                agent["pilsnerRecord"] = json!(state.agent);
            }
            let request = json!({"agentId":id,"requestId":key});
            let reply = match actor.check(host.policy.as_ref(), "wait_for_finish_request", &request)
            {
                Ok(()) => session_frame(
                    "wait_for_finish_response",
                    json!({"requestId":key,
                    "status":status.unwrap_or("timeout"),"final":agent,"error":state.error,
                    "lastMessage":if status.is_some(){state.last_message.as_ref()}else{None}}),
                ),
                Err(e) => error(&json!(key), &e.to_string()),
            };
            send(ws, reply).await?;
        }
        Ok(())
    }
}
