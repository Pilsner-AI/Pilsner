use super::*;

pub(in crate::hub) async fn permissions(
    home: &Path,
    action: Permissions,
    key: Option<String>,
) -> Result<Rows> {
    let guard = RegistrationGuard::acquire(home)?;
    let Some(Record::Registered(current)) = guard.current()? else {
        bail!("No registered worker; check hub status");
    };
    let desired = match action {
        Permissions::List => {
            ensure!(key.is_none(), "permissions list uses the saved worker only");
            ensure!(current.pending_workspaces.is_none(), "{UNCERTAIN}");
            verify(&current).await?;
            return Ok(Rows {
                data: if current.workspaces.is_empty() {
                    json!([])
                } else {
                    json!([{"permission":"hub.execute","description":"Run agents for Hub automations"}])
                },
                id: "permission",
                columns: &[("PERMISSION", "permission"), ("DESCRIPTION", "description")],
            });
        }
        Permissions::Grant { workspaces, .. } => {
            let count = workspaces.len();
            let target: BTreeSet<_> = workspaces.into_iter().collect();
            ensure!(
                count == target.len() && count > 0,
                "provide distinct workspace IDs"
            );
            validate_grant(&current.name, &target)?;
            target
        }
        Permissions::Revoke { .. } => {
            ensure!(key.is_none(), "revocation uses the saved worker only");
            BTreeSet::new()
        }
    };
    let remote = Hub::worker(&current.origin, current.token.clone())?;
    let mut next = current.clone();
    next.workspaces = desired.clone();
    next.pending_workspaces = None;
    if desired != current.workspaces {
        next.grant_revision = current
            .grant_revision
            .checked_add(1)
            .context("Worker revision exhausted")?;
    }
    // If a reply was lost, read the authoritative revision before making another change.
    if let Some(target) = &current.pending_workspaces {
        ensure!(target == &desired, "{UNCERTAIN}");
        let status: Inspection = remote.get(&format!("/v1/workers/{}", current.id)).await?;
        if matches_worker(&status, &next) {
            guard.update_grant(&current, &next)?;
            return Ok(row(
                Some(&Record::Registered(next)),
                "registered",
                status.last_seen_ms,
                None,
            ));
        }
        ensure!(matches_worker(&status, &current), "{UNCERTAIN}");
    } else {
        let status = verify(&current).await?;
        if desired == current.workspaces {
            return Ok(row(
                Some(&Record::Registered(current)),
                "registered",
                status.last_seen_ms,
                None,
            ));
        }
    }
    let mut body = json!({"expectedRevision": current.grant_revision, "workspaces": desired});
    if !desired.is_empty() {
        let operator = Hub::new(home, Some(current.origin.clone()), key)?;
        body["enrollmentToken"] = json!(grant_token(&operator).await?);
    }
    let mut pending = current.clone();
    pending.pending_workspaces = Some(desired);
    guard.update_grant(&current, &pending)?;
    let status: Inspection = match remote.permissions(current.id, &body).await {
        Ok(status) => status,
        Err(error) if error.is::<EnrollmentRejected>() => {
            // Restore only on a definite rejection. An earlier uncertain attempt stays paused.
            guard.update_grant(&pending, &current)?;
            return Err(error.context("Hub rejected the worker permission change"));
        }
        Err(error) => return Err(error.context(UNCERTAIN)),
    };
    ensure!(matches_worker(&status, &next), "{UNCERTAIN}");
    guard.update_grant(&pending, &next).context(UNCERTAIN)?;
    Ok(row(
        Some(&Record::Registered(next)),
        "registered",
        status.last_seen_ms,
        None,
    ))
}
