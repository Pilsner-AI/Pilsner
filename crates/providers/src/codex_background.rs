//! Bounded, thread-scoped Codex unified exec inventory. No OS pid is read or used.
use crate::{ProviderError, ProviderJob};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio::{sync::oneshot, time::Instant};

type Reply = oneshot::Sender<Result<(), ProviderError>>;
const LIMIT: usize = 64;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const INTERVAL: Duration = Duration::from_secs(2);

enum Kind {
    List {
        seen: BTreeMap<String, ProviderJob>,
        pages: usize,
        allow_new: bool,
        stop: Option<(String, Reply)>,
    },
    Stop(String, Reply),
}

struct Pending {
    id: String,
    until: Instant,
    kind: Kind,
}

#[derive(Default)]
pub(crate) struct Inventory {
    live: BTreeMap<String, ProviderJob>,
    sequence: u64,
    pending: Option<Pending>,
    poll: Option<Instant>,
}

pub(crate) enum Update {
    Unrelated,
    Request(Value),
    Roster(Vec<ProviderJob>),
}

impl Inventory {
    fn send(&mut self, kind: Kind, method: &str, params: Value) -> Value {
        self.sequence += 1;
        let id = format!("pilsner-job-{}", self.sequence);
        self.pending = Some(Pending {
            id: id.clone(),
            until: Instant::now() + REQUEST_TIMEOUT,
            kind,
        });
        json!({ "id": id, "method": method, "params": params })
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.pending.as_ref().map(|pending| pending.until)
    }

    pub(crate) fn next_poll(&self) -> Option<Instant> {
        if self.pending.is_none() {
            self.poll
        } else {
            None
        }
    }

    pub(crate) fn has_jobs(&self) -> bool {
        !self.live.is_empty()
    }

    pub(crate) fn list(&mut self, thread: &str, allow_new: bool) -> Value {
        self.page(thread, None, BTreeMap::new(), 1, allow_new, None)
    }

    fn page(
        &mut self,
        thread: &str,
        cursor: Option<&str>,
        seen: BTreeMap<String, ProviderJob>,
        pages: usize,
        allow_new: bool,
        stop: Option<(String, Reply)>,
    ) -> Value {
        let mut params = json!({"threadId": thread, "limit": LIMIT});
        if let Some(cursor) = cursor {
            params["cursor"] = json!(cursor);
        }
        self.send(
            Kind::List {
                seen,
                pages,
                allow_new,
                stop,
            },
            "thread/backgroundTerminals/list",
            params,
        )
    }

    pub(crate) fn stop(&mut self, thread: &str, id: String, reply: Reply) -> Option<Value> {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| !matches!(pending.kind, Kind::List { stop: None, .. }))
            || !self.live.contains_key(&id)
        {
            let _ = reply.send(Err(ProviderError::Unsupported(
                "stopping a stale or busy Codex job",
            )));
            return None;
        }
        let params = json!({"threadId":thread, "processId":id});
        Some(self.send(
            Kind::Stop(id, reply),
            "thread/backgroundTerminals/terminate",
            params,
        ))
    }

    fn publish(&mut self, roster: BTreeMap<String, ProviderJob>) -> Update {
        self.live = roster;
        self.poll = self.has_jobs().then(|| Instant::now() + INTERVAL);
        Update::Roster(self.live.values().cloned().collect())
    }

    pub(crate) fn expire(&mut self) -> Update {
        if let Some(
            Kind::Stop(_, reply)
            | Kind::List {
                stop: Some((_, reply)),
                ..
            },
        ) = self.pending.take().map(|pending| pending.kind)
        {
            let _ = reply.send(Err(ProviderError::Timeout));
        }
        self.publish(BTreeMap::new())
    }

    pub(crate) fn receive(&mut self, thread: &str, frame: &Value) -> Update {
        if !self
            .pending
            .as_ref()
            .is_some_and(|pending| frame["id"] == pending.id && frame.get("method").is_none())
        {
            return Update::Unrelated;
        }
        let pending = self.pending.take().expect("matched request");
        let result = &frame["result"];
        match pending.kind {
            Kind::Stop(id, reply) => {
                if result["terminated"] == true && frame.get("error").is_none() {
                    Update::Request(self.page(
                        thread,
                        None,
                        BTreeMap::new(),
                        1,
                        false,
                        Some((id, reply)),
                    ))
                } else {
                    let _ = reply.send(Err(ProviderError::Unsupported("stopping this Codex job")));
                    self.poll = Some(Instant::now() + INTERVAL);
                    Update::Roster(self.live.values().cloned().collect())
                }
            }
            Kind::List {
                mut seen,
                pages,
                allow_new,
                stop,
            } => {
                let valid = frame.get("error").is_none() && add_rows(result, &mut seen).is_some();
                if valid
                    && pages < 4
                    && let Some(cursor) = result["nextCursor"]
                        .as_str()
                        .filter(|value| !value.is_empty() && value.len() <= 512)
                {
                    return Update::Request(self.page(
                        thread,
                        Some(cursor),
                        seen,
                        pages + 1,
                        allow_new,
                        stop,
                    ));
                }
                let complete = valid && result.get("nextCursor").is_some_and(Value::is_null);
                if let Some((id, reply)) = stop {
                    let outcome = if complete && !seen.contains_key(&id) {
                        Ok(())
                    } else {
                        Err(ProviderError::Unsupported(
                            "confirming that the Codex job stopped",
                        ))
                    };
                    let _ = reply.send(outcome);
                }
                if !complete {
                    seen.clear();
                }
                if !allow_new {
                    seen.retain(|id, _| self.live.contains_key(id));
                }
                self.publish(seen)
            }
        }
    }
}

fn add_rows(result: &Value, seen: &mut BTreeMap<String, ProviderJob>) -> Option<()> {
    let rows = result["data"].as_array()?;
    if seen.len() + rows.len() > LIMIT {
        return None;
    }
    for row in rows {
        let id = row["processId"].as_str().filter(|value| {
            !value.is_empty()
                && value.len() <= 128
                && value
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_:-.".contains(&c))
        })?;
        let command = row["command"].as_str().filter(|value| {
            !value.trim().is_empty()
                && value.len() <= 4096
                && !value
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\t')
        })?;
        if seen
            .insert(
                id.into(),
                ProviderJob {
                    id: id.into(),
                    kind: "shell".into(),
                    description: None,
                    owned_command: Some(command.into()),
                },
            )
            .is_some()
        {
            return None;
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(request: &Value, rows: &[(&str, &str)]) -> Value {
        json!({
            "id": request["id"],
            "result": {
                "data": rows.iter().map(|(id, command)| json!({"processId":id, "command":command})).collect::<Vec<_>>(),
                "nextCursor": null
            }
        })
    }

    #[tokio::test]
    async fn stop_is_scoped_and_requires_confirmed_absence() {
        let mut inventory = Inventory::default();
        let list = inventory.list("thread", true);
        let Update::Roster(rows) = inventory.receive(
            "thread",
            &listed(&list, &[("one", "sleep 180"), ("two", "sleep 181")]),
        ) else {
            panic!("missing initial roster");
        };
        assert_eq!(rows.len(), 2);

        let (reply, mut answer) = oneshot::channel();
        let stop = inventory
            .stop("thread", "one".into(), reply)
            .expect("known job");
        assert_eq!(
            stop["params"],
            json!({"threadId":"thread","processId":"one"})
        );
        let Update::Request(confirm) = inventory.receive(
            "thread",
            &json!({"id":stop["id"],"result":{"terminated":true}}),
        ) else {
            panic!("stop must confirm with the real roster");
        };
        assert!(answer.try_recv().is_err());
        assert!(matches!(
            inventory.receive("thread", &listed(&list, &[])),
            Update::Unrelated
        ));
        let Update::Roster(rows) = inventory.receive(
            "thread",
            &listed(&confirm, &[("two", "sleep 181"), ("new", "foreground")]),
        ) else {
            panic!("missing confirmed roster");
        };
        assert!(answer.await.unwrap().is_ok());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "two");

        let (reply, answer) = oneshot::channel();
        assert!(inventory.stop("thread", "one".into(), reply).is_none());
        assert!(answer.await.unwrap().is_err());
    }

    #[test]
    fn repeated_or_invalid_roster_rows_are_not_published() {
        let mut inventory = Inventory::default();
        let list = inventory.list("thread", true);
        let response = listed(&list, &[("one", "sleep 180"), ("one", "unknown")]);
        let Update::Roster(rows) = inventory.receive("thread", &response) else {
            panic!("missing roster");
        };
        assert!(rows.is_empty());
        assert!(!inventory.has_jobs());
    }
}
