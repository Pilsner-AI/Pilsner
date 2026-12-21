//! Explicit, short-lived checks. Never forward the peer's status body.
use super::*;
use pilsner_host_links::Operation as LinkOperation;
use tokio::{sync::Semaphore, time::timeout};

pub(in crate::wire) const REQUEST: &str = "hosts.probe.request";
const DISABLED: Problem = Problem("host_disabled", "The paired host is disabled.");
static SLOTS: Semaphore = Semaphore::const_new(8);

pub(in crate::wire) fn permitted(h: &Host, actor: &Principal, local: bool) -> bool {
    authorized(h, actor, local)
        && actor
            .check(h.policy.as_ref(), REQUEST, &Value::Null)
            .is_ok()
}

struct Probe {
    request_id: Value,
    registration: String,
}

struct Completed {
    probe: Probe,
    result: Outcome<(String, bool)>,
}

impl Probe {
    async fn target(&self, h: &Host) -> Outcome<String> {
        let path = h.home.join("identities/links");
        let registration = self.registration.clone();
        tokio::task::spawn_blocking(move || {
            let target = Registry::summaries(&path)
                .map_err(|_| FAILED)?
                .into_iter()
                .find(|r| r.registration_id == registration)
                .ok_or(UNKNOWN)?;
            if !target.enabled {
                return Err(DISABLED);
            }
            Ok(target.server_id)
        })
        .await
        .map_err(|_| FAILED)?
    }

    async fn check(&self, h: &Host, actor: &Principal, local: bool) -> Outcome<(String, bool)> {
        let server = self.target(h).await?;
        if !allowed(h, actor, local, REQUEST, &server) {
            return Err(FORBIDDEN);
        }
        let path = h.home.join("identities/links");
        let registry = tokio::task::spawn_blocking(move || Registry::open(&path))
            .await
            .map_err(|_| FAILED)?
            .map_err(|_| FAILED)?;
        if !allowed(h, actor, local, REQUEST, &server) {
            return Err(FORBIDDEN);
        }
        let reachable = timeout(Duration::from_secs(6), async {
            let Ok(mut link) = registry.connect_registration(&self.registration).await else {
                return false;
            };
            if link.host().id != server || !allowed(h, actor, local, REQUEST, &server) {
                return false;
            }
            link.request(LinkOperation::Status)
                .await
                .is_ok_and(|status| status["serverId"] == server && status["status"] == "running")
        })
        .await
        .unwrap_or(false);
        if self.target(h).await? != server {
            return Err(UNKNOWN);
        }
        Ok((server, reachable))
    }
}

#[derive(Default)]
pub(in crate::wire) struct Probes(JoinSet<Completed>);

impl Probes {
    pub(in crate::wire) fn start(
        &mut self,
        h: &Arc<Host>,
        actor: &Principal,
        local: bool,
        m: &Value,
        bytes: usize,
    ) -> Option<Value> {
        let id = &m["requestId"];
        if !pairing::valid_id(id) {
            return Some(INVALID.frame(REQUEST, &Value::Null));
        }
        if !permitted(h, actor, local) {
            return Some(FORBIDDEN.frame(REQUEST, id));
        }
        let Some(registration) = m["registrationId"].as_str().filter(|value| {
            bytes <= 4096
                && m.as_object().is_some_and(|obj| obj.len() == 3)
                && !value.is_empty()
                && value.len() <= 256
        }) else {
            return Some(INVALID.frame(REQUEST, id));
        };
        if self.0.len() >= 2 {
            return Some(BUSY.frame(REQUEST, id));
        }
        let Ok(slot) = SLOTS.try_acquire() else {
            return Some(BUSY.frame(REQUEST, id));
        };
        let probe = Probe {
            request_id: id.clone(),
            registration: registration.to_owned(),
        };
        let (h, actor) = (h.clone(), actor.clone());
        self.0.spawn(async move {
            let _slot = slot;
            let result = probe.check(&h, &actor, local).await;
            Completed { probe, result }
        });
        None
    }

    pub(in crate::wire) async fn next(
        &mut self,
        h: &Host,
        actor: &Principal,
        local: bool,
    ) -> Option<Value> {
        if self.0.is_empty() {
            return std::future::pending().await;
        }
        let Completed { probe, result } = self.0.join_next().await?.ok()?;
        let id = &probe.request_id;
        if !permitted(h, actor, local) {
            return Some(FORBIDDEN.frame(REQUEST, id));
        }
        Some(match result {
            Ok((server, reachable)) if allowed(h, actor, local, REQUEST, &server) => session_frame(
                "hosts.probe.response",
                json!({"requestId":id,"registrationId":probe.registration,"reachable":reachable}),
            ),
            Ok(_) => FORBIDDEN.frame(REQUEST, id),
            Err(problem) => problem.frame(REQUEST, id),
        })
    }
}
