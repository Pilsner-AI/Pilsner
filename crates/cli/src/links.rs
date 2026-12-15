use super::*;
use pilsner_host_links::{Operation, Owner, Registry, RelayEndpoint, Scope};
use std::io::Read;

#[derive(Subcommand)]
pub enum HostCommand {
    /// Issue a one-time invitation. Share the resulting value privately.
    Invite {
        #[arg(long, default_value_t = 600)]
        ttl: u64,
        #[arg(long)]
        interact: bool,
    },
    Devices,
    Revoke {
        device: String,
    },
    /// Read an invitation from standard input, not shell history.
    Pair {
        /// Name this device on the host granting access.
        #[arg(long)]
        name: String,
        /// Label the destination in this local registry.
        #[arg(long)]
        label: Option<String>,
    },
    #[command(alias = "ls")]
    List,
    /// Set or clear a destination's display label.
    Label {
        host: String,
        #[arg(required_unless_present = "clear", conflicts_with = "clear")]
        label: Option<String>,
        #[arg(long)]
        clear: bool,
    },
    Remove {
        host: String,
    },
    Status {
        host: String,
    },
    Workspaces {
        host: String,
    },
    Projects {
        host: String,
    },
    Agents {
        host: String,
    },
    Inspect {
        host: String,
        agent: String,
    },
    Logs {
        host: String,
        agent: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
    },
    Send {
        host: String,
        agent: String,
        prompt: String,
    },
}

pub async fn execute(home: &Path, cmd: HostCommand) -> Result<Value> {
    init_home(home)?;
    let directory = home.join("identities/links");
    let owner = || -> Result<Owner> { Owner::open(&directory, &read_endpoint(home)?.server_id) };
    let registry = || Registry::open(&directory);
    let (id, op) = match cmd {
        HostCommand::Invite { ttl, interact } => {
            let config = pilsner_daemon::Config::read(home)?;
            let relay = RelayEndpoint::parse(
                config
                    .relay_url
                    .as_deref()
                    .context("set relayUrl in config.json and restart first")?,
            )?;
            let scope = if interact {
                Scope::Interact
            } else {
                Scope::Observe
            };
            let token = owner()?.invite(&relay, scope, Duration::from_secs(ttl))?;
            return Ok(json!({"invitation":token,"scope":scope,"validForSeconds":ttl}));
        }
        HostCommand::Devices => return Ok(json!(owner()?.devices()?)),
        HostCommand::Revoke { device } => return Ok(json!({"revoked":owner()?.revoke(&device)?})),
        HostCommand::Pair { name, label } => {
            let mut text = String::new();
            std::io::stdin().take(16385).read_to_string(&mut text)?;
            ensure!(text.len() <= 16384, "oversized invitation");
            return Ok(json!(
                registry()?
                    .pair_with_label(text.trim(), &name, label.as_deref())
                    .await?
            ));
        }
        HostCommand::List => return Ok(json!(Registry::list(&directory)?)),
        HostCommand::Label { host, label, .. } => {
            ensure!(
                registry()?.set_label(&host, label.as_deref())?,
                "unknown registered host"
            );
            return Ok(json!({"id":host,"label":label}));
        }
        HostCommand::Remove { host } => return Ok(json!({"removed":registry()?.remove(&host)?})),
        HostCommand::Status { host } => (host, Operation::Status),
        HostCommand::Workspaces { host } => (host, Operation::Workspaces),
        HostCommand::Projects { host } => (host, Operation::Projects),
        HostCommand::Agents { host } => (host, Operation::Agents),
        HostCommand::Inspect { host, agent } => (host, Operation::Agent { id: agent }),
        HostCommand::Logs { host, agent, after } => (
            host,
            Operation::Timeline {
                id: agent,
                after,
                limit: 100,
            },
        ),
        HostCommand::Send {
            host,
            agent,
            prompt,
        } => (host, Operation::SendPrompt { id: agent, prompt }),
    };
    registry()?.connect(&id).await?.request(op).await
}
