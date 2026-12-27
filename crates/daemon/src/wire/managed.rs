//! Worktree operations use a reserved workspace ID and a host-owned journal.
use super::*;
use pilsner_workspaces::creation::{
    PreparedWorktree, SetupState, WorktreeSource, prepare_worktree,
};
use sha2::{Digest, Sha256};
use std::path::Path;

pub(in crate::wire) fn descriptor(w: &Workspace, p: &Project, fields: Option<&Value>) -> Value {
    let mut entry = workspace(w, p);
    if let Some(fields) = fields {
        for key in [
            "createdAt",
            "updatedAt",
            "branch",
            "baseBranch",
            "setupStatus",
            "worktreeSlug",
            "title",
            "pinnedAt",
            "labels",
            "metadata",
        ] {
            if let Some(value) = fields.get(key) {
                entry[key] = value.clone();
            }
        }
        entry["statusEnteredAt"] = fields["createdAt"].clone();
        entry["activityAt"] = fields["updatedAt"].clone();
    }
    entry
}

pub(crate) fn bucket(project: &str) -> String {
    base16ct::lower::encode_string(&Sha256::digest(project.as_bytes()))
}
pub(crate) fn is_managed(home: &Path, w: &Workspace) -> bool {
    let path = Path::new(&w.cwd);
    w.kind == "worktree"
        && w.id.starts_with("wks_")
        && path.parent() == Some(home.join("worktrees").join(bucket(&w.project_id)).as_path())
        && path.file_name().is_some_and(|s| {
            !s.as_encoded_bytes().starts_with(b".")
                && !s.as_encoded_bytes().starts_with(b"retained-wks_")
        })
}

pub(super) async fn setup(h: &Host, m: &Value) -> Result<Value> {
    let id = crate::dispatch::string(m, "workspaceId")?;
    let w = h.db.call(move |db| db.workspace(&id)).await?;
    ensure!(!w.archived, "workspace archived");
    let mut snapshot = Value::Null;
    if is_managed(&h.home, &w) {
        let parent = h.home.join("worktrees").join(bucket(&w.project_id));
        let checked = pilsner_workspaces::creation::worktree_setup(&parent, &w.id)
            .await?
            .context("worktree record missing")?;
        ensure!(
            checked.path == Path::new(&w.cwd),
            "worktree identity changed"
        );
        snapshot =
            workspace_setup::snapshot(&w, &checked.branch, &checked.setup, &checked.setup_commands);
    }
    Ok(json!({"workspaceId":w.id,"snapshot":snapshot}))
}

pub(crate) fn operation_key(key: &str) -> Result<String> {
    ensure!(!key.is_empty() && key.len() <= 512, "invalid operation key");
    Ok(format!(
        "git-{}",
        base16ct::lower::encode_string(&Sha256::digest(key.as_bytes()))
    ))
}

pub(crate) fn authorize_checkout(
    h: &Host,
    principal: &access::Principal,
    project: &Project,
    source: &WorktreeSource,
) -> Result<Value> {
    let root = Path::new(&project.root);
    ensure!(project.kind == "git", "project is not a Git repository");
    ensure!(
        !root.starts_with(&h.home) && !h.home.starts_with(root),
        "repository overlaps private host state"
    );
    let context = json!({"projectId":project.id,"cwd":project.root,"source":source});
    principal.check(h.policy.as_ref(), "worktree.create", &context)?;
    if source.is_change_request() {
        principal.check(h.policy.as_ref(), "git.fetch", &context)?;
    }
    Ok(context)
}

pub(crate) async fn prepare_checkout(
    h: &Host,
    project: &Project,
    id: &str,
    source: &WorktreeSource,
    trusted: bool,
) -> Result<(PreparedWorktree, Value)> {
    let parent = h.home.join("worktrees").join(bucket(&project.id));
    match tokio::fs::create_dir(&parent).await {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    let ready = prepare_worktree(Path::new(&project.root), &parent, id, source, trusted).await?;
    ensure!(
        ready.setup != SetupState::Running,
        "worktree setup is still in progress; retry this request"
    );
    let fields = json!({"branch":ready.branch,"baseBranch":ready.base_ref,
        "setupStatus":json!(ready.setup)["status"],
        "worktreeSlug":ready.path.file_name().and_then(|s|s.to_str())});
    Ok((ready, fields))
}

pub(crate) async fn create(
    h: &Arc<Host>,
    principal: &access::Principal,
    m: &Value,
    key: &str,
    allow_setup: bool,
) -> Result<Value> {
    create_bound(h, principal, m, key, allow_setup, None).await
}

pub(crate) async fn create_bound(
    h: &Arc<Host>,
    principal: &access::Principal,
    m: &Value,
    key: &str,
    allow_setup: bool,
    approved_https_origin: Option<String>,
) -> Result<Value> {
    ensure!(
        m["internal"] != true,
        "private workspaces cannot be created remotely"
    );
    let title = pilsner_storage::normalized_title(&m["title"])?;
    let metadata = pilsner_storage::entity_metadata(&m["metadata"])?;
    let source: WorktreeSource = serde_json::from_value(m["source"].clone())?;
    let source = if let Some(url) = &approved_https_origin {
        source.with_approved_https_origin(url.clone())?
    } else {
        source
    };
    let cwd = source.cwd.clone();
    let pid = source.project_id.clone();
    let (project, workspaces) =
        h.db.call(move |db| {
            let workspaces = db.workspaces(false)?;
            let project = if let Some(id) = pid {
                db.project(&id)?
            } else {
                let cwd = cwd.context("a registered project or checkout is required")?;
                if let Some(w) = workspaces.iter().find(|w| Path::new(&w.cwd) == cwd) {
                    db.project(&w.project_id)?
                } else {
                    db.projects()?
                        .into_iter()
                        .find(|p| Path::new(&p.root) == cwd)
                        .context("unregistered repository")?
                }
            };
            Ok((project, workspaces))
        })
        .await?;
    let root = Path::new(&project.root);
    if let Some(cwd) = &source.cwd {
        ensure!(
            cwd == root
                || workspaces
                    .iter()
                    .any(|w| w.project_id == project.id && cwd == Path::new(&w.cwd)),
            "checkout is not registered to this project"
        );
    }
    let context = authorize_checkout(h, principal, &project, &source)?;
    let remote = source.is_change_request();
    let trusted = if allow_setup && !remote {
        let config = h.config.read().await;
        workspaces.iter().any(|w| {
            w.project_id == project.id
                && w.cwd == project.root
                && config.trusted_workspaces.contains(&w.id)
        })
    } else {
        false
    };
    if trusted {
        principal.check(h.policy.as_ref(), "worktree.copy_include", &context)?;
        principal.check(h.policy.as_ref(), "script.run", &context)?;
    }
    let mut body = m.clone();
    for k in ["requestId", "subscribe", "idempotencyKey"] {
        body.as_object_mut()
            .context("invalid creation request")?
            .remove(k);
    }
    if let Some(url) = &approved_https_origin {
        body["legacyApprovedOrigin"] = json!(url);
    }
    let requested = m["workspaceId"].as_str().map(str::to_owned);
    let key = operation_key(key)?;
    let reservation = key.clone();
    let id =
        h.db.call(move |db| db.reserve_worktree(&reservation, &body, requested.as_deref()))
            .await?;
    let (ready, mut fields) = prepare_checkout(h, &project, &id, &source, trusted).await?;
    fields["title"] = json!(title);
    if !metadata.is_empty() {
        fields["metadata"] = json!(metadata);
    }
    if !allow_setup && let Some(parent) = m["parentWorkspaceId"].as_str() {
        fields["parentWorkspaceId"] = json!(parent);
    }
    let w = Workspace {
        id,
        project_id: project.id.clone(),
        cwd: ready.path.to_str().context("invalid worktree path")?.into(),
        name: title.unwrap_or_else(|| ready.branch.clone()),
        kind: "worktree".into(),
        archived: false,
        background: m["background"] == true,
    };
    let (w, fields) =
        h.db.call(move |db| {
            let w = db.publish_worktree(&key, w, &fields)?;
            let saved = db.workspace_fields(&w.id)?;
            Ok((w, saved))
        })
        .await?;
    ensure!(!allow_setup || !w.archived, "workspace is archived");
    let _ = h.events.send(json!({"workspaceChanged":w.id}));
    if !w.archived {
        let snapshot =
            workspace_setup::snapshot(&w, &ready.branch, &ready.setup, &ready.setup_commands);
        let _ = h
            .events
            .send(json!({"setupChanged":w.id,"snapshot":snapshot}));
    }
    let mut reply = json!({"workspace":descriptor(&w,&project,Some(&fields)),"setupTerminalId":null,"error":null});
    match ready.setup {
        SetupState::Blocked { reason } => reply["setupSkippedReason"] = json!(reason),
        SetupState::Failed { error } => reply["error"] = json!(error),
        SetupState::Completed | SetupState::Running => (),
    }
    Ok(reply)
}
