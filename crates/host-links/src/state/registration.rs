use super::*;
use crate::metadata::encode as encode_metadata;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

const MAX_DIRECTORY_BYTES: usize = 2 * 1024 * 1024;
const CURRENT_COLUMNS: &str = "id,label,enabled,observation,observed_at,
    CASE WHEN length(CAST(metadata AS BLOB)) <= ?1 THEN metadata END";

/// Private owner management view. A registration ID names one device grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RegistrationSummary {
    pub registration_id: String,
    pub server_id: String,
    pub label: Option<String>,
    pub enabled: bool,
    pub metadata: BTreeMap<String, String>,
    pub reachability: Option<Reachability>,
    pub observed_at: Option<i64>,
}

fn registration_id(server: &str, device: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"pilsner-host-registration-v1\0");
    hash.update((server.len() as u16).to_be_bytes());
    hash.update(server.as_bytes());
    hash.update(device.as_bytes());
    format!("reg_{}", URL_SAFE_NO_PAD.encode(hash.finalize()))
}

fn check_registration_id(id: &str) -> Result<()> {
    ensure!(
        id.len() == 47
            && id.starts_with("reg_")
            && id[4..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
        "invalid registration identifier"
    );
    Ok(())
}

fn summary(
    row: &rusqlite::Row<'_>,
    registration_id: String,
    now: Option<i64>,
) -> Result<RegistrationSummary> {
    let server_id: String = row.get(0)?;
    valid_id(&server_id)?;
    let label: Option<String> = row.get(1)?;
    check_label(label.as_deref())?;
    let enabled: bool = row.get(2)?;
    let at = row.get(4)?;
    let status = row.get(3)?;
    let recent = enabled
        .then(|| now.and_then(|now| Reachability::recent(status, at, now)))
        .flatten();
    Ok(RegistrationSummary {
        registration_id,
        server_id,
        label,
        enabled,
        metadata: decode_metadata(row.get(5)?)?,
        reachability: if enabled {
            recent
        } else {
            Some(Reachability::Disabled)
        },
        observed_at: recent.and(at),
    })
}

fn resolve(db: &Connection, target: &str) -> Result<Option<String>> {
    let mut query = db.prepare("SELECT id,device_id FROM hosts ORDER BY id LIMIT ?1")?;
    let mut rows = query.query([MAX_LABELS + 1])?;
    let mut found = None;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        count += 1;
        ensure!(count <= MAX_LABELS, "host registry limit exceeded");
        let id = row.get_ref(0)?.as_str()?;
        let device = row.get_ref(1)?.as_str()?;
        valid_id(id)?;
        valid_id(device)?;
        if registration_id(id, device) == target {
            ensure!(found.is_none(), "ambiguous registration identifier");
            found = Some(id.to_owned());
        }
    }
    Ok(found)
}

impl Registry {
    /// Read eligible placements without loading relay addresses, secrets or owner metadata.
    pub fn interact_destinations(private_dir: &Path) -> Result<Vec<(String, String, String)>> {
        let Some((db, version)) = read_registry(private_dir)? else {
            return Ok(Vec::new());
        };
        let sql = match version {
            1 => "SELECT id,device_id,NULL FROM hosts WHERE scope='interact' ORDER BY id LIMIT ?1",
            2 | 3 => {
                "SELECT id,device_id,label FROM hosts WHERE scope='interact' ORDER BY id LIMIT ?1"
            }
            _ => {
                "SELECT id,device_id,label FROM hosts WHERE scope='interact' AND enabled=1 ORDER BY id LIMIT ?1"
            }
        };
        let mut query = db.prepare(sql)?;
        let mut rows = query.query([MAX_LABELS + 1])?;
        let mut destinations = Vec::new();
        while let Some(row) = rows.next()? {
            ensure!(
                destinations.len() < MAX_LABELS as usize,
                "host registry limit exceeded"
            );
            let id = row.get_ref(0)?.as_str()?;
            let device = row.get_ref(1)?.as_str()?;
            let label: Option<String> = row.get(2)?;
            valid_id(id)?;
            valid_id(device)?;
            check_label(label.as_deref())?;
            destinations.push((
                id.to_owned(),
                registration_id(id, device),
                label.unwrap_or_else(|| id.to_owned()),
            ));
        }
        Ok(destinations)
    }

    /// Read local owner summaries without creating or migrating the registry.
    pub fn summaries(private_dir: &Path) -> Result<Vec<RegistrationSummary>> {
        let Some((db, version)) = read_registry(private_dir)? else {
            return Ok(Vec::new());
        };
        read_summaries(&db, version)
    }

    /// Validate a proposed label and replacement metadata using the registry's limits.
    pub fn validate_registration_edit(
        label: Option<Option<&str>>,
        metadata: Option<&BTreeMap<String, String>>,
    ) -> Result<()> {
        encode_registration_edit(label, metadata).map(|_| ())
    }
}

fn encode_registration_edit(
    label: Option<Option<&str>>,
    metadata: Option<&BTreeMap<String, String>>,
) -> Result<Option<String>> {
    if let Some(label) = label {
        check_label(label)?;
    }
    metadata.map(encode_metadata).transpose()
}

struct Directory {
    rows: Vec<RegistrationSummary>,
    reserved_bytes: usize,
}

fn check_bytes(bytes: usize, limit: usize) -> Result<()> {
    ensure!(bytes <= limit, "host registry directory exceeds size limit");
    Ok(())
}

fn evidence_bytes(status: Option<Reachability>, at: Option<i64>) -> Result<usize> {
    Ok(serde_json::to_vec(&(status, at))?.len() - b"[null,null]".len())
}

fn reserved_size(item: &RegistrationSummary, actual: usize) -> Result<usize> {
    // Reserve the longest evidence and boolean regardless of current state.
    let evidence = evidence_bytes(item.reachability, item.observed_at)?;
    let allowance = evidence_bytes(Some(Reachability::RecentAttemptFailed), Some(i64::MIN))?;
    Ok(actual - evidence + allowance + usize::from(item.enabled))
}

pub(super) fn read_summaries(db: &Connection, version: u32) -> Result<Vec<RegistrationSummary>> {
    Ok(read_directory(db, version)?.rows)
}

fn read_directory(db: &Connection, version: u32) -> Result<Directory> {
    let columns = match version {
        1 => "id,NULL,1,NULL,NULL,'{}'",
        2 => "id,label,1,observation,observed_at,'{}'",
        3 => {
            "id,label,1,observation,observed_at,
                CASE WHEN length(CAST(metadata AS BLOB)) <= ?1 THEN metadata END"
        }
        _ => CURRENT_COLUMNS,
    };
    let mut query = db.prepare(&format!(
        "SELECT {columns},device_id FROM hosts ORDER BY id LIMIT ?2"
    ))?;
    let mut rows = query.query(params![MAX_METADATA_BYTES as i64, MAX_LABELS + 1])?;
    let now = observation_time().ok();
    let mut directory = Vec::new();
    let mut bytes = 2; // JSON array delimiters.
    let mut mandatory = 2;
    let mut reserved_bytes = 2;
    while let Some(row) = rows.next()? {
        ensure!(
            directory.len() < MAX_LABELS as usize,
            "host registry limit exceeded"
        );
        let server = row.get_ref(0)?.as_str()?;
        let device = row.get_ref(6)?.as_str()?;
        valid_id(server)?;
        valid_id(device)?;
        let item = summary(row, registration_id(server, device), now)?;
        let actual = serde_json::to_vec(&item)?.len();
        let comma = usize::from(!directory.is_empty());
        bytes += actual + comma;
        reserved_bytes += reserved_size(&item, actual)? + comma;
        mandatory += actual + comma;
        if item.enabled {
            mandatory -= evidence_bytes(item.reachability, item.observed_at)?;
        }
        check_bytes(mandatory, MAX_DIRECTORY_BYTES)?;
        directory.push(item);
    }
    // Older rows may use the full budget without reserving room for optional
    // observations. Keep their management fields readable and omit only the
    // evidence needed to fit, without changing any stored state.
    for item in directory.iter_mut().rev() {
        if bytes <= MAX_DIRECTORY_BYTES {
            break;
        }
        if item.enabled {
            bytes -= evidence_bytes(item.reachability, item.observed_at)?;
            item.reachability = None;
            item.observed_at = None;
        }
    }
    Ok(Directory {
        rows: directory,
        reserved_bytes,
    })
}

pub(super) fn directory_budget(db: &Connection) -> Result<usize> {
    Ok(read_directory(db, REGISTRY_VERSION)?.reserved_bytes)
}

pub(super) fn check_directory_change(db: &Connection, before: usize) -> Result<()> {
    check_bytes(directory_budget(db)?, MAX_DIRECTORY_BYTES.max(before))
}

pub(super) fn check_pair_budget(
    db: &Connection,
    server: &str,
    label: Option<&str>,
    metadata: Option<&str>,
) -> Result<()> {
    let Directory {
        rows,
        reserved_bytes: before,
    } = read_directory(db, REGISTRY_VERSION)?;
    let (old, added) = if let Some(mut item) = rows.iter().find(|r| r.server_id == server).cloned()
    {
        let old = reserved_size(&item, serde_json::to_vec(&item)?.len())?;
        if let Some(label) = label {
            item.label = Some(label.to_owned());
        }
        // Registration IDs have the same encoded size for all device grants.
        (old, reserved_size(&item, serde_json::to_vec(&item)?.len())?)
    } else {
        let item = RegistrationSummary {
            registration_id: registration_id(server, ""),
            server_id: server.to_owned(),
            label: label.map(str::to_owned),
            metadata: decode_metadata(Some(metadata.unwrap_or("{}").to_owned()))?,
            enabled: true,
            reachability: None,
            observed_at: None,
        };
        (
            0,
            reserved_size(&item, serde_json::to_vec(&item)?.len())? + usize::from(!rows.is_empty()),
        )
    };
    check_bytes(before - old + added, MAX_DIRECTORY_BYTES.max(before))
}

impl Registry {
    /// Add only, never replace. Recheck local authority before dialing and at commit.
    pub async fn add_reviewed(
        &self,
        review: PairingReview,
        device_name: &str,
        label: Option<&str>,
        check: impl Fn(&str) -> Result<()>,
    ) -> Result<RegistrationSummary> {
        let saved = self
            .register(&review.0, device_name, label, Some("{}"), check)
            .await?;
        Ok(RegistrationSummary {
            registration_id: registration_id(&saved.id, &saved.device_id),
            server_id: saved.id,
            label: saved.label,
            metadata: BTreeMap::new(),
            enabled: true,
            reachability: None,
            observed_at: None,
        })
    }

    /// Connect using the enabled credentials of one exact local device grant.
    pub async fn connect_registration(&self, registration_id: &str) -> Result<LinkClient> {
        check_registration_id(registration_id)?;
        let saved = {
            let mut db = lock(&self.db)?;
            // A separate registry handle may replace the server's row.
            // Resolve and load credentials in the same SQLite snapshot.
            let tx = db.transaction()?;
            let id = resolve(&tx, registration_id)?.context("unknown host registration")?;
            let saved = load_enabled_host(&tx, &id)?;
            tx.commit()?;
            saved
        };
        self.connect_saved(saved).await
    }

    /// Edit a particular grant. Authorization runs inside the transaction at
    /// commit time; callbacks must not reenter this registry.
    pub fn edit_registration(
        &self,
        registration_id: &str,
        label: Option<Option<&str>>,
        metadata: Option<BTreeMap<String, String>>,
        enabled: Option<bool>,
        check: impl FnOnce(&str) -> Result<()>,
    ) -> Result<Option<RegistrationSummary>> {
        check_registration_id(registration_id)?;
        let metadata = encode_registration_edit(label, metadata.as_ref())?;
        let mut db = lock(&self.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(id) = resolve(&tx, registration_id)? else {
            return Ok(None);
        };
        if label.is_some() || metadata.is_some() || enabled.is_some() {
            let before = directory_budget(&tx)?;
            tx.execute(
                "UPDATE hosts SET label=CASE WHEN ?1 THEN ?2 ELSE label END,
                    metadata=coalesce(?3,metadata),enabled=coalesce(?4,enabled),
                    observation=CASE WHEN enabled!=?4 THEN NULL ELSE observation END,
                    observed_at=CASE WHEN enabled!=?4 THEN NULL ELSE observed_at END WHERE id=?5",
                params![label.is_some(), label.flatten(), metadata, enabled, id],
            )?;
            check_directory_change(&tx, before)?;
        }
        let item = read_summaries(&tx, REGISTRY_VERSION)?
            .into_iter()
            .find(|item| item.server_id == id)
            .context("registration disappeared")?;
        check(&id)?;
        tx.commit()?;
        Ok(Some(item))
    }

    /// Remove the exact local device grant without contacting the paired host.
    pub fn forget_registration(
        &self,
        registration_id: &str,
        check: impl FnOnce(&str) -> Result<()>,
    ) -> Result<bool> {
        check_registration_id(registration_id)?;
        let mut db = lock(&self.db)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(id) = resolve(&tx, registration_id)? else {
            return Ok(false);
        };
        tx.execute("DELETE FROM hosts WHERE id=?1", [&id])?;
        check(&id)?;
        tx.commit()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insert(db: &Connection, host: &str, device: &str) {
        db.execute(
            "INSERT INTO hosts(id,relay,key,device_id,scope,secret)
             VALUES(?1,'not a relay endpoint',zeroblob(32),?2,'not a scope','unpublished secret')",
            params![host, device],
        )
        .unwrap();
    }

    #[test]
    fn placement_directory_only_includes_enabled_interact_registrations() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("registry");
        assert!(Registry::interact_destinations(&dir)?.is_empty() && !dir.exists());
        let registry = Registry::open(&dir)?;
        let db = lock(&registry.db)?;
        for id in ["allowed", "disabled", "read_only"] {
            insert(&db, id, "private_device");
        }
        db.execute_batch(
            "UPDATE hosts SET scope='interact' WHERE id!='read_only';
            UPDATE hosts SET enabled=0 WHERE id='disabled';
            UPDATE hosts SET scope='observe' WHERE id='read_only';",
        )?;
        let allowed = registration_id("allowed", "private_device");
        assert_eq!(
            Registry::interact_destinations(&dir)?,
            vec![("allowed".into(), allowed.clone(), "allowed".into())]
        );
        db.execute_batch(
            "UPDATE hosts SET label='New name', device_id='replacement' WHERE id='allowed';",
        )?;
        let current = Registry::interact_destinations(&dir)?;
        assert_eq!(current[0].2, "New name");
        assert_ne!(current[0].1, allowed);
        Ok(())
    }

    #[test]
    fn legacy_summary_is_read_only_and_contains_only_management_fields() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("registry");
        assert!(Registry::summaries(&dir).unwrap().is_empty());
        assert!(!dir.exists());
        let db = database(&dir, "registry.db").unwrap();
        db.execute_batch(
            "CREATE TABLE hosts(id TEXT PRIMARY KEY,relay TEXT,key BLOB,device_id TEXT,scope TEXT,secret TEXT);
             PRAGMA user_version=1;",
        )
        .unwrap();
        insert(&db, "srv_fixture", "dev_raw_id");
        let file = dir.join("registry.db");
        let before = fs::read(&file).unwrap();
        let entries = Registry::summaries(&dir).unwrap();
        assert_eq!(entries.len(), 1);
        let item = &entries[0];
        assert_eq!(item.server_id, "srv_fixture");
        assert!(item.enabled);
        assert!(item.label.is_none() && item.metadata.is_empty());
        assert!(item.reachability.is_none() && item.observed_at.is_none());
        let value = serde_json::to_value(item).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 7);
        assert!(
            [
                "dev_raw_id",
                "not a relay",
                "not a scope",
                "unpublished secret"
            ]
            .into_iter()
            .all(|private| !value.to_string().contains(private))
        );
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            1
        );
        drop(db);
        let registry = Registry::open(&dir).unwrap();
        assert_eq!(
            registry
                .edit_registration(&item.registration_id, None, None, None, |_| Ok(()))
                .unwrap(),
            Some(item.clone())
        );
    }

    #[test]
    fn owner_mutations_resolve_the_grant_and_roll_back_denied_edits() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("registry");
        let registry = Registry::open(&dir).unwrap();
        let db = database(&dir, "registry.db").unwrap();
        insert(&db, "srv_fixture", "dev_original");
        let at = observation_time().unwrap();
        db.execute(
            r#"UPDATE hosts SET label='Original',metadata='{"obsolete":"discard"}',
                 observation=1,observed_at=?1 WHERE id='srv_fixture'"#,
            [at],
        )
        .unwrap();
        let saved = || Registry::summaries(&dir).unwrap().remove(0);
        let initial = saved();
        assert_eq!(initial.observed_at, Some(at));
        assert_eq!(initial.reachability, Some(Reachability::RecentlyReachable));
        let original_id = initial.registration_id.as_str();
        let reject = |server: &str| {
            assert_eq!(server, "srv_fixture");
            anyhow::bail!("fixture policy denied")
        };
        let file = dir.join("registry.db");
        let before = fs::read(&file).unwrap();
        assert!(
            registry
                .edit_registration(
                    original_id,
                    Some(None),
                    Some(BTreeMap::new()),
                    Some(false),
                    reject
                )
                .is_err()
        );
        assert!(registry.forget_registration(original_id, reject).is_err());
        assert_eq!(saved(), initial);
        assert_eq!(fs::read(&file).unwrap(), before);

        let metadata = BTreeMap::from([("region".into(), "fixture".into())]);
        let disabled = registry
            .edit_registration(
                original_id,
                Some(Some("Renamed")),
                Some(metadata.clone()),
                Some(false),
                |id| {
                    assert_eq!(id, "srv_fixture");
                    Ok(())
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(disabled.label.as_deref(), Some("Renamed"));
        assert_eq!(disabled.metadata, metadata);
        assert_eq!(disabled.reachability, Some(Reachability::Disabled));
        assert!(disabled.observed_at.is_none());
        let enabled = registry
            .edit_registration(original_id, None, None, Some(true), |_| Ok(()))
            .unwrap()
            .unwrap();
        assert!(enabled.enabled && enabled.reachability.is_none() && enabled.observed_at.is_none());
        assert_eq!(enabled, saved());
        assert!(
            db.query_row(
                "SELECT observation IS NULL AND observed_at IS NULL AND
             secret='unpublished secret' AND key=zeroblob(32) FROM hosts",
                [],
                |row| row.get::<_, bool>(0)
            )
            .unwrap()
        );

        // This is the same identity replacement performed by re-pair.
        db.execute("UPDATE hosts SET device_id='dev_replacement'", [])
            .unwrap();
        let replacement = saved();
        assert_ne!(replacement.registration_id, original_id);
        let replaced_bytes = fs::read(&file).unwrap();
        assert!(
            registry
                .edit_registration(original_id, Some(None), None, Some(false), |_| panic!(
                    "stale ID authorized"
                ))
                .unwrap()
                .is_none()
        );
        assert!(
            !registry
                .forget_registration(original_id, |_| panic!("stale ID authorized"))
                .unwrap()
        );
        assert!(
            registry
                .forget_registration(&replacement.registration_id, reject)
                .is_err()
        );
        assert_eq!(fs::read(&file).unwrap(), replaced_bytes);
        assert!(
            registry
                .forget_registration(&replacement.registration_id, |_| Ok(()))
                .unwrap()
        );
        assert!(Registry::summaries(&dir).unwrap().is_empty());
    }

    #[test]
    fn edit_at_directory_budget_is_atomic() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("registry");
        let registry = Registry::open(&dir).unwrap();
        let db = database(&dir, "registry.db").unwrap();
        let full: BTreeMap<_, _> = (0..15).map(|i| (i.to_string(), "x".repeat(4096))).collect();
        let metadata = encode_metadata(&full).unwrap();
        let tx = db.unchecked_transaction().unwrap();
        for n in 0..34 {
            let host = format!("srv_{n:02}");
            insert(&tx, &host, "dev_fixture");
            if n < 33 {
                tx.execute(
                    "UPDATE hosts SET metadata=?1 WHERE id=?2",
                    params![metadata, host],
                )
                .unwrap();
            }
        }
        tx.commit().unwrap();
        let rows = Registry::summaries(&dir).unwrap();
        let target = rows.last().unwrap();
        let id = &target.registration_id;
        let room = MAX_DIRECTORY_BYTES - directory_budget(&db).unwrap();
        let mut fits = BTreeMap::new();
        for (key, value) in full {
            fits.insert(key.clone(), String::new());
            let used = encode_metadata(&fits).unwrap().len() - 2;
            let length = (room - used).min(value.len());
            fits.insert(key, value[..length].to_owned());
            if used + length == room {
                break;
            }
        }
        assert_eq!(encode_metadata(&fits).unwrap().len() - 2, room);
        registry
            .edit_registration(id, None, Some(fits.clone()), None, |_| Ok(()))
            .unwrap();
        let at_limit = Registry::summaries(&dir).unwrap();
        assert_eq!(directory_budget(&db).unwrap(), MAX_DIRECTORY_BYTES);
        let key = fits.last_key_value().unwrap().0.clone();
        fits.get_mut(&key).unwrap().push('x');
        Registry::validate_registration_edit(None, Some(&fits)).unwrap();
        let file = dir.join("registry.db");
        let before = fs::read(&file).unwrap();
        assert!(
            registry
                .edit_registration(id, None, Some(fits), None, |_| panic!(
                    "over-budget edit reached commit authorization"
                ))
                .unwrap_err()
                .to_string()
                .contains("directory exceeds size limit")
        );
        assert_eq!(fs::read(file).unwrap(), before);
        assert_eq!(Registry::summaries(&dir).unwrap(), at_limit);
        assert!(
            registry
                .set_label(&target.server_id, Some("too large"))
                .is_err()
        );
        assert!(
            registry
                .update(
                    &target.server_id,
                    Some(Some("too large")),
                    MetadataPatch::default(),
                )
                .is_err()
        );
        assert_eq!(Registry::summaries(&dir).unwrap(), at_limit);

        let at = observation_time().unwrap();
        for row in &at_limit {
            Observation {
                db: registry.db.clone(),
                id: row.server_id.clone(),
                device_id: "dev_fixture".into(),
            }
            .record_at(Reachability::RecentAttemptFailed, at)
            .unwrap();
        }
        let observed = Registry::summaries(&dir).unwrap();
        assert_eq!(
            observed
                .iter()
                .filter(|item| item.observed_at == Some(at))
                .count(),
            observed.len()
        );
        assert!(serde_json::to_vec(&observed).unwrap().len() <= MAX_DIRECTORY_BYTES);

        // Simulate a boundary-near directory admitted by an older writer.
        let row = at_limit.last().unwrap();
        let spare = MAX_DIRECTORY_BYTES - serde_json::to_vec(&at_limit).unwrap().len();
        let mut metadata = row.metadata.clone();
        metadata.insert("legacy".into(), "a".repeat(spare - 12));
        db.execute(
            "UPDATE hosts SET metadata=?1,observation=NULL,observed_at=NULL WHERE id=?2",
            params![encode_metadata(&metadata).unwrap(), row.server_id],
        )
        .unwrap();
        let legacy = Registry::summaries(&dir).unwrap();
        assert_eq!(legacy.last().unwrap().metadata, metadata);
        assert!(legacy.iter().any(|item| item.observed_at.is_none()));
        assert!(serde_json::to_vec(&legacy).unwrap().len() <= MAX_DIRECTORY_BYTES);
        assert!(Registry::validate_registration_edit(Some(Some(" ")), None).is_err());
        assert!(
            Registry::validate_registration_edit(
                None,
                Some(&BTreeMap::from([("bad=key".into(), "x".into())]))
            )
            .is_err()
        );
    }
}
