//! One short-lived review per owner socket. Only confirmation can dial a peer.
use super::*;
use pilsner_host_links::PairingReview;
use serde::Deserialize;
use tokio::sync::{Semaphore, oneshot};

const REVIEW: &str = "hosts.invitation.review.request";
const DISMISS: &str = "hosts.invitation.dismiss.request";
const ADD: &str = "hosts.add.request";
const EXPIRED: Problem = Problem("review_expired", "Review the invitation again.");
const UNCONFIRMED: Problem = Problem(
    "pairing_unconfirmed",
    "Could not confirm pairing. Check the saved hosts and the other host's device list.",
);
static SLOTS: Semaphore = Semaphore::const_new(4);

pub(in crate::wire) fn handles(kind: &str) -> bool {
    matches!(kind, REVIEW | DISMISS | ADD)
}

pub(in crate::wire) fn permitted(h: &Host, actor: &Principal, local: bool) -> bool {
    authorized(h, actor, local)
        && [REVIEW, ADD]
            .iter()
            .all(|method| actor.check(h.policy.as_ref(), method, &Value::Null).is_ok())
}

struct Review {
    id: String,
    invitation: PairingReview,
    until: Instant,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Confirmation {
    connection: String,
    device_name: String,
    label: Option<String>,
}

struct Pending {
    request: Value,
    server: String,
    reply: oneshot::Receiver<Outcome<RegistrationSummary>>,
}

#[derive(Default)]
pub(in crate::wire) struct Join {
    review: Option<Review>,
    pending: Option<Pending>,
}

impl Join {
    fn inspect(&mut self, h: &Host, actor: &Principal, local: bool, m: &Value) -> Outcome<Value> {
        self.review = None;
        let token = m["invitation"].as_str().ok_or(INVALID)?.trim();
        let invitation = PairingReview::parse(token).map_err(|_| INVALID)?;
        if !allowed(h, actor, local, REVIEW, invitation.server_id())
            || !allowed(h, actor, local, ADD, invitation.server_id())
        {
            return Err(FORBIDDEN);
        }
        let now = chrono::Utc::now().timestamp_millis();
        let remaining = (invitation.expires_ms() - now).min(120_000);
        if remaining <= 0 {
            return Err(EXPIRED);
        }
        let review = Review {
            id: pilsner_domain::id("review"),
            invitation,
            until: Instant::now() + Duration::from_millis(remaining as u64),
        };
        let reply = session_frame(
            "hosts.invitation.review.response",
            json!({"requestId":m["requestId"], "reviewId":review.id,
                "serverId":review.invitation.server_id(), "relayOrigin":review.invitation.relay_origin(),
                "expiresAt":now + remaining}),
        );
        self.review = Some(review);
        Ok(reply)
    }

    pub(in crate::wire) fn start(
        &mut self,
        h: &Arc<Host>,
        actor: &Principal,
        local: bool,
        m: &Value,
        bytes: usize,
    ) -> Option<Value> {
        let id = &m["requestId"];
        let method = m["type"].as_str()?;
        if !pairing::valid_id(id) {
            return Some(INVALID.frame(method, &Value::Null));
        }
        if !permitted(h, actor, local) {
            self.review = None;
            return Some(FORBIDDEN.frame(method, id));
        }
        if bytes > 16 * 1024 || !m.as_object().is_some_and(|fields| fields.len() == 3) {
            return Some(INVALID.frame(method, id));
        }
        if self.pending.is_some() {
            return Some(BUSY.frame(method, id));
        }
        match method {
            REVIEW => Some(
                self.inspect(h, actor, local, m)
                    .unwrap_or_else(|problem| problem.frame(method, id)),
            ),
            DISMISS => {
                if !self.review.as_ref().is_some_and(|r| m["reviewId"] == r.id) {
                    return Some(EXPIRED.frame(method, id));
                }
                self.review = None;
                Some(session_frame(
                    "hosts.invitation.dismiss.response",
                    json!({"requestId":id}),
                ))
            }
            ADD => self
                .confirm(h, actor, local, m)
                .err()
                .map(|problem| problem.frame(method, id)),
            _ => Some(UNSUPPORTED.frame(method, id)),
        }
    }

    fn confirm(&mut self, h: &Arc<Host>, actor: &Principal, local: bool, m: &Value) -> Outcome<()> {
        let input = &m["input"];
        if input.get("deviceName").is_none() {
            return Err(UNSUPPORTED);
        }
        let confirmation: Confirmation =
            serde_json::from_value(input.clone()).map_err(|_| INVALID)?;
        let name = confirmation.device_name;
        let label = confirmation.label;
        if name.trim().is_empty()
            || name.len() > 128
            || name.chars().any(char::is_control)
            || Registry::validate_registration_edit(Some(label.as_deref()), None).is_err()
        {
            return Err(INVALID);
        }
        let review = self
            .review
            .as_ref()
            .filter(|r| r.id == confirmation.connection && Instant::now() < r.until)
            .ok_or(EXPIRED)?;
        let server = review.invitation.server_id().to_owned();
        if !allowed(h, actor, local, ADD, &server) {
            self.review = None;
            return Err(FORBIDDEN);
        }
        let permit = SLOTS.try_acquire().map_err(|_| BUSY)?;
        let review = self.review.take().ok_or(EXPIRED)?;
        let (sender, reply) = oneshot::channel();
        self.pending = Some(Pending {
            request: m["requestId"].clone(),
            server,
            reply,
        });
        let (h, actor) = (h.clone(), actor.clone());
        // After admission the peer may have consumed its one-use invitation.
        // The insertion must finish even if this socket disappears.
        tokio::spawn(async move {
            let _permit = permit;
            let result = add(&h, &actor, local, review, &name, label.as_deref()).await;
            let _ = sender.send(result);
        });
        Ok(())
    }

    pub(in crate::wire) async fn next(
        &mut self,
        h: &Host,
        actor: &Principal,
        local: bool,
    ) -> Value {
        if let Some(review) = &self.review {
            tokio::time::sleep_until(review.until).await;
            self.review = None;
        }
        let Some(pending) = self.pending.as_mut() else {
            return std::future::pending().await;
        };
        let result = (&mut pending.reply).await.unwrap_or(Err(UNCONFIRMED));
        let pending = self.pending.take().expect("completed pairing");
        let id = &pending.request;
        if !permitted(h, actor, local) || !allowed(h, actor, local, ADD, &pending.server) {
            return FORBIDDEN.frame(ADD, id);
        }
        match result {
            Ok(host) => session_frame(
                "hosts.add.response",
                json!({"requestId":id, "host":project(&host)}),
            ),
            Err(problem) => problem.frame(ADD, id),
        }
    }
}

async fn add(
    h: &Host,
    actor: &Principal,
    local: bool,
    review: Review,
    name: &str,
    label: Option<&str>,
) -> Outcome<RegistrationSummary> {
    let path = h.home.join("identities/links");
    let id = review.invitation.server_id().to_owned();
    let registry = tokio::task::spawn_blocking(move || {
        if Registry::summaries(&path)
            .map_err(|_| FAILED)?
            .iter()
            .any(|entry| entry.server_id == id)
        {
            return Err(Problem("already_paired", "This host is already paired."));
        }
        Registry::open(&path).map_err(|_| FAILED)
    })
    .await
    .map_err(|_| FAILED)??;
    if Instant::now() >= review.until {
        return Err(EXPIRED);
    }
    registry
        .add_reviewed(review.invitation, name, label, |server| {
            ensure!(
                permitted(h, actor, local) && allowed(h, actor, local, ADD, server),
                "pairing authority changed"
            );
            Ok(())
        })
        .await
        .map_err(|_| UNCONFIRMED)
}
