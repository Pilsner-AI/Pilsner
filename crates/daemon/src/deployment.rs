//! Resolve standalone launch settings without changing the persisted document.
use crate::{config::Config, hostnames::Hostnames};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    net::SocketAddr,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct WebUi {
    pub enabled: bool,
    pub dist_dir: Option<PathBuf>,
}

impl WebUi {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(path) = &self.dist_dir {
            validate_dist_path(path)?;
        }
        Ok(())
    }
}

pub(super) struct Deployment {
    pub address: SocketAddr,
    pub listen_overridden: bool,
    pub hostnames: Option<Hostnames>,
    pub trusted_proxies: Option<crate::web_index::Proxies>,
    pub web: Option<PathBuf>,
    pub web_enabled_overridden: bool,
    pub web_dir_overridden: bool,
    pub foreground_relay: Option<bool>,
}

impl Deployment {
    pub fn resolve(
        home: &Path,
        config: &Config,
        listen: Option<&str>,
        web: Option<&Path>,
        standalone: bool,
        foreground: bool,
    ) -> Result<Self> {
        let env = |name| if standalone { variable(name) } else { Ok(None) };
        let env_listen = if listen.is_none() {
            env("PILSNER_LISTEN")?
        } else {
            None
        };
        let address = listen
            .or(env_listen.as_deref())
            .unwrap_or(&config.listen)
            .parse::<SocketAddr>()
            .context("listener must be a single numeric TCP address")?;
        let hostnames = match env("PILSNER_HOSTNAMES")? {
            Some(value) => Some(Hostnames::from_list(&value)?),
            None => env("PILSNER_ALLOWED_HOSTS")?
                .as_deref()
                .map(Hostnames::from_list)
                .transpose()?,
        };

        let enabled = if web.is_none() {
            env("PILSNER_WEB_UI_ENABLED")?
                .as_deref()
                .map(|value| boolean(value, "PILSNER_WEB_UI_ENABLED"))
                .transpose()?
        } else {
            None
        };
        let dist_override = if web.is_none() && enabled.unwrap_or(config.web_ui.enabled) {
            env("PILSNER_WEB_UI_DIST_DIR")?.map(PathBuf::from)
        } else {
            None
        };
        let path = if let Some(path) = web {
            Some(path.to_owned())
        } else if enabled.unwrap_or(config.web_ui.enabled) {
            let path = dist_override
                .as_deref()
                .or(config.web_ui.dist_dir.as_deref())
                .unwrap_or_else(|| Path::new("web"));
            validate_dist_path(path)?;
            Some(home.join(path))
        } else {
            None
        };
        let web_path = path
            .as_deref()
            .map(|path| resolve_dist_path(home, path, config.password_file.as_deref()))
            .transpose()?;
        Ok(Self {
            address,
            listen_overridden: listen.is_some() || env_listen.is_some(),
            hostnames,
            trusted_proxies: env("PILSNER_TRUSTED_PROXIES")?
                .as_deref()
                .map(crate::web_index::Proxies::parse)
                .transpose()?,
            web: web_path,
            web_enabled_overridden: web.is_some() || enabled.is_some(),
            web_dir_overridden: web.is_some() || dist_override.is_some(),
            foreground_relay: if foreground {
                env("PILSNER_RELAY_ENABLED")?
                    .as_deref()
                    .map(|value| boolean(value, "PILSNER_RELAY_ENABLED"))
                    .transpose()?
            } else {
                None
            },
        })
    }
}

fn variable(name: &str) -> Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => {
            let value = value.trim();
            ensure!(!value.is_empty() && value.len() <= 8192, "invalid {name}");
            Ok(Some(value.to_owned()))
        }
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(_) => anyhow::bail!("invalid {name}"),
    }
}

fn boolean(input: &str, name: &str) -> Result<bool> {
    match input.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => anyhow::bail!("invalid {name}"),
    }
}

fn validate_dist_path(path: &Path) -> Result<()> {
    ensure!(
        path.file_name().is_some()
            && path.as_os_str().as_encoded_bytes().len() <= 4096
            && !path
                .as_os_str()
                .as_encoded_bytes()
                .iter()
                .any(|byte| byte.is_ascii_control())
            && !path
                .components()
                .any(|part| part == Component::ParentDir || part.as_os_str() == ".paseo"),
        "invalid web UI directory"
    );
    Ok(())
}

fn resolve_dist_path(home: &Path, dir: &Path, password_file: Option<&Path>) -> Result<PathBuf> {
    let dir = dir
        .canonicalize()
        .context("web UI directory is unavailable")?;
    validate_dist_path(&dir)?;
    let home = home.canonicalize().context("invalid Pilsner home")?;
    ensure!(
        !home.starts_with(&dir),
        "web UI directory contains the Pilsner home"
    );
    for child in [
        "data",
        "runtime",
        "identities",
        "worktrees",
        "logs",
        "backups",
        "cache",
        "models",
    ] {
        ensure!(
            !dir.starts_with(home.join(child)),
            "web UI directory overlaps private Pilsner data"
        );
    }
    ensure!(
        dir.join("index.html")
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file()),
        "web UI directory has no regular index.html"
    );
    if let Some(password) = password_file {
        let password = password
            .canonicalize()
            .context("could not validate the web UI directory")?;
        ensure!(
            !password.starts_with(&dir),
            "web UI directory contains the daemon password file"
        );
    }
    validate_assets(&dir, 0, &mut 0)?;
    Ok(dir)
}

// A build directory is dedicated to public static files. Check the whole
// installed tree before attaching the fallback to a listener.
fn validate_assets(dir: &Path, depth: u8, entries: &mut u32) -> Result<()> {
    ensure!(depth < 64, "web UI directory is too deeply nested");
    for entry in dir.read_dir().context("could not read web UI assets")? {
        let entry = entry.context("could not read web UI assets")?;
        *entries += 1;
        ensure!(
            *entries <= 100_000,
            "web UI directory contains too many files"
        );
        let kind = entry.file_type().context("could not read web UI assets")?;
        if kind.is_dir() {
            validate_assets(&entry.path(), depth + 1, entries)?;
        } else {
            ensure!(
                kind.is_file(),
                "web UI assets must be regular files or directories"
            );
        }
    }
    Ok(())
}
