use super::{Host, RequestCapabilities, collaboration_role_for};
use crate::access::{Origin, Principal};
use anyhow::{Context, Result, bail, ensure};
use pilsner_domain::capability_package::{
    CapabilityPackageLock, CapabilityPackageLockEntry, CapabilityPackageManifest, PackageScope,
    PackageTrust,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Semaphore;

const CAPABILITY: &str = "worker:python";
const SOURCE: &str = "host-approved-python-v1";
const MAX_SOURCE: usize = 64 * 1024;
const MAX_INPUT: usize = 64 * 1024;
const MAX_OUTPUT: u64 = 4096;
static WORKERS: Semaphore = Semaphore::const_new(2);

pub(super) fn reserved(id: &str) -> bool {
    id.starts_with("python-")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    #[serde(rename = "type")]
    _kind: String,
    request_id: String,
    workspace_id: String,
    package_id: String,
    version: String,
    operation: Action,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Approve { source: String },
    Run { digest: String, input: String },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Response {
    digest: String,
    lock_revision: i64,
    result_json: Option<String>,
}

pub(super) async fn dispatch(
    host: &Arc<Host>,
    principal: &Principal,
    caps: RequestCapabilities,
    kind: &str,
    input: &Value,
) -> Result<Response> {
    let request: Request = serde_json::from_value(input.clone())
        .map_err(|_| anyhow::anyhow!("invalid Python capability package request"))?;
    ensure!(
        !request.request_id.is_empty() && request.request_id.len() <= 256,
        "invalid request ID"
    );
    identity(&request.workspace_id, &request.package_id, &request.version)?;
    principal.check(
        host.policy.as_ref(),
        kind,
        &json!({"type": kind, "workspaceId": request.workspace_id, "packageId": request.package_id, "version": request.version}),
    )?;
    let role = collaboration_role_for(host, principal, caps, &request.workspace_id).await?;
    ensure!(role.can_edit(), "workspace editor access is required");
    ensure!(
        supported(),
        "Python packages require the supported Linux worker sandbox"
    );
    let payloads = Payloads(host.home.join("python-packages-v1"));
    let workspace_id = request.workspace_id;
    let id = request.package_id;
    let version = request.version;
    match request.operation {
        Action::Approve { source } => {
            ensure!(
                owner(principal, caps),
                "Python package approval requires the local host owner"
            );
            ensure!(
                !source.trim().is_empty() && source.len() <= MAX_SOURCE && !source.contains('\0'),
                "invalid Python package source"
            );
            let (digest, lock_revision) = host
                .db
                .call(move |db| {
                    active_workspace(db, &workspace_id)?;
                    let mut lock = db.capability_package_lock(&workspace_id)?;
                    let current = lock.as_ref().map(|lock| lock.revision);
                    let digest = source_digest(source.as_bytes());
                    if let Some(existing) = lock.as_ref().and_then(|lock| {
                        lock.packages
                            .iter()
                            .find(|package| package.package_id == id)
                    }) {
                        ensure!(
                            existing.scope == PackageScope::Workspace && existing.source == SOURCE,
                            "the package ID is already locked to another source"
                        );
                    }
                    let now = chrono::Utc::now().to_rfc3339();
                    let revision = current
                        .unwrap_or(0)
                        .checked_add(1)
                        .filter(|value| *value <= 9_007_199_254_740_991)
                        .context("package lock revision exhausted")?;
                    let mut lock = lock.take().unwrap_or(CapabilityPackageLock {
                        workspace_id: workspace_id.clone(),
                        revision,
                        locked_at: now.clone(),
                        packages: vec![],
                    });
                    lock.revision = revision;
                    lock.locked_at = now.clone();
                    lock.packages.retain(|package| package.package_id != id);
                    lock.packages.push(CapabilityPackageLockEntry {
                        package_id: id.clone(),
                        version: version.clone(),
                        workspace_id: Some(workspace_id.clone()),
                        scope: PackageScope::Workspace,
                        digest: digest.clone(),
                        source: SOURCE.into(),
                    });
                    ensure!(lock.packages.len() <= 256, "workspace package lock is full");
                    // Only the local owner can create the immutable binding. A
                    // partial setup cannot run without the manifest and active lock.
                    payloads.approve(&workspace_id, &id, &version, &digest, source.as_bytes())?;
                    db.install_and_lock_capability_package(
                        &CapabilityPackageManifest {
                            id,
                            version,
                            description: "Host-approved Python worker".into(),
                            workspace_id: Some(workspace_id),
                            scope: PackageScope::Workspace,
                            trust: PackageTrust::Explicit,
                            digest: digest.clone(),
                            enabled: true,
                            capabilities: vec![CAPABILITY.into()],
                            installed_at: now,
                            signature: None,
                            signer: None,
                        },
                        &lock,
                        current,
                    )?;
                    Ok((digest, revision))
                })
                .await?;
            Ok(Response {
                digest,
                lock_revision,
                result_json: None,
            })
        }
        Action::Run { digest, input } => {
            ensure!(is_digest(&digest), "invalid approved package digest");
            ensure!(
                input.len() <= MAX_INPUT,
                "Python worker input exceeds 64 KiB"
            );
            let _slot = WORKERS
                .try_acquire()
                .context("Python package workers are busy")?;
            let expected = digest.clone();
            let request_workspace = workspace_id.clone();
            let (source, lock_revision) = host
                .db
                .call(move |db| {
                    active_workspace(db, &workspace_id)?;
                    let lock = db
                        .capability_package_lock(&workspace_id)?
                        .context("workspace package is not locked")?;
                    let packages =
                        db.list_capability_packages_for_workspace(true, &workspace_id)?;
                    let lock_revision = validate_binding(
                        &lock,
                        &packages,
                        &workspace_id,
                        &id,
                        &version,
                        &expected,
                    )?;
                    let source = payloads.load(&workspace_id, &id, &version, &expected)?;
                    Ok((source, lock_revision))
                })
                .await?;
            let result = run_python(&request_workspace, &source, &input).await?;
            Ok(Response {
                digest,
                lock_revision,
                result_json: Some(result),
            })
        }
    }
}

pub(super) fn owner(principal: &Principal, caps: RequestCapabilities) -> bool {
    caps.local_owner && matches!(principal.origin, Origin::Local | Origin::ManagedLocal)
}

pub(super) fn check_lock_edit(
    old: Option<&CapabilityPackageLock>,
    new: &CapabilityPackageLock,
) -> Result<()> {
    let entries = |lock: &CapabilityPackageLock| {
        let mut entries: Vec<_> = lock
            .packages
            .iter()
            .filter(|entry| reserved(&entry.package_id))
            .cloned()
            .collect();
        entries.sort_by(|left, right| left.package_id.cmp(&right.package_id));
        entries
    };
    ensure!(
        old.map(entries).unwrap_or_default() == entries(new),
        "Python package lock changes require the local host owner"
    );
    Ok(())
}

fn supported() -> bool {
    cfg!(all(
        target_os = "linux",
        target_endian = "little",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))
}

fn active_workspace(db: &pilsner_storage::Store, workspace: &str) -> Result<()> {
    ensure!(!db.workspace(workspace)?.archived, "workspace is archived");
    Ok(())
}

fn identity(workspace: &str, id: &str, version: &str) -> Result<()> {
    ensure!(
        !workspace.is_empty() && workspace.len() <= 128,
        "invalid workspace ID"
    );
    ensure!(
        reserved(id)
            && (8..=128).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
        "Python package IDs must start with python- and use lowercase letters, digits or hyphens"
    );
    ensure!(
        (1..=64).contains(&version.len())
            && version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b)),
        "invalid Python package version"
    );
    Ok(())
}

fn validate_binding(
    lock: &CapabilityPackageLock,
    packages: &[CapabilityPackageManifest],
    workspace: &str,
    id: &str,
    version: &str,
    digest: &str,
) -> Result<i64> {
    ensure!(
        lock.workspace_id == workspace
            && lock.packages.iter().any(|item| {
                item.package_id == id
                    && item.version == version
                    && item.digest == digest
                    && item.scope == PackageScope::Workspace
                    && item.source == SOURCE
                    && item.workspace_id.as_deref() == Some(workspace)
            }),
        "the requested Python package version and digest are not locked for this workspace"
    );
    ensure!(
        packages.iter().any(|item| {
            item.id == id
                && item.version == version
                && item.digest == digest
                && item.scope == PackageScope::Workspace
                && item.enabled
                && item.workspace_id.as_deref() == Some(workspace)
                && item.trust == PackageTrust::Explicit
                && item.capabilities == [CAPABILITY]
                && item.signature.is_none()
                && item.signer.is_none()
        }),
        "the requested Python package is not enabled for this workspace"
    );
    Ok(lock.revision)
}

fn source_digest(source: &[u8]) -> String {
    format!(
        "sha256:{}",
        base16ct::lower::encode_string(&Sha256::digest(source))
    )
}

fn is_digest(digest: &str) -> bool {
    digest.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

struct Payloads(PathBuf);

impl Payloads {
    fn binding(&self, workspace: &str, id: &str, version: &str) -> Result<PathBuf> {
        let identity = serde_json::to_vec(&(workspace, id, version))?;
        let key = base16ct::lower::encode_string(&Sha256::digest(identity));
        Ok(self.0.join("approvals").join(key))
    }

    fn object(&self, digest: &str) -> Result<PathBuf> {
        ensure!(is_digest(digest), "invalid approved package digest");
        Ok(self.0.join("objects").join(&digest[7..]))
    }

    fn approve(
        &self,
        workspace: &str,
        id: &str,
        version: &str,
        digest: &str,
        source: &[u8],
    ) -> Result<()> {
        ensure!(
            source_digest(source) == digest,
            "invalid Python package source digest"
        );
        for directory in [
            self.0.clone(),
            self.0.join("approvals"),
            self.0.join("objects"),
        ] {
            match private_directory(&directory) {
                Ok(()) => {}
                Err(error) => {
                    return Err(error).context("could not initialize Python package storage");
                }
            }
        }
        let binding = self.binding(workspace, id, version)?;
        if let Some(existing) = read_optional(&binding, 71)? {
            ensure!(
                existing == digest.as_bytes(),
                "package version already has different approved source"
            );
        }
        write_once(&self.object(digest)?, source, MAX_SOURCE)?;
        write_once(&binding, digest.as_bytes(), 71)
    }

    fn load(&self, workspace: &str, id: &str, version: &str, digest: &str) -> Result<Vec<u8>> {
        for directory in [
            self.0.clone(),
            self.0.join("approvals"),
            self.0.join("objects"),
        ] {
            ensure!(
                fs::symlink_metadata(directory).is_ok_and(|metadata| metadata.is_dir()),
                "Python package storage is unavailable"
            );
        }
        let binding = read_optional(&self.binding(workspace, id, version)?, 71)?;
        ensure!(
            binding.as_deref() == Some(digest.as_bytes()),
            "package source has not been approved for this workspace and version"
        );
        let bytes = read_optional(&self.object(digest)?, MAX_SOURCE)?
            .context("approved Python source is missing")?;
        ensure!(
            source_digest(&bytes) == digest,
            "approved Python source failed integrity verification"
        );
        Ok(bytes)
    }
}

fn private_directory(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if let Err(error) = builder.create(path)
        && error.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(error.into());
    }
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir(),
        "invalid Python package storage directory"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            metadata.mode() & 0o077 == 0,
            "Python package storage must be private"
        );
    }
    Ok(())
}

fn read_optional(path: &Path, limit: usize) -> Result<Option<Vec<u8>>> {
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        match open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fs::File::from(fd),
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(_) => bail!("could not open approved Python package storage"),
        }
    };
    #[cfg(not(unix))]
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => bail!("could not open approved Python package storage"),
    };
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= limit as u64,
        "invalid Python package storage file"
    );
    let mut bytes = Vec::new();
    file.take((limit + 1) as u64).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= limit,
        "Python package storage file exceeded its limit"
    );
    Ok(Some(bytes))
}

fn write_once(path: &Path, bytes: &[u8], limit: usize) -> Result<()> {
    let mut pending =
        tempfile::NamedTempFile::new_in(path.parent().context("invalid package path")?)?;
    pending.write_all(bytes)?;
    pending.as_file().sync_all()?;
    match pending.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            ensure!(
                read_optional(path, limit)?.as_deref() == Some(bytes),
                "immutable Python package storage conflicts with this approval"
            );
            Ok(())
        }
        Err(_) => bail!("could not store approved Python package"),
    }
}

async fn run_python(workspace: &str, source: &[u8], input: &str) -> Result<String> {
    use pilsner_domain::worker::{WorkerKind, WorkerLimits, WorkerRequest};
    use pilsner_runtime::worker::{WorkerError, WorkerProgram, run_worker};
    let snapshot = tempfile::tempdir()?;
    tokio::fs::write(snapshot.path().join("worker.py"), source).await?;
    tokio::fs::write(snapshot.path().join("input.txt"), input).await?;
    let executable = Path::new("/usr/bin/python3");
    let canonical = executable
        .canonicalize()
        .context("system Python is unavailable")?;
    let library = Path::new("/usr/lib").join(
        canonical
            .file_name()
            .context("Python library is unavailable")?,
    );
    let program = WorkerProgram::new(WorkerKind::Python, executable)?
        .with_runtime_mount(&library, &library)?;
    let request = WorkerRequest {
        id: "python-package".into(),
        workspace_id: workspace.into(),
        kind: WorkerKind::Python,
        command: "/usr/bin/python3".into(),
        args: ["-I", "-B", "-S", "/workspace/worker.py"]
            .map(str::to_owned)
            .into(),
        environment_keys: vec![],
        limits: WorkerLimits {
            wall_clock_ms: 5_000,
            output_bytes: MAX_OUTPUT,
            artifact_bytes: 1,
            process_count: 1,
            network: false,
        },
    };
    let result = match run_worker(&program, request, snapshot.path()).await {
        Ok(result) => result,
        Err(WorkerError::Sandbox(_)) => bail!("Python worker sandbox is unavailable"),
        Err(WorkerError::OutputLimit) => bail!("Python worker exceeded its output limit"),
        Err(_) => bail!("Python worker could not run"),
    };
    ensure!(result.status != "timed_out", "Python worker timed out");
    ensure!(result.status == "completed", "Python worker failed");
    let value: Value = serde_json::from_str(&result.stdout)
        .map_err(|_| anyhow::anyhow!("Python worker must print one JSON value"))?;
    Ok(serde_json::to_string(&value)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locked(digest: &str) -> (CapabilityPackageLock, CapabilityPackageManifest) {
        let workspace = "workspace";
        let id = "python-report";
        let version = "1.0";
        let package = CapabilityPackageManifest {
            id: id.into(),
            version: version.into(),
            description: String::new(),
            trust: PackageTrust::Explicit,
            scope: PackageScope::Workspace,
            workspace_id: Some(workspace.into()),
            capabilities: vec![CAPABILITY.into()],
            digest: digest.into(),
            enabled: true,
            installed_at: "now".into(),
            signature: None,
            signer: None,
        };
        let lock = CapabilityPackageLock {
            workspace_id: workspace.into(),
            revision: 2,
            locked_at: "now".into(),
            packages: vec![CapabilityPackageLockEntry {
                package_id: id.into(),
                version: version.into(),
                scope: PackageScope::Workspace,
                workspace_id: Some(workspace.into()),
                digest: digest.into(),
                source: SOURCE.into(),
            }],
        };
        (lock, package)
    }

    #[test]
    fn binding_matches_all_workspace_version_and_trust_dimensions() {
        let digest = source_digest(b"print(1)");
        let (lock, package) = locked(&digest);
        let packages = std::slice::from_ref(&package);
        let expected = |lock, package: &[_], workspace, version, digest| {
            validate_binding(lock, package, workspace, "python-report", version, digest)
        };
        assert_eq!(
            expected(&lock, packages, "workspace", "1.0", &digest).unwrap(),
            2
        );
        assert!(expected(&lock, packages, "other", "1.0", &digest).is_err());
        assert!(expected(&lock, packages, "workspace", "2.0", &digest).is_err());
        let other = source_digest(b"print(2)");
        assert!(expected(&lock, packages, "workspace", "1.0", &other).is_err());
        let mut untrusted = package.clone();
        untrusted.capabilities.push("filesystem:read".into());
        assert!(expected(&lock, &[untrusted], "workspace", "1.0", &digest).is_err());
        let mut disabled = package.clone();
        disabled.enabled = false;
        assert!(expected(&lock, &[disabled], "workspace", "1.0", &digest).is_err());
        let mut unbound = lock.clone();
        unbound.packages[0].source = "manual".into();
        assert!(expected(&unbound, &[package], "workspace", "1.0", &digest).is_err());
    }

    #[test]
    fn nonowner_cannot_add_replace_or_remove_worker_lock() {
        let (lock, _) = locked(&source_digest(b"print(1)"));
        let mut amended = lock.clone();
        amended.revision += 1;
        assert!(check_lock_edit(Some(&lock), &amended).is_ok());
        assert!(check_lock_edit(None, &amended).is_err());
        amended.packages[0].version = "2.0".into();
        assert!(check_lock_edit(Some(&lock), &amended).is_err());
        amended.packages.clear();
        assert!(check_lock_edit(Some(&lock), &amended).is_err());
    }

    #[test]
    fn source_is_immutable_and_requires_a_scoped_approval() {
        let root = tempfile::tempdir().unwrap();
        let store = Payloads(root.path().join("package-fixture"));
        let source = b"print(1)";
        let digest = source_digest(source);
        store
            .approve("ws-a", "python-report", "1.0", &digest, source)
            .unwrap();
        store
            .approve("ws-a", "python-report", "1.0", &digest, source)
            .unwrap();
        assert_eq!(
            store.load("ws-a", "python-report", "1.0", &digest).unwrap(),
            source
        );
        assert!(store.load("ws-b", "python-report", "1.0", &digest).is_err());
        assert!(store.load("ws-a", "python-report", "2.0", &digest).is_err());
        let replacement = b"print(2)";
        assert!(
            store
                .approve(
                    "ws-a",
                    "python-report",
                    "1.0",
                    &source_digest(replacement),
                    replacement
                )
                .is_err()
        );
        fs::write(store.object(&digest).unwrap(), replacement).unwrap();
        assert!(store.load("ws-a", "python-report", "1.0", &digest).is_err());
    }

    #[test]
    fn request_rejects_unapproved_command_or_path_fields() {
        let mut request = json!({
            "type": "capability_packages.python.request", "requestId": "r1",
            "workspaceId": "ws", "packageId": "python-report", "version": "1.0",
            "operation": { "action": "run", "digest": source_digest(b"print(1)"), "input": "hello" }
        });
        assert!(serde_json::from_value::<Request>(request.clone()).is_ok());
        request["operation"]["command"] = json!("/usr/bin/bash");
        assert!(serde_json::from_value::<Request>(request.clone()).is_err());
        request["operation"]
            .as_object_mut()
            .unwrap()
            .remove("command");
        request["workspacePath"] = json!("/tmp");
        assert!(serde_json::from_value::<Request>(request).is_err());
    }

    #[tokio::test]
    async fn package_worker_remains_in_the_snapshot() {
        if !supported() {
            return;
        }
        let source = br#"from pathlib import Path
assert sorted(p.name for p in Path.cwd().iterdir()) == ['input.txt', 'worker.py']
assert Path('input.txt').read_text() == 'approved input'
try:
    Path('/workspace/should-not-exist').write_text('x')
except OSError:
    print('{"ok":true}')
"#;
        match run_python("workspace-fixture", source, "approved input").await {
            Ok(result) => assert_eq!(result, r#"{"ok":true}"#),
            Err(error)
                if error.to_string() == "Python worker sandbox is unavailable"
                    && std::env::var_os("PILSNER_REQUIRE_WORKER_SANDBOX").is_none() =>
            {
                eprintln!("sandbox unavailable; worker did not run");
            }
            Err(error) => panic!("{error}"),
        }
    }
}
