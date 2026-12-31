use crate::ProviderEvent;
use serde_json::{Value, json};
use std::collections::HashMap;

pub(crate) const HOPLITE_WORKSPACE_PHASE: &str = "hoplite_workspace_phase";
pub(crate) const ANTIGRAVITY_FAILURE: &str = "Antigravity could not run the agent";

#[derive(Default)]
pub(crate) struct HopliteWorkspace {
    runs: HashMap<String, bool>,
}

impl HopliteWorkspace {
    pub(crate) fn phase(&mut self, params: &Value, session: &str) -> Option<ProviderEvent> {
        if params
            .get("sessionId")
            .is_some_and(|id| id.as_str() != Some(session))
        {
            return None;
        }
        let run = params.get("runId")?.as_str()?;
        if run.is_empty() || run.len() > 256 || run.chars().any(char::is_control) {
            return None;
        }
        let phase = nullable_string(params.get("phase")?)?;
        let label = nullable_string(params.get("label")?)?;
        let running = phase.is_some();
        let label = if let Some(phase) = phase {
            label.unwrap_or(phase)
        } else {
            "Workspace ready"
        };
        let label = &label[..label.floor_char_boundary(512)];

        if self.runs.len() >= 64 && !self.runs.contains_key(run) {
            return None;
        }
        let completed = self.runs.entry(run.to_owned()).or_default();
        if *completed {
            return None;
        }
        *completed = !running;
        Some(ProviderEvent::Native {
            kind: HOPLITE_WORKSPACE_PHASE.into(),
            payload: json!({
                "callId": format!("hoplite-run-phase:{run}"),
                "name": "Hoplite workspace",
                "status": if running { "running" } else { "completed" },
                "label": label,
            }),
        })
    }
}

fn nullable_string(value: &Value) -> Option<Option<&str>> {
    if value.is_null() {
        Some(None)
    } else {
        value.as_str().map(Some)
    }
}

const WARNING: &str = "\u{26a0}";
const FRAMED_WARNING: &str = "\u{26a0} ";
const DIAGNOSTIC_PREFIXES: [&str; 2] = ["agent executor error: ", "failed to construct executor: "];
const MAX_DIAGNOSTIC_BYTES: usize = 8192;

#[derive(Clone, Copy)]
enum Candidate {
    Partial,
    Complete,
}

// A diagnostic is one line. A warning framed after ordinary prose requires a
// final LF; a standalone diagnostic may end without one.
fn diagnostic(text: &str, framed: bool) -> Option<Candidate> {
    let text = if framed {
        if FRAMED_WARNING.starts_with(text) {
            return Some(Candidate::Partial);
        }
        text.strip_prefix(FRAMED_WARNING)?
    } else if let Some(text) = text.strip_prefix(WARNING) {
        text.strip_prefix('\u{fe0f}')
            .unwrap_or(text)
            .trim_start_matches(char::is_whitespace)
    } else {
        text
    };
    for prefix in DIAGNOSTIC_PREFIXES {
        if prefix.starts_with(text) {
            return Some(Candidate::Partial);
        }
        if let Some(detail) = text.strip_prefix(prefix) {
            let line = detail.strip_suffix('\n').unwrap_or(detail);
            if !line.is_empty() && !line.contains(['\r', '\n']) {
                return Some(if !framed || line.len() < detail.len() {
                    Candidate::Complete
                } else {
                    Candidate::Partial
                });
            }
        }
    }
    None
}

#[derive(Default)]
pub(crate) struct AntigravityText {
    tail: String,
    streamed: bool,
    overflow: bool,
}

impl AntigravityText {
    fn candidate(&self) -> Option<(usize, Candidate)> {
        if !self.streamed
            && let Some(candidate) = diagnostic(&self.tail, false)
        {
            return Some((0, candidate));
        }
        // A trailing frame can contain only its opening and closing LF.
        self.tail
            .rmatch_indices('\n')
            .take(2)
            .filter_map(|(offset, _)| {
                diagnostic(&self.tail[offset + 1..], true).map(|candidate| (offset, candidate))
            })
            .last()
    }

    pub(crate) fn push(&mut self, text: &str) -> String {
        if self.overflow {
            return String::new();
        }
        self.tail.push_str(text);
        let keep_at = self
            .candidate()
            .map_or(self.tail.len(), |(offset, _)| offset);
        let ready = if keep_at == 0 {
            String::new()
        } else {
            self.streamed = true;
            let rest = self.tail.split_off(keep_at);
            std::mem::replace(&mut self.tail, rest)
        };
        if self.tail.len() > MAX_DIAGNOSTIC_BYTES {
            self.tail = String::new();
            self.overflow = true;
        }
        ready
    }

    pub(crate) fn finish(&mut self) -> (String, bool) {
        if self.overflow || matches!(self.candidate(), Some((_, Candidate::Complete))) {
            self.tail.clear();
            (String::new(), true)
        } else {
            (std::mem::take(&mut self.tail), false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Session, Step};
    use crate::{AcpDialect, LaunchRequest, Provider};

    fn request(dialect: AcpDialect, resumed: bool) -> Session {
        let mut request = LaunchRequest::new(Provider::Acp, ".", "fixture");
        request.acp_dialect = dialect;
        request.session_id = resumed.then(|| "s".into());
        Session::new(request, None, None)
    }

    fn open(session: &mut Session, resumed: bool) {
        let initialize = session
            .process(json!({"id":1, "result":{"agentCapabilities":{"loadSession":true}}}))
            .unwrap();
        assert_eq!(
            initialize.writes[0]["method"],
            if resumed {
                "session/load"
            } else {
                "session/new"
            }
        );
        let result = if resumed {
            json!({})
        } else {
            json!({"sessionId":"s"})
        };
        let open = session.process(json!({"id":2, "result":result})).unwrap();
        assert_eq!(open.writes[0]["method"], "session/prompt");
    }

    fn phase(session: &mut Session, params: Value) -> Vec<ProviderEvent> {
        session
            .process(json!({"method":"_hoplite/run_phase","params":params}))
            .unwrap()
            .events
    }

    #[test]
    fn hoplite_provisioning_is_normalized_and_scoped_to_the_live_prompt() {
        for resumed in [false, true] {
            let mut session = request(AcpDialect::Hoplite, resumed);
            let setup = json!({"runId":"run","phase":"starting","label":null,"private":"omit"});
            assert!(phase(&mut session, setup.clone()).is_empty());
            open(&mut session, resumed);

            for invalid in [
                json!({"runId":"other","phase":"starting","label":null,"sessionId":"foreign"}),
                json!({"runId":"other","phase":"starting","label":null,"sessionId":null}),
                json!({"runId":"other","phase":false,"label":null}),
                json!({"runId":"other","phase":"starting","label":{"private":"omit"}}),
                json!({"runId":"","phase":"starting","label":null}),
                json!({"runId":"other","phase":null}),
            ] {
                assert!(phase(&mut session, invalid).is_empty());
            }

            let expected = |status: &str, label: &str| ProviderEvent::Native {
                kind: HOPLITE_WORKSPACE_PHASE.into(),
                payload: json!({
                    "callId":"hoplite-run-phase:run","name":"Hoplite workspace",
                    "status":status,"label":label,
                }),
            };
            assert_eq!(
                phase(&mut session, setup.clone()),
                [expected("running", "starting")]
            );
            assert_eq!(
                phase(
                    &mut session,
                    json!({
                        "runId":"run","phase":"connecting","label":"Connecting","sessionId":"s",
                    })
                ),
                [expected("running", "Connecting")]
            );
            assert_eq!(
                phase(
                    &mut session,
                    json!({"runId":"run","phase":null,"label":null})
                ),
                [expected("completed", "Workspace ready")]
            );
            assert!(phase(&mut session, setup).is_empty());
        }
    }

    fn chunk(session: &mut Session, id: &str, text: &str) -> Step {
        session
            .process(json!({
                "method":"session/update","params":{"sessionId":id,
                    "update":{"sessionUpdate":"agent_message_chunk",
                        "content":{"type":"text","text":text}}}
            }))
            .unwrap()
    }

    fn text_from(step: Step) -> String {
        step.events
            .into_iter()
            .map(|event| match event {
                ProviderEvent::TextDelta { text } => text,
                other => panic!("unexpected event: {other:?}"),
            })
            .collect()
    }

    fn finish(session: &mut Session) -> Step {
        session
            .process(json!({"id":4,"result":{"stopReason":"end_turn"}}))
            .unwrap()
    }

    #[test]
    fn acp_lifecycle_ignores_replay_and_out_of_phase_replies() {
        for resumed in [false, true] {
            let mut session = request(AcpDialect::Standard, resumed);
            let ack = json!({"id":2,"result":{"sessionId":"s"}});
            let init = json!({"id":1,"result":{"agentCapabilities":{"loadSession":true}}});
            assert!(session.process(ack.clone()).unwrap().writes.is_empty());
            assert!(finish(&mut session).terminal.is_none());
            assert_eq!(session.process(init.clone()).unwrap().writes.len(), 1);
            assert!(session.process(init).unwrap().writes.is_empty());
            assert!(chunk(&mut session, "s", "previous text").events.is_empty());
            assert_eq!(
                session.process(ack.clone()).unwrap().writes[0]["method"],
                "session/prompt"
            );
            assert!(session.process(ack).unwrap().writes.is_empty());

            assert!(chunk(&mut session, "other", "foreign").events.is_empty());
            assert!(chunk(&mut session, "", "empty scope").events.is_empty());
            assert!(session.process(json!({
                "method":"session/update","params":{"update":{
                    "sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"no scope"}
                }}
            })).unwrap().events.is_empty());
            assert_eq!(
                text_from(chunk(&mut session, "s", "live answer")),
                "live answer"
            );
            assert!(matches!(
                finish(&mut session).terminal,
                Some(ProviderEvent::Completed)
            ));
            assert!(finish(&mut session).terminal.is_none());
            assert!(
                chunk(&mut session, "s", "after completion")
                    .events
                    .is_empty()
            );
        }
    }

    #[test]
    fn antigravity_reports_executor_failures_without_streaming_diagnostics() {
        for (message, answer) in [
            ("agent executor error: private", ""),
            (
                "\u{26a0}\u{fe0f}\tfailed to construct executor: private\n",
                "",
            ),
            (
                "Partial answer\n\u{26a0} agent executor error: private\n",
                "Partial answer",
            ),
        ] {
            let mut session = request(AcpDialect::Antigravity, false);
            assert!(chunk(&mut session, "s", "setup").events.is_empty());
            open(&mut session, false);
            assert!(chunk(&mut session, "other", "foreign").events.is_empty());

            let mut streamed = String::new();
            for word in message.split_inclusive(' ') {
                streamed.push_str(&text_from(chunk(&mut session, "s", word)));
            }
            assert_eq!(streamed, answer);
            let result = finish(&mut session);
            assert_eq!(
                result.terminal,
                Some(ProviderEvent::Failed {
                    message: ANTIGRAVITY_FAILURE.into()
                })
            );
            assert!(result.events.is_empty());
        }
    }

    #[test]
    fn antigravity_preserves_quoted_and_recovered_text_and_other_acp_is_unaffected() {
        for (dialect, message) in [
            (
                AcpDialect::Antigravity,
                "Example: \u{26a0} agent executor error: demo\n",
            ),
            (
                AcpDialect::Antigravity,
                "agent executor error: demo\nRecovered.\n",
            ),
            (
                AcpDialect::Antigravity,
                "First\n\u{26a0} agent executor error: demo\nRecovered.",
            ),
            (AcpDialect::Standard, "agent executor error: demo"),
        ] {
            let mut session = request(dialect, false);
            open(&mut session, false);
            let mut streamed = String::new();
            for line in message.split_inclusive('\n') {
                streamed.push_str(&text_from(chunk(&mut session, "s", line)));
            }
            let result = finish(&mut session);
            assert_eq!(result.terminal, Some(ProviderEvent::Completed));
            streamed.push_str(&text_from(result));
            assert_eq!(streamed, message);
        }
    }

    #[test]
    fn antigravity_does_not_publish_overlong_executor_diagnostics() {
        let mut text = AntigravityText::default();
        assert_eq!(
            text.push("Answer\n\u{26a0} agent executor error: "),
            "Answer"
        );
        assert!(text.push(&"x".repeat(MAX_DIAGNOSTIC_BYTES)).is_empty());
        assert!(text.push("\n").is_empty());
        assert_eq!(text.finish(), (String::new(), true));
    }
}
