//! A paired agent offer names a frozen destination workflow, never a caller-supplied prompt.
use super::{
    BTreeSet, Context, Deserialize, Observation, Result, Serialize, SwarmAttemptResult, SwarmNode,
    UNAVAILABLE, Value, bail, ensure, failed, hex, json, link_id,
};
use pilsner_domain::swarm::{SwarmNodeKind, SwarmRiskClass};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Offer {
    workspace_id: String,
    swarm_id: String,
    agent_id: String,
    title: String,
    kind: SwarmNodeKind,
    provider: String,
    risk_class: SwarmRiskClass,
    reserved_cents: u64,
    binding: String,
}

fn validated(value: Value) -> Result<Vec<Offer>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Catalog {
        items: Vec<Offer>,
    }
    let Catalog { items } = serde_json::from_value(value)?;
    ensure!(items.len() <= 64, "{UNAVAILABLE}");
    let mut seen = BTreeSet::new();
    for item in &items {
        ensure!(
            link_id(&item.workspace_id)
                && link_id(&item.swarm_id)
                && link_id(&item.agent_id)
                && seen.insert((&item.workspace_id, &item.swarm_id))
                && !item.title.trim().is_empty()
                && item.title.len() <= 256
                && !item.title.chars().any(char::is_control)
                && matches!(
                    item.kind,
                    SwarmNodeKind::Analysis
                        | SwarmNodeKind::Coding
                        | SwarmNodeKind::Testing
                        | SwarmNodeKind::Review
                        | SwarmNodeKind::Provider
                        | SwarmNodeKind::Evaluation
                )
                && !item.provider.trim().is_empty()
                && item.provider.len() <= 128
                && !item.provider.chars().any(char::is_control)
                && matches!(item.risk_class, SwarmRiskClass::R2 | SwarmRiskClass::R3)
                && (item.provider == "mock" || item.reserved_cents > 0)
                && item.reserved_cents <= 10_000_000
                && item.binding.len() == 64
                && hex(&item.binding),
            "{UNAVAILABLE}"
        );
    }
    Ok(items)
}

pub(super) fn offers(value: Value) -> Result<Value> {
    Ok(json!(validated(value)?))
}

pub(super) fn check_offer(node: &SwarmNode, catalog: Value) -> Result<()> {
    let pin = node.paired_agent.as_ref().context(UNAVAILABLE)?;
    ensure!(
        validated(catalog)?
            .iter()
            .any(|offer| offer.workspace_id == pin.workspace_id
                && offer.swarm_id == pin.swarm_id
                && offer.binding == pin.binding
                && offer.kind == node.kind
                && node.provider.as_ref() == Some(&offer.provider)
                && node.agent_id.as_ref() == Some(&offer.agent_id)
                && node.risk_class.level() >= offer.risk_class.level()
                && node.reserved_cents == offer.reserved_cents),
        "The destination workflow changed. Select it again."
    );
    Ok(())
}

pub(super) fn observe(
    claim: &Value,
    pinned: &mut Option<String>,
    reply: &Value,
    reserved: u64,
) -> Result<Observation> {
    let status = reply["status"].as_str().context(UNAVAILABLE)?;
    ensure!(
        reply.as_object().is_some_and(|o| o.len() == 10)
            && [
                "workspaceId",
                "swarmId",
                "binding",
                "sourceHostId",
                "runId",
                "attemptId",
                "workerId"
            ]
            .iter()
            .all(|key| reply[*key] == claim[*key]),
        "{UNAVAILABLE}"
    );
    let id = reply.get("requestId").context(UNAVAILABLE)?;
    let spend = reply.get("spentCents").context(UNAVAILABLE)?;
    if id.is_null() {
        ensure!(pinned.is_none(), "{UNAVAILABLE}");
        return match status {
            "missing" if spend.is_null() => Ok(Observation::Missing),
            "canceled" if spend == 0 => Ok(Observation::Done(failed(
                "Request canceled before admission.",
            ))),
            _ => bail!(UNAVAILABLE),
        };
    }
    let id = id.as_str().context(UNAVAILABLE)?;
    ensure!(
        id.strip_prefix("swarmrun_")
            .is_some_and(|s| s.len() == 32 && hex(s))
            && pinned.as_deref().is_none_or(|prior| prior == id),
        "{UNAVAILABLE}"
    );
    let observed = match status {
        "running" | "pending" if spend.is_null() => Observation::Pending,
        "completed" | "failed" | "canceled" => {
            let spent_cents = spend
                .as_u64()
                .filter(|value| *value <= reserved)
                .context(UNAVAILABLE)?;
            Observation::Done(SwarmAttemptResult {
                success: status == "completed",
                spent_cents,
                summary: None,
                metrics: Default::default(),
                failure_reason: (status != "completed")
                    .then(|| "Destination workflow did not complete.".into()),
            })
        }
        _ => bail!(UNAVAILABLE),
    };
    *pinned = Some(id.to_owned());
    Ok(observed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Value, Value) {
        let claim = json!({"workspaceId":"ws","swarmId":"graph","sourceHostId":"host",
            "runId":"run","attemptId":"attempt","workerId":"worker","binding":"a".repeat(64)});
        let mut reply = claim.clone();
        reply["requestId"] = json!(format!("swarmrun_{}", "b".repeat(32)));
        reply["status"] = json!("pending");
        reply["spentCents"] = Value::Null;
        (claim, reply)
    }

    #[test]
    fn only_a_matching_bounded_receipt_can_release_a_dependency() -> Result<()> {
        let (claim, mut reply) = fixture();
        let mut pin = None;
        for key in claim.as_object().unwrap().keys() {
            let mut changed = reply.clone();
            changed[key] = json!("other");
            assert!(observe(&claim, &mut pin, &changed, 13).is_err(), "{key}");
        }
        for (key, value) in [
            ("output", json!("private")),
            ("requestId", json!("other")),
            ("status", json!("success")),
            ("spentCents", json!(0)),
        ] {
            let mut changed = reply.clone();
            changed[key] = value;
            assert!(observe(&claim, &mut pin, &changed, 13).is_err(), "{key}");
        }
        assert_eq!(pin, None);
        for status in ["pending", "running"] {
            reply["status"] = json!(status);
            assert!(matches!(
                observe(&claim, &mut pin, &reply, 13)?,
                Observation::Pending
            ));
        }
        let original = pin.clone();
        reply["status"] = json!("completed");
        for amount in [Value::Null, json!(-1), json!(0.5), json!("9"), json!(14)] {
            reply["spentCents"] = amount;
            assert!(observe(&claim, &mut pin, &reply, 13).is_err());
        }
        reply["spentCents"] = json!(9);
        for id in [Value::Null, json!(format!("swarmrun_{}", "c".repeat(32)))] {
            let mut changed = reply.clone();
            changed["requestId"] = id;
            assert!(observe(&claim, &mut pin, &changed, 13).is_err());
        }
        assert_eq!(pin, original);
        for status in ["completed", "failed", "canceled"] {
            reply["status"] = json!(status);
            let Observation::Done(result) = observe(&claim, &mut pin, &reply, 13)? else {
                bail!("terminal receipt did not settle");
            };
            assert_eq!(result.success, status == "completed");
            assert_eq!(result.spent_cents, 9);
            assert!(result.summary.is_none() && result.metrics.is_empty());
        }
        Ok(())
    }

    #[test]
    fn missing_and_pre_admission_stops_cannot_replace_an_existing_run() -> Result<()> {
        let (claim, mut reply) = fixture();
        let mut pin = None;
        observe(&claim, &mut pin, &reply, 13)?;
        reply["requestId"] = Value::Null;
        reply["status"] = json!("missing");
        assert!(matches!(
            observe(&claim, &mut None, &reply, 13)?,
            Observation::Missing
        ));
        assert!(observe(&claim, &mut pin, &reply, 13).is_err());
        reply["status"] = json!("canceled");
        reply["spentCents"] = json!(0);
        assert!(
            matches!(observe(&claim, &mut None, &reply, 13)?, Observation::Done(r) if !r.success && r.spent_cents == 0)
        );
        assert!(observe(&claim, &mut pin, &reply, 13).is_err());
        reply["spentCents"] = json!(1);
        assert!(observe(&claim, &mut None, &reply, 13).is_err());
        Ok(())
    }
}
