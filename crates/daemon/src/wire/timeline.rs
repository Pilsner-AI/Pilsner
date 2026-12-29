mod log_activity;
mod structured;
mod turn_footer;
pub(crate) use turn_footer::TurnFooter;

use super::*;
use pilsner_storage::Event;

static FORK_READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
static PAGE_READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

pub(super) async fn fork(
    h: &Host,
    principal: &access::Principal,
    m: &Value,
    rewind: bool,
) -> Result<Value> {
    let id = crate::dispatch::string(m, "agentId")?;
    ensure!(
        id.len() <= 512 && serde_json::to_vec(m)?.len() <= 8192,
        "invalid fork request"
    );
    principal.check(
        h.policy.as_ref(),
        "fetch_agent_timeline_request",
        &json!({"agentId":id}),
    )?;
    let permit = FORK_READERS
        .try_acquire()
        .context("fork readers busy; retry shortly")?;
    let path = h.home.join("data/pilsner.db");
    let request = m.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        Store::read_fork_context_for(&path, &id, &request, rewind)
    })
    .await??;
    principal.check(h.policy.as_ref(), "agent.fork_context.request", m)?;
    Ok(result)
}

#[derive(Clone, Copy, Default)]
pub(super) struct ItemCapabilities {
    switches: bool,
    notifications: bool,
    pub(super) claude_plans: bool,
}

impl ItemCapabilities {
    pub(super) fn from_client(caps: &Value) -> Self {
        Self {
            switches: caps["timeline_provider_switches"] == true,
            notifications: caps["timeline_notifications"] == true,
            claude_plans: caps["claude_plan_history"] == true,
        }
    }

    pub(super) fn supports(self, kind: &str) -> bool {
        match kind {
            "provider_switch" => self.switches,
            "notification" => self.notifications,
            _ => true,
        }
    }
}

fn item(ev: &Event, features: ItemCapabilities, provider: &str, log: bool) -> Option<Value> {
    if !features.supports(&ev.kind) {
        return None;
    }
    let data = &ev.data;
    Some(match ev.kind.as_str() {
        "native" if provider == "mock" && data["kind"] == "mock_submission_reply" => {
            let index = data["payload"]["index"]
                .as_u64()
                .filter(|index| *index < 256)?;
            json!({
                "type":"assistant_message","messageId":format!("mock-reply:{}",ev.seq),
                "text":format!("Synthetic assistant message {}.",index+1)
            })
        }
        "native" => log_activity::bundled_tool(data, provider, !log)
            .or_else(|| (!log).then(|| structured::item(data, provider)).flatten())?,
        // Allow host-generated turn markers in chat; other plain tools stay in private activity.
        "tool_call" if log || is_turn_marker(data) => json!({
            "type":"tool_call","callId":data["callId"],"name":data["name"],
            "status":data["status"],"detail":data["detail"],"error":data["error"]
        }),
        "user_message" | "handled_user_message" => {
            if let Some(attribution) = data["clientMessageId"].as_str().and_then(|message| {
                agent_sender::timeline_item(&data["sender"], data["text"].as_str()?, message)
            }) {
                return Some(attribution);
            }
            let mut item = json!({"type":"user_message","text":data["text"]});
            if let Some(images) = data["images"].as_array().filter(|v| !v.is_empty()) {
                item["images"] = json!(images);
            } else if data["text"].as_str().is_some_and(|s| s.trim().is_empty()) {
                let count = data["attachmentCount"].as_u64().unwrap_or(0)
                    + data["imageCount"].as_u64().unwrap_or(0);
                if count != 0 {
                    item["text"] = json!(if count == 1 {
                        "[1 attachment]".into()
                    } else {
                        format!("[{count} attachments]")
                    });
                }
            }
            if let Some(client) = data["clientMessageId"].as_str() {
                item["clientMessageId"] = json!(client);
            }
            if ev.kind == "user_message" && data["steered"] != true {
                item["messageId"] = json!(format!("prompt:{}", ev.seq));
            }
            item
        }
        "text_delta" | "assistant_message" | "handled_assistant_message" => {
            json!({"type":"assistant_message","text":data["text"]})
        }
        "reasoning_delta" => json!({"type":"reasoning","text":data["text"]}),
        "todo" => json!({"type":"todo","items":[{
            "text":data["text"].as_str()?,"completed":data["completed"].as_bool()?
        }]}),
        "interrupted" | "failed" | "steer_uncertain" => {
            json!({"type":"error","message":data["message"]})
        }
        "notification" => {
            let level = data["level"]
                .as_str()
                .filter(|level| matches!(*level, "info" | "warning" | "error"))?;
            json!({"type":"notification","level":level,"message":data["message"].as_str()?})
        }
        "provider_switch" => json!({
            "type":"provider_switch","fromProvider":data["fromProvider"],
            "toProvider":data["toProvider"],"fromModel":data["fromModel"],
            "toModel":data["toModel"],"fromSessionId":data["fromSessionId"],
            "toSessionId":data["toSessionId"],"context":data["context"]
        }),
        _ => return None,
    })
}

fn is_turn_marker(data: &Value) -> bool {
    data["callId"].as_str().is_some_and(|id| {
        data["turnId"] == id
            && data["clientMessageId"].is_string()
            && data["status"] == "completed"
            && data["detail"]["type"] == "plain_text"
            && matches!(
                data["name"].as_str(),
                Some("heartbeat" | "agent_finished" | "agent_errored" | "agent_closed")
            )
    })
}
/// Old clients can render the merged row, but reject its newer enum value.
pub(super) fn legacy_merge_markers(frame: &mut Value) {
    if frame["type"] == "session"
        && frame["message"]["type"] == "fetch_agent_timeline_response"
        && let Some(entries) = frame["message"]["payload"]["entries"].as_array_mut()
    {
        for entry in entries {
            if let Some(markers) = entry.get_mut("collapsed").and_then(Value::as_array_mut) {
                markers.retain(|marker| marker != "reasoning_merge");
            }
        }
    }
}

pub(super) async fn history(
    h: &Host,
    m: &Value,
    features: ItemCapabilities,
    rewind: bool,
) -> Value {
    let direction = m["direction"]
        .as_str()
        .unwrap_or(if m["cursor"].is_object() {
            "after"
        } else {
            "tail"
        });
    let mut response = match page(h, m, direction, features, rewind).await {
        Ok(page) => page,
        Err(error) => {
            json!({"agentId":m["agentId"],"agent":null,"direction":direction,"projection":"projected",
            "epoch":"","reset":false,"staleCursor":false,"gap":false,"window":{"minSeq":0,"maxSeq":0,"nextSeq":0},
            "startCursor":null,"endCursor":null,"hasOlder":false,"hasNewer":false,"entries":[],"error":error.to_string()})
        }
    };
    if m["mergeWindow"] == true {
        response["mergeWindow"] = json!(true);
    }
    if !rewind && let Some(payload) = response.as_object_mut() {
        payload.remove("retirements");
    }
    response
}

async fn page(
    h: &Host,
    m: &Value,
    direction: &str,
    features: ItemCapabilities,
    rewind: bool,
) -> Result<Value> {
    let agent_id = super::super::dispatch::string(m, "agentId")?;
    ensure!(
        matches!(direction, "tail" | "after" | "before"),
        "invalid timeline direction"
    );
    let seq = m["cursor"]["seq"].as_i64();
    let epoch = m["cursor"]["epoch"].as_str().map(str::to_owned);
    if m.get("cursor").is_some() {
        ensure!(
            seq.is_some_and(|n| n >= 0) && epoch.is_some(),
            "invalid timeline cursor"
        );
    }
    let n = m["limit"].as_u64().unwrap_or(200) as usize;
    let dir = direction.to_owned();
    let canonical = m["projection"] == "canonical";
    let log_activity = m["logActivity"] == true;
    // Keep a pending approval's internal tool details in the private log until
    // the owner resolves it; the normal conversation projection stays clean.
    let hide_pending_tools = !log_activity && !h.pending_permissions(&agent_id).await.is_empty();
    let live_logs = log_activity && canonical && direction == "after";
    let whole_turns = m["wholeTurns"] == true;
    let path = h.home.join("data/pilsner.db");
    let permit = tokio::time::timeout(Duration::from_secs(5), PAGE_READERS.acquire())
        .await
        .context("timeline readers busy; retry shortly")??;
    let (a, w, window, segment, entries) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let (a, w, window, segment, provider, plans) = Store::read_snapshot(&path, |db| {
            let agent = db.agent(&agent_id)?;
            let workspace = db.workspace(&agent.workspace_id)?;
            // Validate the wire cursor and load its rows from the same WAL
            // snapshot. Never accept the raw epoch after a legacy retirement.
            let retirements = if rewind {
                0
            } else {
                db.retirement_count(&agent_id, None)?
            };
            let suffix = pilsner_storage::retirement_suffix(retirements);
            let stored_epoch = epoch
                .as_deref()
                .map(|value| value.strip_suffix(&suffix).unwrap_or(""));
            let mut window = if whole_turns {
                db.turn_window(&agent_id, &dir, seq, stored_epoch, n)?
            } else {
                db.window(&agent_id, &dir, seq, stored_epoch, n)?
            };
            window.epoch.push_str(&suffix);
            let segment = db.active_segment(&agent_id)?;
            let provider = match window.events.first() {
                Some(first) if segment > first.seq => {
                    db.provider_at(&agent_id, first.seq, &agent.provider)?
                }
                _ => agent.provider.clone(),
            };
            let mut plans = std::collections::HashMap::new();
            if features.claude_plans && !log_activity {
                for event in window
                    .events
                    .iter()
                    .filter(|event| event.kind == "permission_resolved")
                {
                    if let Some(text) = db.claude_plan_markdown(&agent_id, event.seq)? {
                        plans.insert(event.seq, text);
                    }
                }
            }
            Ok((agent, workspace, window, segment, provider, plans))
        })?;
        let entries = history_entries(
            &window.events,
            &provider,
            features,
            log_activity,
            live_logs,
            &plans,
        );
        let entries = if canonical {
            entries
        } else {
            pilsner_client_engine::project(entries)
        };
        let entries = if hide_pending_tools {
            entries
                .into_iter()
                .filter(|row| {
                    row["item"]["type"] != "tool_call" || row["item"]["detail"]["type"] == "plan"
                })
                .collect()
        } else {
            entries
        };
        Ok::<_, anyhow::Error>((a, w, window, segment, entries))
    })
    .await??;
    let cursor = |e: &Event| json!({"epoch":window.epoch,"seq":e.seq});
    let retirements = window
        .events
        .iter()
        .filter(|ev| ev.kind == "rewind")
        .map(|ev| json!({"seq":ev.seq,"retireFromSeq":ev.data["retireFromSeq"]}))
        .collect::<Vec<_>>();
    let agent = if log_activity {
        // The log reader needs no agent snapshot, which can contain details of live approvals.
        Value::Null
    } else {
        let mut agent = snapshot(&a, &w);
        h.decorate(&mut agent).await;
        agent
    };
    let has_older = window.events.first().map_or_else(
        || direction == "after" && window.first > 0 && seq.is_some_and(|s| s >= window.first),
        |e| e.seq > window.first,
    );
    let has_newer = window.events.last().map_or_else(
        || direction == "before" && window.last > 0 && seq.is_some_and(|s| s <= window.last),
        |e| e.seq < window.last,
    );
    let mut result = json!({"agentId":a.id,"agent":agent,"direction":direction,"projection":m["projection"].as_str().unwrap_or("projected"),
        "epoch":window.epoch,"reset":window.stale || window.gap,"staleCursor":window.stale,"gap":window.gap,
        "window":{"minSeq":window.first,"maxSeq":window.last,"nextSeq":window.last+1},
        "startCursor":window.events.first().map(cursor),"endCursor":window.events.last().map(cursor),
        "hasOlder":has_older,"hasNewer":has_newer,
        "retirements":retirements,"activeSegmentStartSeq":segment,"entries":entries,"error":null});
    // A hidden provider event can put the first visible delta behind a
    // sequence gap. Only the current snapshot can tell recovery it is live.
    if !log_activity
        && direction != "before"
        && a.status == "running"
        && let Some(last) = window.events.last()
        && last.seq == window.last
        && last.kind == "text_delta"
    {
        result["pilsnerLiveAssistantSeq"] = json!(last.seq);
    }
    Ok(result)
}
fn history_entries(
    events: &[Event],
    initial_provider: &str,
    features: ItemCapabilities,
    log_activity: bool,
    live_logs: bool,
    plans: &std::collections::HashMap<i64, String>,
) -> Vec<Value> {
    let mut provider = initial_provider;
    events
        .iter()
        .filter_map(|event| {
            if let Some(next) = switched_to(&event.kind, &event.data) {
                provider = next;
            }
            let (it, more) = if live_logs && event.kind == "user_message" {
                // Match the existing live text shape, without inline history images.
                (
                    json!({"type":"user_message","text":event.data["text"]}),
                    Vec::new(),
                )
            } else if let Some(it) = plans.get(&event.seq).and_then(|text| claude_plan(event, text))
                .or_else(|| item(event, features, provider, log_activity)) {
                (it, Vec::new())
            } else if log_activity {
                log_activity::item(event, provider)?
            } else {
                return None;
            };
            let mut row = json!({
                "provider":if plans.contains_key(&event.seq) { plan_provider(event) } else { provider },"item":it,"timestamp":event.at,
                "seqStart":event.seq,"seqEnd":event.seq,
                "sourceSeqRanges":[{"startSeq":event.seq,"endSeq":event.seq}],"collapsed":[]
            });
            if let Some(turn) = event.data["turnId"].as_str() {
                row["turnId"] = json!(turn);
            }
            if !log_activity && let Some(metrics) = event.data.get("turnMetrics") {
                row["turnMetrics"] = metrics.clone();
            }
            if !more.is_empty() {
                // One native event can contain several results. Keep the source
                // cursor indivisible and preserve the primary item for older CLIs.
                row["additionalLogItems"] = Value::Array(more);
            }
            Some(row)
        })
        .collect()
}

fn claude_plan(event: &Event, text: &str) -> Option<Value> {
    let approve = match event.data["choice"].as_str()? {
        "allow_once" => true,
        "deny" | "cancel" => false,
        _ => return None,
    };
    let request = event.data["requestId"].as_str()?;
    Some(
        json!({"type":"tool_call","name":"plan_approval","callId":request,
        "status":"completed","error":null,"detail":{"type":"plan","text":text},"metadata":{"approved":approve}}),
    )
}

fn plan_provider(event: &Event) -> &str {
    if event.data["reviewProvider"] == "codex" {
        "codex"
    } else {
        "claude"
    }
}

pub(super) fn claude_plan_frame(raw: &Value, epoch: &str, text: &str) -> Result<Option<Value>> {
    let event: Event = serde_json::from_value(raw.clone())?;
    let Some(item) = claude_plan(&event, text) else {
        return Ok(None);
    };
    let mut projected = json!({"type":"timeline","provider":plan_provider(&event),"item":item});
    if let Some(turn) = event.data["turnId"].as_str() {
        projected["turnId"] = json!(turn);
    }
    Ok(Some(session_frame(
        "agent_stream",
        json!({
            "agentId":event.agent_id,"timestamp":event.at,"seq":event.seq,"epoch":epoch,
            "event":projected
        }),
    )))
}

pub(super) fn switched_to<'a>(kind: &str, data: &'a Value) -> Option<&'a str> {
    if kind == "provider_switch" {
        data["toProvider"].as_str()
    } else {
        None
    }
}

pub(super) async fn snapshot_for(h: &Host, id: String) -> Result<Value> {
    let mut result =
        h.db.call(move |db| {
            let a = db.agent(&id)?;
            let w = db.workspace(&a.workspace_id)?;
            Ok(snapshot(&a, &w))
        })
        .await?;
    h.decorate(&mut result).await;
    Ok(result)
}

pub(super) fn as_frame(
    raw: &Value,
    provider: &str,
    epoch: &str,
    features: ItemCapabilities,
) -> Result<Option<Value>> {
    let e: Event = serde_json::from_value(raw.clone())?;
    let mut event = match e.kind.as_str() {
        "session_started" => {
            json!({"type":"thread_started","provider":provider,"sessionId":e.data["session_id"]})
        }
        "turn_started" => json!({"type":"turn_started","provider":provider}),
        "completed" => {
            let mut event = json!({"type":"turn_completed","provider":provider});
            if e.data["nextTurnPending"] == true {
                event["nextTurnPending"] = json!(true);
            }
            if let Some(usage) = e.data.get("usage") {
                event["usage"] = usage.clone();
            }
            if let Some(metrics) = e.data.get("metrics") {
                event["metrics"] = metrics.clone();
            }
            event
        }
        "cancelled" => json!({"type":"turn_canceled","provider":provider,"reason":"stopped"}),
        "failed" | "interrupted" => {
            json!({"type":"turn_failed","provider":provider,"error":e.data["message"]})
        }
        _ => {
            let Some(it) = item(&e, features, provider, false) else {
                return Ok(None);
            };
            json!({"type":"timeline","provider":provider,"item":it})
        }
    };
    if e.kind != "session_started"
        && let Some(turn) = e.data["turnId"].as_str()
    {
        event["turnId"] = json!(turn);
    }
    // Lifecycle events occupy durable sequence positions even when they render no row.
    let payload =
        json!({"agentId":e.agent_id,"timestamp":e.at,"event":event,"seq":e.seq,"epoch":epoch});
    Ok(Some(session_frame("agent_stream", payload)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(seq: i64, kind: &str, data: Value) -> Event {
        Event {
            agent_id: "agent".into(),
            seq,
            kind: kind.into(),
            data,
            at: "2026-12-15T00:00:00Z".into(),
        }
    }

    #[test]
    fn switches_preserve_row_attribution_even_when_markers_are_hidden() -> Result<()> {
        let events = [
            ev(3, "text_delta", json!({"text":"before"})),
            ev(
                4,
                "provider_switch",
                json!({
                    "fromProvider":"codex","toProvider":"pi",
                    "context":{"includedItems":1,"truncated":false,"charCount":4,"budgetChars":12000},
                    "providerPromptText":"must not leak"
                }),
            ),
            ev(5, "text_delta", json!({"text":"after"})),
        ];
        let legacy = history_entries(
            &events,
            "codex",
            Default::default(),
            false,
            false,
            &Default::default(),
        );
        assert_eq!(legacy.len(), 2);
        assert_eq!(legacy[0]["provider"], "codex");
        assert_eq!(legacy[1]["provider"], "pi");
        let switches = ItemCapabilities::from_client(&json!({"timeline_provider_switches":true}));
        let modern = history_entries(
            &events,
            "codex",
            switches,
            false,
            false,
            &Default::default(),
        );
        assert_eq!(modern.len(), 3);
        assert_eq!(modern[1]["provider"], "pi");
        assert_eq!(modern[1]["item"]["type"], "provider_switch");
        assert!(modern[1]["item"].get("providerPromptText").is_none());
        let marker = serde_json::to_value(&events[1])?;
        assert!(as_frame(&marker, "pi", "epoch", Default::default())?.is_none());
        let live = as_frame(&marker, "pi", "epoch", switches)?.expect("live marker");
        assert_eq!(live["message"]["payload"]["event"]["provider"], "pi");
        assert_eq!(
            live["message"]["payload"]["event"]["item"],
            modern[1]["item"]
        );
        Ok(())
    }

    #[test]
    fn canceled_claude_plan_projects_as_rejected_history() {
        let event = ev(
            7,
            "permission_resolved",
            json!({"requestId":"plan-7","choice":"cancel","reason":"cancelled"}),
        );
        let item = claude_plan(&event, "Keep the proposal visible").expect("plan history");
        assert_eq!(item["name"], "plan_approval");
        assert_eq!(item["metadata"]["approved"], false);
        assert_eq!(item["detail"]["text"], "Keep the proposal visible");
    }
}
