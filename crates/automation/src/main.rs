use anyhow::{Context, Result, ensure};
use chrono::Utc;
use clap::{Args, Parser, Subcommand};
use pilsner_automation::{
    Spec, Store, Target, Trigger, imports,
    local_cli::{LocalCli, default_home},
};
use serde::Serialize;
use std::{path::PathBuf, time::Duration};

#[derive(Parser)]
#[command(version, about = "Run and manage schedules for a local Pilsner home")]
struct Options {
    #[arg(global = true, long, env = "PILSNER_HOME")]
    home: Option<PathBuf>,
    #[arg(global = true, long, env = "PILSNER_CLI", default_value = "pilsner")]
    cli: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the scheduler in the foreground.
    Serve,
    /// Create a schedule from a five-field UTC cron expression.
    Cron {
        #[command(flatten)]
        spec: Input,
        #[arg(long, allow_hyphen_values = true)]
        expression: String,
    },
    /// Create a schedule that repeats at an interval in seconds.
    Heartbeat {
        #[command(flatten)]
        spec: Input,
        #[arg(long)]
        seconds: u32,
    },
    List,
    Inspect {
        id: String,
    },
    Pause {
        id: String,
    },
    Resume {
        id: String,
    },
    /// Submit one invocation, even when paused, without changing the next time.
    RunOnce {
        id: String,
    },
    /// Review or adopt disabled schedules preserved by the Paseo importer.
    #[command(subcommand)]
    Import(Import),
    /// Adjust the name, prompt or timing of a paused schedule.
    Edit {
        id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, allow_hyphen_values = true)]
        prompt: Option<String>,
        #[arg(long, conflicts_with = "seconds")]
        expression: Option<String>,
        #[arg(long, conflicts_with = "expression")]
        seconds: Option<u32>,
    },
    /// Remove a paused schedule from the scheduler.
    Remove {
        id: String,
    },
}

#[derive(Subcommand)]
enum Import {
    List,
    Review {
        id: String,
    },
    /// Adopt precisely the reviewed data as a paused schedule.
    Adopt {
        id: String,
        #[arg(long)]
        review_key: String,
    },
}

#[derive(Args)]
#[group(id = "target", required = true, multiple = false)]
struct Selection {
    #[arg(long)]
    agent: Option<String>,
    #[arg(long)]
    workspace: Option<String>,
}

#[derive(Args)]
struct Input {
    #[command(flatten)]
    target: Selection,
    #[arg(long, requires = "workspace")]
    provider: Option<String>,
    #[arg(long, requires = "workspace")]
    model: Option<String>,
    #[arg(long, requires = "workspace")]
    mode: Option<String>,
    /// Use this provider thinking option on each new agent.
    #[arg(long, requires = "workspace", conflicts_with = "agent")]
    thinking_option_id: Option<String>,
    #[arg(long, requires = "workspace")]
    title: Option<String>,
    /// Run each invocation in its own Git worktree.
    #[arg(long, requires_all = ["workspace", "archive_on_finish"], conflicts_with = "agent")]
    worktree: bool,
    /// Archive (true) or retain (false) each run's workspace after its initial turn.
    #[arg(
        long,
        requires = "workspace",
        conflicts_with = "agent",
        value_name = "true|false"
    )]
    archive_on_finish: Option<bool>,
    #[arg(long)]
    name: String,
    #[arg(long, allow_hyphen_values = true)]
    prompt: String,
    /// Save without enabling recurring runs.
    #[arg(long)]
    paused: bool,
}

impl Input {
    fn into_spec(self, trigger: Trigger) -> Result<(Spec, bool)> {
        let target = if let Some(id) = self.target.agent {
            Target::Agent { id }
        } else {
            Target::WorkspaceAgent {
                id: self.target.workspace.context("select a target")?,
                provider: self.provider.unwrap_or_else(|| "codex".into()),
                model: self.model,
                mode_id: self.mode,
                title: self.title,
                archive_on_finish: self.archive_on_finish,
                worktree: self.worktree,
                thinking_option_id: self.thinking_option_id,
            }
        };
        Ok((
            Spec {
                name: self.name,
                target,
                prompt: self.prompt,
                trigger,
            },
            !self.paused,
        ))
    }
}

fn print(value: impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string(&value)?);
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let options = Options::parse();
    let home = options.home.map_or_else(default_home, Ok)?;
    let now = Utc::now().timestamp();
    let command = match options.command {
        Command::Import(subcommand) => {
            return match subcommand {
                Import::List => print(imports::list(&home, now)?),
                Import::Review { id } => print(imports::review(&home, &id, now)?),
                Import::Adopt { id, review_key } => {
                    print(imports::adopt(&home, &id, &review_key, now)?)
                }
            };
        }
        command => command,
    };
    let mut store = Store::open(&home)?;
    let cli = LocalCli::new(options.cli, &home, Duration::from_secs(10))?;
    match command {
        Command::Serve => {
            let _lease = store.start_service(now)?;
            let mut poll = tokio::time::interval(Duration::from_millis(250));
            poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let shutdown = tokio::signal::ctrl_c();
            tokio::pin!(shutdown);
            loop {
                tokio::select! {
                    result = &mut shutdown => { result?; return Ok(()); }
                    _ = poll.tick() => {}
                }
                if let Err(error) = store.tick(&cli, Utc::now().timestamp()).await {
                    eprintln!("pilsner-automation: {error}");
                }
            }
        }
        Command::Cron { spec, expression } => {
            let (spec, enabled) = spec.into_spec(Trigger::Cron { expression })?;
            print(store.add(spec, enabled, now)?)
        }
        Command::Heartbeat { spec, seconds } => {
            let (spec, enabled) = spec.into_spec(Trigger::Heartbeat { seconds })?;
            print(store.add(spec, enabled, now)?)
        }
        Command::List => print(store.list()?),
        Command::Inspect { id } => print(store.get(&id)?),
        Command::Pause { id } => print(store.enable(&id, false, now)?),
        Command::Resume { id } => print(store.enable(&id, true, now)?),
        Command::RunOnce { id } => {
            let status = store.run_once(&cli, &id, now).await?;
            ensure!(status.status == "accepted", "run not accepted");
            print(status)
        }
        Command::Edit {
            id,
            name,
            prompt,
            expression,
            seconds,
        } => {
            let trigger = expression
                .map(|expression| Trigger::Cron { expression })
                .or_else(|| seconds.map(|seconds| Trigger::Heartbeat { seconds }));
            print(store.edit(&id, name, prompt, trigger, now)?)
        }
        Command::Remove { id } => {
            store.remove(&id)?;
            print(serde_json::json!({"id":id,"removed":true}))
        }
        Command::Import(_) => unreachable!(),
    }
}
