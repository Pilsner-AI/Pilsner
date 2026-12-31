use crate::{
    AcpDialect, LaunchRequest, Provider, ProviderError,
    protocol::{Session, Step},
};
use serde_json::{Value, json};

const NAMESPACE: &str = "router/vendor/model";

fn new_session(
    dialect: AcpDialect,
    model: Option<&str>,
    mode: Option<&str>,
    loaded: bool,
) -> Session {
    let mut request = LaunchRequest::new(Provider::Acp, ".", "fixture");
    request.acp_dialect = dialect;
    request.model = model.map(str::to_owned);
    request.acp_mode = mode.map(str::to_owned);
    request.session_id = loaded.then(|| "s".into());
    let mut session = Session::new(request, None, None);
    let init = response(
        &mut session,
        1,
        json!({"agentCapabilities":{"loadSession":true}}),
    )
    .unwrap();
    assert_eq!(
        init.writes[0]["method"],
        if loaded {
            "session/load"
        } else {
            "session/new"
        }
    );
    session
}

fn response(session: &mut Session, id: u64, result: Value) -> Result<Step, ProviderError> {
    session.process(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn write(step: Step, method: &str) -> (u64, Value) {
    assert_eq!(step.writes.len(), 1);
    let write = &step.writes[0];
    assert_eq!(write["method"], method);
    (write["id"].as_u64().unwrap(), write["params"].clone())
}

fn selector(id: &str, current: &str, choices: &[&str]) -> Value {
    let options: Vec<_> = choices.iter().map(|value| json!({"value":value})).collect();
    json!({"id":id, "type":"select","currentValue":current,"options":options})
}

fn goose_options(provider: &str, model: &str) -> Value {
    json!([
        selector("provider", provider, &["default", "router"]),
        selector("model", model, &["default-model", "vendor/model"]),
    ])
}

fn inventory(configured: bool) -> Value {
    json!({"entries":[{
        "providerId":"router","providerName":"Router","configured":configured,
        "models":[{"id":"vendor/model","name":"Model"}],
    }]})
}

#[test]
fn goose_configures_a_namespaced_model_on_new_and_resumed_sessions() {
    for loaded in [false, true] {
        let mut session = new_session(AcpDialect::Goose, Some(NAMESPACE), None, loaded);
        let mut opened = json!({"configOptions":goose_options("default", "default-model")});
        if !loaded {
            opened["sessionId"] = json!("s");
        }
        let (list, params) = write(
            response(&mut session, 2, opened).unwrap(),
            "_goose/unstable/providers/list",
        );
        assert_eq!(params, json!({"providerIds":[]}));
        let metadata = json!({
            "method":"session/update","params":{"sessionId":"s","update":{
                "sessionUpdate":"current_mode_update","currentModeId":"ready"
            }}
        });
        let events = session.process(metadata.clone()).unwrap().events;
        assert!(
            matches!(events.as_slice(), [crate::ProviderEvent::Native { kind, payload }]
            if kind == "session/update" && payload == &metadata)
        );
        let (provider, params) = write(
            response(&mut session, list, inventory(true)).unwrap(),
            "session/set_config_option",
        );
        assert_eq!(
            params,
            json!({"sessionId":"s","configId":"provider","value":"router"})
        );
        let (model, params) = write(
            response(
                &mut session,
                provider,
                json!({"configOptions":goose_options("router", "default-model")}),
            )
            .unwrap(),
            "session/set_config_option",
        );
        assert_eq!(
            params,
            json!({"sessionId":"s","configId":"model","value":"vendor/model"})
        );
        write(
            response(
                &mut session,
                model,
                json!({"configOptions":goose_options("router", "vendor/model")}),
            )
            .unwrap(),
            "session/prompt",
        );
    }
}

#[test]
fn goose_does_not_prompt_after_false_missing_or_reverted_set_confirmations() {
    for failure in [
        "wrong-provider",
        "missing-provider",
        "ambiguous-provider",
        "wrong-model",
        "reverted-provider",
    ] {
        let mut session = new_session(AcpDialect::Goose, Some(NAMESPACE), None, false);
        let (list, _) = write(
            response(
                &mut session,
                2,
                json!({
                    "sessionId":"s","configOptions":goose_options("default", "default-model"),
                }),
            )
            .unwrap(),
            "_goose/unstable/providers/list",
        );
        let (provider, _) = write(
            response(&mut session, list, inventory(true)).unwrap(),
            "session/set_config_option",
        );
        let invalid = match failure {
            "wrong-provider" => json!({"configOptions":goose_options("default", "default-model")}),
            "missing-provider" => json!({}),
            "ambiguous-provider" => json!({"configOptions":[
                selector("provider", "router", &[]),
                selector("provider", "default", &[]),
            ]}),
            _ => {
                let (model, _) = write(
                    response(
                        &mut session,
                        provider,
                        json!({"configOptions":goose_options("router", "default-model")}),
                    )
                    .unwrap(),
                    "session/set_config_option",
                );
                let (p, m) = if failure == "wrong-model" {
                    ("router", "default-model")
                } else {
                    ("default", "vendor/model")
                };
                assert!(
                    response(
                        &mut session,
                        model,
                        json!({"configOptions":goose_options(p, m)})
                    )
                    .is_err(),
                    "{failure}"
                );
                continue;
            }
        };
        assert!(
            response(&mut session, provider, invalid).is_err(),
            "{failure}"
        );
    }
}

#[test]
fn goose_falls_back_to_the_full_native_id_and_standard_acp_never_probes() {
    for (dialect, rejected) in [
        (AcpDialect::Goose, false),
        (AcpDialect::Goose, true),
        (AcpDialect::Standard, false),
    ] {
        let mut session = new_session(dialect, Some(NAMESPACE), None, false);
        let opened = response(
            &mut session,
            2,
            json!({"sessionId":"s",
                "models":{"currentModelId":"old","availableModels":[{"modelId":NAMESPACE}]},
            }),
        )
        .unwrap();
        let native = if dialect == AcpDialect::Goose {
            let (list, _) = write(opened, "_goose/unstable/providers/list");
            if rejected {
                session
                    .process(json!({"id":list,"error":{"code":-32601,"message":"unsupported"}}))
                    .unwrap()
            } else {
                response(&mut session, list, inventory(false)).unwrap()
            }
        } else {
            opened
        };
        let (model, params) = write(native, "session/set_model");
        assert_eq!(params["modelId"], NAMESPACE);
        write(
            response(&mut session, model, json!({})).unwrap(),
            "session/prompt",
        );
    }
}

#[test]
fn hermes_uses_legacy_aliases_only_when_necessary_and_prefers_native_policy() {
    for (saved, policy) in [
        ("default", "ask"),
        ("accept_edits", "workspace_session"),
        ("dont_ask", "session"),
    ] {
        let mut session = new_session(AcpDialect::Hermes, None, Some(saved), true);
        let (request, params) = write(
            response(
                &mut session,
                2,
                json!({
                    "modes":{"currentModeId":"other","availableModes":[{"id":policy}]},
                    "configOptions":[selector("edit_approval_policy", "other", &[policy])],
                }),
            )
            .unwrap(),
            "session/set_config_option",
        );
        assert_eq!(
            params,
            json!({"sessionId":"s","configId":"edit_approval_policy","value":policy})
        );
        write(
            response(
                &mut session,
                request,
                json!({"configOptions":[
                    selector("edit_approval_policy", policy, &[policy]),
                ]}),
            )
            .unwrap(),
            "session/prompt",
        );
    }

    let mut session = new_session(AcpDialect::Hermes, None, Some("default"), false);
    let (_, params) = write(
        response(
            &mut session,
            2,
            json!({"sessionId":"s",
                "modes":{"currentModeId":"other","availableModes":[{"id":"default"}]},
                "configOptions":[selector("edit_approval_policy", "other", &["ask"])],
            }),
        )
        .unwrap(),
        "session/set_mode",
    );
    assert_eq!(params["modeId"], "default");

    for dialect in [AcpDialect::Hermes, AcpDialect::Standard] {
        let mut session = new_session(dialect, None, Some("default"), false);
        let choices: &[&str] = if dialect == AcpDialect::Hermes {
            &["other"]
        } else {
            &["ask"]
        };
        assert!(
            response(
                &mut session,
                2,
                json!({"sessionId":"s",
                    "configOptions":[selector("edit_approval_policy", "other", choices)],
                })
            )
            .is_err()
        );
    }

    let mut session = new_session(AcpDialect::Hermes, None, Some("default"), false);
    let (request, _) = write(
        response(
            &mut session,
            2,
            json!({"sessionId":"s",
                "configOptions":[selector("edit_approval_policy", "other", &["ask"])],
            }),
        )
        .unwrap(),
        "session/set_config_option",
    );
    assert!(
        response(
            &mut session,
            request,
            json!({"configOptions":[
                selector("edit_approval_policy", "other", &["ask"]),
            ]})
        )
        .is_err()
    );
}
