use super::*;

fn id_field<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 128
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        })
        .context(UNAVAILABLE)
}

pub(super) fn scope(offer: &ManagedResearchOffer, server: &str) -> Value {
    json!({"workspaceId":offer.workspace_id,"experimentId":offer.experiment_id,
        "serverId":server,"sourceHostId":offer.source_host_id,"deviceId":offer.device_id,
        "binding":offer.binding,"hubMeasurement":offer.hub_pin})
}

pub(super) fn permits(access: &JobAccess<'_>, offer: &ManagedResearchOffer) -> Result<()> {
    let owner = access.policy.managed_owner_key()?.context(UNAVAILABLE)?;
    ensure!(offer.owner_key.as_ref() == Some(&owner), UNAVAILABLE);
    let scope = scope(offer, access.server_id);
    access.policy.authorize(
        Origin::ManagedLocal,
        None,
        if offer.hub_pin.is_some() {
            "research.hub-placement.offer"
        } else {
            "research.placement.offer"
        },
        &scope,
    )?;
    access.policy.authorize(
        Origin::Device,
        Some(&offer.device_id),
        if offer.hub_pin.is_some() {
            "research.hub-placement.receive"
        } else {
            "research.placement.receive"
        },
        &scope,
    )
}

pub(super) fn check_offer(
    db: &Store,
    access: &JobAccess<'_>,
    claim: &PairedMeasurementClaim,
    grant: &WorkspaceMembership,
    target_binding: &str,
    pin: Option<&pilsner_domain::swarm::HubMeasurement>,
) -> Result<ManagedResearchOffer> {
    let offer = db
        .managed_research_offer(&claim.binding)?
        .context(UNAVAILABLE)?;
    ensure!(
        offer.workspace_id == claim.workspace_id
            && offer.experiment_id == claim.experiment_id
            && offer.device_id == grant.subject_id
            && offer.source_host_id == claim.source_host_id
            && offer.target_binding == target_binding
            && offer.hub_pin.as_ref() == pin,
        UNAVAILABLE
    );
    permits(access, &offer)?;
    Ok(offer)
}

pub(super) fn catalog(
    db: &Store,
    access: &JobAccess<'_>,
    actor: &Principal,
    request: Value,
) -> Result<Value> {
    let source = id_field(&request, "sourceHostId")?;
    let device_id = device(access, actor)?;
    actor.check(
        access.policy,
        "research.placement.receive",
        &json!({"sourceHostId":source}),
    )?;
    let mut items = Vec::new();
    for offer in db.managed_research_candidates(&device_id, Utc::now().timestamp_millis())? {
        if offer.source_host_id == source
            && permits(access, &offer).is_ok()
            && let Ok((definition, workspace, _, binding)) =
                target(db, access, actor, &offer.experiment_id)
            && binding == offer.target_binding
            && definition.title.len() <= 256
            && !definition.title.chars().any(char::is_control)
        {
            items.push(json!({"workspaceId":workspace.id,"experimentId":definition.id,
                "baselineCommit":definition.baseline_commit,"title":definition.title,"binding":offer.binding}));
        }
    }
    Ok(json!({"items":items}))
}

pub(crate) async fn configure(
    host: &Arc<Host>,
    actor: &Principal,
    owner: bool,
    request: &Value,
) -> Result<Value> {
    ensure!(
        cfg!(unix)
            && owner
            && !host.remote_listener
            && host.listen.ip().is_loopback()
            && actor.origin == Origin::ManagedLocal
            && actor.session.is_none()
            && host.policy.bind(Origin::Local)? == Origin::ManagedLocal
            && !*host.stop.borrow(),
        UNAVAILABLE
    );
    let hub_mode = request["type"] == "workspace.experiment.hub-placement-offer.request";
    let hub_pin = if hub_mode && request["action"] == "offer" {
        Some(serde_json::from_value::<
            pilsner_domain::swarm::HubMeasurement,
        >(request["hubMeasurement"].clone())?)
    } else {
        ensure!(request.get("hubMeasurement").is_none(), UNAVAILABLE);
        None
    };
    let hub_snapshot = if let Some(pin) = &hub_pin {
        #[cfg(unix)]
        {
            actor.check(
                host.policy.as_ref(),
                "research.hub-placement.offer",
                request,
            )?;
            ensure!(request["workspaceId"] == pin.workspace_id, UNAVAILABLE);
            Some(
                super::hub::managed_snapshot(host, pin, id_field(request, "experimentId")?)
                    .await?
                    .2,
            )
        }
        #[cfg(not(unix))]
        anyhow::bail!(UNAVAILABLE);
    } else {
        None
    };
    let h = host.clone();
    let actor = actor.clone();
    let request = request.clone();
    host.db
        .call(move |db| {
            let access = JobAccess::from(h.as_ref());
            let workspace_id = id_field(&request, "workspaceId")?;
            let experiment_id = id_field(&request, "experimentId")?;
            let definition = db.experiment(experiment_id)?;
            let workspace = db.workspace(workspace_id)?;
            ensure!(
                definition.workspace_id == workspace.id && !workspace.archived,
                UNAVAILABLE
            );
            actor.check(
                access.policy,
                "workspace.get",
                &json!({"id":workspace.id,
            "workspaceId":workspace.id,"projectId":workspace.project_id,"cwd":workspace.cwd}),
            )?;
            actor.check(access.policy, if hub_mode { "research.hub-placement.offer" } else { "research.placement.offer" }, &request)?;
            let owner_key = access.policy.managed_owner_key()?.context(UNAVAILABLE)?;
            if request["action"] == "list" {
                ensure!(request.as_object().is_some_and(|fields| fields.len() == 5), UNAVAILABLE);
                let mut offers = Vec::new();
                for (offer, admitted) in db.research_owner_offers(
                    &owner_key, workspace_id, experiment_id, Utc::now().timestamp_millis(), hub_mode,
                )? {
                    let device = Principal { origin: Origin::Device, session: Some(offer.device_id.clone().into()) };
                    if permits(&access, &offer).is_ok()
                        && let Ok((_, _, _, binding)) = target(db, &access, &device, experiment_id)
                        && binding == offer.target_binding
                    {
                        let mut item = json!({"binding":offer.binding,"sourceHostId":offer.source_host_id,
                            "deviceId":offer.device_id,"expiresMs":offer.expires_ms,"admitted":admitted});
                        if let Some(pin) = &offer.hub_pin {
                            item["hubRunId"] = json!(pin.run_id);
                            item["uncertain"] = json!(offer.reserved_claim.is_some() && !admitted);
                        }
                        offers.push(item);
                    }
                    if offers.len() == MAX_ITEMS { break; }
                }
                return Ok(json!({"status":"listed","workspaceId":workspace_id,
                    "experimentId":experiment_id,"offers":offers}));
            }
            if request["action"] == "revoke" {
                ensure!(
                    request.as_object().is_some_and(|fields| fields.len() == 6),
                    UNAVAILABLE
                );
                let binding = id_field(&request, "binding")?;
                let offer = db.managed_research_offer(binding)?.context(UNAVAILABLE)?;
                ensure!(
                    offer.workspace_id == workspace_id && offer.experiment_id == experiment_id
                        && offer.hub_pin.is_some() == hub_mode
                        && offer.owner_key.as_ref() == Some(&owner_key),
                    UNAVAILABLE
                );
                db.revoke_managed_research_offer(binding)?;
                return Ok(json!({"binding":binding,"status":"revoked"}));
            }
            ensure!(
                request["action"] == "offer"
                    && request.as_object().is_some_and(|fields| fields.len() == 8 + usize::from(hub_mode)),
                UNAVAILABLE
            );
            let source = id_field(&request, "sourceHostId")?;
            let device_id = id_field(&request, "deviceId")?;
            ensure!(source != access.server_id, UNAVAILABLE);
            let expires = request["expiresMs"].as_i64().context(UNAVAILABLE)?;
            let now = Utc::now().timestamp_millis();
            ensure!(expires > now && expires <= now + 86_400_000
                && hub_pin.as_ref().is_none_or(|pin| expires <= pin.expires_ms), UNAVAILABLE);
            let device = Principal {
                origin: Origin::Device,
                session: Some(device_id.into()),
            };
            let (_, _, _, target_binding) = target(db, &access, &device, experiment_id)?;
            ensure!(definition.provider_allowlist.is_empty(), UNAVAILABLE);
            let entropy = pilsner_domain::id("research_offer");
            let binding = base16ct::lower::encode_string(&Sha256::digest(serde_json::to_vec(&(
                "pilsner:managed-research:v1",
                &target_binding,
                source,
                expires,
                entropy,
            ))?));
            let offer = ManagedResearchOffer {
                binding,
                target_binding,
                workspace_id: workspace_id.into(),
                experiment_id: experiment_id.into(),
                source_host_id: source.into(),
                device_id: device_id.into(),
                expires_ms: expires,
                owner_key: Some(owner_key),
                hub_pin,
                hub_snapshot,
                reserved_claim: None,
            };
            permits(&access, &offer)?;
            db.insert_managed_research_offer(&offer)?;
            Ok(json!({"binding":offer.binding,"expiresMs":offer.expires_ms,"status":"offered"}))
        })
        .await
}
