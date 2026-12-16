//! Short-lived approval requests and one-time issuance of delegated Hub keys.
use super::*;
use serde_json::json;

#[cfg(test)]
mod tests;

const INTERVAL: i64 = 5;
// Pollers wait on monotonic timers; the persisted deadline uses wall time.
const POLL_JITTER_MS: i64 = 100;
const LIFETIME: i64 = 600_000;
fn verifier(input: &str) -> String {
    base16ct::lower::encode_string(&digest(input))
}

fn user_code() -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let random = digest(&token());
    let mut code = String::with_capacity(15);
    for (i, b) in random[..13].iter().enumerate() {
        if i == 4 || i == 8 {
            code.push('-');
        }
        code.push(ALPHABET[usize::from(b & 31)] as char);
    }
    code
}

fn canonical(raw: &str) -> Result<String> {
    let code: String = raw
        .chars()
        .filter(|ch| *ch != '-' && !ch.is_ascii_whitespace())
        .map(|ch| ch.to_ascii_uppercase())
        .collect();
    if raw.len() > 40
        || code.len() != 13
        || !code
            .bytes()
            .all(|b| b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b))
    {
        return Err(Fault::Invalid("invalid CLI user code".into()));
    }
    Ok(code)
}

pub(crate) struct Start {
    pub device: String,
    pub user: String,
    pub expires: i64,
    pub interval: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Decision {
    user_code: String,
    organization_id: String,
    decision: String,
    scopes: Vec<String>,
}

const DELEGATABLE: [PublicScope; 5] = [
    PublicScope::Projects,
    PublicScope::Validate,
    PublicScope::Install,
    PublicScope::Dispatch,
    PublicScope::Enroll,
];

fn permits(parent: &[String], requested: &[String]) -> bool {
    parent.iter().any(|s| s == "cli:authorize")
        && requested.iter().all(|name| {
            DELEGATABLE
                .into_iter()
                .any(|scope| name == scope.name() && parent.iter().any(|s| scope.accepts(s)))
        })
}

impl Store {
    pub(crate) fn start_cli_login(&self, source: &str, now: i64) -> Result<Start> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        tx.execute(
            "DELETE FROM cli_authorizations WHERE expires_ms<=?1",
            params![now],
        )?;
        let client = verifier(source);
        let (total, peer): (i64, i64) = tx.query_row(
            "SELECT COUNT(*),COUNT(CASE WHEN source_verifier=?1 AND state IN ('pending','approved') THEN 1 END) FROM cli_authorizations",
            params![client], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if total >= 1000 || peer >= 5 {
            return Err(Fault::RateLimit);
        }
        let device = token();
        let user = user_code();
        let expires = now + LIFETIME;
        tx.execute("INSERT INTO cli_authorizations(id,device_verifier,user_verifier,source_verifier,expires_ms,next_poll_ms,interval_s,state)
            VALUES(?1,?2,?3,?4,?5,?6,?7,'pending')",
            params![id(),verifier(&device),verifier(&canonical(&user)?),client,expires,now+INTERVAL*1000,INTERVAL])?;
        tx.commit()?;
        Ok(Start {
            device,
            user,
            expires,
            interval: INTERVAL,
        })
    }

    pub(crate) fn decide_cli_login(
        &self,
        auth: &str,
        input: Decision,
        now: i64,
    ) -> Result<&'static str> {
        let code = canonical(&input.user_code)?;
        let org = input.organization_id;
        let scopes = input.scopes;
        let outcome = match input.decision.as_str() {
            "approve"
                if (1..=DELEGATABLE.len()).contains(&scopes.len())
                    && scopes.iter().collect::<BTreeSet<_>>().len() == scopes.len() =>
            {
                "approved"
            }
            "deny" if scopes.is_empty() => "denied",
            _ => return Err(Fault::Invalid("invalid login decision or scopes".into())),
        };
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let (parent, owner, allowed): (String,String,String) = tx.query_row(
            "SELECT id,org,scopes FROM organization_keys WHERE verifier=?1 AND revoked_ms IS NULL",
            params![digest(auth).as_slice()], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))
            .optional()?.ok_or(Fault::Unauthorized)?;
        if owner != org || !permits(&serde_json::from_str::<Vec<String>>(&allowed)?, &scopes) {
            return Err(Fault::Forbidden);
        }
        let login: String = tx.query_row(
            "SELECT id FROM cli_authorizations WHERE user_verifier=?1 AND expires_ms>?2 AND state='pending'",
            params![verifier(&code),now], |r| r.get(0)).optional()?.ok_or(Fault::NotFound)?;
        tx.execute(
            "UPDATE cli_authorizations SET state=?2,org=?3,authorizer=?4,scopes=?5 WHERE id=?1",
            params![login, outcome, org, parent, serde_json::to_string(&scopes)?],
        )?;
        audit(&tx, &org, &format!("cli_login_{outcome}"), &login, now)?;
        tx.commit()?;
        Ok(outcome)
    }

    pub(crate) fn poll_cli_login(&self, device: &str, now: i64) -> Result<Value> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let key = verifier(device);
        let current = tx.query_row(
            "SELECT state,next_poll_ms,interval_s FROM cli_authorizations WHERE device_verifier=?1 AND expires_ms>?2",
            params![key,now], |r| Ok((r.get::<String>(0)?,r.get::<i64>(1)?,r.get::<i64>(2)?))).optional()?;
        let Some((state, next, interval)) = current else {
            return Ok(json!({"status":"expired","interval":INTERVAL}));
        };
        if matches!(state.as_str(), "denied" | "disclosed") {
            return Ok(json!({"status":state,"interval":interval}));
        }
        if now < next && next - now <= POLL_JITTER_MS {
            // Keep the original deadline. A near-boundary retry must not compound
            // small clock discrepancies by increasing the interval on every poll.
            return Ok(json!({"status":"retry_later","interval":interval}));
        }
        if now < next || state == "pending" {
            let (status, interval) = if now < next {
                ("slow_down", (interval + 5).min(60))
            } else {
                ("pending", interval)
            };
            tx.execute("UPDATE cli_authorizations SET next_poll_ms=?2,interval_s=?3 WHERE device_verifier=?1",
                params![key,now+interval*1000,interval])?;
            tx.commit()?;
            return Ok(json!({"status":status,"interval":interval}));
        }
        let approved = tx
            .query_row(
                "SELECT c.org,c.authorizer,c.scopes,k.scopes FROM cli_authorizations c
             JOIN organization_keys k ON k.org=c.org AND k.id=c.authorizer
             WHERE c.device_verifier=?1 AND c.state='approved' AND k.revoked_ms IS NULL",
                params![key],
                |r| {
                    Ok((
                        r.get::<String>(0)?,
                        r.get::<String>(1)?,
                        r.get::<String>(2)?,
                        r.get::<String>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((org, parent, scopes, granted)) = approved else {
            return Ok(json!({"status":"denied","interval":interval}));
        };
        if !permits(
            &serde_json::from_str::<Vec<String>>(&granted)?,
            &serde_json::from_str::<Vec<String>>(&scopes)?,
        ) {
            return Ok(json!({"status":"denied","interval":interval}));
        }
        let child = id();
        let credential = token();
        tx.execute("INSERT INTO organization_keys(id,org,verifier,scopes,created_ms) VALUES(?1,?2,?3,?4,?5)",
            params![child,org,digest(&credential).as_slice(),scopes,now])?;
        tx.execute(
            "INSERT INTO cli_delegations(child,parent) VALUES(?1,?2)",
            params![child, parent],
        )?;
        tx.execute(
            "UPDATE cli_authorizations SET state='disclosed' WHERE device_verifier=?1",
            params![key],
        )?;
        audit(&tx, &org, "cli_login_issued", &child, now)?;
        tx.commit()?;
        Ok(
            json!({"status":"authorized","interval":interval,"credential":credential,"organizationId":org}),
        )
    }
}
