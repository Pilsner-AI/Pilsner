use super::*;

#[derive(Debug)]
pub(crate) enum Outcome {
    Dispatch {
        receipt: String,
        run: String,
        status: &'static str,
    },
    ProjectMissing,
    ConfigurationMissing,
    GrantChanged,
    DaemonOffline,
    TriggerMissing,
    ConfigurationChanged,
    ActorForbidden,
    Conflict,
    InvalidInput,
}

pub(crate) struct Dispatch<'a> {
    pub project: &'a str,
    pub grants: &'a crate::project_grants::ProjectGrants,
    pub org: &'a str,
    pub auth: &'a str,
    pub name: &'a str,
    pub expected: Option<Uuid>,
    pub delivery: &'a str,
    pub event: Event,
}

impl Store {
    pub(crate) fn public_dispatch_org(&self, auth: &str) -> Result<String> {
        let conn = self.lock()?;
        Self::public_org_from(&conn, auth, "dispatch")
    }

    pub(crate) fn public_manual_dispatch(&self, input: Dispatch<'_>) -> Result<Outcome> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        if Self::public_org_from(&tx, input.auth, "dispatch")? != input.org {
            return Err(Fault::Unauthorized);
        }
        // An existing delivery stays with its project revision even if an organization
        // trigger of the same name now takes precedence for new deliveries.
        if let Some(replay) = Self::replay_project(&tx, &input)? {
            return Ok(replay);
        }
        if !model::valid_slug(input.name)
            || Self::trigger_head(&tx, input.org, input.name, "")?.is_none()
        {
            let outcome = Self::dispatch_project(&tx, &input)?;
            tx.commit()?;
            return Ok(outcome);
        }
        let Dispatch {
            org,
            name,
            expected,
            delivery,
            event,
            ..
        } = input;
        // Prefixes containing ':' cannot occur in a native trigger name.
        let route = format!("public-manual:{name}");
        let delivery = base16ct::lower::encode_string(&digest(delivery));
        let request = serde_json::to_string(&event)?;
        if let Some((receipt, original, trigger_id, run, version, state)) = tx
            .query_row(
                "SELECT t.id,t.request,g.public_id,r.id,r.trigger_revision,r.state
             FROM receipts t JOIN runs r ON r.org=t.org AND r.receipt=t.id AND r.trigger_name=?5
             JOIN triggers g ON g.org=r.org AND g.name=r.trigger_name
             WHERE t.org=?1 AND t.source=?2 AND t.route=?3 AND t.delivery_key=?4",
                params![org, event.source, route, delivery, name],
                |row| {
                    Ok((
                        row.get::<String>(0)?,
                        row.get::<String>(1)?,
                        row.get::<String>(2)?,
                        row.get::<String>(3)?,
                        row.get::<i64>(4)?,
                        row.get::<String>(5)?,
                    ))
                },
            )
            .optional()?
        {
            if expected.is_some_and(|expected| expected != revision_id(&trigger_id, version)) {
                return Ok(Outcome::ConfigurationChanged);
            }
            if original != request {
                return Ok(Outcome::Conflict);
            }
            return outcome(receipt, run, &state);
        }

        let Some(head) = Self::trigger_head(&tx, org, name, "")? else {
            return Ok(Outcome::ProjectMissing);
        };
        let trigger: Trigger = serde_json::from_str(&head.compiled)?;
        let Some(rule) = trigger.on.get("manual.run").filter(|_| trigger.enabled) else {
            return Ok(Outcome::TriggerMissing);
        };
        if expected.is_some_and(|expected| expected != revision_id(&head.id, head.version)) {
            return Ok(Outcome::ConfigurationChanged);
        }
        if rule.filters.from_users.as_ref().is_some_and(|allowed| {
            !allowed
                .iter()
                .any(|actor| actor == "*" || Some(actor) == event.actor.as_ref())
        }) || !trigger.matches(&event)
        {
            return Ok(Outcome::ActorForbidden);
        }
        let receipt = admit_with_reply(
            &tx,
            org,
            (Some(name), Some(&route)),
            &delivery,
            &event,
            None,
            now_ms(),
        )?;
        let Some(run) = receipt.run_ids.into_iter().next() else {
            return Ok(Outcome::Conflict);
        };
        let state: String = tx.query_row(
            "SELECT state FROM runs WHERE org=?1 AND id=?2",
            params![org, run],
            |row| row.get(0),
        )?;
        let result = outcome(receipt.receipt_id, run, &state)?;
        tx.commit()?;
        Ok(result)
    }
}

pub(super) fn outcome(receipt: String, run: String, state: &str) -> Result<Outcome> {
    let status = match state {
        "queued" | "leased" | "running" => "running",
        "succeeded" => "succeeded",
        "failed" | "interrupted" => "failed",
        "timed_out" => "timed_out",
        "rejected" => return Ok(Outcome::InvalidInput),
        _ => return Err(Fault::Internal),
    };
    Ok(Outcome::Dispatch {
        receipt,
        run,
        status,
    })
}
