//! A worker proves possession of a short-lived grant, never its issuer's API key.
use super::*;

#[cfg(test)]
mod tests;

const LIFETIME: i64 = 10 * 60_000;
const MAX_PENDING: i64 = 100;

fn verifier(raw: &str) -> String {
    base16ct::lower::encode_string(&digest(raw))
}

impl Store {
    pub(crate) fn issue_enrollment(
        &self,
        auth: &str,
        clock: impl FnOnce() -> i64,
    ) -> Result<(String, i64)> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let org = Self::public_org_from(&tx, auth, PublicScope::Enroll)?;
        let issuer: String = tx.query_row(
            "SELECT id FROM organization_keys WHERE org=?1 AND verifier=?2 AND revoked_ms IS NULL",
            params![org, digest(auth).as_slice()],
            |row| row.get(0),
        )?;
        let now = clock();
        tx.execute(
            "DELETE FROM worker_enrollments WHERE expires_ms<=?1",
            params![now],
        )?;
        let pending: i64 = tx.query_row(
            "SELECT COUNT(*) FROM worker_enrollments e JOIN organization_keys k ON k.id=e.issuer
             WHERE k.org=?1 AND k.revoked_ms IS NULL",
            params![org],
            |row| row.get(0),
        )?;
        if pending >= MAX_PENDING {
            return Err(Fault::RateLimit);
        }
        let raw = token();
        let expires = now.checked_add(LIFETIME).ok_or(Fault::Internal)?;
        tx.execute(
            "INSERT INTO worker_enrollments(verifier,issuer,expires_ms) VALUES(?1,?2,?3)",
            params![verifier(&raw), issuer, expires],
        )?;
        audit(&tx, &org, "issue_worker_enrollment", &issuer, now)?;
        tx.commit()?;
        Ok((raw, expires))
    }

    pub(crate) fn redeem_enrollment(
        &self,
        auth: &str,
        name: &str,
        workspaces: BTreeSet<String>,
        clock: impl FnOnce() -> i64,
    ) -> Result<NewCredential> {
        if auth.len() != 64 {
            return Err(Fault::Unauthorized);
        }
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        // Check expiry after acquiring the writer lock, including waits on another Hub.
        let now = clock();
        let org = Self::consume_enrollment(&tx, auth, now)?;
        let worker = Self::insert_worker(&tx, &org, name, workspaces, now)?;
        tx.commit()?;
        Ok(worker)
    }

    pub(super) fn consume_enrollment(tx: &Transaction<'_>, auth: &str, now: i64) -> Result<String> {
        let key = verifier(auth);
        let org: String = tx
            .query_row(
                "SELECT k.org FROM worker_enrollments e JOIN organization_keys k ON k.id=e.issuer
             WHERE e.verifier=?1 AND e.expires_ms>?2 AND k.revoked_ms IS NULL",
                params![key, now],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(Fault::Unauthorized)?;
        // A name collision or a failed worker insert must leave the grant usable.
        if tx.execute(
            "DELETE FROM worker_enrollments WHERE verifier=?1",
            params![key],
        )? != 1
        {
            return Err(Fault::Unauthorized);
        }
        Ok(org)
    }
}
