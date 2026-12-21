use pilsner_catalog::{
    Entry, ProviderSnapshot,
    compact::{Capabilities, Delivery, Scope, modes_for_client, payload},
};
use serde_json::{Value, json};

fn entry() -> Entry {
    serde_json::from_value(json!({
        "provider":"pi","status":"ready","enabled":true,"source":"builtin","label":"Pi",
        "models":[{"provider":"pi","id":"fixture","label":"Fixture","aliases":[],"isDefault":false,
            "thinkingOptions":[{"id":"high","label":"High"}],"defaultThinkingOptionId":"high"}],
        "modes":[],"defaultModeId":null,"fetchedAt":"2026-12-15T05:00:00Z"
    }))
    .unwrap()
}

fn snapshot() -> ProviderSnapshot {
    ProviderSnapshot {
        cwd: "/synthetic/project".into(),
        request_id: "fixture-request".into(),
        generated_at: "2026-12-15T05:20:00Z".into(),
        entries: vec![entry()],
    }
}

#[test]
fn mode_icons_are_downgraded_in_each_legacy_body_and_hashes_keep_their_scope() {
    let mut snapshot = snapshot();
    snapshot.entries[0].modes = serde_json::from_value(json!([
        {"id":"without","label":"Without"},
        {"id":"check","label":"Check","icon":"ShieldCheck"},
        {"id":"alert","label":"Alert","icon":"ShieldAlert"},
        {"id":"off","label":"Off","icon":"ShieldOff"},
        {"id":"question","label":"Question","icon":"ShieldQuestionMark"},
        {"id":"custom","label":"Custom","icon":"Rocket"}
    ]))
    .unwrap();
    let modes = &snapshot.entries[0].modes;
    assert!(matches!(
        modes_for_client(modes, true),
        std::borrow::Cow::Borrowed(_)
    ));
    assert!(matches!(
        modes_for_client(&modes[..5], false),
        std::borrow::Cow::Borrowed(_)
    ));
    let request = json!({});
    let emit = |caps| payload(&snapshot, caps, Scope::Global, Delivery::Get(&request)).unwrap();
    for compact in [false, true] {
        let caps = Capabilities {
            compact,
            references: compact,
            custom_mode_icons: false,
        };
        let legacy = emit(caps);
        let modern = emit(Capabilities {
            custom_mode_icons: true,
            ..caps
        });
        let rows = |value: &Value| {
            if compact {
                value["compactSnapshot"]["entries"][0]["modes"].clone()
            } else {
                value["entries"][0]["modes"].clone()
            }
        };
        assert!(rows(&legacy)[0].get("icon").is_none());
        for i in 0..5 {
            assert_eq!(rows(&legacy)[i], rows(&modern)[i]);
        }
        assert_eq!(rows(&legacy)[5]["icon"], "ShieldCheck");
        assert_eq!(rows(&modern)[5]["icon"], "Rocket");
        if compact {
            assert_ne!(legacy["snapshotHash"], modern["snapshotHash"]);
            let known = json!({"knownHashes":[legacy["snapshotHash"]]});
            let emit_ref =
                |caps| payload(&snapshot, caps, Scope::Global, Delivery::Get(&known)).unwrap();
            assert_eq!(emit_ref(caps)["notModified"], true);
            let modern = emit_ref(Capabilities {
                custom_mode_icons: true,
                ..caps
            });
            assert!(modern.get("notModified").is_none());
            assert!(modern.get("compactSnapshot").is_some());
        }
    }
    assert_eq!(modes[5].icon.as_deref(), Some("Rocket"));
}

#[test]
fn embedded_and_reference_snapshots_negotiate_each_pinned_wire_shape() {
    let mut snapshot = snapshot();
    let reference = Capabilities::from_client(
        &json!({"compact_provider_snapshots":true,"provider_snapshot_references":true}),
    );
    let embedded = Capabilities {
        references: false,
        ..reference
    };
    let empty = json!({});
    let get = |snapshot: &ProviderSnapshot, caps, request: &Value| {
        payload(snapshot, caps, Scope::Workspace, Delivery::Get(request)).unwrap()
    };
    let full = get(
        &snapshot,
        Capabilities::default(),
        &json!({"knownHashes":["none"]}),
    );
    assert_eq!(
        full["entries"],
        serde_json::to_value(&snapshot.entries).unwrap()
    );
    assert!(full.get("snapshotHash").is_none());
    let ref_body = get(&snapshot, reference, &empty);
    // Golden from Node's JSON.stringify and crypto, using the Rust entry's public field order.
    let hash = "evydnf2rCOWMId88otFq4GtP69pRLe5Kgjrb_DdhVAE";
    assert_eq!(ref_body["snapshotHash"], hash);
    assert_eq!(ref_body["fetchedAt"]["pi"], "2026-12-15T05:00:00Z");
    assert!(
        ref_body["compactSnapshot"]["entries"][0]
            .get("fetchedAt")
            .is_none()
    );
    assert_eq!(
        ref_body["compactSnapshot"]["entries"][0]["models"][0]["thinkingSet"],
        0
    );
    assert_eq!(
        ref_body["compactSnapshot"]["thinkingSets"][0],
        json!({"options":[{"id":"high","label":"High"}],"defaultOptionId":"high"})
    );

    let old_embedded = get(&snapshot, embedded, &empty);
    assert!(old_embedded.get("fetchedAt").is_none());
    assert_eq!(
        old_embedded["compactSnapshot"]["entries"][0]["fetchedAt"],
        "2026-12-15T05:00:00Z"
    );
    assert_ne!(old_embedded["snapshotHash"], hash);
    snapshot.entries[0].fetched_at = Some("2026-12-15T05:10:00Z".into());
    assert_ne!(
        get(&snapshot, embedded, &empty)["snapshotHash"],
        old_embedded["snapshotHash"]
    );
    snapshot.cwd = "/another/project".into();
    for condition in [
        json!({"ifNoneMatch":hash}),
        json!({"ifNoneMatch":"wrong","knownHashes":["other",hash]}),
    ] {
        let match_body = get(&snapshot, reference, &condition);
        assert_eq!(match_body["notModified"], true);
        assert_eq!(match_body["cwd"], "/another/project");
        assert_eq!(match_body["requestId"], "fixture-request");
        assert_eq!(match_body["fetchedAt"]["pi"], "2026-12-15T05:10:00Z");
        assert!(match_body.get("compactSnapshot").is_none());
    }
    let update = payload(
        &snapshot,
        reference,
        Scope::Global,
        Delivery::Update {
            subscription_id: Some("updates"),
        },
    )
    .unwrap();
    assert_eq!(update["snapshotHash"], hash);
    assert_eq!(update["subscriptionId"], "updates");
    for key in ["cwd", "requestId", "notModified", "compactSnapshot"] {
        assert!(update.get(key).is_none(), "{key}");
    }
    let update = payload(
        &snapshot,
        embedded,
        Scope::Workspace,
        Delivery::Update {
            subscription_id: None,
        },
    )
    .unwrap();
    assert!(update.get("compactSnapshot").is_some());
    assert!(update.get("requestId").is_none());
}

#[test]
fn thinking_sets_share_options_and_defaults_across_providers() {
    let mut snapshot = snapshot();
    let mut next = entry();
    next.provider = "omp".into();
    let mut repeat = next.models[0].clone();
    repeat.id = "another".into();
    next.models.push(repeat.clone());
    repeat.id = "different-default".into();
    repeat.default_thinking_option_id = None;
    next.models.push(repeat.clone());
    repeat.id = "only-default".into();
    repeat.thinking_options.clear();
    repeat.default_thinking_option_id = Some("default".into());
    next.models.push(repeat);
    snapshot.entries.push(next);
    let body = payload(
        &snapshot,
        Capabilities {
            compact: true,
            ..Capabilities::default()
        },
        Scope::Workspace,
        Delivery::Get(&json!({})),
    )
    .unwrap();
    let compact = &body["compactSnapshot"];
    assert_eq!(compact["thinkingSets"].as_array().unwrap().len(), 2);
    let models = compact["entries"][1]["models"].as_array().unwrap();
    assert_eq!(
        models
            .iter()
            .map(|model| model["thinkingSet"].as_u64())
            .collect::<Vec<_>>(),
        [Some(0), Some(0), Some(1), None]
    );
    assert!(
        models
            .iter()
            .all(|model| model.get("provider").is_none() && model.get("thinkingOptions").is_none())
    );
    assert_eq!(models[3]["defaultThinkingOptionId"], "default");
}
