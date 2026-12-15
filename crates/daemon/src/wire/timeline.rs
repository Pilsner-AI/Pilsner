use super::*;
use pilsner_storage::Event;

fn item(ev: &Event) -> Option<Value> {
    let data = &ev.data;
    Some(match ev.kind.as_str() {
        "user_message" => {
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
                if let Some(sender) = data.get("sender") {
                    item["text"] = json!(agent_sender::render(
                        sender,
                        data["text"].as_str().unwrap_or_default(),
                        client
                    ));
                }
            }
            if data["steered"] != true {
                item["messageId"] = json!(format!("prompt:{}", ev.seq));
            }
            item
        }
        "text_delta" | "assistant_message" => {
            json!({"type":"assistant_message","text":data["text"]})
        }
        "reasoning_delta" => json!({"type":"reasoning","text":data["text"]}),
        "interrupted" | "failed" | "steer_uncertain" => {
            json!({"type":"error","message":data["message"]})
        }
        _ => return None,
    })
}
pub(super) async fn history(h: &Host, m: &Value) -> Result<Value> {
    let agent_id = super::super::dispatch::string(m, "agentId")?;
    let direction = m["direction"].as_str().unwrap_or("tail").to_owned();
    let seq = m["cursor"]["seq"].as_i64();
    let epoch = m["cursor"]["epoch"].as_str().map(str::to_owned);
    let n = m["limit"].as_u64().unwrap_or(200) as usize;
    let dir = direction.clone();
    let (a, w, window) =
        h.db.call(move |db| {
            let agent = db.agent(&agent_id)?;
            let workspace = db.workspace(&agent.workspace_id)?;
            Ok((
                agent,
                workspace,
                db.window(&agent_id, &dir, seq, epoch.as_deref(), n)?,
            ))
        })
        .await?;
    let entries =
        window
            .events
            .iter()
            .filter_map(|e| {
                item(e).map(|it|json!({
       "provider":a.provider,"item":it,"timestamp":e.at,"seqStart":e.seq,"seqEnd":e.seq,
       "sourceSeqRanges":[{"startSeq":e.seq,"endSeq":e.seq}],"collapsed":[]
    }))
            })
            .collect::<Vec<_>>();
    let entries = if m["projection"] == "canonical" {
        entries
    } else {
        pilsner_client_engine::project(entries)
    };
    let cursor = |e: &Event| json!({"epoch":window.epoch,"seq":e.seq});
    let retirements = window
        .events
        .iter()
        .filter(|ev| ev.kind == "rewind")
        .map(|ev| json!({"seq":ev.seq,"retireFromSeq":ev.data["retireFromSeq"]}))
        .collect::<Vec<_>>();
    let mut agent = snapshot(&a, &w);
    h.decorate(&mut agent).await;
    Ok(
        json!({"agentId":a.id,"agent":agent,"direction":direction,"projection":m["projection"].as_str().unwrap_or("projected"),
        "epoch":window.epoch,"reset":window.stale,"staleCursor":window.stale,"gap":false,
        "window":{"minSeq":window.first,"maxSeq":window.last,"nextSeq":window.last+1},
        "startCursor":window.events.first().map(cursor),"endCursor":window.events.last().map(cursor),
        "hasOlder":window.events.first().is_some_and(|e|e.seq>window.first),"hasNewer":window.events.last().is_some_and(|e|e.seq<window.last),
        "retirements":retirements,"entries":entries,"error":null}),
    )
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

pub(super) fn as_frame(raw: &Value, provider: &str, epoch: &str) -> Result<Option<Value>> {
    let e: Event = serde_json::from_value(raw.clone())?;
    let event = match e.kind.as_str() {
        "session_started" => {
            json!({"type":"thread_started","provider":provider,"sessionId":e.data["session_id"]})
        }
        "completed" => {
            let mut event = json!({"type":"turn_completed","provider":provider});
            if let Some(usage) = e.data.get("usage") {
                event["usage"] = usage.clone();
            }
            event
        }
        "cancelled" => json!({"type":"turn_canceled","provider":provider,"reason":"stopped"}),
        "failed" | "interrupted" => {
            json!({"type":"turn_failed","provider":provider,"error":e.data["message"]})
        }
        _ => {
            let Some(it) = item(&e) else { return Ok(None) };
            json!({"type":"timeline","provider":provider,"item":it})
        }
    };
    let mut payload = json!({"agentId":e.agent_id,"timestamp":e.at,"event":event});
    if event["type"] == "timeline" {
        payload["seq"] = json!(e.seq);
        payload["epoch"] = json!(epoch);
    }
    Ok(Some(session_frame("agent_stream", payload)))
}
