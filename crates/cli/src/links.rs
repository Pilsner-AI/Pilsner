use super::*;
use pilsner_host_links::{MetadataPatch, Operation, Owner, Registry, RelayEndpoint, Scope};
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
    /// Register a new host using a one-time invitation from standard input.
    Add {
        /// Use "-" for standard input. Do not pass the invitation as an argument.
        #[arg(value_name = "-")]
        connection: Option<String>,
        /// Name this device on the host granting access.
        #[arg(long)]
        name: String,
        /// Label the destination in this local registry.
        #[arg(long)]
        label: Option<String>,
        /// Set a metadata entry; repeat to set more than one.
        #[arg(long, value_name = "KEY=VALUE")]
        meta: Vec<String>,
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
    /// Remove the local registration and show what was removed.
    Rm {
        host: String,
    },
    /// Enable outbound use of a saved host.
    Enable {
        host: String,
    },
    /// Stop outbound use of a saved host without removing its registration.
    Disable {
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
    /// Inspect a local registration, or inspect an agent on that host.
    Inspect {
        host: String,
        agent: Option<String>,
    },
    /// Edit a saved label or metadata offline, or renew a pinned device connection.
    Update {
        host: String,
        /// Use "-" to read a fresh invitation for the same host, relay and scope.
        #[arg(long, value_name = "-")]
        connection: Option<String>,
        /// Move the registration to a different host using its verified invitation.
        #[arg(long, requires = "connection")]
        replace_identity: bool,
        /// Name the newly granted device. The old grant can be revoked by the host owner.
        #[arg(long)]
        name: Option<String>,
        /// Set the label; an empty value clears it.
        #[arg(long)]
        label: Option<String>,
        /// Set a metadata entry; repeat to set more than one.
        #[arg(long, value_name = "KEY=VALUE")]
        meta: Vec<String>,
        /// Remove a metadata entry; repeat to remove more than one.
        #[arg(long, value_name = "KEY")]
        remove_meta: Vec<String>,
    },
    Logs {
        host: String,
        agent: String,
        #[arg(long, default_value_t = 0)]
        after: u64,
    },
    /// Send a prompt to an agent on an interactive paired host.
    Send {
        host: String,
        agent: String,
        prompt: String,
        /// Queue with a stable ID. Retry with the same ID, target and prompt.
        #[arg(long, value_name = "ID")]
        message_id: Option<String>,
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
                    .active_relay_url()
                    .context("enable a configured relayUrl and restart the daemon first")?,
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
            let text = read_invitation()?;
            return Ok(json!(
                registry()?
                    .pair_with_label(text.trim(), &name, label.as_deref())
                    .await?
            ));
        }
        HostCommand::Add {
            connection,
            name,
            label,
            meta,
        } => {
            ensure!(
                connection.as_deref().is_none_or(|value| value == "-"),
                "host add requires a one-time invitation on standard input"
            );
            let metadata = MetadataPatch::parse(&meta, &[])?;
            let text = read_invitation()?;
            return Ok(json!(
                registry()?
                    .add(text.trim(), &name, label.as_deref(), metadata)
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
        HostCommand::Rm { host } => {
            return Ok(json!(
                registry()?
                    .remove_registration(&host)?
                    .context("unknown registered host")?
            ));
        }
        HostCommand::Enable { ref host } | HostCommand::Disable { ref host } => {
            let enabled = matches!(cmd, HostCommand::Enable { .. });
            return Ok(json!(
                registry()?
                    .set_enabled(host, enabled)?
                    .context("unknown registered host")?
            ));
        }
        HostCommand::Status { host } => (host, Operation::Status),
        HostCommand::Workspaces { host } => (host, Operation::Workspaces),
        HostCommand::Projects { host } => (host, Operation::Projects),
        HostCommand::Agents { host } => (host, Operation::Agents),
        HostCommand::Inspect {
            host,
            agent: Some(agent),
        } => (host, Operation::Agent { id: agent }),
        HostCommand::Inspect { host, agent: None } => {
            return Ok(json!(
                Registry::inspect(&directory, &host)?.context("unknown registered host")?
            ));
        }
        HostCommand::Update {
            host,
            connection,
            replace_identity,
            name,
            label,
            meta,
            remove_meta,
        } => {
            if let Some(connection) = connection {
                ensure!(
                    connection == "-",
                    "host update --connection requires a one-time invitation on standard input"
                );
                ensure!(
                    label.is_none() && meta.is_empty() && remove_meta.is_empty(),
                    "update the connection separately from labels and metadata"
                );
                ensure!(
                    !crate::launch_scope::Scope::from_env()?.is_bound()
                        && std::env::var_os("PILSNER_AGENT_SERVER_ID").is_none(),
                    "update the connection outside an agent or workspace launch"
                );
                let name = name
                    .as_deref()
                    .context("--connection requires --name for the new device")?;
                let text = read_invitation()?;
                if replace_identity {
                    let review = pilsner_host_links::PairingReview::parse(text.trim())?;
                    if let Ok(current) = read_endpoint(home) {
                        ensure!(
                            review.server_id() != current.server_id,
                            "cannot pair this host with itself"
                        );
                    }
                    return Ok(json!(
                        registry()?.replace_destination(&host, review, name).await?
                    ));
                }
                return Ok(json!(
                    registry()?
                        .rotate_connection(&host, text.trim(), name)
                        .await?
                ));
            }
            ensure!(name.is_none(), "--name requires --connection -");
            let details = if label.is_none() && meta.is_empty() && remove_meta.is_empty() {
                Registry::inspect(&directory, &host)?
            } else {
                let patch = MetadataPatch::parse(&meta, &remove_meta)?;
                let label = label
                    .as_deref()
                    .map(|value| (!value.is_empty()).then_some(value));
                registry()?.update(&host, label, patch)?
            };
            return Ok(json!(details.context("unknown registered host")?));
        }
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
            message_id: None,
        } => (host, Operation::SendPrompt { id: agent, prompt }),
        HostCommand::Send {
            host,
            agent,
            prompt,
            message_id: Some(message_id),
        } => {
            let operation = Operation::queue_prompt(agent, prompt, message_id)?;
            let mut link = registry()?.connect(&host).await?;
            ensure!(
                link.host().scope == Scope::Interact,
                "queued prompts require an interactive paired host"
            );
            ensure!(
                link.request(Operation::Status).await?["pairedQueuePrompt"] == true,
                "update the paired host to queue prompts with a message ID"
            );
            return link.request(operation).await;
        }
    };
    registry()?.connect(&id).await?.request(op).await
}

fn read_invitation() -> Result<String> {
    let mut text = String::new();
    std::io::stdin().take(16385).read_to_string(&mut text)?;
    ensure!(text.len() <= 16384, "oversized invitation");
    Ok(text)
}
