use super::Store;
use anyhow::{Context, Result};
use ed25519_dalek::{Signature, VerifyingKey};
use pilsner_domain::capability_package::{
    CapabilityPackageLock, CapabilityPackageLockEntry, CapabilityPackageManifest,
    CapabilityPackageSigner, PackageScope, PackageTrust, valid_signer_id,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::cmp::Ordering;

/// Verify a signed package before it is enabled. The signer key is supplied by
/// the trusted catalog/organization policy; it is never accepted from the
/// package manifest itself.
pub fn verify_capability_package_signature(
    package: &CapabilityPackageManifest,
    public_key: &[u8; 32],
) -> Result<()> {
    package.validate()?;
    anyhow::ensure!(
        package.trust == pilsner_domain::capability_package::PackageTrust::Signed,
        "package is not signed"
    );
    let encoded = package
        .signature
        .as_deref()
        .context("signed package has no signature")?;
    let mut signature_bytes = [0_u8; 64];
    base16ct::lower::decode(encoded.as_bytes(), &mut signature_bytes)
        .map_err(|_| anyhow::anyhow!("invalid package signature encoding"))?;
    let signature = Signature::from_bytes(&signature_bytes);
    let key = VerifyingKey::from_bytes(public_key).context("invalid package signer key")?;
    key.verify_strict(&package.signing_payload()?, &signature)
        .context("capability package signature did not verify")
}

impl Store {
    pub fn paired_workspace_package_inventory(
        &self,
        workspace: &str,
    ) -> Result<(
        Vec<pilsner_domain::capability_package::WorkspacePackageInventoryEntry>,
        bool,
    )> {
        use pilsner_domain::capability_package::WorkspacePackageInventoryEntry;
        const LIMIT: usize = 64;
        // The index orders the bounded workspace window before projecting exact pins.
        let mut stmt = self.0.prepare_cached(
            "WITH recent AS MATERIALIZED (
                SELECT rowid AS package_row FROM capability_packages INDEXED BY capability_packages_workspace
                WHERE workspace_id=?1 ORDER BY enabled, id, rowid LIMIT 65
             )
             SELECT p.id, p.version, p.enabled, EXISTS (
                SELECT 1 FROM capability_package_locks l
                JOIN capability_package_lock_heads h ON h.workspace_id=l.workspace_id AND h.revision=l.lock_revision
                WHERE l.workspace_id=?1 AND l.package_workspace_id=?1 AND l.package_scope='workspace'
                    AND l.package_id=p.id AND l.version=p.version AND l.digest=p.digest
             )
             FROM recent r JOIN capability_packages p ON p.rowid=r.package_row
             WHERE p.scope='workspace' AND length(CAST(p.id AS BLOB)) BETWEEN 3 AND 128
               AND length(CAST(p.version AS BLOB)) BETWEEN 1 AND 64
             ORDER BY p.enabled, p.id, p.rowid",
        )?;
        let mut rows = stmt
            .query_map([workspace], |row| {
                Ok(WorkspacePackageInventoryEntry {
                    id: row.get(0)?,
                    version: row.get(1)?,
                    enabled: row.get(2)?,
                    pinned: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let has_more = rows.len() > LIMIT;
        rows.truncate(LIMIT);
        Ok((rows, has_more))
    }

    pub fn capability_package_signers(
        &self,
        workspace_id: Option<&str>,
    ) -> Result<Vec<CapabilityPackageSigner>> {
        let mut stmt = self.0.prepare(
            "SELECT signer,public_key FROM capability_package_signers WHERE workspace_id IS ?1 ORDER BY signer",
        )?;
        let rows = stmt.query_map([workspace_id], |row| {
            Ok(CapabilityPackageSigner {
                signer: row.get(0)?,
                public_key: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn trust_capability_package_signer(
        &mut self,
        workspace_id: Option<&str>,
        signer: &str,
        public_key: &str,
    ) -> Result<()> {
        anyhow::ensure!(valid_signer_id(signer), "invalid package signer ID");
        parse_signer_key(public_key)?;
        let tx = self.0.transaction()?;
        if let Some(existing) = signer_key(&tx, workspace_id, signer)? {
            anyhow::ensure!(
                existing == public_key,
                "revoke the existing signer key before replacing it"
            );
        } else {
            let count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM capability_package_signers WHERE workspace_id IS ?1",
                [workspace_id],
                |row| row.get(0),
            )?;
            anyhow::ensure!(
                count < 128,
                "too many capability package signers in this scope"
            );
            tx.execute(
                "INSERT INTO capability_package_signers(signer, workspace_id, public_key) VALUES(?1,?2,?3)",
                params![signer, workspace_id, public_key],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn revoke_capability_package_signer(
        &mut self,
        workspace_id: Option<&str>,
        signer: &str,
        public_key: &str,
    ) -> Result<()> {
        anyhow::ensure!(valid_signer_id(signer), "invalid package signer ID");
        parse_signer_key(public_key)?;
        let tx = self.0.transaction()?;
        let removed = tx.execute(
            "DELETE FROM capability_package_signers WHERE signer=?1 AND workspace_id IS ?2 AND public_key=?3",
            params![signer, workspace_id, public_key],
        )?;
        anyhow::ensure!(
            removed == 1,
            "trusted signer key has changed or already been revoked"
        );
        tx.execute(
            "UPDATE capability_packages SET enabled=0 WHERE trust='signed' AND signer=?1 AND workspace_id IS ?2",
            params![signer, workspace_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn capability_package_signature_verified(
        &self,
        package: &CapabilityPackageManifest,
    ) -> Result<bool> {
        signature_verified(&self.0, package)
    }

    pub fn install_capability_package(
        &mut self,
        package: &CapabilityPackageManifest,
    ) -> Result<CapabilityPackageManifest> {
        let tx = self.0.transaction()?;
        install(&tx, package)?;
        tx.commit()?;
        Ok(package.clone())
    }
    pub fn list_capability_packages(
        &self,
        enabled_only: bool,
    ) -> Result<Vec<CapabilityPackageManifest>> {
        let mut stmt = self.0.prepare("SELECT id,version,description,trust,scope,capabilities_json,digest,enabled,installed_at,workspace_id,signature,signer FROM capability_packages WHERE (?1=0 OR enabled=1) ORDER BY id,version")?;
        let rows = stmt.query_map([enabled_only], package_row)?;
        let packages = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        if !enabled_only {
            return Ok(packages);
        }
        let mut enabled = Vec::with_capacity(packages.len());
        for package in packages {
            if package.trust == PackageTrust::Explicit || signature_verified(&self.0, &package)? {
                enabled.push(package);
            }
        }
        Ok(enabled)
    }

    pub fn list_capability_packages_for_workspace(
        &self,
        enabled_only: bool,
        workspace_id: &str,
    ) -> Result<Vec<CapabilityPackageManifest>> {
        Ok(self
            .list_capability_packages(enabled_only)?
            .into_iter()
            .filter(|package| {
                package.scope == PackageScope::Organization
                    || package.workspace_id.as_deref() == Some(workspace_id)
            })
            .collect())
    }
    pub fn set_capability_package_enabled(
        &mut self,
        id: &str,
        version: &str,
        workspace_id: Option<&str>,
        enabled: bool,
    ) -> Result<CapabilityPackageManifest> {
        let tx = self.0.transaction()?;
        let mut package = find_package(&tx, id, version, workspace_id)?
            .context("capability package not found")?;
        if enabled {
            require_trusted_manifest(&tx, &package)?;
        }
        tx.execute(
            "UPDATE capability_packages SET enabled=?1 WHERE id=?2 AND version=?3 AND scope=?4 AND workspace_id IS ?5",
            params![enabled, id, version, scope_name(workspace_id), workspace_id],
        )?;
        tx.commit()?;
        package.enabled = enabled;
        Ok(package)
    }

    /// Resolve a package set deterministically. Workspace-scoped packages take
    /// precedence over organization packages; versions are ordered descending
    /// so a lock can pin the selected result before execution begins.
    pub fn resolve_capability_packages(
        &self,
        workspace_id: &str,
        package_ids: &[String],
    ) -> Result<Vec<CapabilityPackageManifest>> {
        let all = self.list_capability_packages(true)?;
        let mut resolved = Vec::with_capacity(package_ids.len());
        for id in package_ids {
            let mut candidates: Vec<_> = all
                .iter()
                .filter(|package| {
                    package.id == *id
                        && match package.scope {
                            PackageScope::Organization => true,
                            PackageScope::Workspace => {
                                package.workspace_id.as_deref() == Some(workspace_id)
                            }
                        }
                })
                .cloned()
                .collect();
            candidates.sort_by(|a, b| {
                let scope_order = |package: &CapabilityPackageManifest| {
                    if package.scope == PackageScope::Workspace
                        && package.workspace_id.as_deref() == Some(workspace_id)
                    {
                        0
                    } else {
                        1
                    }
                };
                scope_order(a)
                    .cmp(&scope_order(b))
                    .then_with(|| compare_versions(&b.version, &a.version))
            });
            resolved.push(
                candidates
                    .into_iter()
                    .next()
                    .with_context(|| format!("no enabled capability package named {id}"))?,
            );
        }
        Ok(resolved)
    }

    /// Persist the exact package resolution used by a workspace. Replacing a
    /// lock requires the caller to acknowledge the current revision, preventing
    /// two GUI sessions from silently racing a package update.
    pub fn write_capability_package_lock(
        &mut self,
        lock: &CapabilityPackageLock,
        expected_revision: Option<i64>,
    ) -> Result<CapabilityPackageLock> {
        let tx = self.0.transaction()?;
        write_lock(&tx, lock, expected_revision)?;
        tx.commit()?;
        Ok(lock.clone())
    }

    pub fn install_and_lock_capability_package(
        &mut self,
        package: &CapabilityPackageManifest,
        lock: &CapabilityPackageLock,
        expected_revision: Option<i64>,
    ) -> Result<()> {
        anyhow::ensure!(
            package.scope == PackageScope::Workspace
                && package.workspace_id.as_deref() == Some(lock.workspace_id.as_str())
                && lock.packages.iter().any(|entry| {
                    entry.package_id == package.id
                        && entry.version == package.version
                        && entry.scope == package.scope
                        && entry.workspace_id == package.workspace_id
                        && entry.digest == package.digest
                }),
            "installed package must match its workspace lock entry"
        );
        let tx = self.0.transaction()?;
        install(&tx, package)?;
        tx.execute(
            "UPDATE capability_packages SET enabled=0
             WHERE scope='workspace' AND workspace_id=?1 AND id=?2 AND version<>?3",
            params![lock.workspace_id, package.id, package.version],
        )?;
        write_lock(&tx, lock, expected_revision)?;
        tx.commit()?;
        Ok(())
    }

    pub fn capability_package_lock(
        &self,
        workspace_id: &str,
    ) -> Result<Option<CapabilityPackageLock>> {
        let head: Option<(i64, String)> = self.0.query_row(
            "SELECT revision,locked_at FROM capability_package_lock_heads WHERE workspace_id=?1",
            [workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        let Some((revision, locked_at)) = head else {
            return Ok(None);
        };
        let mut statement = self.0.prepare(
            "SELECT package_id,version,package_scope,package_workspace_id,digest,source FROM capability_package_locks WHERE workspace_id=?1 ORDER BY package_id",
        )?;
        let mut rows = statement.query([workspace_id])?;
        let mut packages = Vec::new();
        while let Some(row) = rows.next()? {
            packages.push(CapabilityPackageLockEntry {
                package_id: row.get(0)?,
                version: row.get(1)?,
                scope: serde_json::from_value(serde_json::Value::String(row.get(2)?))
                    .map_err(|_| rusqlite::Error::InvalidQuery)?,
                workspace_id: row.get(3)?,
                digest: row.get(4)?,
                source: row.get(5)?,
            });
        }
        Ok(Some(CapabilityPackageLock {
            workspace_id: workspace_id.to_owned(),
            revision,
            locked_at,
            packages,
        }))
    }

    /// Enable a previously locked version and disable other versions in the
    /// same scope atomically. This is the rollback operation used by the GUI.
    pub fn rollback_capability_package(
        &mut self,
        id: &str,
        version: &str,
        workspace_id: Option<&str>,
    ) -> Result<CapabilityPackageManifest> {
        let tx = self.0.transaction()?;
        let mut target = find_package(&tx, id, version, workspace_id)?
            .context("capability package version not found")?;
        require_trusted_manifest(&tx, &target)?;
        if workspace_id.is_some() {
            tx.execute(
                "UPDATE capability_packages SET enabled=0 WHERE id=?1 AND workspace_id=?2",
                params![id, workspace_id],
            )?;
        } else {
            tx.execute(
                "UPDATE capability_packages SET enabled=0 WHERE id=?1 AND scope='organization' AND workspace_id IS NULL",
                [id],
            )?;
        }
        let replacement: String = tx.query_row(
            "UPDATE capability_packages SET enabled=1
             WHERE id=?1 AND version=?2 AND scope=?3 AND workspace_id IS ?4 RETURNING digest",
            params![id, version, scope_name(workspace_id), workspace_id],
            |row| row.get(0),
        )?;
        // A workspace rollback also changes its exact pin. Do not touch a
        // different workspace or an organization pin with the same name.
        if let Some(workspace) = workspace_id {
            let changed = tx.execute(
                "UPDATE capability_package_locks SET version=?1,digest=?2
                 WHERE workspace_id=?3 AND package_id=?4 AND package_scope='workspace'
                   AND package_workspace_id=?3 AND (version<>?1 OR digest<>?2)",
                params![version, replacement, workspace, id],
            )?;
            if changed > 0 {
                let (revision, timestamp): (i64, String) = tx.query_row(
                    "UPDATE capability_package_lock_heads SET revision=revision+1,
                     locked_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                     WHERE workspace_id=?1 AND revision<9007199254740991 RETURNING revision,locked_at",
                    [workspace],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                ).context("package lock head missing or exhausted")?;
                tx.execute(
                    "UPDATE capability_package_locks SET lock_revision=?1,locked_at=?2 WHERE workspace_id=?3",
                    params![revision, timestamp, workspace],
                )?;
            }
        }
        tx.commit()?;
        target.enabled = true;
        Ok(target)
    }
}

fn compare_versions(left: &str, right: &str) -> Ordering {
    // Resolve ordinary SemVer without pulling a parser into the daemon. Build
    // metadata is ignored, numeric core components sort before prereleases,
    // and a stable release sorts after its prereleases.
    let parse = |value: &str| {
        let value = value.strip_prefix('v').unwrap_or(value);
        let value = value.split('+').next().unwrap_or(value);
        let mut parts = value.splitn(2, '-');
        let mut core = parts
            .next()
            .unwrap_or("")
            .split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>();
        while core.len() > 1 && core.last() == Some(&0) {
            core.pop();
        }
        let pre = parts
            .next()
            .map(|p| p.split('.').map(str::to_owned).collect::<Vec<_>>());
        (core, pre)
    };
    let (left_core, left_pre) = parse(left);
    let (right_core, right_pre) = parse(right);
    left_core
        .cmp(&right_core)
        .then_with(|| match (left_pre, right_pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(a), Some(b)) => a
                .iter()
                .zip(b.iter())
                .find_map(|(a, b)| {
                    let an = a.parse::<u64>();
                    let bn = b.parse::<u64>();
                    Some(match (an, bn) {
                        (Ok(a), Ok(b)) => a.cmp(&b),
                        (Ok(_), Err(_)) => Ordering::Less,
                        (Err(_), Ok(_)) => Ordering::Greater,
                        (Err(_), Err(_)) => a.cmp(b),
                    })
                    .filter(|ordering| *ordering != Ordering::Equal)
                })
                .unwrap_or_else(|| a.len().cmp(&b.len())),
        })
}

fn package_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CapabilityPackageManifest> {
    let trust: String = row.get(3)?;
    let scope: String = row.get(4)?;
    Ok(CapabilityPackageManifest {
        id: row.get(0)?,
        version: row.get(1)?,
        description: row.get(2)?,
        trust: serde_json::from_value(serde_json::Value::String(trust))
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        scope: serde_json::from_value(serde_json::Value::String(scope))
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        workspace_id: row.get(9)?,
        capabilities: serde_json::from_str(&row.get::<_, String>(5)?)
            .map_err(|_| rusqlite::Error::InvalidQuery)?,
        digest: row.get(6)?,
        enabled: row.get(7)?,
        installed_at: row.get(8)?,
        signature: row.get(10)?,
        signer: row.get(11)?,
    })
}

fn scope_name(workspace_id: Option<&str>) -> &'static str {
    if workspace_id.is_some() {
        "workspace"
    } else {
        "organization"
    }
}

fn find_package(
    db: &Connection,
    id: &str,
    version: &str,
    workspace_id: Option<&str>,
) -> Result<Option<CapabilityPackageManifest>> {
    Ok(db.query_row(
        "SELECT id,version,description,trust,scope,capabilities_json,digest,enabled,installed_at,workspace_id,signature,signer
         FROM capability_packages WHERE id=?1 AND version=?2 AND scope=?3 AND workspace_id IS ?4",
        params![id, version, scope_name(workspace_id), workspace_id],
        package_row,
    ).optional()?)
}

fn signer_key(db: &Connection, workspace_id: Option<&str>, signer: &str) -> Result<Option<String>> {
    Ok(db.query_row(
        "SELECT public_key FROM capability_package_signers WHERE signer=?1 AND workspace_id IS ?2",
        params![signer, workspace_id],
        |row| row.get(0),
    ).optional()?)
}

fn parse_signer_key(public_key: &str) -> Result<[u8; 32]> {
    let mut bytes = [0; 32];
    anyhow::ensure!(
        public_key.len() == 64,
        "public key must be 64 lowercase hex characters"
    );
    base16ct::lower::decode(public_key.as_bytes(), &mut bytes)
        .map_err(|_| anyhow::anyhow!("public key must be 64 lowercase hex characters"))?;
    let key = VerifyingKey::from_bytes(&bytes).context("invalid Ed25519 public key")?;
    anyhow::ensure!(!key.is_weak(), "invalid Ed25519 public key");
    Ok(bytes)
}

fn signature_verified(db: &Connection, package: &CapabilityPackageManifest) -> Result<bool> {
    if package.trust != PackageTrust::Signed || package.validate().is_err() {
        return Ok(false);
    }
    let Some(signer) = package.signer.as_deref() else {
        return Ok(false);
    };
    let Some(key) = signer_key(db, package.workspace_id.as_deref(), signer)? else {
        return Ok(false);
    };
    Ok(parse_signer_key(&key)
        .is_ok_and(|key| verify_capability_package_signature(package, &key).is_ok()))
}

fn require_trusted_manifest(db: &Connection, package: &CapabilityPackageManifest) -> Result<()> {
    package.validate()?;
    if package.trust == PackageTrust::Signed {
        let signer = package
            .signer
            .as_deref()
            .context("signed package has no signer")?;
        let key = signer_key(db, package.workspace_id.as_deref(), signer)?
            .context("package signer is not trusted in this scope")?;
        verify_capability_package_signature(package, &parse_signer_key(&key)?)?;
    }
    Ok(())
}

fn install(db: &Connection, package: &CapabilityPackageManifest) -> Result<()> {
    require_trusted_manifest(db, package)?;
    if let Some(existing) = find_package(
        db,
        &package.id,
        &package.version,
        package.workspace_id.as_deref(),
    )? {
        anyhow::ensure!(
            existing.trust == package.trust,
            "cannot change a package version's trust type"
        );
        if existing.trust == PackageTrust::Signed {
            anyhow::ensure!(
                existing.signing_payload()? == package.signing_payload()?,
                "publish a new version to change a signed manifest"
            );
        }
    }
    let package_key = serde_json::to_string(&(
        &package.id,
        &package.version,
        &package.scope,
        &package.workspace_id,
    ))?;
    db.execute("INSERT INTO capability_packages(package_key,id,version,description,trust,scope,capabilities_json,digest,enabled,installed_at,workspace_id,signature,signer) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13) ON CONFLICT DO UPDATE SET description=excluded.description,trust=excluded.trust,scope=excluded.scope,capabilities_json=excluded.capabilities_json,digest=excluded.digest,enabled=excluded.enabled,workspace_id=excluded.workspace_id,signature=excluded.signature,signer=excluded.signer", params![package_key, package.id, package.version, package.description, serde_json::to_string(&package.trust)?.trim_matches('"'), serde_json::to_string(&package.scope)?.trim_matches('"'), serde_json::to_string(&package.capabilities)?, package.digest, package.enabled, package.installed_at, package.workspace_id, package.signature, package.signer])?;
    Ok(())
}

fn write_lock(
    tx: &Transaction<'_>,
    lock: &CapabilityPackageLock,
    expected_revision: Option<i64>,
) -> Result<()> {
    lock.validate()?;
    let current: Option<i64> = tx
        .query_row(
            "SELECT revision FROM capability_package_lock_heads WHERE workspace_id=?1",
            [lock.workspace_id.as_str()],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(expected) = expected_revision {
        anyhow::ensure!(
            current == Some(expected),
            "capability package lock revision conflict"
        );
    } else {
        anyhow::ensure!(current.is_none(), "capability package lock already exists");
    }
    if let Some(current) = current {
        anyhow::ensure!(
            lock.revision > current,
            "capability package lock revision must increase"
        );
    }
    for package in &lock.packages {
        let installed = find_package(
            tx,
            &package.package_id,
            &package.version,
            package.workspace_id.as_deref(),
        )?
        .with_context(|| {
            format!(
                "package {}@{} is not installed for workspace",
                package.package_id, package.version
            )
        })?;
        anyhow::ensure!(
            installed.enabled,
            "cannot lock a disabled capability package"
        );
        require_trusted_manifest(tx, &installed)?;
        anyhow::ensure!(
            installed.digest == package.digest,
            "locked package digest does not match installed package"
        );
    }
    tx.execute(
        "DELETE FROM capability_package_locks WHERE workspace_id=?1",
        [lock.workspace_id.as_str()],
    )?;
    tx.execute(
            "INSERT INTO capability_package_lock_heads(workspace_id,revision,locked_at) VALUES(?1,?2,?3) ON CONFLICT(workspace_id) DO UPDATE SET revision=excluded.revision,locked_at=excluded.locked_at",
            params![lock.workspace_id, lock.revision, lock.locked_at],
        )?;
    for package in &lock.packages {
        tx.execute(
                "INSERT INTO capability_package_locks(workspace_id,package_id,version,package_scope,package_workspace_id,digest,source,lock_revision,locked_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![lock.workspace_id, package.package_id, package.version, serde_json::to_string(&package.scope)?.trim_matches('"'), package.workspace_id, package.digest, package.source, lock.revision, lock.locked_at],
            )?;
    }
    Ok(())
}
