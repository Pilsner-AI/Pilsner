//! Private opt-in for an independently trusted, supervised installation.
use super::*;
use pilsner_daemon::{DaemonUpdater, InstallDaemonUpdate, PendingDaemonUpdate};
use std::os::unix::fs::{MetadataExt, PermissionsExt};

const CONFIG: &str = "daemon-update.json";

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Configuration {
    install_root: PathBuf,
    state_dir: PathBuf,
    trust_key: PathBuf,
    channel: String,
    metadata_url: Option<String>,
    tls_ca_file: Option<PathBuf>,
    metadata: Option<PathBuf>,
    package: Option<PathBuf>,
}

fn identity(path: &Path) -> Result<(u64, u64)> {
    let metadata = fs::metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}

fn owner() -> u32 {
    // SAFETY: geteuid takes no arguments and has no preconditions.
    unsafe { libc::geteuid() }
}

fn private_input(path: &Path) -> Result<File> {
    ensure!(
        path.is_absolute() && path.canonicalize()? == path,
        "Update input path is not canonical"
    );
    let file = open_input(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.uid() == owner() && metadata.permissions().mode() & 0o077 == 0,
        "Update input must be private and owned by the daemon user"
    );
    Ok(file)
}

fn private_dir(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute() && path.canonicalize()? == path,
        "Update directory path is not canonical"
    );
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir() && metadata.uid() == owner() && metadata.mode() & 0o077 == 0,
        "Update directories must be private and owned by the daemon user"
    );
    Ok(())
}

fn configuration(path: &Path) -> Result<Configuration> {
    let config: Configuration =
        serde_json::from_slice(&read_bounded(private_input(path)?, MAX_METADATA)?)?;
    ensure!(channel_name(&config.channel), "Invalid update channel");
    private_dir(&config.install_root)?;
    private_dir(&config.state_dir)?;
    private_input(&config.trust_key)?;
    match (&config.metadata_url, &config.metadata, &config.package) {
        (Some(url), None, None) if Url::parse(url).is_ok_and(|url| trusted_url(&url)) => {
            if let Some(ca) = &config.tls_ca_file {
                private_input(ca)?;
            }
        }
        (None, Some(metadata), Some(package)) if config.tls_ca_file.is_none() => {
            private_input(metadata)?;
            private_input(package)?;
        }
        _ => bail!("Configure either HTTPS or private local update inputs"),
    }
    Ok(config)
}

pub(in crate::release_update) fn updater(home: &Path) -> Option<DaemonUpdater> {
    let path = home.canonicalize().ok()?.join(CONFIG);
    let config = configuration(&path).ok()?;
    let running = std::env::current_exe().ok()?;
    let active = install::status(&config.install_root, &config.trust_key, &config.channel).ok()?;
    if active["active_version"] != env!("CARGO_PKG_VERSION")
        || active["active_cli"].as_str().map(Path::new) != Some(running.as_path())
        || identity(Path::new("/proc/self/exe")).ok()? != identity(&running).ok()?
    {
        return None;
    }
    Some(Box::new(move || {
        Box::pin(stage(path.clone(), config.clone(), running.clone()))
    }))
}

async fn stage(
    path: PathBuf,
    config: Configuration,
    running: PathBuf,
) -> Result<InstallDaemonUpdate> {
    ensure!(
        configuration(&path)? == config,
        "Daemon update configuration changed"
    );
    let source = Source {
        metadata: config.metadata.clone(),
        metadata_url: config.metadata_url.as_deref().map(Url::parse).transpose()?,
        trust_key: config.trust_key.clone(),
        tls_ca_file: config.tls_ca_file.clone(),
        state_dir: config.state_dir.clone(),
        channel: config.channel.clone(),
    };
    let key = read_key(private_input(&source.trust_key)?)?;
    let raw = if let Some(metadata) = &source.metadata {
        read_bounded(private_input(metadata)?, MAX_METADATA)?
    } else {
        envelope(&source).await?
    };
    let (metadata, checkpoint) = decode(&raw, &key, &source.channel, Some(now()?))?;
    let installed = version(env!("CARGO_PKG_VERSION")).context("Unsupported installed version")?;
    ensure!(
        version(&metadata.version).context("Invalid update version")? > installed,
        "Update does not advance the running version"
    );
    {
        let _lock = lock_state(&source.state_dir)?;
        accept(&source.state_dir, &checkpoint, installed)?;
    }
    let mut temp = NamedTempFile::new_in(&source.state_dir)?;
    if let Some(package) = config.package.clone() {
        let archive = metadata.archive.clone();
        temp = tokio::task::spawn_blocking(move || -> Result<_> {
            copy_verify(&private_input(&package)?, &archive, temp.as_file_mut())?;
            Ok(temp)
        })
        .await??;
    } else {
        download(&source, &metadata.archive, temp.as_file_mut()).await?;
    }
    Ok(Box::new(move |authorize| {
        ensure!(
            authorize()
                && configuration(&path)? == config
                && read_key(private_input(&source.trust_key)?)? == key,
            "Daemon update authority or trust configuration changed"
        );
        temp.as_file().sync_all()?;
        finalize(&source.state_dir, &metadata, &checkpoint, temp)?;
        let (active, undo) = install::activate(
            &source,
            &config.install_root,
            &metadata,
            &checkpoint,
            &key,
            &raw,
            Some(install::ActivationCheck {
                running: &running,
                authorize: &|| {
                    authorize() && configuration(&path).is_ok_and(|current| current == config)
                },
            }),
        )?;
        let executable = PathBuf::from(
            active["active_cli"]
                .as_str()
                .context("Missing replacement executable")?,
        );
        let version = metadata.version;
        let undo = undo.context("Missing daemon activation transaction")?;
        Ok(PendingDaemonUpdate {
            executable,
            version,
            commit: Box::new(|| undo.commit()),
        })
    }))
}

pub(in crate::release_update) fn verify_replacement(
    home: &Path,
    update: &PendingDaemonUpdate,
) -> Result<()> {
    let config = configuration(&home.canonicalize()?.join(CONFIG))?;
    let active = install::status(&config.install_root, &config.trust_key, &config.channel)?;
    ensure!(
        active["active_version"] == update.version
            && active["active_cli"].as_str().map(Path::new) == Some(update.executable.as_path()),
        "The verified replacement changed"
    );
    Ok(())
}
