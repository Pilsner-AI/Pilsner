use anyhow::{Context, Result, ensure};
use chrono::Utc;
use clap::{Args, Parser, Subcommand};
use pilsner_automation::{
    Spec, Store, Target, Trigger,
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
            Target::Workspace {
                id: self.target.workspace.context("select a target")?,
                provider: self.provider.unwrap_or_else(|| "codex".into()),
                model: self.model,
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
    let mut store = Store::open(&home)?;
    let cli = LocalCli::new(options.cli, &home, Duration::from_secs(10))?;
    let now = Utc::now().timestamp();
    match options.command {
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
    }
}
