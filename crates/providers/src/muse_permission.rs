//! Live, one-use MSP approval stages. Provider choice IDs stay on the wire.
use crate::{
    PermissionChoice, PermissionId, ProviderError,
    muse::command_id,
    permission::{Permissions, Settlement},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::{sync::oneshot, time::Instant};

const LIMIT: usize = 256;
const MAX_INDEX: u64 = (1 << 53) - 1;
type Reply = oneshot::Sender<Result<(), ProviderError>>;

fn error() -> ProviderError {
    ProviderError::Protocol("Muse could not confirm the tool approval".into())
}

#[derive(Clone, PartialEq, Eq)]
struct Choice {
    id: String,
    decision: &'static str,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct MuseStage {
    rpc: u64,
    approval: String,
    session: String,
    source: u64,
    allow: Option<Choice>,
    deny: Option<Choice>,
    abort: Option<Choice>,
}

impl MuseStage {
    fn selected(&self, choice: PermissionChoice) -> &Choice {
        match choice {
            PermissionChoice::AllowOnce => self.allow.as_ref(),
            PermissionChoice::Deny => self.deny.as_ref().or(self.abort.as_ref()),
            PermissionChoice::Cancel => self.abort.as_ref().or(self.deny.as_ref()),
        }
        .expect("validated Muse approval choice")
    }

    pub(crate) fn has_allow(&self) -> bool {
        self.allow.is_some()
    }

    pub(crate) fn decide(&self, choice: PermissionChoice) -> Value {
        json!({"jsonrpc":"2.0","id":self.rpc,"method":"approval/decide","params":{
            "sessionId":self.session,"approvalId":self.approval,
            "requirementId":{"approvalId":self.approval,"sourceIndex":self.source},
            "choiceId":self.selected(choice).id,"commandId":command_id(),
        }})
    }
}

struct Pending {
    stage: MuseStage,
    local: Option<PermissionId>,
    detail: Option<String>,
    terminal: bool,
}

struct Sent {
    approval: String,
    source: u64,
    command: String,
    decision: &'static str,
    ack: Option<bool>,
    resolved: bool,
    until: Instant,
    settlement: Settlement,
    reply: Option<Reply>,
}

#[derive(Default)]
pub(crate) struct MuseApprovals {
    pending: HashMap<String, Pending>,
    sent: HashMap<u64, Sent>,
    issued: u64,
}

impl MuseApprovals {
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.sent.values().map(|sent| sent.until).min()
    }

    pub(crate) fn awaiting(&self) -> bool {
        !self.sent.is_empty()
    }

    pub(crate) fn request(
        &mut self,
        p: &Value,
        session: &str,
        permissions: &mut Permissions,
        updated: bool,
    ) -> Result<(), ProviderError> {
        let id = identity(&p["approvalId"]).ok_or_else(error)?;
        if !p["subagentOrigin"].is_null() {
            return Err(error());
        }
        let old = self.pending.get(id);
        if updated && old.is_none() {
            return Err(error());
        }
        let requirement = &p["currentRequirementId"];
        let source = requirement["sourceIndex"]
            .as_u64()
            .filter(|source| *source <= MAX_INDEX && requirement["approvalId"] == id)
            .ok_or_else(error)?;
        let mut stage = MuseStage {
            rpc: self.issued + 10,
            approval: id.into(),
            session: session.into(),
            source,
            allow: None,
            deny: None,
            abort: None,
        };
        let choices = p["availableChoices"]
            .as_array()
            .filter(|choices| choices.len() <= 16)
            .ok_or_else(error)?;
        let mut ids = HashSet::new();
        for choice in choices {
            let choice_id = identity(&choice["choiceId"]).ok_or_else(error)?;
            if !ids.insert(choice_id) {
                return Err(error());
            }
            if choice["scope"] != "once" {
                continue;
            }
            let (decision, selected) = match choice["decision"].as_str() {
                Some("approved") => ("approved", &mut stage.allow),
                Some("denied") => ("denied", &mut stage.deny),
                Some("abort") => ("abort", &mut stage.abort),
                _ => continue,
            };
            if selected
                .replace(Choice {
                    id: choice_id.into(),
                    decision,
                })
                .is_some()
            {
                return Err(error());
            }
        }
        if stage.deny.is_none() && stage.abort.is_none() {
            return Err(error());
        }
        let detail = Some(summary(p).ok_or_else(error)?);
        if let Some(old) = old {
            if old.terminal || old.stage.source > source {
                return Err(error());
            }
            if old.stage.source == source {
                stage.rpc = old.stage.rpc;
                if stage != old.stage || old.detail != detail {
                    return Err(error());
                }
                return Ok(());
            }
            if let Some(local) = old.local {
                permissions.dismiss(local);
            }
        }
        if self.issued >= LIMIT as u64 {
            return Err(error());
        }
        self.issued += 1;
        let local = permissions
            .offer_muse(stage.clone(), detail.clone())
            .ok_or_else(error)?;
        self.pending.insert(
            id.into(),
            Pending {
                stage,
                local: Some(local),
                detail,
                terminal: false,
            },
        );
        self.sweep();
        Ok(())
    }

    pub(crate) fn sent(
        &mut self,
        settlement: Settlement,
        reply: Option<Reply>,
    ) -> Result<(), ProviderError> {
        let rpc = settlement.frame["id"].as_u64().ok_or_else(error)?;
        let params = &settlement.frame["params"];
        let id = identity(&params["approvalId"]).ok_or_else(error)?;
        let pending = self
            .pending
            .get_mut(id)
            .filter(|p| p.stage.rpc == rpc && !p.terminal)
            .ok_or_else(error)?;
        let command = identity(&params["commandId"]).ok_or_else(error)?.to_owned();
        let decision = pending.stage.selected(settlement.choice()).decision;
        pending.local.take().ok_or_else(error)?;
        self.sent.insert(
            rpc,
            Sent {
                approval: id.into(),
                source: pending.stage.source,
                command,
                decision,
                ack: None,
                resolved: false,
                until: Instant::now() + Duration::from_secs(10),
                settlement,
                reply,
            },
        );
        Ok(())
    }

    pub(crate) fn response(&mut self, response: &Value) -> Result<(), ProviderError> {
        let rpc = response["id"].as_u64().ok_or_else(error)?;
        let Some(sent) = self.sent.get_mut(&rpc) else {
            return Ok(());
        };
        let r = &response["result"];
        let accepted = response.get("error").is_none()
            && r["status"] == "accepted"
            && r["commandId"] == sent.command
            && r["approvalId"] == sent.approval;
        let terminal = r["terminal"].as_bool().filter(|_| accepted);
        if terminal.is_none()
            || sent.ack.is_some_and(|ack| Some(ack) != terminal)
            || sent.resolved && terminal == Some(false)
        {
            if let Some(reply) = sent.reply.take() {
                let _ = reply.send(Err(error()));
            }
            return Err(error());
        }
        sent.ack = terminal;
        self.sweep();
        Ok(())
    }

    pub(crate) fn resolved(
        &mut self,
        p: &Value,
        permissions: &mut Permissions,
    ) -> Result<(), ProviderError> {
        let Some(id) = identity(&p["approvalId"]) else {
            return Err(error());
        };
        if !p["subagentOrigin"].is_null() {
            return Err(error());
        }
        let Some(pending) = self.pending.get_mut(id) else {
            return Ok(());
        };
        if pending.terminal {
            return Ok(());
        }
        if let Some(sent) = self.sent.get_mut(&pending.stage.rpc) {
            if p["decidedByCommandId"] != sent.command
                || p["decision"] != sent.decision
                || sent.ack == Some(false)
            {
                if let Some(reply) = sent.reply.take() {
                    let _ = reply.send(Err(error()));
                }
                return Err(error());
            }
            sent.resolved = true;
        }
        if let Some(local) = pending.local.take() {
            permissions.dismiss(local);
        }
        pending.terminal = true;
        self.sweep();
        Ok(())
    }

    pub(crate) fn dismiss_pending(&mut self, permissions: &mut Permissions) {
        for pending in self.pending.values_mut() {
            if let Some(local) = pending.local.take() {
                permissions.dismiss(local);
            }
        }
    }

    fn sweep(&mut self) {
        let done: Vec<_> = self
            .sent
            .iter()
            .filter_map(|(id, sent)| {
                let advanced = self
                    .pending
                    .get(&sent.approval)
                    .is_some_and(|pending| pending.stage.source > sent.source);
                match sent.ack {
                    Some(true) if sent.resolved => Some(*id),
                    Some(false) if advanced => Some(*id),
                    _ => None,
                }
            })
            .collect();
        for id in done {
            if let Some(sent) = self.sent.remove(&id) {
                sent.settlement.delivered();
                if let Some(reply) = sent.reply {
                    let _ = reply.send(Ok(()));
                }
            }
        }
    }
}

fn identity(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| {
        !s.is_empty() && s.len() <= 256 && s.trim() == *s && !s.chars().any(char::is_control)
    })
}

fn summary(p: &Value) -> Option<String> {
    let subject = &p["subject"];
    let action = match subject["kind"].as_str() {
        Some("shell") => subject["command"].as_str().map(|s| ("Command", s)),
        Some("fileAccess") => subject["path"].as_str().map(|s| ("File", s)),
        Some("network") => subject["host"].as_str().map(|s| ("Network host", s)),
        Some("unixSocket") => subject["path"].as_str().map(|s| ("Socket", s)),
        Some("process") => subject["target"].as_str().map(|s| ("Process", s)),
        _ => None,
    }
    .or_else(|| {
        p["toolName"]
            .as_str()
            .or_else(|| subject["toolName"].as_str())
            .map(|s| ("Tool", s))
    });
    let (label, value) = action?;
    let mut text = String::new();
    for ch in value.chars().take(512) {
        if ch.is_control() || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            text.push(' ');
        } else {
            text.push(ch);
        }
    }
    (!text.trim().is_empty()).then(|| format!("{label}: {}", text.trim()))
}
