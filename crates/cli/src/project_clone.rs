use crate::{
    output::{Output, structured},
    project::{absolute_local_path, render_error},
};
use anyhow::{Context, Result, anyhow, ensure};
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Clone, Copy, ValueEnum)]
enum Protocol {
    Https,
    Ssh,
}

impl Protocol {
    fn name(self) -> &'static str {
        match self {
            Self::Https => "https",
            Self::Ssh => "ssh",
        }
    }
}

#[derive(Args)]
pub(super) struct Options {
    /// GitHub owner/repo or a complete GitHub remote.
    repo: String,
    /// Parent directory on the host. Missing directories are created.
    #[arg(long, value_name = "TARGET_PARENT")]
    dir: String,
    /// Transport to use for an owner/repo shorthand.
    #[arg(long, value_enum)]
    protocol: Option<Protocol>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Checkout {
    repo: String,
    checkout_path: String,
    project_id: String,
    project_name: String,
}

impl Options {
    fn request(self, remote: bool) -> Result<Value> {
        let protocol = self.protocol.map(Protocol::name);
        let repo = self.repo.trim();
        pilsner_daemon::validate_clone_repository(repo, protocol)?;
        let target_directory = target_directory(&self.dir, remote)?;
        let mut args = json!({"repo":repo,"targetDirectory":target_directory});
        if let Some(protocol) = protocol {
            args["cloneProtocol"] = json!(protocol);
        }
        Ok(args)
    }
}

fn target_directory(path: &str, remote: bool) -> Result<String> {
    let path = path.trim();
    ensure!(
        !path.is_empty() && !path.chars().any(char::is_control),
        "provide a directory with --dir"
    );
    if remote {
        ensure!(
            remote_absolute(path),
            "--dir must be an absolute path on the remote host"
        );
        return Ok(path.to_owned());
    }
    absolute_local_path(path.into())?
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow!("invalid path encoding"))
}

fn remote_absolute(path: &str) -> bool {
    path.starts_with('/')
        || matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
        || path.strip_prefix(r"\\").is_some_and(|unc| {
            unc.split(['/', '\\'])
                .take(2)
                .filter(|part| !part.is_empty())
                .count()
                == 2
        })
}

pub(super) async fn execute(
    home: &Path,
    host: Option<&str>,
    options: Options,
    key: Option<String>,
    output: Output,
    quiet: bool,
) -> Result<()> {
    let args = options
        .request(host.is_some())
        .map_err(|error| render_error(error, output, "INVALID_ARGUMENT"))?;
    let mut client = crate::connect(home, host)
        .await
        .map_err(|error| render_error(error, output, "DAEMON_NOT_RUNNING"))?;
    let supported = client.info["features"]["projectGithubClone"] == true;
    let result = if supported {
        let key = key.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        client
            .request_keyed("project.clone", args, &key)
            .await
            .and_then(|result| {
                serde_json::from_value::<Checkout>(result).context("invalid project clone receipt")
            })
    } else {
        Err(anyhow!(
            "This daemon does not support cloning GitHub repos. Update the host to a newer Pilsner version."
        ))
    };
    let result = if host.is_some_and(|uri| uri.starts_with("ssh://")) {
        let close = client.close().await;
        result.and_then(|result| close.map(|()| result))
    } else {
        result
    };
    let checkout = result.map_err(|error| {
        let code = if supported {
            "CLONE_FAILED"
        } else {
            "UNSUPPORTED_BY_HOST"
        };
        render_error(error, output, code)
    })?;
    if matches!(output, Output::Table) {
        if quiet {
            println!("{}", checkout.project_id);
        } else {
            println!("{:<28}  {:<28}  PATH", "REPO", "PROJECT");
            println!(
                "{:<28}  {:<28}  {}",
                checkout.repo, checkout.project_name, checkout.checkout_path
            );
        }
    } else {
        println!("{}", structured(output, &serde_json::to_value(checkout)?));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_paths_are_absolute_on_the_selected_host() {
        for path in ["/srv/projects", r"C:\projects", r"\\server\share"] {
            assert_eq!(target_directory(path, true).unwrap(), path);
        }
        for path in [
            "projects",
            "./projects",
            "~/projects",
            "C:projects",
            r"\projects",
        ] {
            assert!(target_directory(path, true).is_err());
        }
    }

    #[test]
    fn clone_requests_validate_the_repository_before_connecting() {
        let request = |repo: &str, protocol| {
            Options {
                repo: repo.into(),
                dir: "/srv/projects".into(),
                protocol,
            }
            .request(true)
        };
        assert!(request("owner/repo", None).is_err());
        assert!(request("https://user:secret@github.com/owner/repo", None).is_err());
        assert_eq!(
            request("owner/repo", Some(Protocol::Ssh)).unwrap(),
            json!({"repo":"owner/repo","targetDirectory":"/srv/projects","cloneProtocol":"ssh"})
        );
        assert_eq!(
            request("https://github.com/owner/repo.git", None).unwrap(),
            json!({"repo":"https://github.com/owner/repo.git","targetDirectory":"/srv/projects"})
        );
    }
}
