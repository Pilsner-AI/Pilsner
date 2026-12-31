use anyhow::Result;
use ed25519_dalek::{Signer, SigningKey};
use pilsner_domain::capability_package::{
    CapabilityPackageLock, CapabilityPackageLockEntry, CapabilityPackageManifest, PackageScope,
    PackageTrust,
};
use pilsner_storage::Store;

fn package(
    id: &str,
    version: &str,
    scope: PackageScope,
    workspace_id: Option<String>,
) -> CapabilityPackageManifest {
    CapabilityPackageManifest {
        id: id.into(),
        version: version.into(),
        description: "test package".into(),
        trust: PackageTrust::Explicit,
        scope,
        workspace_id,
        capabilities: vec!["filesystem:read".into()],
        digest: format!("sha256:{id}-{version}"),
        enabled: true,
        installed_at: "2026-12-29T00:00:00Z".into(),
        signature: None,
        signer: None,
    }
}

#[test]
fn install_and_lock_is_atomic_on_revision_conflict() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(&dir.path().join("host.db"))?;
    let (workspace, _, _) = store.open_project("workspace", "/fixture", "fixture", false)?;
    let old = CapabilityPackageLock {
        workspace_id: workspace.id.clone(),
        revision: 1,
        locked_at: "now".into(),
        packages: vec![],
    };
    store.write_capability_package_lock(&old, None)?;
    let package = package(
        "python-runner",
        "1",
        PackageScope::Workspace,
        Some(workspace.id.clone()),
    );
    let new = CapabilityPackageLock {
        revision: 2,
        packages: vec![CapabilityPackageLockEntry {
            package_id: package.id.clone(),
            version: package.version.clone(),
            scope: package.scope,
            workspace_id: package.workspace_id.clone(),
            digest: package.digest.clone(),
            source: "test".into(),
        }],
        ..old.clone()
    };
    assert!(
        store
            .install_and_lock_capability_package(&package, &new, None)
            .is_err()
    );
    assert!(store.list_capability_packages(false)?.is_empty());
    assert_eq!(store.capability_package_lock(&workspace.id)?, Some(old));
    store.install_and_lock_capability_package(&package, &new, Some(1))?;
    assert_eq!(store.list_capability_packages(true)?, vec![package]);
    assert_eq!(store.capability_package_lock(&workspace.id)?, Some(new));
    Ok(())
}

#[test]
fn package_versions_resolve_semver_and_locks_are_monotonic() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(&dir.path().join("host.db"))?;
    let (workspace, _, _) = store.open_project("workspace", "/fixture", "fixture", false)?;
    let org_old = package("runner", "1.2.0", PackageScope::Organization, None);
    let org_new = package("runner", "1.10.0", PackageScope::Organization, None);
    store.install_capability_package(&org_old)?;
    store.install_capability_package(&org_new)?;
    let resolved = store.resolve_capability_packages(&workspace.id, &["runner".into()])?;
    assert_eq!(resolved[0].version, "1.10.0");

    let empty = CapabilityPackageLock {
        workspace_id: workspace.id.clone(),
        revision: 1,
        locked_at: "now".into(),
        packages: vec![],
    };
    store.write_capability_package_lock(&empty, None)?;
    assert_eq!(
        store
            .capability_package_lock(&workspace.id)?
            .unwrap()
            .revision,
        1
    );
    assert!(
        store
            .write_capability_package_lock(&empty, Some(1))
            .is_err()
    );
    let next = CapabilityPackageLock {
        revision: 2,
        ..empty
    };
    store.write_capability_package_lock(&next, Some(1))?;
    assert_eq!(
        store
            .capability_package_lock(&workspace.id)?
            .unwrap()
            .revision,
        2
    );
    Ok(())
}

#[test]
fn workspace_rollback_does_not_disable_other_scopes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(&dir.path().join("host.db"))?;
    let (workspace, _, _) = store.open_project("workspace", "/fixture", "fixture", false)?;
    let org = package("runner", "1.0.0", PackageScope::Organization, None);
    let old = package(
        "runner",
        "1.0.0",
        PackageScope::Workspace,
        Some(workspace.id.clone()),
    );
    let new = package(
        "runner",
        "2.0.0",
        PackageScope::Workspace,
        Some(workspace.id.clone()),
    );
    store.install_capability_package(&org)?;
    store.install_capability_package(&old)?;
    store.install_capability_package(&new)?;
    store.set_capability_package_enabled("runner", "1.0.0", Some(&workspace.id), true)?;
    store.set_capability_package_enabled("runner", "2.0.0", Some(&workspace.id), true)?;
    store.rollback_capability_package("runner", "1.0.0", Some(&workspace.id))?;
    let all = store.list_capability_packages(false)?;
    assert!(
        all.iter()
            .find(|p| p.scope == PackageScope::Organization)
            .unwrap()
            .enabled
    );
    assert!(
        all.iter()
            .find(|p| p.scope == PackageScope::Workspace && p.version == "1.0.0")
            .unwrap()
            .enabled
    );
    assert!(
        !all.iter()
            .find(|p| p.scope == PackageScope::Workspace && p.version == "2.0.0")
            .unwrap()
            .enabled
    );
    Ok(())
}

#[test]
fn rollback_moves_the_exact_pin_without_enabling_other_scopes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(&dir.path().join("host.db"))?;
    let (ws, _, _) = store.open_project("one", "/one", "one", false)?;
    let (other, _, _) = store.open_project("two", "/two", "two", false)?;
    let id = "python-check";
    for workspace in [None, Some(other.id)] {
        let scope = if workspace.is_some() {
            PackageScope::Workspace
        } else {
            PackageScope::Organization
        };
        let mut unrelated = package(id, "1", scope, workspace);
        unrelated.enabled = false;
        store.install_capability_package(&unrelated)?;
    }
    for revision in [1, 2] {
        let pkg = package(
            id,
            &revision.to_string(),
            PackageScope::Workspace,
            Some(ws.id.clone()),
        );
        let lock = CapabilityPackageLock {
            workspace_id: ws.id.clone(),
            revision,
            locked_at: "now".into(),
            packages: vec![CapabilityPackageLockEntry {
                package_id: pkg.id.clone(),
                version: pkg.version.clone(),
                scope: pkg.scope,
                workspace_id: pkg.workspace_id.clone(),
                digest: pkg.digest.clone(),
                source: "host-approved-python-v1".into(),
            }],
        };
        store.install_and_lock_capability_package(&pkg, &lock, (revision > 1).then_some(1))?;
        assert_eq!(store.list_capability_packages(true)?, vec![pkg]);
    }
    let restored = store.rollback_capability_package(id, "1", Some(&ws.id))?;
    let lock = store.capability_package_lock(&ws.id)?.unwrap();
    assert_eq!(lock.revision, 3);
    assert_eq!(lock.packages[0].digest, restored.digest);
    assert_eq!(lock.packages[0].version, "1");
    assert_eq!(store.list_capability_packages(true)?, vec![restored]);
    Ok(())
}

#[test]
fn signed_packages_require_and_verify_trusted_signatures() -> Result<()> {
    let key = SigningKey::from_bytes(&[7_u8; 32]);
    let mut signed = package("signed-runner", "1.0.0", PackageScope::Organization, None);
    signed.trust = PackageTrust::Signed;
    signed.signer = Some("catalog-key-1".into());
    assert!(signed.validate().is_err());
    let signature = key.sign(&signed.signing_payload()?);
    signed.signature = Some(base16ct::lower::encode_string(&signature.to_bytes()));
    assert!(signed.validate().is_ok());
    pilsner_storage::verify_capability_package_signature(&signed, &key.verifying_key().to_bytes())?;
    signed.digest.push('x');
    assert!(
        pilsner_storage::verify_capability_package_signature(
            &signed,
            &key.verifying_key().to_bytes()
        )
        .is_err()
    );
    Ok(())
}

fn signed_manifest(
    mut package: CapabilityPackageManifest,
    key: &SigningKey,
) -> Result<CapabilityPackageManifest> {
    package.trust = PackageTrust::Signed;
    package.signer = Some("release-key".into());
    package.signature = Some(base16ct::lower::encode_string(
        &key.sign(&package.signing_payload()?).to_bytes(),
    ));
    Ok(package)
}

#[test]
fn signing_authority_is_scoped_and_revocation_blocks_restore_until_retrusted() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("host.db");
    let mut store = Store::open(&path)?;
    let (ws, _, _) = store.open_project("one", "/one", "one", false)?;
    let (other, _, _) = store.open_project("two", "/two", "two", false)?;
    let scope = Some(ws.id.as_str());
    let key = SigningKey::from_bytes(&[17; 32]);
    let different_key = SigningKey::from_bytes(&[18; 32]);
    let public = base16ct::lower::encode_string(&key.verifying_key().to_bytes());
    let different_public =
        base16ct::lower::encode_string(&different_key.verifying_key().to_bytes());
    let pkg = signed_manifest(
        package(
            "signed-runner",
            "1",
            PackageScope::Workspace,
            Some(ws.id.clone()),
        ),
        &key,
    )?;
    let org = signed_manifest(
        package("signed-runner", "1", PackageScope::Organization, None),
        &key,
    )?;
    assert!(store.install_capability_package(&pkg).is_err());
    store.trust_capability_package_signer(None, "release-key", &public)?;
    store.trust_capability_package_signer(Some(&other.id), "release-key", &public)?;
    assert!(store.install_capability_package(&pkg).is_err());
    store.install_capability_package(&org)?;
    store.trust_capability_package_signer(scope, "release-key", &public)?;
    assert!(
        store
            .trust_capability_package_signer(scope, "release-key", &different_public)
            .is_err()
    );
    assert!(store.capability_package_signature_verified(&pkg)?);
    let mut forged = pkg.clone();
    forged.description = "forged description".into();
    assert!(store.install_capability_package(&forged).is_err());
    store.install_capability_package(&pkg)?;
    assert!(
        store
            .install_capability_package(&package(
                &pkg.id,
                &pkg.version,
                pkg.scope,
                pkg.workspace_id.clone()
            ))
            .is_err()
    );
    let alternate = signed_manifest(
        package(
            "signed-runner",
            "2",
            PackageScope::Workspace,
            Some(ws.id.clone()),
        ),
        &different_key,
    )?;
    store.trust_capability_package_signer(scope, "next-key", &different_public)?;
    let mut alternate = alternate;
    alternate.signer = Some("next-key".into());
    store.install_capability_package(&alternate)?;
    let lock = CapabilityPackageLock {
        workspace_id: ws.id.clone(),
        revision: 1,
        locked_at: "now".into(),
        packages: vec![CapabilityPackageLockEntry {
            package_id: pkg.id.clone(),
            version: pkg.version.clone(),
            digest: pkg.digest.clone(),
            scope: pkg.scope,
            workspace_id: pkg.workspace_id.clone(),
            source: "publisher".into(),
        }],
    };
    store.write_capability_package_lock(&lock, None)?;
    assert!(
        store
            .revoke_capability_package_signer(scope, "release-key", &different_public)
            .is_err()
    );
    store.revoke_capability_package_signer(scope, "release-key", &public)?;
    drop(store);
    let mut store = Store::open(&path)?;
    assert!(!store.capability_package_signature_verified(&pkg)?);
    assert!(store.capability_package_signature_verified(&org)?);
    assert!(
        store
            .set_capability_package_enabled(&pkg.id, &pkg.version, scope, true)
            .is_err()
    );
    assert!(
        store
            .rollback_capability_package(&pkg.id, &pkg.version, scope)
            .is_err()
    );
    assert!(
        store
            .write_capability_package_lock(
                &CapabilityPackageLock {
                    revision: 2,
                    ..lock.clone()
                },
                Some(1)
            )
            .is_err()
    );
    assert_eq!(store.capability_package_lock(&ws.id)?, Some(lock));
    assert_eq!(
        store.resolve_capability_packages(&ws.id, std::slice::from_ref(&pkg.id))?,
        vec![alternate]
    );
    store.trust_capability_package_signer(scope, "release-key", &public)?;
    assert!(store.capability_package_signature_verified(&pkg)?);
    assert!(!store.list_capability_packages(true)?.contains(&pkg));
    assert_eq!(
        store.rollback_capability_package(&pkg.id, &pkg.version, scope)?,
        pkg
    );
    Ok(())
}

#[path = "../src/schema/legacy/mod.rs"]
mod historical_schema;

#[test]
fn upgrade_quarantines_legacy_signed_claims() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("legacy.db");
    historical_schema::host_at_version(&path, 49)?;
    let db = rusqlite::Connection::open(&path)?;
    db.execute_batch(
        "INSERT INTO capability_packages(package_key,id,version,description,trust,scope,capabilities_json,digest,enabled,installed_at,workspace_id,signature,signer)
         VALUES ('legacy-key','signed-runner','1','legacy','signed','organization','[\"filesystem:read\"]','test',1,'now',NULL,'forged','release-key');"
    )?;
    drop(db);
    let mut store = Store::open(&path)?;
    let packages = store.list_capability_packages(false)?;
    assert_eq!(packages.len(), 1);
    assert!(!packages[0].enabled);
    assert!(!store.capability_package_signature_verified(&packages[0])?);
    assert!(store.list_capability_packages(true)?.is_empty());
    assert!(
        store
            .set_capability_package_enabled("signed-runner", "1", None, true)
            .is_err()
    );
    assert!(
        store
            .rollback_capability_package("signed-runner", "1", None)
            .is_err()
    );
    Ok(())
}
