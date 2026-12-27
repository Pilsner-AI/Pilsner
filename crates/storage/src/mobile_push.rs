//! Host-private, bounded registration state. Never stores raw push tokens.
use super::*;

const LEASE_MS: i64 = 48 * 60 * 60 * 1000;
const MAX_REGISTRATIONS: i64 = 1024;

pub struct PushCiphertext {
    pub owner: [u8; 32],
    pub fingerprint: [u8; 32],
    pub sealed: Vec<u8>,
    pub preferences: Option<Value>,
}

impl Store {
    /// Replace an active fingerprint only if this socket proved its prior token.
    pub fn register_mobile_push(
        &mut self,
        owner: [u8; 32],
        fingerprint: [u8; 32],
        prior: Option<[u8; 32]>,
        sealed: &[u8],
        preferences: Option<&Value>,
        now: i64,
    ) -> Result<()> {
        let tx = self.0.transaction()?;
        tx.execute(
            "DELETE FROM mobile_push_registrations WHERE expires_ms<=?1",
            [now],
        )?;
        let before = tx.query_row(
            "SELECT fingerprint,preferences,expires_ms FROM mobile_push_registrations WHERE owner=?1",
            [owner.as_slice()],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, i64>(2)?)),
        ).optional()?;
        if let Some((existing, _, _)) = &before {
            ensure!(
                existing == &fingerprint || prior.is_some_and(|prior| existing == &prior),
                "mobile push registration could not be changed"
            );
        } else {
            let count: i64 = tx.query_row(
                "SELECT count(*) FROM mobile_push_registrations",
                [],
                |row| row.get(0),
            )?;
            ensure!(count < MAX_REGISTRATIONS, "mobile push registry is full");
        }
        // Missing preferences preserve the existing device preference.
        let preferences = preferences
            .map(serde_json::to_string)
            .transpose()?
            .or_else(|| {
                before
                    .as_ref()
                    .and_then(|(_, preferences, _)| preferences.clone())
            });
        if before.as_ref().is_some_and(|(existing, old, expires)| {
            existing == &fingerprint
                && old == &preferences
                && expires.saturating_sub(now) > LEASE_MS / 2
        }) {
            return Ok(());
        }
        tx.execute(
            "INSERT INTO mobile_push_registrations(owner,fingerprint,sealed,preferences,expires_ms)
             VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(owner) DO UPDATE SET fingerprint=excluded.fingerprint,
                sealed=excluded.sealed,preferences=excluded.preferences,expires_ms=excluded.expires_ms",
            params![
                owner.as_slice(),
                fingerprint.as_slice(),
                sealed,
                preferences,
                now.saturating_add(LEASE_MS)
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Offer ciphertext only to a private reader with the separate installation key.
    pub fn mobile_push_ciphertexts(path: &Path, now: i64) -> Result<Vec<PushCiphertext>> {
        let db = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.pragma_update(None, "trusted_schema", false)?;
        let mut statement = db.prepare(
            "SELECT owner,fingerprint,sealed,preferences FROM mobile_push_registrations
             WHERE expires_ms>?1 ORDER BY owner LIMIT ?2",
        )?;
        let rows = statement.query_map(params![now, MAX_REGISTRATIONS], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Vec<u8>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?;
        let mut result = Vec::new();
        for row in rows {
            let (owner, fingerprint, sealed, prefs) = row?;
            ensure!(
                (28..=512).contains(&sealed.len()),
                "Invalid private mobile push registration"
            );
            let invalid = |_| anyhow::anyhow!("Invalid private mobile push registration");
            result.push(PushCiphertext {
                owner: owner.try_into().map_err(invalid)?,
                fingerprint: fingerprint.try_into().map_err(invalid)?,
                sealed,
                preferences: prefs.as_deref().map(serde_json::from_str).transpose()?,
            });
        }
        Ok(result)
    }

    /// A repeated or cross-device unregister is an indistinguishable no-op.
    pub fn unregister_mobile_push(&mut self, owner: [u8; 32], fingerprint: [u8; 32]) -> Result<()> {
        self.0.execute(
            "DELETE FROM mobile_push_registrations WHERE owner=?1 AND fingerprint=?2",
            params![owner.as_slice(), fingerprint.as_slice()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v29_upgrade_backup_restore_and_scoped_registration_lifecycle() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let database = dir.path().join("host.db");
        let backups = dir.path().join("history");
        drop(Store::open(&database)?);
        {
            let old = Connection::open(&database)?;
            old.execute_batch(
                "ALTER TABLE projects DROP COLUMN archived_registration;
                 ALTER TABLE queue DROP COLUMN turn_trigger;
                 DROP TABLE mobile_push_registrations;
                 UPDATE host SET min_reader=29; PRAGMA user_version=29;",
            )?;
        }
        let mut store = Store::open_with_backups(&database, &backups)?;
        let previous = std::fs::read_dir(&backups)?.next().unwrap()?.path();
        let old = Connection::open(previous)?;
        assert!(
            !old.prepare("SELECT 1 FROM pragma_table_info('queue') WHERE name='turn_trigger'")?
                .exists([])?
        );
        assert_eq!(
            old.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
            29
        );
        assert!(
            !old.prepare("SELECT name FROM sqlite_schema WHERE name='mobile_push_registrations'")?
                .exists([])?
        );

        let a = [1; 32];
        let b = [2; 32];
        let c = [3; 32];
        let first = [4; 32];
        let next = [5; 32];
        let foreign = [6; 32];
        let prefs = serde_json::json!({"enabled":false});
        store.register_mobile_push(a, first, None, &[0; 32], Some(&prefs), 10)?;
        store.register_mobile_push(a, first, None, &[0; 32], None, 11)?;
        assert!(
            store
                .register_mobile_push(b, first, None, &[0; 32], None, 12)
                .is_err()
        );
        store.unregister_mobile_push(b, first)?;
        assert!(
            store
                .register_mobile_push(a, next, None, &[0; 32], None, 12)
                .is_err()
        );
        store.register_mobile_push(a, next, Some(first), &[0; 32], None, 12)?;
        store.register_mobile_push(b, foreign, None, &[0; 32], None, 12)?;
        let snapshot = dir.path().join("push-snapshot.db");
        store.backup(&snapshot)?;
        let restored = dir.path().join("restore.db");
        Store::copy_host(&snapshot, &restored)?;
        let mut recovered = Store::open(&restored)?;
        let row: (Vec<u8>, String) = recovered.0.query_row(
            "SELECT fingerprint,preferences FROM mobile_push_registrations WHERE owner=?1",
            [a.as_slice()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(row, (next.to_vec(), prefs.to_string()));
        recovered.unregister_mobile_push(a, first)?;
        assert!(
            recovered
                .register_mobile_push(c, next, None, &[0; 32], None, 13)
                .is_err()
        );
        recovered.unregister_mobile_push(a, next)?;
        recovered.unregister_mobile_push(a, next)?;
        recovered.register_mobile_push(c, next, None, &[0; 32], None, 13)?;
        recovered.register_mobile_push(a, foreign, None, &[0; 32], None, LEASE_MS + 13)?;
        let count: i64 =
            recovered
                .0
                .query_row("SELECT count(*) FROM mobile_push_registrations", [], |r| {
                    r.get(0)
                })?;
        assert_eq!(count, 1);
        Ok(())
    }
}
