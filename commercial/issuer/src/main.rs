#![forbid(unsafe_code)]

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use ed25519_dalek::{Signer, SigningKey};
use pilsner_enterprise::{
    Domain,
    http::{hex32, utc_seconds},
    license::LicenseTerms,
    policy::{DEFAULT_MAX_LEASE_SECONDS, PolicyLease},
    signed_envelope, signing_message,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{collections::BTreeSet, fs, path::PathBuf, time::Duration};
use zeroize::Zeroizing;

#[derive(Parser)]
#[command(about = "Pilsner offline commercial issuer")]
struct Cli {
    #[arg(long)]
    ledger: PathBuf,
    #[arg(long)]
    key_id: String,
    #[arg(long)]
    key_file: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Issue {
        organization: String,
        license_id: String,
        #[arg(long)]
        not_before: Option<i64>,
        #[arg(long)]
        expires_at: i64,
        #[arg(long)]
        max_machines: u32,
    },
    Activate {
        organization: String,
        machine: String,
    },
    Reclaim {
        organization: String,
        machine: String,
    },
    Renew {
        organization: String,
        #[arg(long)]
        expires_at: i64,
        #[arg(long)]
        max_machines: Option<u32>,
    },
    Revoke {
        organization: String,
    },
    Export {
        organization: String,
    },
    Policy {
        organization: String,
        machine: String,
        #[arg(long)]
        rules: PathBuf,
        #[arg(long)]
        restrictions: Option<PathBuf>,
        #[arg(long, default_value_t = DEFAULT_MAX_LEASE_SECONDS)]
        seconds: i64,
    },
}

fn print(value: &str) {
    println!("{value}");
}

fn sign(key_id: &str, key: &SigningKey, domain: Domain, value: &impl Serialize) -> Result<String> {
    let payload = serde_json::to_vec(value)?;
    let signature = key
        .sign(&signing_message(domain, key_id, &payload)?)
        .to_bytes();
    Ok(signed_envelope(key_id, &payload, &signature)?)
}

fn open(path: PathBuf) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         CREATE TABLE IF NOT EXISTS licenses (
            organization TEXT PRIMARY KEY NOT NULL,
            terms TEXT NOT NULL,
            signed TEXT NOT NULL
         ) STRICT;
         CREATE TABLE IF NOT EXISTS policies (
            organization TEXT NOT NULL,
            machine TEXT NOT NULL,
            revision INTEGER NOT NULL,
            PRIMARY KEY (organization, machine)
         ) STRICT;",
    )?;
    Ok(db)
}

fn read_terms(db: &Connection, organization: &str) -> Result<Option<LicenseTerms>> {
    let terms: Option<String> = db
        .query_row(
            "SELECT terms FROM licenses WHERE organization = ?1",
            [organization],
            |row| row.get(0),
        )
        .optional()?;
    terms
        .map(|terms| serde_json::from_str(&terms).map_err(Into::into))
        .transpose()
}

fn write_terms(db: &Connection, terms: &LicenseTerms, signed: &str) -> Result<()> {
    db.execute(
        "INSERT INTO licenses (organization, terms, signed) VALUES (?1, ?2, ?3)
         ON CONFLICT (organization) DO UPDATE SET terms = excluded.terms, signed = excluded.signed",
        params![terms.organization_id, serde_json::to_string(terms)?, signed],
    )?;
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut db = open(cli.ledger)?;
    if let Command::Export { organization } = cli.command {
        let signed: String = db
            .query_row(
                "SELECT signed FROM licenses WHERE organization = ?1",
                [organization],
                |row| row.get(0),
            )
            .context("organization has no license")?;
        print(&signed);
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            fs::metadata(&cli.key_file)?.permissions().mode() & 0o077 == 0,
            "signing key file must not permit access to group or other users"
        );
    }
    let raw =
        Zeroizing::new(fs::read_to_string(&cli.key_file).context("could not read signing key")?);
    let key_bytes = Zeroizing::new(hex32(raw.trim()).context("invalid Ed25519 signing seed")?);
    let key = SigningKey::from_bytes(&key_bytes);
    drop(key_bytes);
    drop(raw);
    let now = utc_seconds();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;

    let terms = match cli.command {
        Command::Issue {
            organization,
            license_id,
            not_before,
            expires_at,
            max_machines,
        } => {
            ensure!(
                read_terms(&tx, &organization)?.is_none(),
                "organization already has a license"
            );
            ensure!(expires_at > now, "initial expiration must be in the future");
            LicenseTerms {
                schema: 1,
                license_id,
                organization_id: organization,
                revision: 1,
                not_before: not_before.unwrap_or(now),
                expires_at,
                max_machines,
                machine_ids: BTreeSet::new(),
                revoked: false,
            }
        }
        Command::Policy {
            organization,
            machine,
            rules,
            restrictions,
            seconds,
        } => {
            let license = read_terms(&tx, &organization)?.context("organization has no license")?;
            ensure!(
                !license.revoked
                    && (license.not_before..license.expires_at).contains(&now)
                    && license.machine_ids.contains(&machine),
                "license is inactive or does not cover this machine"
            );
            ensure!(
                (1..=DEFAULT_MAX_LEASE_SECONDS).contains(&seconds),
                "invalid lease duration"
            );
            let previous: Option<i64> = tx
                .query_row(
                    "SELECT revision FROM policies WHERE organization = ?1 AND machine = ?2",
                    params![organization, machine],
                    |row| row.get(0),
                )
                .optional()?;
            let revision = previous
                .unwrap_or(0)
                .checked_add(1)
                .context("lease revision exhausted")?;
            let resolved_rules = serde_json::from_slice(&fs::read(rules)?)?;
            let restrictions = if let Some(path) = restrictions {
                serde_json::from_slice(&fs::read(path)?)?
            } else {
                Vec::new()
            };
            let lease = PolicyLease {
                schema: 1,
                organization_id: organization,
                machine_id: machine,
                license_id: license.license_id,
                license_revision: license.revision,
                revision: revision as u64,
                issued_at: now,
                expires_at: now.saturating_add(seconds).min(license.expires_at),
                rules: resolved_rules,
                restrictions,
            };
            lease.validate(DEFAULT_MAX_LEASE_SECONDS)?;
            let signed = sign(&cli.key_id, &key, Domain::PolicyLease, &lease)?;
            tx.execute(
                "INSERT INTO policies (organization, machine, revision) VALUES (?1, ?2, ?3)
                 ON CONFLICT (organization, machine) DO UPDATE SET revision = excluded.revision",
                params![lease.organization_id, lease.machine_id, revision],
            )?;
            tx.commit()?;
            print(&signed);
            return Ok(());
        }
        action => {
            let org = match &action {
                Command::Activate { organization, .. }
                | Command::Reclaim { organization, .. }
                | Command::Renew { organization, .. }
                | Command::Revoke { organization } => organization,
                _ => unreachable!(),
            };
            let mut terms = read_terms(&tx, org)?.context("organization has no license")?;
            ensure!(!terms.revoked, "license is permanently revoked");
            match action {
                Command::Activate { machine, .. } => {
                    ensure!(
                        now < terms.expires_at,
                        "renew the expired license before assigning machines"
                    );
                    ensure!(
                        terms.machine_ids.insert(machine),
                        "machine already has a slot"
                    );
                }
                Command::Reclaim { machine, .. } => ensure!(
                    terms.machine_ids.remove(&machine),
                    "machine does not have a slot"
                ),
                Command::Renew {
                    expires_at,
                    max_machines,
                    ..
                } => {
                    ensure!(
                        expires_at > terms.expires_at && expires_at > now,
                        "renewal must extend expiration into the future"
                    );
                    terms.expires_at = expires_at;
                    if let Some(max_machines) = max_machines {
                        terms.max_machines = max_machines;
                    }
                }
                Command::Revoke { .. } => {
                    terms.revoked = true;
                    terms.machine_ids.clear();
                }
                _ => bail!("unsupported issuer action"),
            }
            terms.revision = terms
                .revision
                .checked_add(1)
                .context("license revision exhausted")?;
            terms
        }
    };
    terms.validate()?;
    let signed = sign(&cli.key_id, &key, Domain::License, &terms)?;
    write_terms(&tx, &terms, &signed)?;
    tx.commit()?;
    print(&signed);
    Ok(())
}
