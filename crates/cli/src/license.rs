//! Use the installed license and policy helpers without linking them into the CLI.
use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, Metadata, OpenOptions},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

const CONTEXT: &str = "license-context.json";
const DB: &str = "management.db";
const TRUST: &str = "trust.json";
const MANAGED: &str = "managed";
const ENTERPRISE: &str = "pilsner-enterprise";
const MANAGED_HOST: &str = "pilsner-managed-host";

#[derive(Args)]
pub(super) struct Options {
    #[command(subcommand)]
    operation: Option<Operation>,
    #[command(flatten)]
    scope: Selection,
}

#[derive(Subcommand)]
enum Operation {
    /// Check the saved or specified organization and machine.
    Status,
    /// Verify and install a signed license in the local management database.
    #[command(visible_alias = "install")]
    Import { signed: PathBuf },
}

#[derive(Args)]
struct Selection {
    /// The organization whose license to check or install.
    #[arg(long, global = true)]
    organization: Option<String>,
    /// The deployment's machine ID. A license alone does not select a machine.
    #[arg(long, global = true)]
    machine: Option<String>,
    /// Trusted issuer and policy verifier keys.
    #[arg(long, global = true)]
    trust_file: Option<PathBuf>,
    /// Existing or new local management database.
    #[arg(long, global = true)]
    db: Option<PathBuf>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SavedScope {
    organization: String,
    machine: Option<String>,
    trust_file: PathBuf,
    db: PathBuf,
}

pub(super) async fn execute(home: &Path, options: Options, compact: bool) -> Result<()> {
    ensure!(
        crate::launch_scope::Scope::from_env().is_ok_and(|scope| !scope.is_bound()),
        "Manage licenses outside an agent or workspace launch."
    );
    crate::daemon_lifecycle::check_home(home)?;
    let state = private_directory(home, false)?;
    let stored = state
        .as_ref()
        .map(|state| read_scope(state))
        .transpose()?
        .flatten();
    let Selection {
        organization,
        machine,
        trust_file,
        db,
    } = options.scope;
    let explicit =
        organization.is_some() || machine.is_some() || trust_file.is_some() || db.is_some();
    let import = match options.operation {
        Some(Operation::Import { signed }) => Some(signed),
        Some(Operation::Status) | None => None,
    };
    if import.is_none() && stored.is_none() && !explicit {
        if is_managed(home)? || state.as_ref().is_some_and(|state| state.join(DB).exists()) {
            println_scope_needed(compact);
        } else {
            report(
                &json!({"edition":"community","activationRequired":false}),
                compact,
                "Pilsner: no license activation required.",
            );
        }
        return Ok(());
    }
    let organization = organization
        .or_else(|| stored.as_ref().map(|saved| saved.organization.clone()))
        .context("Specify the deployment's --organization.")?;
    let same_organization = stored
        .as_ref()
        .filter(|saved| saved.organization == organization);
    let machine = machine.or_else(|| same_organization.and_then(|saved| saved.machine.clone()));
    validate_scope_id(&organization)?;
    if let Some(machine) = &machine {
        validate_scope_id(machine)?;
    }
    if import.is_none() && machine.is_none() {
        if !explicit {
            println_scope_needed(compact);
            return Ok(());
        }
        anyhow::bail!("Specify the deployment's --machine to check its license status.");
    }
    let helper = installed_binary(ENTERPRISE)?;
    let default_db = home.join("enterprise").join(DB);
    let db = std::path::absolute(
        db.or_else(|| same_organization.map(|saved| saved.db.clone()))
            .unwrap_or(default_db.clone()),
    )?;
    let fallback_trust = || find_trust(home, &helper);
    let trust_file =
        match trust_file.or_else(|| same_organization.map(|saved| saved.trust_file.clone())) {
            Some(path) => std::path::absolute(path)?,
            None => fallback_trust()?,
        };
    require_file(&trust_file, "Expected a standalone license trust file.")?;
    trusted_mode(&trust_file.symlink_metadata()?)?;
    let mut cmd = child(&helper);
    cmd.arg("--db")
        .arg(&db)
        .arg("--trust-file")
        .arg(&trust_file);
    if let Some(source) = import {
        let source = std::path::absolute(source)?;
        require_file(&source, "Expected a standalone signed license file.")?;
        ensure!(
            source.symlink_metadata()?.len() <= 256 * 1024,
            "Signed license file is too large."
        );
        let state =
            private_directory(home, true)?.context("Could not prepare licensing directory.")?;
        optional_regular(&db)?;
        cmd.arg("install-license").arg(&organization).arg(source);
        let result = request(cmd).await?;
        ensure!(
            result.get("organization_id").and_then(Value::as_str) == Some(&organization),
            "The license verifier returned an unexpected result."
        );
        save_scope(
            &state,
            &SavedScope {
                organization,
                machine,
                trust_file,
                db,
            },
        )?;
        report(
            &json!({"installed":true}),
            compact,
            "Pilsner: signed license installed. Use license status to check this machine.",
        );
    } else {
        if !optional_regular(&db)? {
            report(
                &json!({"edition":"community","activationRequired":false,"reason":"missing"}),
                compact,
                "Pilsner: no license is installed for the selected organization.",
            );
            return Ok(());
        }
        cmd.arg("status")
            .arg(&organization)
            .arg(machine.expect("status needs a machine"));
        let mut result = request(cmd).await?;
        let (edition, reason) = match (
            result.get("edition").and_then(Value::as_str),
            result.get("reason").and_then(Value::as_str),
        ) {
            (Some("enterprise"), Some("active")) => ("enterprise", "active"),
            (
                Some("community"),
                Some(
                    reason @ ("missing"
                    | "invalid"
                    | "wrong_organization"
                    | "machine_not_licensed"
                    | "not_yet_valid"
                    | "expired"
                    | "revoked"
                    | "superseded"),
                ),
            ) => ("community", reason),
            _ => anyhow::bail!("The license verifier returned an unexpected status."),
        };
        let text = if edition == "enterprise" {
            "Pilsner: Enterprise license active for this machine.".to_owned()
        } else {
            format!(
                "Pilsner: no active Enterprise license for this machine ({}).",
                reason.replace('_', " ")
            )
        };
        result["activationRequired"] = json!(false);
        report(&result, compact, &text);
    }
    Ok(())
}

fn report(value: &Value, json: bool, text: &str) {
    if json {
        println!("{value}");
    } else {
        println!("{text}");
    }
}

fn println_scope_needed(json: bool) {
    report(
        &json!({"activationRequired":false,"reason":"scope_required"}),
        json,
        "Pilsner: specify the deployment's --organization and --machine to check its license.",
    );
}

fn validate_scope_id(value: &str) -> Result<()> {
    ensure!(
        !value.is_empty()
            && value.len() <= 120
            && !value.starts_with('-')
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-.".contains(&byte)),
        "Invalid license organization or machine ID."
    );
    Ok(())
}

fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match path.symlink_metadata() {
        Ok(meta) => {
            ensure!(
                !meta.is_symlink(),
                "License or managed deployment paths must not use symlinks."
            );
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(
                    meta.file_attributes() & 0x400 == 0,
                    "Unexpected link in a deployment path."
                );
            }
            Ok(Some(meta))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn optional_regular(path: &Path) -> Result<bool> {
    let Some(meta) = metadata(path)? else {
        return Ok(false);
    };
    ensure!(meta.is_file(), "Expected a standalone regular file.");
    Ok(true)
}

fn require_file(path: &Path, message: &str) -> Result<()> {
    ensure!(optional_regular(path)?, "{message}");
    Ok(())
}

fn private_directory(home: &Path, create: bool) -> Result<Option<PathBuf>> {
    let path = home.join("enterprise");
    if metadata(&path)?.is_none() && create {
        pilsner_daemon::init_home(home)?;
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    let Some(meta) = metadata(&path)? else {
        return Ok(None);
    };
    ensure!(meta.is_dir(), "Unsafe Pilsner licensing directory.");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid does not modify process state.
        ensure!(
            meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
            "Pilsner licensing directory must be owned by this user and private."
        );
    }
    Ok(Some(path))
}

fn read_scope(state: &Path) -> Result<Option<SavedScope>> {
    let path = state.join(CONTEXT);
    if !optional_regular(&path)? {
        return Ok(None);
    }
    let bytes = fs::read(&path)?;
    ensure!(
        bytes.len() <= 32 * 1024,
        "Saved license scope is too large."
    );
    Ok(Some(serde_json::from_slice(&bytes).map_err(|_| {
        anyhow::anyhow!("Invalid saved license scope.")
    })?))
}

fn save_scope(state: &Path, scope: &SavedScope) -> Result<()> {
    let path = state.join(CONTEXT);
    optional_regular(&path)?;
    let mut temp = tempfile::NamedTempFile::new_in(state)?;
    serde_json::to_writer(temp.as_file_mut(), scope)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

fn find_trust(home: &Path, helper: &Path) -> Result<PathBuf> {
    let folder = helper.parent().context("Invalid helper location.")?;
    let local = home.join("enterprise").join(TRUST);
    if optional_regular(&local)? {
        trusted_mode(&local.symlink_metadata()?)?;
        return Ok(local);
    }
    let root = folder
        .parent()
        .filter(|p| {
            folder.ends_with("bin")
                && p.file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("resources"))
        })
        .unwrap_or(folder);
    let bundled = root.join("enterprise");
    if metadata(&bundled)?.is_some() {
        trusted_dir(root)?;
        trusted_dir(&bundled)?;
        let candidate = bundled.join(TRUST);
        if let Some(meta) = metadata(&candidate)? {
            ensure!(meta.is_file(), "Expected a standalone license trust file.");
            trusted_mode(&meta)?;
            return Ok(candidate);
        }
    }
    anyhow::bail!(
        "No license trust file is configured. Pass --trust-file or configure enterprise/trust.json."
    )
}

fn installed_binary(name: &str) -> Result<PathBuf> {
    resolve_binary(&std::env::current_exe()?.canonicalize()?, name)
}

fn trusted_dir(path: &Path) -> Result<()> {
    let meta = metadata(path)?.context("Missing installed helper directory.")?;
    ensure!(meta.is_dir(), "Invalid installed helper directory.");
    trusted_mode(&meta)
}

fn trusted_mode(_meta: &Metadata) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid does not modify process state.
        let user = unsafe { libc::geteuid() };
        ensure!(
            (_meta.uid() == 0 || _meta.uid() == user) && _meta.mode() & 0o022 == 0,
            "Unsafe Pilsner installation permissions for enterprise helper."
        );
    }
    Ok(())
}

fn resolve_binary(executable: &Path, name: &str) -> Result<PathBuf> {
    let bin = executable
        .parent()
        .context("Invalid Pilsner executable directory.")?;
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let candidate = bin.join(&file);
    if let Some(meta) = metadata(&candidate)? {
        trusted_dir(bin)?;
        ensure!(
            meta.is_file(),
            "Expected a regular installed Pilsner helper."
        );
        trusted_mode(&meta)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                meta.mode() & 0o111 != 0,
                "The installed Pilsner helper is not executable."
            );
        }
        return Ok(candidate);
    }
    anyhow::bail!("This Pilsner installation is missing the {name} helper.")
}

fn child(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    for name in [
        "LD_PRELOAD",
        "LD_LIBRARY_PATH",
        "LD_AUDIT",
        "DYLD_INSERT_LIBRARIES",
        "DYLD_LIBRARY_PATH",
        "DYLD_FRAMEWORK_PATH",
        "PILSNER_PASSWORD",
        "PILSNER_DAEMON_PASSWORD",
        "PASEO_PASSWORD",
    ] {
        cmd.env_remove(name);
    }
    cmd
}

async fn request(cmd: Command) -> Result<Value> {
    use tokio::io::AsyncReadExt as _;
    const MAX_OUTPUT: u64 = 512 * 1024;
    let mut cmd = tokio::process::Command::from(cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .context("Could not start the Pilsner license verifier.")?;
    let output = tokio::time::timeout(Duration::from_secs(30), async move {
        let mut stdout = child
            .stdout
            .take()
            .context("License verifier output pipe is missing.")?;
        let mut output = Vec::new();
        (&mut stdout)
            .take(MAX_OUTPUT + 1)
            .read_to_end(&mut output)
            .await?;
        ensure!(
            output.len() as u64 <= MAX_OUTPUT,
            "Unexpected license verifier output."
        );
        ensure!(
            child.wait().await?.success(),
            "License verification failed. Check the signed license, trust file, scope and database."
        );
        Ok::<_, anyhow::Error>(output)
    })
    .await
    .context("The Pilsner license verifier timed out.")??;
    serde_json::from_slice(&output)
        .map_err(|_| anyhow::anyhow!("Unexpected license verifier output."))
}

pub(super) fn is_managed(home: &Path) -> Result<bool> {
    match private_directory(home, false)? {
        Some(state) => optional_regular(&state.join(MANAGED)),
        None => Ok(false),
    }
}

pub(super) fn mark_managed(home: &Path) -> Result<()> {
    let state = private_directory(home, true)?.context("Could not prepare the managed home.")?;
    let path = state.join(MANAGED);
    if optional_regular(&path)? {
        return Ok(());
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(b"managed\n")?;
    file.sync_all()?;
    Ok(())
}

pub(super) fn managed_inputs(deployment: &Path) -> Result<(PathBuf, PathBuf)> {
    let deployment = std::path::absolute(deployment)?;
    require_file(
        &deployment,
        "Expected an operator-controlled managed deployment file.",
    )?;
    trusted_mode(&deployment.symlink_metadata()?)?;
    Ok((installed_binary(MANAGED_HOST)?, deployment))
}

pub(super) fn managed_command(
    helper: &Path,
    home: &Path,
    deployment: &Path,
    listen: Option<String>,
    web: Option<PathBuf>,
) -> Command {
    let mut cmd = child(helper);
    cmd.arg("--home")
        .arg(home)
        .arg("--deployment")
        .arg(deployment);
    if let Some(listen) = listen {
        cmd.arg("--listen").arg(listen);
    }
    if let Some(web) = web {
        cmd.arg("--web").arg(web);
    }
    cmd
}

pub(super) async fn run_managed(
    helper: &Path,
    home: &Path,
    deployment: &Path,
    listen: Option<String>,
    web: Option<PathBuf>,
) -> Result<()> {
    let mut cmd = managed_command(helper, home, deployment, listen, web);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(cmd.exec()).context("Could not start the installed Pilsner managed host.")
    }
    #[cfg(not(unix))]
    {
        let status = tokio::process::Command::from(cmd)
            .status()
            .await
            .context("Could not start the installed Pilsner managed host.")?;
        ensure!(
            status.success(),
            "The Pilsner managed host exited unsuccessfully."
        );
        Ok(())
    }
}
