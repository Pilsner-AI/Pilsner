#[path = "support/daemon_fixture.rs"]
mod daemon_fixture;

use anyhow::{Result, ensure};
use daemon_fixture::DaemonFixture;
use pilsner_client::{Auth, Client};
use pilsner_daemon::{
    access::{AccessPolicy, Origin},
    init_home, serve_with_policy,
};
use pilsner_domain::{
    capability_package::{
        CapabilityPackageLock, CapabilityPackageLockEntry, CapabilityPackageManifest, PackageScope,
        PackageTrust,
    },
    collaboration::{CollaborationRole, CollaborationSubjectKind, WorkspaceMembership},
    memory::{MemoryRecord, MemoryScope},
    swarm::{SwarmActor, SwarmControl, SwarmHumanHandoff, SwarmRun},
};
use pilsner_host_links::{Operation, Owner, Registry, RelayEndpoint, Scope};
use pilsner_storage::Store;
use serde_json::{Value, json};
use std::{
    fs,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use tokio::sync::oneshot;

const SEARCH: &str = "workspace.memory.shared.search.request";
const ACCESS: &str = "workspace.memory.shared.access.request";
const EXPORT: &str = "workspace.memory.shared.export.request";
const PACKAGES: &str = "workspace.packages.inventory.request";
const HANDOFFS: &str = "workspace.swarm.handoffs.request";
const NOW: &str = "2026-12-30T00:00:00Z";

type Publication = (u32, oneshot::Sender<()>, mpsc::Receiver<()>);

#[derive(Default)]
struct Policy(Mutex<Option<Publication>>);

impl AccessPolicy for Policy {
    fn authorize(&self, origin: Origin, _: Option<&str>, action: &str, _: &Value) -> Result<()> {
        if origin == Origin::Device && matches!(action, SEARCH | PACKAGES | HANDOFFS | EXPORT) {
            let gate = {
                let mut pending = self.0.lock().unwrap();
                if let Some((remaining, _, _)) = pending.as_mut() {
                    *remaining -= 1;
                }
                if pending
                    .as_ref()
                    .is_some_and(|(remaining, _, _)| *remaining == 0)
                {
                    pending.take()
                } else {
                    None
                }
            };
            if let Some((_, entered, release)) = gate {
                entered
                    .send(())
                    .map_err(|_| anyhow::anyhow!("publication test dropped"))?;
                release.recv_timeout(Duration::from_secs(5))?;
            }
        }
        Ok(())
    }
}

fn handoffs(workspace: &str, swarm: &str, run: &SwarmRun) -> Operation {
    Operation::swarm_handoffs(
        json!({"type":HANDOFFS,"requestId":"handoffs","workspaceId":workspace,
        "swarmId":swarm,"runId":run.id,"expectedRunRevision":run.revision}),
    )
    .unwrap()
}

fn seed_handoff(
    db: &mut Store,
    workspace: &str,
    swarm: &str,
    node: &str,
) -> Result<(SwarmRun, String)> {
    let graph = serde_json::from_value(json!({
        "id":swarm,"workspaceId":workspace,"ownerId":"local-owner","title":"private graph title",
        "nodes":[{"id":node,"title":"private node title","kind":"analysis","riskClass":"r0","maxAttempts":1}],
        "autoApproveThrough":0,"createdAt":NOW,"updatedAt":NOW
    }))?;
    db.create_swarm(&graph)?;
    let actor = fixture_actor();
    let start = db.start_swarm(swarm, &actor, "start-fixture", 1, NOW)?;
    let attempt = db.swarm_attempts(&start.id)?.remove(0).id;
    let run = db.handoff_swarm_attempt(
        &start.id,
        &SwarmHumanHandoff {
            attempt_id: attempt.clone(),
            expected_run_revision: start.revision,
            expected_policy_revision: 1,
            summary: "private handoff summary".into(),
        },
        &actor,
        NOW,
    )?;
    Ok((run, attempt))
}

fn fixture_actor() -> SwarmActor {
    SwarmActor {
        id: "private-fixture-operator".into(),
        role: CollaborationRole::Admin,
    }
}

fn inventory(workspace: &str) -> Operation {
    Operation::package_inventory(
        json!({"type":PACKAGES,"requestId":"inventory","workspaceId":workspace}),
    )
    .unwrap()
}

fn package(
    id: &str,
    version: &str,
    workspace: Option<&str>,
    enabled: bool,
) -> CapabilityPackageManifest {
    CapabilityPackageManifest {
        id: id.into(),
        version: version.into(),
        workspace_id: workspace.map(str::to_owned),
        scope: if workspace.is_some() {
            PackageScope::Workspace
        } else {
            PackageScope::Organization
        },
        trust: PackageTrust::Explicit,
        description: "private description marker".into(),
        capabilities: vec!["filesystem:read".into()],
        digest: format!("sha256:{id}-{version}"),
        enabled,
        installed_at: NOW.into(),
        signature: None,
        signer: None,
    }
}

fn pin(manifest: &CapabilityPackageManifest) -> CapabilityPackageLockEntry {
    CapabilityPackageLockEntry {
        package_id: manifest.id.clone(),
        version: manifest.version.clone(),
        scope: manifest.scope,
        workspace_id: manifest.workspace_id.clone(),
        digest: manifest.digest.clone(),
        source: "private lock source".into(),
    }
}

fn request(action: &str, workspace: &str, query: Option<&str>) -> Operation {
    let mut value = json!({"type":action,"requestId":"memory-read","workspaceId":workspace});
    if let Some(query) = query {
        value["query"] = json!(query);
    }
    Operation::memory(value).unwrap()
}

fn note(id: &str, workspace: &str, body: &str) -> MemoryRecord {
    MemoryRecord {
        id: id.into(),
        workspace_id: workspace.into(),
        scope: MemoryScope::Workspace,
        scope_id: workspace.into(),
        title: "Fixture note".into(),
        body: body.into(),
        source_session_id: Some("source-session-never-forwarded".into()),
        source_artifact_id: Some("source-artifact-never-forwarded".into()),
        revision: 1,
        created_at: NOW.into(),
        updated_at: NOW.into(),
        promoted_at: None,
        citations: vec![],
    }
}

fn grant(db: &mut Store, workspace: &str, device: &str, role: CollaborationRole) -> Result<()> {
    db.upsert_collaboration_membership(
        &WorkspaceMembership {
            id: format!("member-{device}"),
            workspace_id: workspace.into(),
            subject_id: device.into(),
            subject_kind: CollaborationSubjectKind::Device,
            role,
            revision: 1,
            created_at: NOW.into(),
            updated_at: NOW.into(),
            expires_at: None,
            revoked: false,
        },
        "local-owner",
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn paired_memory_filters_published_content_and_withholds_inflight_replies() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("destination");
    init_home(&home)?;
    let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("ws://{}", relay.local_addr()?);
    let endpoint = RelayEndpoint::parse(&url)?;
    let relay_task = tokio::spawn(async move { axum::serve(relay, pilsner_relay::relay()).await });
    fs::write(
        home.join("config.json"),
        json!({"listen":"127.0.0.1:0","relayUrl":url,
        "providers":{"codex":{"disabled":true,"probe":false}}})
        .to_string(),
    )?;
    let policy = Arc::new(Policy::default());
    let daemon = DaemonFixture::start(
        &home,
        serve_with_policy(home.clone(), None, None, policy.clone()),
    )
    .await?;
    let mut local = Client::connect(
        &format!("ws://{}/ws", daemon.endpoint.listen),
        Auth::Local(fs::read_to_string(home.join("runtime/local-credential"))?),
    )
    .await?;
    let make_path = |name: &str| -> Result<Value> {
        let path = dir.path().join(name);
        fs::create_dir(&path)?;
        Ok(json!({"cwd":path}))
    };
    let workspace = local
        .request("workspace.create", make_path("visible")?)
        .await?;
    let outside = local
        .request("workspace.create", make_path("outside")?)
        .await?;
    let workspace = workspace["id"].as_str().unwrap();
    let outside = outside["id"].as_str().unwrap();
    let mut db = Store::open(&home.join("data/pilsner.db"))?;
    let owner = Owner::open(&home.join("identities/links"), &db.server_id()?)?;
    let path = dir.path().join("registry");
    let registry = Registry::open(&path)?;
    let invitation = owner.invite(&endpoint, Scope::Interact, Duration::from_secs(60))?;
    let device = registry.pair(&invitation, "editor").await?;
    let id = Registry::summaries(&path)?.pop().unwrap().registration_id;
    let mut editor = registry.connect_registration(&id).await?;
    let (handoff_run, attempt) = seed_handoff(&mut db, workspace, "swarm-review", "review")?;
    let (neighbor_run, _) = seed_handoff(&mut db, workspace, "swarm-neighbor", "neighbor")?;
    let (foreign_run, _) = seed_handoff(&mut db, outside, "swarm-foreign", "foreign")?;
    assert!(
        editor
            .request(handoffs(workspace, "swarm-review", &handoff_run))
            .await
            .is_err()
    );

    let public = db.create_memory(&note(
        "published",
        workspace,
        "needle token=dummy-fixture-key",
    ))?;
    db.create_memory(&note("local-only", workspace, "needle hidden-local-marker"))?;
    let external =
        db.create_memory(&note("other-note", outside, "needle hidden-foreign-marker"))?;
    db.promote_memory(&external, NOW)?;
    let pinned =
        db.install_capability_package(&package("workspace-tool", "1", Some(workspace), true))?;
    db.install_capability_package(&package("workspace-tool", "2", Some(workspace), true))?;
    db.install_capability_package(&package("disabled-tool", "1", Some(workspace), false))?;
    db.install_capability_package(&package("foreign-tool", "1", Some(outside), true))?;
    let org = db.install_capability_package(&package("org-tool", "1", None, true))?;
    db.write_capability_package_lock(
        &CapabilityPackageLock {
            workspace_id: workspace.into(),
            revision: 1,
            locked_at: NOW.into(),
            packages: vec![pin(&pinned), pin(&org)],
        },
        None,
    )?;
    assert!(editor.request(inventory(workspace)).await.is_err());
    assert!(
        editor
            .request(request(ACCESS, workspace, None))
            .await
            .is_err()
    );
    grant(
        &mut db,
        workspace,
        &device.device_id,
        CollaborationRole::Viewer,
    )?;
    assert!(
        editor
            .request(request(SEARCH, workspace, Some("needle")))
            .await
            .is_err()
    );
    grant(
        &mut db,
        workspace,
        &device.device_id,
        CollaborationRole::Editor,
    )?;
    assert_eq!(
        editor.request(Operation::Status).await?["pairedSwarmHandoffs"],
        1
    );
    assert_eq!(
        editor
            .request(handoffs(workspace, "swarm-review", &handoff_run))
            .await?["message"]["payload"],
        json!({
            "requestId":"handoffs","workspaceId":workspace,"swarmId":"swarm-review","runId":handoff_run.id,
            "revision":handoff_run.revision,"hasMore":false,
            "handoffs":[{"nodeId":"review","attemptId":attempt,"stage":"waitingEvidence","handedOffAt":NOW}],
        })
    );
    for refuse in [
        handoffs(workspace, "swarm-review", &neighbor_run),
        handoffs(workspace, "swarm-foreign", &foreign_run),
        handoffs(outside, "swarm-foreign", &foreign_run),
    ] {
        assert!(editor.request(refuse).await.is_err());
    }
    let ungranted_path = dir.path().join("ungranted");
    let ungranted_registry = Registry::open(&ungranted_path)?;
    let token = owner.invite(&endpoint, Scope::Interact, Duration::from_secs(60))?;
    ungranted_registry.pair(&token, "ungranted device").await?;
    let registration_id = Registry::summaries(&ungranted_path)?
        .pop()
        .unwrap()
        .registration_id;
    let mut ungranted = ungranted_registry
        .connect_registration(&registration_id)
        .await?;
    assert!(
        ungranted
            .request(handoffs(workspace, "swarm-review", &handoff_run))
            .await
            .is_err()
    );
    let (entered, reading) = oneshot::channel();
    let (release, publication) = mpsc::channel();
    *policy.0.lock().unwrap() = Some((2, entered, publication));
    let handoff_read = async {
        editor
            .request(handoffs(workspace, "swarm-review", &handoff_run))
            .await
    };
    let cancel = async {
        tokio::time::timeout(Duration::from_secs(5), reading).await??;
        let result = db.control_swarm(
            &handoff_run.id,
            SwarmControl::Cancel,
            handoff_run.revision,
            &fixture_actor(),
            NOW,
        );
        release.send(())?;
        result
    };
    let (response, canceled) = tokio::join!(handoff_read, cancel);
    let canceled = canceled?;
    assert!(
        response.is_err(),
        "changed run published its stale handoffs"
    );
    assert!(
        editor
            .request(handoffs(workspace, "swarm-review", &handoff_run))
            .await
            .is_err()
    );
    assert_eq!(
        editor
            .request(handoffs(workspace, "swarm-review", &canceled))
            .await?["message"]["payload"]["handoffs"][0]["stage"],
        "canceled"
    );
    assert_eq!(
        editor.request(Operation::Status).await?["pairedPackageInventory"],
        1
    );
    assert_eq!(
        editor.request(inventory(workspace)).await?["message"]["payload"],
        json!({
            "requestId":"inventory","workspaceId":workspace,"hasMore":false,"packages":[
                {"id":"disabled-tool","version":"1","enabled":false,"pinned":false},
                {"id":"workspace-tool","version":"1","enabled":true,"pinned":true},
                {"id":"workspace-tool","version":"2","enabled":true,"pinned":false}
            ]
        })
    );
    assert!(editor.request(inventory(outside)).await.is_err());
    let (entered, reading) = oneshot::channel();
    let (release, publication) = mpsc::channel();
    *policy.0.lock().unwrap() = Some((2, entered, publication));
    let package_read = async { editor.request(inventory(workspace)).await };
    let replace_role = async {
        tokio::time::timeout(Duration::from_secs(5), reading).await??;
        let change = db.update_collaboration_membership(
            workspace,
            &device.device_id,
            1,
            CollaborationRole::Admin,
            "owner",
            NOW,
        );
        release.send(())?;
        Ok::<_, anyhow::Error>(change?.revision)
    };
    let (response, revision) = tokio::join!(package_read, replace_role);
    let revision = revision?;
    assert!(
        response.is_err(),
        "a replacement grant inherited the prepared inventory"
    );
    assert!(editor.request(inventory(workspace)).await.is_ok());
    let (entered, reading) = oneshot::channel();
    let (release, publication) = mpsc::channel();
    *policy.0.lock().unwrap() = Some((2, entered, publication));
    let handoff_read = async {
        editor
            .request(handoffs(workspace, "swarm-review", &canceled))
            .await
    };
    let replace_role = async {
        tokio::time::timeout(Duration::from_secs(5), reading).await??;
        let change = db.update_collaboration_membership(
            workspace,
            &device.device_id,
            revision,
            CollaborationRole::Editor,
            "owner",
            NOW,
        );
        release.send(())?;
        Ok::<_, anyhow::Error>(change?.revision)
    };
    let (response, revision) = tokio::join!(handoff_read, replace_role);
    let revision = revision?;
    assert!(
        response.is_err(),
        "replacement grant inherited prepared handoffs"
    );
    assert!(
        editor
            .request(handoffs(workspace, "swarm-review", &canceled))
            .await
            .is_ok()
    );
    assert_eq!(
        editor.request(Operation::Status).await?["pairedSharedMemory"],
        1
    );
    assert_eq!(
        editor.request(request(ACCESS, workspace, None)).await?["message"]["payload"],
        json!({"requestId":"memory-read","workspaceId":workspace,"canSearch":true})
    );
    assert_eq!(
        editor
            .request(request(SEARCH, workspace, Some("needle")))
            .await?["message"]["payload"]["hits"],
        json!([])
    );
    db.promote_memory(&public, NOW)?;
    let published = editor
        .request(request(SEARCH, workspace, Some("NEEDLE")))
        .await?;
    assert_eq!(
        published["message"]["payload"]["hits"],
        json!([
            {"id":"published","title":"Fixture note","excerpt":"needle token=[REDACTED]"}
        ])
    );
    assert_eq!(
        editor
            .request(request(SEARCH, workspace, Some("hidden-local-marker")))
            .await?["message"]["payload"]["hits"],
        json!([])
    );
    assert!(
        editor
            .request(request(SEARCH, outside, Some("needle")))
            .await
            .is_err()
    );
    assert!(
        Operation::memory(json!({"type":"workspace.memory.export.request",
        "requestId":"export","workspaceId":workspace,"scope":"shared"}))
        .is_err()
    );

    let export = |grant: &Value| {
        Operation::memory(json!({"type":EXPORT,
        "requestId":"paired-export","workspaceId":workspace,"exportGrant":grant}))
        .unwrap()
    };
    let old = db
        .collaboration_membership(workspace, &device.device_id)?
        .unwrap();
    let editor_grant = json!({"membershipId":old.id,"revision":old.revision});
    assert!(editor.request(export(&editor_grant)).await.is_err());
    let admin = db.update_collaboration_membership(
        workspace,
        &device.device_id,
        revision,
        CollaborationRole::Admin,
        "owner",
        NOW,
    )?;
    let access = editor.request(request(ACCESS, workspace, None)).await?;
    let grant = &access["message"]["payload"]["exportGrant"];
    assert_eq!(
        grant,
        &json!({"membershipId":admin.id,"revision":admin.revision})
    );
    assert!(editor.request(export(&editor_grant)).await.is_err());
    let reply = editor.request(export(grant)).await?;
    let payload = &reply["message"]["payload"];
    assert_eq!(
        reply["message"]["type"],
        "workspace.memory.shared.export.response"
    );
    assert_eq!(payload["scope"], "shared");
    assert_eq!(payload["exportGrant"], *grant);
    assert_eq!(
        payload["records"],
        json!([{
            "id":public.id,"workspaceId":workspace,"scope":"shared","scopeId":workspace,
            "title":"Fixture note","body":"needle token=[REDACTED]","revision":2,
            "createdAt":NOW,"updatedAt":NOW,"promotedAt":NOW,
        }])
    );
    let audit_count = |db: &Store| -> Result<usize> {
        Ok(db
            .collaboration_audit(workspace)?
            .iter()
            .filter(|e| e.action == "memory.shared.export")
            .count())
    };
    assert_eq!(audit_count(&db)?, 1);
    // The first three checks cover request, search and export. The fourth
    // begins publication after the snapshot has already been prepared.
    let (entered, reading) = oneshot::channel();
    let (release, publication) = mpsc::channel();
    *policy.0.lock().unwrap() = Some((4, entered, publication));
    let exporting = editor.request(export(grant));
    let downgrade = async {
        tokio::time::timeout(Duration::from_secs(5), reading).await??;
        let updated = db.update_collaboration_membership(
            workspace,
            &device.device_id,
            admin.revision,
            CollaborationRole::Editor,
            "owner",
            NOW,
        );
        release.send(())?;
        Ok::<_, anyhow::Error>(updated?.revision)
    };
    let (result, changed) = tokio::join!(exporting, downgrade);
    let revision = changed?;
    assert!(result.is_err(), "downgrade must withhold prepared exports");
    assert!(editor.request(export(grant)).await.is_err());
    assert_eq!(audit_count(&db)?, 1);

    let (entered, reading) = oneshot::channel();
    let (release, publication) = mpsc::channel();
    *policy.0.lock().unwrap() = Some((2, entered, publication));
    let search = async {
        editor
            .request(request(SEARCH, workspace, Some("needle")))
            .await
    };
    let revoke = async {
        tokio::time::timeout(Duration::from_secs(5), reading).await??;
        let revoked = db.revoke_collaboration_membership(
            workspace,
            &device.device_id,
            revision,
            "owner",
            NOW,
        );
        release.send(())?;
        ensure!(revoked?.revoked, "fixture did not revoke membership");
        Ok::<_, anyhow::Error>(())
    };
    let (response, revoke) = tokio::join!(search, revoke);
    revoke?;
    assert!(
        response.is_err(),
        "revoked device received prepared Memory content"
    );
    assert!(editor.request(inventory(workspace)).await.is_err());
    assert!(
        editor
            .request(handoffs(workspace, "swarm-review", &canceled))
            .await
            .is_err()
    );
    assert!(
        editor
            .request(request(SEARCH, workspace, Some("needle")))
            .await
            .is_err()
    );
    daemon.stop(&mut local).await?;
    relay_task.abort();
    Ok(())
}
