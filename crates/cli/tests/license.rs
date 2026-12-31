#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

struct Fixture {
    root: TempDir,
    exe: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new(desktop: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let bin = if desktop {
            root.path().join("Resources/bin")
        } else {
            root.path().join("linux")
        };
        fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("pilsner");
        fs::hard_link(env!("CARGO_BIN_EXE_pilsner"), &exe)
            .or_else(|_| fs::copy(env!("CARGO_BIN_EXE_pilsner"), &exe).map(|_| ()))
            .unwrap();
        let home = root.path().join("pilsner-home");
        Self { root, exe, home }
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::new(&self.exe);
        cmd.env_clear().arg("--home").arg(&self.home);
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().unwrap()
    }

    fn helper(install: &Path, name: &str, body: &str) -> PathBuf {
        fs::create_dir_all(install).unwrap();
        let path = install.join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

#[test]
fn unconfigured_pilsner_works_without_helpers_and_ignores_path() {
    let fixture = Fixture::new(false);
    let output = fixture.run(&["license"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout).trim(),
        "Pilsner: no license activation required."
    );
    assert!(!fixture.home.exists());
    let output = fixture.run(&["license", "status", "--json"]);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        serde_json::json!({"edition":"community","activationRequired":false})
    );
    let path = fixture.root.path().join("untrusted");
    Fixture::helper(&path, "pilsner-enterprise", "echo UNTRUSTED");
    let output = fixture
        .cmd()
        .env("PATH", &path)
        .args([
            "license",
            "status",
            "--organization",
            "sample",
            "--machine",
            "one",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("missing the pilsner-enterprise helper"));
    assert!(output.stdout.is_empty());
}

#[test]
fn desktop_helper_import_saves_verified_scope_and_status_never_activates_the_daemon() {
    let fixture = Fixture::new(true);
    let enterprise = fixture.root.path().join("Resources/enterprise");
    fs::create_dir(&enterprise).unwrap();
    Fixture::helper(
        fixture.exe.parent().unwrap(),
        "pilsner-enterprise",
        r#"
[ "$1" = "--db" ] && [ "$3" = "--trust-file" ] && [ -f "$4" ]
case "$5" in
  install-license)
    [ "$6" = "example" ] && [ -f "$7" ]
    [ "$(/bin/cat "$7")" = "accepted fixture" ] || exit 2
    : > "$2"
    printf '{"organization_id":"example"}\n'
    ;;
  status)
    [ "$6" = "example" ] && [ "$7" = "machine-a" ] && [ -f "$2" ]
    printf '{"edition":"enterprise","reason":"active","revision":7,"expires_at":99}\n'
    ;;
  *) exit 3 ;;
esac"#,
    );
    fs::write(enterprise.join("trust.json"), "{}").unwrap();
    let license = fixture.root.path().join("signed.json");
    fs::write(&license, "accepted fixture").unwrap();
    let output = fixture
        .cmd()
        .args(["--json", "license", "install"])
        .arg(&license)
        .args(["--organization", "example", "--machine", "machine-a"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout).trim(), r#"{"installed":true}"#);
    let output = fixture.run(&["license", "status", "--json"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status["edition"], "enterprise");
    assert_eq!(status["revision"], 7);
    assert!(!fixture.home.join("runtime/endpoint.json").exists());
    fs::write(&license, "rejected fixture").unwrap();
    let output = fixture
        .cmd()
        .args(["license", "import"])
        .arg(&license)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("License verification failed"));
}

#[test]
fn managed_run_uses_only_the_shipped_helper_and_does_not_fall_back_to_unmanaged() {
    let fixture = Fixture::new(false);
    let deployment = fixture.root.path().join("deployment.json");
    fs::write(&deployment, "{}").unwrap();
    let start = || {
        fixture
            .cmd()
            .args(["daemon", "run", "--managed-deployment"])
            .arg(&deployment)
            .args(["--listen", "127.0.0.1:0"])
            .output()
            .unwrap()
    };
    let output = start();
    assert!(!output.status.success());
    assert!(!fixture.home.exists());
    let bin = fixture.exe.parent().unwrap();
    let external = Fixture::helper(fixture.root.path(), "external", "echo UNTRUSTED");
    symlink(external, bin.join("pilsner-managed-host")).unwrap();
    let output = start();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    fs::remove_file(bin.join("pilsner-managed-host")).unwrap();
    Fixture::helper(
        bin,
        "pilsner-managed-host",
        r#"
[ "$1" = "--home" ] && [ "$3" = "--deployment" ] && [ -f "$4" ]
[ "$5" = "--listen" ] && [ "$6" = "127.0.0.1:0" ]
printf 'managed fixture\n'"#,
    );
    let output = start();
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout).trim(), "managed fixture");
    for operation in ["run", "start"] {
        let output = fixture.run(&["daemon", operation]);
        assert!(!output.status.success());
        assert!(text(&output.stderr).contains("--managed-deployment"));
    }
}
