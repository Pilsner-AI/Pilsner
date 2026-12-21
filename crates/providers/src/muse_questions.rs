//! Session-scoped MSP question presentation and settlement.
use crate::{
    ProviderError,
    muse::command_id,
    permission::{PermissionId, Permissions, PublicQuestion, Settlement},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::{sync::oneshot, time::Instant};

const LIMIT: usize = 64;
const MAX_QUESTIONS: usize = 16;
const MAX_OPTIONS: usize = 16;
pub(crate) const FIRST_RPC: u64 = 1000;

type Reply = oneshot::Sender<Result<(), ProviderError>>;

fn error() -> ProviderError {
    ProviderError::Protocol("Muse could not confirm an interactive question".into())
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct MuseQuestion {
    rpc: u64,
    session: String,
    id: String,
    item: String,
    call: String,
    tool: String,
    questions: Vec<Question>,
}

#[derive(Clone, PartialEq, Eq)]
struct Question {
    id: String,
    public: PublicQuestion,
    min: usize,
    max: usize,
}

impl MuseQuestion {
    fn parse(p: &Value, session: &str, rpc: u64) -> Result<Self, ProviderError> {
        let id = identity(&p["userInputId"]).ok_or_else(error)?;
        let item = identity(&p["itemId"]).ok_or_else(error)?;
        let call = identity(&p["toolCallId"]).ok_or_else(error)?;
        let tool = identity(&p["toolName"]).ok_or_else(error)?;
        if !p["subagentOrigin"].is_null() {
            return Err(error());
        }
        let rows = p["questions"]
            .as_array()
            .filter(|rows| (1..=MAX_QUESTIONS).contains(&rows.len()))
            .ok_or_else(error)?;
        let mut ids = HashSet::new();
        let mut headers = HashSet::new();
        let mut questions = Vec::with_capacity(rows.len());
        for row in rows {
            let id = identity(&row["id"]).ok_or_else(error)?;
            let header = identity(&row["header"]).ok_or_else(error)?;
            if !ids.insert(id) || !headers.insert(header) {
                return Err(error());
            }
            // MSP v1 has no protected-input surface. Never present a marked secret.
            if [
                "isSecret",
                "is_secret",
                "isSensitive",
                "sensitive",
                "secret",
            ]
            .iter()
            .any(|key| row.get(key).is_some_and(|value| value != false))
            {
                return Err(error());
            }
            let question = row["question"]
                .as_str()
                .filter(|text| crate::permission::valid_text(text, 1024))
                .ok_or_else(error)?;
            let selection = &row["selection"];
            let multiple = match selection["mode"].as_str() {
                Some("single") => false,
                Some("multiple") => true,
                _ => return Err(error()),
            };
            let options = row["options"]
                .as_array()
                .filter(|options| options.len() <= MAX_OPTIONS)
                .ok_or_else(error)?;
            let mut labels = HashSet::new();
            let mut choices = Vec::with_capacity(options.len());
            for option in options {
                let label = identity(&option["label"])
                    .filter(|label| label.len() <= 128)
                    .ok_or_else(error)?;
                if !labels.insert(label) || (multiple && label.contains(',')) {
                    return Err(error());
                }
                choices.push(label.into());
            }
            let bound = |key: &str, default: usize| match selection.get(key) {
                None => Ok(default),
                Some(value) => value
                    .as_u64()
                    .filter(|n| *n <= MAX_OPTIONS as u64)
                    .map(|n| n as usize)
                    .ok_or_else(error),
            };
            let min = bound("minSelections", 1)?;
            let max = bound(
                "maxSelections",
                if multiple { choices.len().max(1) } else { 1 },
            )?;
            if min > max || (!multiple && max != 1) {
                return Err(error());
            }
            questions.push(Question {
                id: id.into(),
                public: PublicQuestion {
                    header: header.into(),
                    question: question.into(),
                    choices,
                    multiple,
                },
                min,
                max,
            });
        }
        Ok(Self {
            rpc,
            session: session.into(),
            id: id.into(),
            item: item.into(),
            call: call.into(),
            tool: tool.into(),
            questions,
        })
    }

    pub(crate) fn public_questions(&self) -> Vec<PublicQuestion> {
        self.questions.iter().map(|q| q.public.clone()).collect()
    }

    fn command(&self, method: &str, mut params: Value) -> Value {
        params["sessionId"] = json!(self.session);
        params["userInputId"] = json!(self.id);
        params["commandId"] = json!(command_id());
        json!({"jsonrpc":"2.0","id":self.rpc,"method":method,"params":params})
    }

    pub(crate) fn cancel(&self, reason: Option<&str>) -> Value {
        let params = reason.map_or_else(|| json!({}), |reason| json!({"reason":reason}));
        self.command("userInput/cancel", params)
    }

    pub(crate) fn answer(&self, input: Option<&Value>) -> Result<Value, ProviderError> {
        let invalid = || ProviderError::InvalidPermissionAnswers;
        let answers = input
            .and_then(Value::as_object)
            .filter(|m| m.len() == 1)
            .and_then(|m| m.get("answers"))
            .and_then(Value::as_object)
            .filter(|m| m.len() == self.questions.len())
            .ok_or_else(invalid)?;
        let mut mapped = Vec::with_capacity(self.questions.len());
        for q in &self.questions {
            let raw = answers
                .get(&q.public.header)
                .and_then(Value::as_str)
                .ok_or_else(invalid)?;
            let valid_free_text = || {
                (raw.is_empty() && q.min == 0)
                    || (raw.chars().count() <= 500 && crate::permission::valid_text(raw, 2000))
            };
            let answer = if q.public.multiple {
                let labels: Vec<_> = raw
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if labels
                    .iter()
                    .all(|label| q.public.choices.iter().any(|choice| choice == label))
                {
                    let unique: HashSet<_> = labels.iter().copied().collect();
                    if !(q.min..=q.max).contains(&labels.len()) || unique.len() != labels.len() {
                        return Err(invalid());
                    }
                    json!({"questionId":q.id,"selectedLabels":labels})
                } else if valid_free_text() {
                    json!({"questionId":q.id,"freeText":raw})
                } else {
                    return Err(invalid());
                }
            } else if q.public.choices.iter().any(|choice| choice == raw) {
                json!({"questionId":q.id,"selectedLabel":raw})
            } else if valid_free_text() {
                json!({"questionId":q.id,"freeText":raw})
            } else {
                return Err(invalid());
            };
            mapped.push(answer);
        }
        Ok(self.command("userInput/answer", json!({"answers":mapped})))
    }
}

struct Pending {
    stage: MuseQuestion,
    local: Option<PermissionId>,
    terminal: bool,
}

struct Sent {
    id: String,
    command: String,
    answers: Option<Value>,
    ack: bool,
    resolved: bool,
    until: Instant,
    settlement: Option<Settlement>,
    reply: Option<Reply>,
}

#[derive(Default)]
pub(crate) struct MuseQuestions {
    pending: HashMap<String, Pending>,
    settled_before_request: HashSet<String>,
    sent: HashMap<u64, Sent>,
}

impl MuseQuestions {
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.sent.values().map(|sent| sent.until).min()
    }

    pub(crate) fn awaiting(&self) -> bool {
        !self.sent.is_empty()
    }

    /// Returns whether a dialog was offered and any immediate native decline.
    pub(crate) fn requested(
        &mut self,
        p: &Value,
        session: &str,
        permissions: &mut Permissions,
    ) -> Result<(bool, Option<Value>), ProviderError> {
        let id = identity(&p["userInputId"]).ok_or_else(error)?;
        if self.settled_before_request.contains(id)
            || self.pending.get(id).is_some_and(|p| p.terminal)
        {
            return Ok((false, None));
        }
        if let Some(old) = self.pending.get(id) {
            if MuseQuestion::parse(p, session, old.stage.rpc)? != old.stage {
                return Err(error());
            }
            return Ok((old.local.is_some(), None));
        }
        if self.pending.len() + self.settled_before_request.len() >= LIMIT {
            return Err(error());
        }
        let stage = MuseQuestion::parse(p, session, FIRST_RPC + self.pending.len() as u64)?;
        let local = permissions.offer_muse_question(stage.clone());
        let decline = if local.is_none() {
            let frame = stage.cancel(None);
            self.sent.insert(stage.rpc, Sent::new(&frame, None)?);
            Some(frame)
        } else {
            None
        };
        self.pending.insert(
            id.into(),
            Pending {
                stage,
                local,
                terminal: false,
            },
        );
        Ok((local.is_some(), decline))
    }

    pub(crate) fn sent(
        &mut self,
        settlement: Settlement,
        reply: Option<Reply>,
    ) -> Result<(), ProviderError> {
        let frame = &settlement.frame;
        let rpc = frame["id"].as_u64().ok_or_else(error)?;
        let id = identity(&frame["params"]["userInputId"]).ok_or_else(error)?;
        if !self.pending.get(id).is_some_and(|pending| {
            pending.stage.rpc == rpc && !pending.terminal && pending.local == Some(settlement.id())
        }) || self.sent.contains_key(&rpc)
        {
            return Err(error());
        }
        let mut sent = Sent::new(frame, reply)?;
        sent.settlement = Some(settlement);
        self.sent.insert(rpc, sent);
        Ok(())
    }

    pub(crate) fn response(&mut self, frame: &Value) -> Result<(), ProviderError> {
        let rpc = frame["id"].as_u64().ok_or_else(error)?;
        let Some(sent) = self.sent.get_mut(&rpc) else {
            return Ok(());
        };
        if frame.get("error").is_some()
            || frame["result"]["status"] != "accepted"
            || frame["result"]["commandId"] != sent.command
            || frame["result"]["userInputId"] != sent.id
        {
            return Err(sent.rejected());
        }
        sent.ack = true;
        self.finish(rpc);
        Ok(())
    }

    pub(crate) fn resolved(
        &mut self,
        p: &Value,
        permissions: &mut Permissions,
    ) -> Result<(), ProviderError> {
        let id = identity(&p["userInputId"]).ok_or_else(error)?;
        let Some(pending) = self.pending.get_mut(id) else {
            if self.pending.len() + self.settled_before_request.len() < LIMIT {
                self.settled_before_request.insert(id.into());
            }
            return Ok(());
        };
        if pending.terminal {
            return Ok(());
        }
        let rpc = pending.stage.rpc;
        if let Some(sent) = self.sent.get_mut(&rpc) {
            if p["decidedByCommandId"] != sent.command
                || match &sent.answers {
                    Some(answers) => p["outcome"] != "answered" || &p["answers"] != answers,
                    None => p["outcome"] != "cancelled",
                }
            {
                return Err(sent.rejected());
            }
            sent.resolved = true;
        }
        if let Some(local) = pending.local.take() {
            permissions.dismiss(local);
        }
        pending.terminal = true;
        self.finish(rpc);
        Ok(())
    }

    pub(crate) fn dismiss_pending(&mut self, permissions: &mut Permissions) {
        for pending in self
            .pending
            .values_mut()
            .filter(|p| !self.sent.contains_key(&p.stage.rpc))
        {
            if let Some(local) = pending.local.take() {
                permissions.dismiss(local);
            }
            pending.terminal = true;
        }
    }

    fn finish(&mut self, rpc: u64) {
        if self
            .sent
            .get(&rpc)
            .is_some_and(|sent| sent.ack && sent.resolved)
            && let Some(sent) = self.sent.remove(&rpc)
        {
            if let Some(settlement) = sent.settlement {
                settlement.delivered();
            }
            if let Some(reply) = sent.reply {
                let _ = reply.send(Ok(()));
            }
        }
    }
}

impl Sent {
    fn new(frame: &Value, reply: Option<Reply>) -> Result<Self, ProviderError> {
        let params = &frame["params"];
        Ok(Self {
            id: identity(&params["userInputId"]).ok_or_else(error)?.into(),
            command: identity(&params["commandId"]).ok_or_else(error)?.into(),
            answers: params.get("answers").cloned(),
            ack: false,
            resolved: false,
            until: Instant::now() + Duration::from_secs(10),
            settlement: None,
            reply,
        })
    }

    fn rejected(&mut self) -> ProviderError {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(Err(error()));
        }
        error()
    }
}

fn identity(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| {
        !s.is_empty() && s.len() <= 256 && s.trim() == *s && !s.chars().any(char::is_control)
    })
}
