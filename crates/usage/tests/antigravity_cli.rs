#![cfg(unix)]

use pilsner_usage::{ProfileTarget, UsageService};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};
use tempfile::TempDir;

fn configure(home: &Path, account: Value) -> std::path::PathBuf {
    fs::set_permissions(home, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir_all(home.join("data")).unwrap();
    fs::set_permissions(home.join("data"), fs::Permissions::from_mode(0o700)).unwrap();
    let config = home.join("data/usage-sources.json");
    fs::write(
        &config,
        json!({"version":1,"accounts":[account]}).to_string(),
    )
    .unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    config
}

fn executable(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn account(executable: &Path) -> Value {
    json!({"source":"antigravity","key":"subscription","manual":true,
        "cli":{"executable":executable}})
}

async fn request(service: &UsageService, options: Value) -> Vec<Value> {
    let mut request = json!({"type":"usage.list_reports.request","requestId":"one"});
    request
        .as_object_mut()
        .unwrap()
        .extend(options.as_object().unwrap().clone());
    service.wire(&request, None).await.unwrap()
}

fn entry(frames: &[Value]) -> &Value {
    &frames[0]["payload"]["report"]
}

fn refresh() -> Value {
    json!({"forceRefresh":true,"reportIds":["antigravity:subscription"]})
}

#[tokio::test]
async fn only_exact_refresh_runs_the_fixed_command_in_the_private_home() {
    let home = TempDir::new().unwrap();
    let program = home.path().join("agy test");
    configure(home.path(), account(&program));
    executable(
        &program,
        r#"
        [ "$#" -eq 4 ]
        [ "$1" = '-p' ]
        [ "$2" = '/usage' ]
        [ "$3" = '--output-format' ]
        [ "$4" = 'json' ]
        [ "$PWD" = "$HOME" ]
        [ -z "${PILSNER_OFFLINE+x}" ]
        if IFS= read -r ignored; then exit 9; fi
        printf 'call\n' >> "$HOME/invoked"
        printf '%s' '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Sample Models","buckets":[{"id":"week","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.25}]}]}}}'
        printf '%s\n' 'synthetic stderr' >&2
        "#,
    );
    let service = UsageService::new(home.path(), true);
    for options in [
        json!({}),
        json!({"forceRefresh":true}),
        json!({"reportIds":["antigravity:subscription"]}),
        json!({"forceRefresh":true,"reportIds":["antigravity:subscription","other:key"]}),
    ] {
        let result = request(&service, options).await;
        assert_eq!(entry(&result)["refresh"], "manual");
        assert_eq!(entry(&result)["report"]["status"], "not_fetched");
    }
    let profiles = service
        .for_profiles(&[ProfileTarget {
            provider: "antigravity".into(),
            model: None,
        }])
        .await;
    assert_eq!(profiles[0].report["status"], "not_fetched");
    assert!(!home.path().join("invoked").exists());

    let result = request(&service, refresh()).await;
    let report = &entry(&result)["report"];
    assert_eq!(report["status"], "available");
    assert_eq!(report["windows"][0]["usedPct"], 75.0);
    assert_eq!(report["windows"][0]["label"], "Sample \u{00b7} Weekly");
    assert!(!json!(result).to_string().contains("synthetic stderr"));
    let result = request(&service, json!({})).await;
    assert_eq!(entry(&result)["report"]["status"], "available");
    assert_eq!(
        fs::read_to_string(home.path().join("invoked")).unwrap(),
        "call\n"
    );

    executable(&program, "printf 'synthetic private failure' >&2; exit 1");
    let result = request(&service, refresh()).await;
    assert_eq!(
        entry(&result)["report"]["error"],
        "Antigravity CLI usage command failed."
    );
    assert_eq!(
        entry(&result)["lastSuccessful"]["report"]["windows"][0]["usedPct"],
        75.0
    );
    assert!(
        !json!(result)
            .to_string()
            .contains("synthetic private failure")
    );
}

#[tokio::test]
async fn rejects_unsafe_cli_configuration_and_executable() {
    let home = TempDir::new().unwrap();
    let program = home.path().join("agy");
    executable(&program, "touch invoked");
    let service = UsageService::new(home.path(), true);
    for change in [
        json!({"source":"muse"}),
        json!({"manual":false}),
        json!({"agentId":"agt_private"}),
        json!({"fixture":{}}),
        json!({"cli":{"executable":"agy"}}),
        json!({"cli":{"executable":program,"args":["--unexpected"]}}),
    ] {
        let mut invalid = account(&program);
        invalid
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        configure(home.path(), invalid);
        let result = request(&service, refresh()).await;
        assert_eq!(result.len(), 1);
        assert!(result[0]["payload"]["error"].is_string());
    }
    let config = configure(home.path(), account(&program));
    fs::set_permissions(&config, fs::Permissions::from_mode(0o644)).unwrap();
    let result = request(&service, refresh()).await;
    assert_eq!(
        result[0]["payload"]["error"],
        "Antigravity CLI requires a private owner usage configuration."
    );
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    fs::hard_link(&config, home.path().join("other-config.json")).unwrap();
    assert!(request(&service, refresh()).await[0]["payload"]["error"].is_string());
    fs::remove_file(home.path().join("other-config.json")).unwrap();

    fs::set_permissions(home.path(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(request(&service, refresh()).await[0]["payload"]["error"].is_string());
    fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::rename(home.path().join("data"), home.path().join("other-data")).unwrap();
    symlink(home.path().join("other-data"), home.path().join("data")).unwrap();
    assert!(request(&service, refresh()).await[0]["payload"]["error"].is_string());
    fs::remove_file(home.path().join("data")).unwrap();
    fs::rename(home.path().join("other-data"), home.path().join("data")).unwrap();

    fs::set_permissions(&program, fs::Permissions::from_mode(0o777)).unwrap();
    let result = request(&service, refresh()).await;
    assert_eq!(
        entry(&result)["report"]["error"],
        "Antigravity CLI executable is unavailable or has unsafe permissions."
    );
    assert!(!home.path().join("invoked").exists());
}
