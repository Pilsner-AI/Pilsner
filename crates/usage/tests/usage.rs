use pilsner_usage::{AgentScope, ProfileTarget, UsageService};
use serde_json::{Value, json};
use std::fs;
use tempfile::TempDir;

fn configure(home: &TempDir, accounts: Value) {
    let dir = home.path().join("data");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("usage-sources.json"),
        json!({"version":1,"accounts":accounts}).to_string(),
    )
    .unwrap();
}

async fn list(service: &UsageService, options: Value, scope: Option<&AgentScope>) -> Vec<Value> {
    let mut request = json!({"type":"usage.list_reports.request","requestId":"test"});
    for (key, value) in options.as_object().unwrap() {
        request[key] = value.clone();
    }
    service.wire(&request, scope).await.unwrap()
}

fn entry(messages: &[Value], i: usize) -> &Value {
    &messages[i]["payload"]["report"]
}

#[tokio::test]
async fn launch_profiles_use_only_matching_host_accounts_and_reuse_manual_results() {
    let home = TempDir::new().unwrap();
    configure(
        &home,
        json!([
            {"source":"codex","key":"main","provider":"work","label":"Review",
             "fixture":{"email":"private@example.invalid","rate_limit":{"primary_window":{"used_percent":22,"limit_window_seconds":18000}}}},
            {"source":"codex","key":"main","provider":"work","agentId":"private_agent",
             "fixture":{"rate_limit":{"primary_window":{"used_percent":94}}}},
            {"source":"codex","key":"default","fixture":{"rate_limit":{"primary_window":{"used_percent":31}}}},
            {"source":"claude","key":"personal","manual":true,"fixture":{"five_hour":{"utilization":44}}},
            {"source":"openrouter-host","key":"review","provider":"work",
             "models":["vendor/review","vendor/review-fast"],"label":"Review key",
             "fixture":{"data":{"usage_daily":3}}},
            {"source":"openrouter-host","key":"basic","provider":"work","models":["vendor/basic"],
             "label":"Basic key","fixture":{"data":{"usage_daily":8}}},
            {"source":"openrouter-host","key":"unrelated","provider":"other","models":["vendor/review"],
             "label":"private account","fixture":{"data":{"usage_daily":99}}},
            {"source":"openrouter-host","key":"different-id","provider":"work","models":["vendor/review-v2"],
             "label":"private model","fixture":{"data":{"usage_daily":99}}}
        ]),
    );
    let usage = UsageService::new(home.path(), true);
    let targets = [
        ("work", Some("vendor/review")),
        ("work", Some("vendor/basic")),
        ("work", None),
        ("claude", Some("vendor/review")),
        ("work", Some("vendor/review-fast")),
        ("work", Some("vendor/Review")),
    ]
    .map(|(provider, model)| ProfileTarget {
        provider: provider.into(),
        model: model.map(str::to_owned),
    });
    let reports = usage.for_profiles(&targets).await;
    assert_eq!(
        reports
            .iter()
            .map(|r| (r.id.as_str(), r.targets.as_slice()))
            .collect::<Vec<_>>(),
        [
            ("claude:personal", &[3][..]),
            ("codex:main", &[0, 1, 2, 4, 5]),
            ("openrouter-host:basic", &[1]),
            ("openrouter-host:review", &[0, 4]),
        ],
    );
    assert_eq!(reports[0].report["status"], "not_fetched");
    assert_eq!(reports[1].report["windows"][0]["usedPct"], 22.0);
    assert_eq!(reports[1].report["account"], "Review");
    assert_eq!(reports[2].report["balances"][0]["used"], 8.0);
    assert_eq!(reports[3].report["balances"][0]["used"], 3.0);
    for field in [
        "private",
        "tone",
        "shortLabel",
        "durationSeconds",
        "summary",
    ] {
        assert!(
            reports
                .iter()
                .all(|r| !r.report.to_string().contains(field)),
            "{field}"
        );
    }
    let _ = list(
        &usage,
        json!({"reportIds":["claude:personal"],"forceRefresh":true}),
        None,
    )
    .await;
    let refreshed = usage.for_profiles(&targets).await;
    assert_eq!(refreshed[0].report["status"], "available");
    assert_eq!(
        refreshed[1].report["fetchedAt"],
        reports[1].report["fetchedAt"]
    );
}

#[tokio::test]
async fn malformed_model_scopes_and_duplicate_host_ids_cannot_attach_reports() {
    let home = TempDir::new().unwrap();
    let service = UsageService::new(home.path(), true);
    let targets = [ProfileTarget {
        provider: "codex".into(),
        model: Some("vendor/review".into()),
    }];
    let fixture = |scopes: Value| {
        let mut account = json!({
            "source":"codex", "key":"review",
            "fixture":{"rate_limit":{"primary_window":{"used_percent":22}}},
        });
        account
            .as_object_mut()
            .unwrap()
            .extend(scopes.as_object().unwrap().clone());
        account
    };
    for scopes in [
        json!({"models":[]}),
        json!({"models":null}),
        json!({"models":[""]}),
        json!({"models":[" vendor/review"]}),
        json!({"models":["vendor/review","vendor/review"]}),
        json!({"models":["vendor/review"],"agentId":"agt_one"}),
    ] {
        configure(&home, json!([fixture(scopes)]));
        assert!(service.for_profiles(&targets).await.is_empty());
        assert!(list(&service, json!({}), None).await[0]["payload"]["error"].is_string());
    }

    configure(&home, json!([fixture(json!({"models":["vendor/review"]}))]));
    let reports = service.for_profiles(&targets).await;
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].id, "codex:review");
    configure(
        &home,
        json!([
            fixture(json!({"models":["vendor/review"]})),
            fixture(json!({"models":["vendor/other"]})),
        ]),
    );
    assert!(service.for_profiles(&targets).await.is_empty());
    assert_eq!(
        list(&service, json!({}), None).await[0]["payload"]["error"],
        "Duplicate usage report ID in the same scope."
    );
}

#[tokio::test]
async fn modern_and_legacy_requests_keep_agent_scopes_separate() {
    let home = TempDir::new().unwrap();
    configure(
        &home,
        json!([
            {"source":"codex","key":"one","label":"Development","fixture":{"rate_limit":{"primary_window":{"used_percent":"22","limit_window_seconds":18000}},"email":"not-on-wire@example.invalid"}},
            {"source":"codex","key":"one","agentId":"agt_one","provider":"codex","fixture":{"rate_limit":{"primary_window":{"used_percent":72,"limit_window_seconds":604800}}}},
            {"source":"codex","key":"one","agentId":"agt_two","provider":"codex","fixture":{"rate_limit":{"primary_window":{"used_percent":91}}}}
        ]),
    );
    let service = UsageService::new(home.path(), true);
    let global = list(&service, json!({}), None).await;
    assert_eq!(global.len(), 2);
    assert_eq!(global[0]["type"], "usage.list_reports.update");
    assert_eq!(entry(&global, 0)["report"]["windows"][0]["usedPct"], 22.);
    assert_eq!(entry(&global, 0)["report"]["windows"][0]["id"], "five_hour");
    assert!(!global[0].to_string().contains("example.invalid"));
    assert_eq!(
        global[1],
        json!({"type":"usage.list_reports.response","payload":{"requestId":"test","error":null}})
    );

    for (agent, pct, id) in [
        ("agt_one", 72., "weekly"),
        ("agt_two", 91., "unknown_primary"),
    ] {
        let scope = AgentScope {
            id: agent.into(),
            provider: "codex".into(),
        };
        let result = list(
            &service,
            json!({"agentId":agent,"reportIds":["codex:one"]}),
            Some(&scope),
        )
        .await;
        assert_eq!(result.len(), 2);
        assert_eq!(entry(&result, 0)["report"]["windows"][0]["usedPct"], pct);
        assert_eq!(entry(&result, 0)["report"]["windows"][0]["id"], id);
    }
    assert_eq!(list(&service, json!({"reportIds":[]}), None).await.len(), 1);
    assert_eq!(
        list(&service, json!({"agentId":"missing"}), None).await[0]["payload"]["error"],
        "Unknown agent."
    );

    let legacy = service
        .wire(
            &json!({"type":"provider.usage.list.request","requestId":"legacy"}),
            None,
        )
        .await
        .unwrap();
    assert_eq!(legacy[0]["type"], "provider.usage.list.response");
    let report = &legacy[0]["payload"]["providers"][0];
    assert_eq!(report["providerId"], "codex");
    assert_eq!(report["displayName"], "Codex (Development)");
    assert_eq!(report["fetchedAt"], entry(&global, 0)["fetchedAt"]);
    assert!(report["planLabel"].is_null());
}

#[tokio::test]
async fn manual_reports_only_fetch_when_requested_and_configuration_errors_are_sanitized() {
    let home = TempDir::new().unwrap();
    configure(
        &home,
        json!([
            {"source":"copilot","key":"manual","manual":true,"fixture":{"copilot_plan":"individual","quota_snapshots":{"premium_interactions":{"percent_remaining":30}}}},
            {"source":"openrouter-host","key":"missing","native":{"tokenEnv":"PILSNER_USAGE_TEST_MISSING_07149"}}
        ]),
    );
    let service = UsageService::new(home.path(), true);
    let manual = json!({"reportIds":["copilot:manual"]});
    let first = list(&service, manual.clone(), None).await;
    assert_eq!(entry(&first, 0)["refresh"], "manual");
    assert_eq!(entry(&first, 0)["report"]["status"], "not_fetched");
    let refreshed = list(
        &service,
        json!({"reportIds":["copilot:manual"],"forceRefresh":true}),
        None,
    )
    .await;
    assert_eq!(entry(&refreshed, 0)["report"]["windows"][0]["usedPct"], 70.);
    assert!(!entry(&refreshed, 0)["successfulAt"].is_null());
    assert_eq!(list(&service, manual, None).await, refreshed);
    let missing = list(
        &service,
        json!({"reportIds":["openrouter-host:missing"]}),
        None,
    )
    .await;
    assert_eq!(entry(&missing, 0)["report"]["status"], "error");
    assert!(
        !missing[0]
            .to_string()
            .contains("PILSNER_USAGE_TEST_MISSING")
    );

    configure(
        &home,
        json!([{"source":"openrouter-host","key":"unsafe","native":{"tokenEnv":"HOME"}}]),
    );
    assert_eq!(
        list(&service, json!({}), None).await[0]["payload"]["error"],
        "Invalid usage account configuration; see the usage source documentation."
    );
    let disabled = UsageService::new(home.path(), false);
    assert_eq!(
        list(&disabled, json!({"forceRefresh":true}), None).await[0]["payload"]["error"],
        "Usage is off on this host."
    );
    let legacy = disabled
        .wire(
            &json!({"type":"provider.usage.list.request","requestId":"end"}),
            None,
        )
        .await
        .unwrap();
    assert_eq!(legacy[0]["type"], "rpc_error");
    assert_eq!(legacy[0]["payload"]["code"], "provider_usage_list_failed");
}

#[tokio::test]
async fn bundled_responses_preserve_quota_units_windows_and_balances() {
    let home = TempDir::new().unwrap();
    configure(
        &home,
        json!([
            {"source":"claude","key":"one","fixture":{"five_hour":{"utilization":0},"limits":[{"kind":"weekly_scoped","percent":"41","scope":{"model":{"id":"fable-pro","display_name":"Fable Pro"}}}],"extra_usage":{"currency":"USD","used_credits":135,"monthly_limit":300}}},
            {"source":"cursor","key":"one","fixture":{"billingCycleEnd":1797320000000_i64,"planUsage":{"totalSpend":752,"limit":1200}}},
            {"source":"grok","key":"one","fixture":{"config":{"currentPeriod":{"type":"USAGE_PERIOD_TYPE_WEEKLY"},"creditUsagePercent":"33","monthlyLimit":{"val":"100"},"used":{"val":"33"}}}},
            {"source":"kimi","key":"one","fixture":{"usage":{"limit":"400","remaining":"300"}}},
            {"source":"minimax","key":"one","fixture":{"model_remains":[{"model_name":"M2.7","current_interval_total_count":1000,"current_interval_usage_count":800}]}},
            {"source":"zai","key":"one","fixture":{"data":[{"productName":"Pro","status":"active"}]}},
            {"source":"openrouter-host","key":"key","fixture":{"data":{"usage_daily":0.25,"usage_weekly":1.25,"usage_monthly":2.25}}},
            {"source":"openrouter-host","key":"credits","fixture":{"data":{"total_credits":50,"total_usage":25}}},
            {"source":"opencode-go","key":"one","fixture":{"usage":{"rolling":{"status":"rate-limited","percent":92}}}},
            {"source":"omp","key":"one","fixture":{"reports":[{"provider":"codex","limits":[{"id":"daily","window":{"durationMs":86400000},"amount":{"usedFraction":0.25}}]}]}},
            {"source":"amp","key":"one","fixture":{"reports":[{"provider":"amp","limits":[{"id":"credits","amount":{"remaining":2,"unit":"usd"}}]}]}}
        ]),
    );
    let service = UsageService::new(home.path(), true);
    let result = list(&service, json!({}), None).await;
    assert_eq!(result.len(), 12);
    let report = |name: &str| {
        &result
            .iter()
            .find(|m| m["payload"]["report"]["id"] == name)
            .unwrap()["payload"]["report"]["report"]
    };
    assert_eq!(report("claude:one")["windows"][0]["usedPct"], 0.);
    assert_eq!(
        report("claude:one")["windows"][1]["id"],
        "weekly_model_fable-pro"
    );
    assert_eq!(report("claude:one")["balances"][0]["remaining"], 1.65);
    assert_eq!(report("cursor:one")["balances"][0]["used"], 7.52);
    assert_eq!(report("grok:one")["windows"][0]["id"], "weekly");
    assert_eq!(report("grok:one")["balances"][0]["used"], 33.);
    assert_eq!(report("kimi:one")["windows"][0]["usedPct"], 25.);
    assert_eq!(report("minimax:one")["windows"][0]["usedPct"], 80.);
    assert_eq!(report("zai:one")["planLabel"], "Pro");
    assert_eq!(report("openrouter-host:key")["balances"][0]["used"], 0.25);
    assert_eq!(
        report("openrouter-host:credits")["balances"][0]["remaining"],
        25.
    );
    assert_eq!(report("opencode-go:one")["windows"][0]["tone"], "danger");
    assert_eq!(report("omp:one")["windows"][0]["durationSeconds"], 86400);
    assert_eq!(report("amp:one")["balances"][0]["unit"], "usd");
}

#[tokio::test]
async fn claude_merges_sparse_weekly_limits_without_conflating_distinct_scopes() {
    let home = TempDir::new().unwrap();
    let service = UsageService::new(home.path(), true);
    configure(
        &home,
        json!([{
            "source":"claude","key":"weekly","fixture":{
                "five_hour":{"utilization":"10"},
                "seven_day":{"utilization":20},
                "seven_day_opus":{"utilization":25,"resets_at":"2026-12-19T00:00:00Z"},
                "seven_day_omelette":{"utilization":40,"resets_at":"2026-12-19T00:00:00Z"},
                "limits":[
                    {"kind":"session","percent":81,"scope":{"model":{"display_name":"Duplicate"}}},
                    {"kind":"weekly_scoped","percent":0,"resets_at":null,
                     "scope":{"model":{"id":"opus-latest","display_name":"Opus"}}},
                    {"kind":"weekly_scoped","percent":null,"resets_at":"2026-12-20T00:00:00Z",
                     "scope":{"model":{"display_name":"Omelette"}}},
                    {"kind":"weekly_scoped","percent":30,"scope":{"surface":{"display_name":"Omelette"}}},
                    {"kind":"weekly_scoped","percent":4,"scope":{"model":{"id":"fable-pro","display_name":"Fable Pro"}}},
                    {"kind":"weekly_scoped","percent":9,"scope":{"model":{"id":"fable_pro","display_name":"Fable-Pro"}}},
                    {"kind":"weekly_scoped","percent":null,"scope":{"model":{"id":"fable-pro","display_name":"Fable Pro New"}}},
                    {"kind":"weekly_scoped","percent":null,"scope":{"model":{"id":"quartz","display_name":"Quartz"}}},
                    {"kind":"weekly_scoped","percent":"bad","scope":{"model":{"id":"malformed"}}}
                ]
            }
        }]),
    );
    let result = list(&service, json!({}), None).await;
    let windows = entry(&result, 0)["report"]["windows"].as_array().unwrap();
    let ids: Vec<_> = windows
        .iter()
        .map(|window| window["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "five_hour",
            "weekly",
            "weekly_model_opus-latest",
            "weekly_model_omelette",
            "weekly_surface_omelette",
            "weekly_model_fable-pro",
            "weekly_model_fable_pro",
            "weekly_model_quartz",
        ]
    );
    assert_eq!(windows[2]["usedPct"], 0.0);
    assert_eq!(windows[2]["resetsAt"], "2026-12-19T00:00:00.000Z");
    assert_eq!(windows[2]["durationSeconds"], 604800);
    assert!(windows[2].get("summary").is_none());
    assert_eq!(windows[3]["usedPct"], 40.0);
    assert_eq!(windows[3]["resetsAt"], "2026-12-20T00:00:00.000Z");
    assert_eq!(windows[4]["usedPct"], 30.0);
    assert_eq!(windows[5]["shortLabel"], "wk Fable Pro New");
    assert_eq!(windows[5]["usedPct"], 4.0);
    assert_eq!(windows[6]["usedPct"], 9.0);
    assert!(windows[7]["usedPct"].is_null());
    assert!(windows[7]["resetsAt"].is_null());
}

#[tokio::test]
async fn claude_reports_extra_spend_without_replacing_rolling_quota_windows() {
    let home = TempDir::new().unwrap();
    let service = UsageService::new(home.path(), true);
    configure(
        &home,
        json!([
            {"source":"claude","key":"disabled","fixture":{"extra_usage":{
                "is_enabled":false,"monthly_limit":5000,"used_credits":null,"currency":"USD"
            }}},
            {"source":"claude","key":"non-usd","fixture":{"extra_usage":{
                "is_enabled":true,"monthly_limit":5000,"used_credits":1250,"currency":"EUR"
            }}},
            {"source":"claude","key":"rolling","fixture":{
                "seven_day":{"utilization":12},
                "extra_usage":{"is_enabled":true,"monthly_limit":5000,"used_credits":1250,"currency":"usd"}
            }}
        ]),
    );
    let result = list(&service, json!({}), None).await;
    let disabled = &entry(&result, 0)["report"];
    assert_eq!(disabled["status"], "available");
    assert_eq!(disabled["windows"], json!([]));
    assert_eq!(disabled["details"][0]["value"], "Disabled");
    assert_eq!(disabled["balances"][0]["limit"], 50.0);
    assert!(disabled["balances"][0].get("used").is_none());

    let non_usd = &entry(&result, 1)["report"];
    assert_eq!(
        non_usd["windows"],
        json!([{"id":"extra_usage_monthly","label":"Monthly spend","shortLabel":"mo",
            "usedPct":25.0,"remainingPct":75.0,"resetsAt":null,"summary":true,"tone":"ok"}])
    );
    assert!(non_usd.get("balances").is_none());
    assert_eq!(non_usd["details"][0]["value"], "Enabled");

    let rolling = &entry(&result, 2)["report"];
    assert_eq!(rolling["windows"].as_array().unwrap().len(), 1);
    assert_eq!(rolling["windows"][0]["id"], "weekly");
    assert_eq!(rolling["balances"][0]["used"], 12.5);
    assert_eq!(rolling["balances"][0]["remaining"], 37.5);
    assert_eq!(rolling["balances"][0]["limit"], 50.0);
}

#[tokio::test]
async fn kimi_reports_only_periods_supported_by_the_payload() {
    let home = TempDir::new().unwrap();
    configure(
        &home,
        json!([{
            "source":"kimi","key":"coding","fixture":{
                "usage":{"limit":"400","remaining":"300","duration":"1","timeUnit":"TIME_UNIT_WEEK"},
                "limits":[
                    {"window":{"duration":"300","timeUnit":"TIME_UNIT_MINUTE"},"detail":{"limit":100,"used":50}},
                    {"title":"Named bucket","detail":{"limit":200,"used":0,"duration":"300","timeUnit":"TIME_UNIT_MINUTE",
                        "resetTime":"2026-12-20T00:00:00Z"}},
                    {"limit":200,"remaining":100,"duration":0,"timeUnit":"TIME_UNIT_HOUR"},
                    {"limit":100,"used":25,"duration":3,"timeUnit":"TIME_UNIT_UNKNOWN"}
                ]
            }
        }]),
    );
    let service = UsageService::new(home.path(), true);
    let result = list(&service, json!({}), None).await;
    assert_eq!(entry(&result, 0)["id"], "kimi:coding");
    let windows = entry(&result, 0)["report"]["windows"].as_array().unwrap();
    assert_eq!(
        windows
            .iter()
            .map(|w| (
                w["id"].as_str().unwrap(),
                w["label"].as_str().unwrap(),
                w["usedPct"].as_f64().unwrap()
            ))
            .collect::<Vec<_>>(),
        [
            ("coding_usage", "1-week limit", 25.),
            ("coding_limit_300_time_unit_minute", "5-hour limit", 50.),
            ("coding_limit_300_time_unit_minute_2", "Named bucket", 0.),
            ("coding_limit_3", "Limit 3", 50.),
            ("coding_limit_3_time_unit_unknown", "Limit 4", 25.),
        ]
    );
    assert_eq!(windows[2]["resetsAt"], "2026-12-20T00:00:00.000Z");
}

#[tokio::test]
async fn zai_native_requires_an_explicit_account_and_dedicated_token_variable() {
    let home = TempDir::new().unwrap();
    let service = UsageService::new(home.path(), true);
    let result = list(&service, json!({"forceRefresh":true}), None).await;
    assert_eq!(result.len(), 1);
    assert!(result[0]["payload"]["error"].is_null());

    configure(
        &home,
        json!([{
            "source":"zai","key":"coding","manual":true,
            "native":{"tokenEnv":"PILSNER_USAGE_TEST_ZAI_UNSET_32B0"}
        }]),
    );
    let result = list(&service, json!({}), None).await;
    assert_eq!(entry(&result, 0)["id"], "zai:coding");
    assert_eq!(entry(&result, 0)["report"]["status"], "not_fetched");
    let result = list(&service, json!({"forceRefresh":true}), None).await;
    assert_eq!(
        entry(&result, 0)["report"],
        json!({"status":"error","error":"Usage credential or HTTPS client is unavailable."})
    );
    assert!(
        !result[0]
            .to_string()
            .contains("PILSNER_USAGE_TEST_ZAI_UNSET_32B0")
    );

    for native in [
        json!({"tokenEnv":"Z_AI_API_KEY"}),
        json!({"tokenEnv":"PILSNER_USAGE_TEST_ZAI_UNSET_32B0","meter":"global"}),
        json!({"tokenEnv":"PILSNER_USAGE_TEST_ZAI_UNSET_32B0","url":"https://example.invalid"}),
    ] {
        configure(
            &home,
            json!([{"source":"zai","key":"coding","native":native}]),
        );
        let result = list(&service, json!({}), None).await;
        assert_eq!(result.len(), 1);
        assert!(result[0]["payload"]["error"].is_string());
    }
}

#[tokio::test]
async fn kimi_native_is_opt_in_and_keeps_credential_configuration_off_the_wire() {
    let home = TempDir::new().unwrap();
    let service = UsageService::new(home.path(), true);
    let result = list(&service, json!({"forceRefresh":true}), None).await;
    assert_eq!(result.len(), 1);
    assert!(result[0]["payload"]["error"].is_null());

    for (key, meter) in [("default", None), ("global", Some("global"))] {
        let mut native = json!({"tokenEnv":"PILSNER_USAGE_TEST_KIMI_UNSET_19F0"});
        if let Some(meter) = meter {
            native["meter"] = json!(meter);
        }
        configure(
            &home,
            json!([{"source":"kimi","key":key,"manual":true,"native":native}]),
        );
        let result = list(&service, json!({}), None).await;
        assert_eq!(entry(&result, 0)["id"], format!("kimi:{key}"));
        assert_eq!(entry(&result, 0)["report"]["status"], "not_fetched");
        let result = list(&service, json!({"forceRefresh":true}), None).await;
        assert_eq!(
            entry(&result, 0)["report"],
            json!({"status":"error","error":"Usage credential or HTTPS client is unavailable."})
        );
        assert!(
            !result[0]
                .to_string()
                .contains("PILSNER_USAGE_TEST_KIMI_UNSET_19F0")
        );
    }

    let invalid_account =
        "Invalid usage account configuration; see the usage source documentation.";
    let invalid_json = "Invalid usage configuration JSON.";
    for (native, expected) in [
        (json!({"tokenEnv":"KIMI_TOKEN"}), invalid_account),
        (
            json!({"tokenEnv":"PILSNER_USAGE_TEST_KIMI_UNSET_19F0","meter":"china"}),
            invalid_account,
        ),
        (
            json!({"tokenEnv":"PILSNER_USAGE_TEST_KIMI_UNSET_19F0","baseUrl":"https://example.invalid"}),
            invalid_json,
        ),
        (
            json!({"credentialFile":"private-kimi-state.json"}),
            invalid_json,
        ),
    ] {
        configure(
            &home,
            json!([{"source":"kimi","key":"coding","native":native}]),
        );
        let result = list(&service, json!({"forceRefresh":true}), None).await;
        assert_eq!(result.len(), 1);
        assert_eq!(result[0]["payload"]["error"], expected);
    }
}

#[tokio::test]
async fn cursor_native_is_explicit_and_has_no_meter_or_url_override() {
    let home = TempDir::new().unwrap();
    let service = UsageService::new(home.path(), true);
    let variable = "PILSNER_USAGE_TEST_CURSOR_UNSET_21D4";
    let configure_native = |native| {
        configure(
            &home,
            json!([{"source":"cursor","key":"team","manual":true,"native":native}]),
        );
    };
    let result = list(&service, json!({}), None).await;
    assert_eq!(result.len(), 1);

    configure_native(json!({"tokenEnv":variable}));
    let result = list(&service, json!({}), None).await;
    assert_eq!(entry(&result, 0)["id"], "cursor:team");
    assert_eq!(entry(&result, 0)["report"]["status"], "not_fetched");
    let result = list(&service, json!({"forceRefresh":true}), None).await;
    assert_eq!(
        entry(&result, 0)["report"],
        json!({"status":"error","error":"Usage credential or HTTPS client is unavailable."})
    );
    assert!(!result[0].to_string().contains(variable));

    for native in [
        json!({"tokenEnv":"CURSOR_ACCESS_TOKEN"}),
        json!({"tokenEnv":variable,"meter":"key"}),
        json!({"tokenEnv":variable,"url":"https://example.invalid"}),
    ] {
        configure_native(native);
        let result = list(&service, json!({"forceRefresh":true}), None).await;
        assert_eq!(result.len(), 1);
        assert!(result[0]["payload"]["error"].is_string());
    }
}

#[tokio::test]
async fn copilot_native_requires_an_explicit_usage_variable() {
    let home = TempDir::new().unwrap();
    let service = UsageService::new(home.path(), true);
    let variable = "PILSNER_USAGE_TEST_COPILOT_UNSET_D417";
    let set = |native| {
        configure(
            &home,
            json!([{"source":"copilot","key":"team","manual":true,"native":native}]),
        );
    };
    set(json!({"tokenEnv":variable}));
    let result = list(&service, json!({}), None).await;
    assert_eq!(entry(&result, 0)["id"], "copilot:team");
    assert_eq!(entry(&result, 0)["report"]["status"], "not_fetched");
    let result = list(&service, json!({"forceRefresh":true}), None).await;
    assert_eq!(
        entry(&result, 0)["report"],
        json!({"status":"error","error":"Usage credential or HTTPS client is unavailable."})
    );
    assert!(!result[0].to_string().contains(variable));

    for native in [
        json!({"tokenEnv":"GITHUB_TOKEN"}),
        json!({"tokenEnv":variable,"meter":"key"}),
        json!({"tokenEnv":variable,"url":"https://example.invalid"}),
    ] {
        set(native);
        let result = list(&service, json!({"forceRefresh":true}), None).await;
        assert_eq!(result.len(), 1);
        assert!(result[0]["payload"]["error"].is_string());
    }
}

#[tokio::test]
async fn minimax_counts_are_consumed_and_status_controls_window_tone() {
    let home = TempDir::new().unwrap();
    configure(
        &home,
        json!([{
            "source":"minimax","key":"coding","fixture":{
                "base_resp":{"status_code":0},
                "model_remains":[
                    {"model_name":"MiniMax-M2.7", "end_time":1800000000000_u64, "weekly_end_time":"1800000000000",
                     "current_interval_total_count":1000,"current_interval_usage_count":250,
                     "current_weekly_total_count":1200,"current_weekly_usage_count":1200},
                    {"model_name":"M2.1","current_interval_total_count":100,"current_interval_usage_count":3,
                     "current_interval_remaining_percent":8,"current_interval_status":2,
                     "current_weekly_total_count":100,"current_weekly_usage_count":0,"current_weekly_status":3},
                    {"model_name":"Empty","current_interval_total_count":0,"current_interval_usage_count":3}
                ]
            }
        }]),
    );
    let result = list(&UsageService::new(home.path(), true), json!({}), None).await;
    let windows = entry(&result, 0)["report"]["windows"].as_array().unwrap();
    let expect = [
        ("interval_MiniMax-M2.7", 25., "ok"),
        ("weekly_MiniMax-M2.7", 100., "ok"),
        ("interval_M2.1", 92., "danger"),
        ("weekly_M2.1", 0., "default"),
    ];
    assert_eq!(windows.len(), expect.len());
    for (window, (id, used, tone)) in windows.iter().zip(expect) {
        assert_eq!(window["id"], id);
        assert_eq!(window["usedPct"], used);
        assert_eq!(window["remainingPct"], 100. - used);
        assert_eq!(window["tone"], tone);
    }
    assert_eq!(windows[0]["label"], "MiniMax-M2.7 \u{b7} Interval");
    for window in &windows[..2] {
        assert_eq!(window["resetsAt"], "2027-01-15T08:00:00.000Z");
    }
}

#[tokio::test]
async fn omp_snapshots_prioritize_reported_periods_and_shared_summary_windows() {
    let home = TempDir::new().unwrap();
    configure(
        &home,
        json!([{
            "source":"omp","key":"fixture","fixture":{
                "fetchedAt":1800000000000_u64,
                "metadata":{"subscriptionPlan":"Fixture","accountEmail":"private@example.invalid"},
                "limits":[
                    {"id":"credit","amount":{"unit":"credits","used":35,"limit":100}},
                    {"id":"weekly","label":"Weekly model","scope":{"shared":true,"modelId":"model",
                        "tier":"Pro"}, "window":{"id":"weekly","durationMs":604800000},
                        "amount":{"unit":"percent","used":12}},
                    {"id":"shared","scope":{"shared":true},"window":{"durationMs":18000000},
                        "amount":{"remainingFraction":0.5}},
                    {"id":"daily","scope":{"windowId":"Daily"},"amount":{"usedFraction":0.25}},
                    {"id":"reset-only","window":{"resetsAt":1800000000000_u64}},
                    {"id":"depleted","amount":{"unit":"usd","remaining":0}},
                    {"id":"available","amount":{"unit":"requests","remaining":3}}
                ]
            }
        }]),
    );
    let result = list(&UsageService::new(home.path(), true), json!({}), None).await;
    let report = &entry(&result, 0)["report"];
    assert_eq!(report["observedAt"], "2027-01-15T08:00:00.000Z");
    assert_eq!(report["planLabel"], "Fixture");
    assert!(!report.to_string().contains("private@example.invalid"));
    assert_eq!(
        report["windows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|window| (
                window["id"].as_str().unwrap(),
                window["shortLabel"].as_str().unwrap(),
                window["summary"].as_bool().unwrap_or(false),
            ))
            .collect::<Vec<_>>(),
        [
            ("weekly", "wk Pro", false),
            ("shared", "5h", true),
            ("daily", "1d", false)
        ]
    );
    assert_eq!(report["windows"][0]["durationSeconds"], 604800);
    assert_eq!(report["balances"][0]["remaining"], 65.0);
    assert_eq!(report["balances"][1]["tone"], "danger");
    assert_eq!(report["balances"][2]["tone"], "ok");
}

#[tokio::test]
async fn omp_and_amp_snapshots_handle_balance_only_and_missing_summary_cases() {
    let home = TempDir::new().unwrap();
    configure(
        &home,
        json!([
            {"source":"amp","key":"balance","fixture":{"reports":[
                {"provider":"other","limits":[{"id":"wrong","amount":{"usedFraction":0.5}}]},
                {"provider":"amp","limits":[
                    {"id":"dollars","amount":{"unit":"usd","used":10,"limit":40,"remaining":15}},
                    {"id":"credits","amount":{"unit":"credits","used":1,"limit":20}},
                    {"id":"rest","amount":{"unit":"requests","remaining":1}}
                ]}
            ]}},
            {"source":"omp","key":"period","fixture":{"limits":[
                {"id":"model","scope":{"modelId":"example"},"window":{"durationMs":7200000},
                    "amount":{"usedFraction":0.1}},
                {"id":"model","scope":{"tier":"Max"},"window":{"durationMs":1800000},
                    "amount":{"usedFraction":0.2}},
                {"id":"third","amount":{"usedFraction":0.3}}
            ]}}
        ]),
    );
    let result = list(&UsageService::new(home.path(), true), json!({}), None).await;
    let amp = &entry(&result, 0)["report"];
    assert_eq!(amp["balances"][0]["remaining"], 15.0);
    assert_eq!(amp["balances"][1]["remaining"], 19.0);
    assert_eq!(amp["windows"].as_array().unwrap().len(), 2);
    for (window, id) in amp["windows"]
        .as_array()
        .unwrap()
        .iter()
        .zip(["dollars", "credits"])
    {
        assert_eq!(window["id"], id);
        assert_eq!(window["summary"], true);
    }
    let omp = &entry(&result, 1)["report"]["windows"];
    assert_eq!(omp[0]["shortLabel"], "2h");
    assert_eq!(omp[0]["summary"], true);
    assert_eq!(omp[1]["id"], "model_2");
    assert_eq!(omp[1]["shortLabel"], "30m Max");
    assert_eq!(omp[1]["summary"], true);
    assert_eq!(omp[2]["id"], "third");
    assert!(omp[2].get("summary").is_none());
}

#[tokio::test]
async fn go_and_router_accounts_keep_their_models_and_quota_units_separate() {
    let home = TempDir::new().unwrap();
    configure(
        &home,
        json!([
            {"source":"opencode-go","key":"workspace","provider":"opencode","models":["opencode-go/example"],
             "fixture":{"product":"go","access":{"meters":{"week":{
                "usedMicroCents":1290,"limitMicroCents":10000,"resetsAt":"2027-01-02T00:00:00Z"
             }}}}},
            {"source":"openrouter-host","key":"credits","provider":"opencode","models":["openrouter/example"],
             "fixture":{"data":{"total_credits":20,"total_usage":5}}}
        ]),
    );
    let service = UsageService::new(home.path(), true);
    let targets =
        ["openrouter/example", "opencode-go/example", "other/example"].map(|model| ProfileTarget {
            provider: "opencode".into(),
            model: Some(model.into()),
        });
    let reports = service.for_profiles(&targets).await;
    assert_eq!(reports.len(), 2);
    let go = reports
        .iter()
        .find(|r| r.id == "opencode-go:workspace")
        .unwrap();
    assert_eq!(go.targets, [1]);
    assert!((go.report["windows"][0]["usedPct"].as_f64().unwrap() - 12.9).abs() < 1e-9);
    assert!(go.report["balances"].as_array().is_none_or(Vec::is_empty));
    let router = reports
        .iter()
        .find(|r| r.id == "openrouter-host:credits")
        .unwrap();
    assert_eq!(router.targets, [0]);
    assert_eq!(router.report["balances"][0]["unit"], "usd");
    assert_eq!(router.report["balances"][0]["remaining"], 15.0);
}

#[tokio::test]
async fn muse_preserves_current_and_weekly_quota_and_observation_time() {
    let home = TempDir::new().unwrap();
    let mut usage = json!({
        "observedAtMs":1798761600123_i64,"tier":"Pro",
        "window":{"windowDurationMins":90,"usedPercent":0,"resetsAtMs":1798767000000_i64},
        "weekly":{"usedPercent":95,"resetsAtMs":1799366400000_i64},
        "email":"private@example.invalid"
    });
    let ordinary = usage.clone();
    usage["window"]["windowDurationMins"] = json!(10_080);
    configure(
        &home,
        json!([
            {"source":"muse","key":"main","fixture":{"usage":ordinary}},
            {"source":"muse","key":"missing","fixture":{}},
            {"source":"muse","key":"overlap","fixture":{"usage":usage}}
        ]),
    );
    let messages = list(&UsageService::new(home.path(), true), json!({}), None).await;
    let main = entry(&messages, 0);
    assert_eq!(main["sourceId"], "muse");
    assert_eq!(main["sourceLabel"], "Muse Code");
    let report = &main["report"];
    assert_eq!(report["planLabel"], "Pro");
    assert_eq!(report["observedAt"], "2027-01-01T00:00:00.123Z");
    assert_eq!(report["details"][0]["label"], "Observed");
    assert_eq!(report["details"][0]["value"], report["observedAt"]);
    assert_eq!(
        report["windows"][0],
        json!({"id":"5400s","label":"90-minute","shortLabel":"90m","durationSeconds":5400,
            "usedPct":0.0,"remainingPct":100.0,"resetsAt":"2027-01-01T01:30:00.000Z",
            "summary":true,"tone":"ok"})
    );
    assert_eq!(
        report["windows"][1],
        json!({"id":"weekly","label":"Weekly","shortLabel":"wk","usedPct":95.0,
            "remainingPct":5.0,"resetsAt":"2027-01-08T00:00:00.000Z","summary":true,"tone":"danger"})
    );
    assert_eq!(entry(&messages, 1)["report"]["problem"]["kind"], "no_quota");
    let overlap = &entry(&messages, 2)["report"]["windows"];
    assert_eq!(overlap[0]["durationSeconds"], 604_800);
    assert_ne!(overlap[0]["id"], overlap[1]["id"]);
    assert_eq!(overlap[1]["id"], "weekly");
    assert!(!main.to_string().contains("private@example.invalid"));
}

#[tokio::test]
async fn antigravity_distinguishes_disabled_exhausted_and_missing_quota() {
    let home = TempDir::new().unwrap();
    configure(
        &home,
        json!([
            {"source":"antigravity","key":"api","fixture":{
                "status":"ERROR","response":"GEMINI_API_KEY=private-value"}},
            {"source":"antigravity","key":"empty","fixture":{
                "status":"SUCCESS","command":{"name":"usage","data":{"groups":[]}}}},
            {"source":"antigravity","key":"failed","fixture":{
                "status":"ERROR","error":"private-value"}},
            {"source":"antigravity","key":"main","fixture":{"status":"SUCCESS","command":{
                "name":"usage","data":{"groups":[
                    {"name":" Gemini Models ","buckets":[
                        {"id":"gemini_short","name":"Request Limit Remaining","window":"5h",
                            "remaining_fraction":0,"reset_time":"2027-01-01T02:30:00+01:00"},
                        {"id":"gemini_week","name":"Weekly Limit Remaining","window":"weekly",
                            "remaining_fraction":0.25,"reset_time":"1970-01-01T00:00:00Z"},
                        {"id":"unknown","name":"Unknown","window":"weekly","remaining_fraction":null},
                        {"id":"invalid","name":"Invalid","window":"weekly","remaining_fraction":1.5}
                    ]},
                    {"name":"Other MODELS","buckets":[
                        {"id":"other_month","name":"Monthly Remaining","window":"monthly",
                            "remaining_fraction":0.75,"reset_time":"invalid"},
                        {"id":"other_week","name":"Weekly Remaining","window":"weekly",
                            "disabled":true,"remaining_fraction":0,"reset_time":"2027-01-08T00:00:00Z"}
                    ]}
                ]}}}}
        ]),
    );
    let messages = list(&UsageService::new(home.path(), true), json!({}), None).await;
    let api = &entry(&messages, 0)["report"];
    assert_eq!(api["problem"]["kind"], "no_quota");
    assert!(
        api["problem"]["detail"]
            .as_str()
            .unwrap()
            .contains("Google sign-in")
    );
    assert_eq!(entry(&messages, 1)["report"]["problem"]["kind"], "no_quota");
    assert_eq!(entry(&messages, 2)["report"]["status"], "error");
    assert!(!json!(messages).to_string().contains("private-value"));
    let main = entry(&messages, 3);
    assert_eq!(main["sourceLabel"], "Antigravity");
    let windows = main["report"]["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 4);
    assert_eq!(
        windows[0],
        json!({"id":"gemini_short","label":"Gemini \u{00b7} 5h","shortLabel":"Gemini 5h",
            "durationSeconds":18000,"usedPct":100.0,"remainingPct":0.0,
            "resetsAt":"2027-01-01T01:30:00.000Z","tone":"danger"})
    );
    assert_eq!(
        windows[1],
        json!({"id":"gemini_week","label":"Gemini \u{00b7} Weekly","shortLabel":"Gemini wk",
            "durationSeconds":604800,"usedPct":75.0,"remainingPct":25.0,
            "resetsAt":null,"summary":true,"tone":"warning"})
    );
    assert_eq!(windows[2]["shortLabel"], "Other mo");
    assert!(windows[2]["resetsAt"].is_null());
    assert!(windows[2].get("durationSeconds").is_none());
    assert_eq!(
        windows[3],
        json!({"id":"other_week","label":"Other \u{00b7} Weekly \u{00b7} Disabled","shortLabel":"Other wk",
            "durationSeconds":604800,"usedPct":null,"remainingPct":null,
            "resetsAt":null,"tone":"default"})
    );
}

#[tokio::test]
async fn muse_and_antigravity_profiles_match_exact_models_and_exclude_agent_accounts() {
    let home = TempDir::new().unwrap();
    configure(
        &home,
        json!([
            {"source":"muse","key":"shared","models":["muse/example"],
                "fixture":{"usage":{"window":{"usedPercent":20}}}},
            {"source":"muse","key":"shared","provider":"muse","agentId":"agt_private",
                "fixture":{"usage":{"window":{"usedPercent":99}}}},
            {"source":"antigravity","key":"shared","provider":"work","models":["agy/example"],"manual":true,
                "fixture":{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
                    {"name":"Gemini Models","buckets":[{"id":"short","name":"Short","window":"5h",
                        "remaining_fraction":0.5}]}
                ]}}}}
        ]),
    );
    let service = UsageService::new(home.path(), true);
    let targets = [
        ("muse", Some("muse/example")),
        ("muse", Some("muse/Example")),
        ("muse", None),
        ("work", Some("agy/example")),
        ("antigravity", Some("agy/example")),
        ("work", Some("agy/example-v2")),
    ]
    .map(|(provider, model)| ProfileTarget {
        provider: provider.into(),
        model: model.map(str::to_owned),
    });
    let reports = service.for_profiles(&targets).await;
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[0].id, "antigravity:shared");
    assert_eq!(reports[0].targets, [3]);
    assert_eq!(reports[0].report["refresh"], "manual");
    assert_eq!(reports[0].report["status"], "not_fetched");
    assert_eq!(reports[1].id, "muse:shared");
    assert_eq!(reports[1].targets, [0]);
    assert_eq!(reports[1].report["windows"][0]["usedPct"], 20.0);

    let refreshed = list(
        &service,
        json!({"reportIds":["antigravity:shared"],"forceRefresh":true}),
        None,
    )
    .await;
    assert_eq!(
        entry(&refreshed, 0)["report"]["windows"][0]["shortLabel"],
        "5h"
    );
    let scoped = list(
        &service,
        json!({"agentId":"agt_private"}),
        Some(&AgentScope {
            id: "agt_private".into(),
            provider: "muse".into(),
        }),
    )
    .await;
    assert_eq!(scoped.len(), 2);
    assert_eq!(entry(&scoped, 0)["report"]["windows"][0]["usedPct"], 99.0);
    let reports = service.for_profiles(&targets).await;
    assert_eq!(reports[0].report["windows"][0]["usedPct"], 50.0);
    assert_eq!(reports[1].report["windows"][0]["usedPct"], 20.0);
}

#[tokio::test]
async fn muse_and_antigravity_reject_native_usage_configuration() {
    let home = TempDir::new().unwrap();
    let service = UsageService::new(home.path(), true);
    for source in ["muse", "antigravity"] {
        configure(
            &home,
            json!([{"source":source,"key":"main",
            "native":{"tokenEnv":"PILSNER_USAGE_TEST_FIXTURE_ONLY"}}]),
        );
        let messages = list(&service, json!({}), None).await;
        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0]["payload"]["error"],
            "Invalid usage account configuration; see the usage source documentation."
        );
    }
}
