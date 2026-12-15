use pilsner_workspaces::{
    config::{self, AutomationTrust, ConfigFile, ConfigStatus, ScriptKind},
    execute,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn write(root: &Path, file: ConfigFile, value: Value) {
    fs::write(root.join(file.filename()), value.to_string()).unwrap();
}

#[tokio::test]
async fn selects_whole_config_with_pilsner_precedence_and_explicit_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let absent = config::read(root).await.unwrap();
    assert_eq!(absent.selected, None);
    assert_eq!(absent.status, ConfigStatus::Absent);
    write(
        root,
        ConfigFile::Paseo,
        json!({"worktree":{"setup":["prepare",""]},"scripts":{"legacy":{"command":"old"}}}),
    );
    let legacy = config::read(root).await.unwrap();
    assert_eq!(legacy.selected, Some(ConfigFile::Paseo));
    assert!(!legacy.conflict);
    assert_eq!(legacy.config().unwrap().unwrap().setup, ["prepare"]);

    write(
        root,
        ConfigFile::Pilsner,
        json!({
            "trusted":true,
            "worktree":{"setup":"configure\ncheck", "teardown":"cleanup", "terminals":[{"name":" Logs ","command":" tail log "},{"command":"sh"}]},
            "scripts":{"test":{"command":"run tests"},"web":{"type":"service","command":"serve", "port":3000}}
        }),
    );
    let preferred = config::read(root).await.unwrap();
    assert_eq!(preferred.selected, Some(ConfigFile::Pilsner));
    assert!(preferred.conflict);
    assert!(preferred.automation(AutomationTrust::Untrusted).is_err());
    let effective = preferred
        .automation(AutomationTrust::Trusted)
        .unwrap()
        .unwrap();
    assert_eq!(effective.setup, ["configure\ncheck"]);
    assert_eq!(effective.teardown, ["cleanup"]);
    assert_eq!(effective.scripts["test"].kind, ScriptKind::Script);
    assert_eq!(effective.scripts["web"].port, Some(3000));
    assert!(!effective.scripts.contains_key("legacy"));
    assert_eq!(effective.terminals[0].name.as_deref(), Some("Logs"));
    assert_eq!(effective.terminals[0].command, "tail log");
    assert_eq!(effective.terminals[1].name, None);

    let scripts = execute(root, "script.list", Value::Null).await.unwrap();
    assert_eq!(
        scripts["config"],
        json!({"selected":"pilsner.json","conflict":true,"error":null})
    );
    assert_eq!(scripts["scripts"].as_array().unwrap().len(), 2);
    assert!(scripts["scripts"][0].get("command").is_none());
    assert_eq!(scripts["scripts"][1]["type"], "service");
    let services = execute(root, "service.list", Value::Null).await.unwrap();
    assert_eq!(services["services"], json!([]));
    assert_eq!(services["configured"][0]["scriptName"], "web");
    assert_eq!(services["configured"][0]["port"], 3000);
    assert_eq!(services["configured"][0]["lifecycle"], "stopped");
}

#[tokio::test]
async fn existing_invalid_preferred_file_never_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        ConfigFile::Paseo,
        json!({"scripts":{"valid":{"command":"legacy"}}}),
    );
    for invalid in [
        b"[".to_vec(),
        b"[]".to_vec(),
        b"\xff".to_vec(),
        vec![b' '; 256 * 1024 + 1],
        serde_json::to_vec(&json!({"scripts":{"x":{"type":"service","command":"serve","port":0}}}))
            .unwrap(),
        serde_json::to_vec(&json!({"worktree":{"setup":["safe", 1]}})).unwrap(),
        serde_json::to_vec(&json!({"worktree":{"terminals":[{"command":"space\u{0000}after"}]}}))
            .unwrap(),
    ] {
        fs::write(root.join("pilsner.json"), invalid).unwrap();
        let report = config::read(root).await.unwrap();
        assert_eq!(report.selected, Some(ConfigFile::Pilsner));
        assert!(report.conflict);
        assert!(matches!(report.status, ConfigStatus::Invalid { .. }));
        let scripts = execute(root, "script.list", Value::Null).await.unwrap();
        assert_eq!(scripts["scripts"], json!([]));
        assert!(
            scripts["config"]["error"]
                .as_str()
                .unwrap()
                .starts_with("pilsner.json:")
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_config_is_invalid_without_opening_the_target() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    fs::create_dir(&root).unwrap();
    let target = dir.path().join("outside.json");
    fs::write(&target, "{}").unwrap();
    std::os::unix::fs::symlink(target, root.join("pilsner.json")).unwrap();
    let report = config::read(&root).await.unwrap();
    assert_eq!(report.selected, Some(ConfigFile::Pilsner));
    assert!(
        matches!(report.status, ConfigStatus::Invalid { message } if message.contains("regular file"))
    );
}
