#![forbid(unsafe_code)]

pub mod api;
mod contact;
pub use contact::ContactRecord;
pub mod fulfillment;
pub mod stripe;

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use pilsner_enterprise::license::LicenseVerifier;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{Mutex, MutexGuard},
    time::Duration,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Interval {
    Monthly,
    Annual,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub invoice_id: String,
    pub organization: String,
    pub license_id: String,
    pub paid_at: i64,
    pub expires_at: i64,
    pub quantity: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Account {
    pub organization: String,
    pub paid_until: Option<i64>,
    pub paid_machines: Option<u32>,
    pub license_available: bool,
    pub license_current: bool,
    pub has_subscription: bool,
    pub purchased_invoice: Option<String>,
}

#[derive(Debug)]
pub struct Subscription {
    pub customer: String,
    pub subscription: String,
    pub item: String,
}

pub struct Attempt {
    pub reference: String,
    pub expires_at: i64,
    pub session: Option<String>,
    pub customer: Option<String>,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum PurchaseBinding {
    Unrelated,
    Existing,
    First,
    Replacement {
        session: String,
        customer: String,
        interval: Interval,
        quantity: u32,
    },
}

pub struct InvoiceEvidence<'a> {
    pub attempt: &'a str,
    pub period_start: i64,
    pub recurring: bool,
    pub replacement_session: Option<&'a str>,
}

#[derive(Debug, Serialize)]
pub struct FulfillmentStatus {
    pub invoice_id: String,
    pub published: bool,
    pub duplicate: bool,
}

pub struct Db(Mutex<Connection>);

pub fn valid_id(value: &str) -> bool {
    (1..=120).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub fn stripe_id(value: &str, prefix: &str) -> bool {
    value.starts_with(prefix) && value.len() > prefix.len() && valid_id(value)
}

pub fn token() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("system entropy unavailable"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn digest(raw: &str) -> [u8; 32] {
    Sha256::digest(raw.as_bytes()).into()
}

fn paid_order(receipt: &Receipt) -> (i64, i64) {
    (receipt.expires_at, receipt.paid_at)
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS accounts (
                org TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, customer TEXT UNIQUE,
                subscription TEXT UNIQUE, item TEXT, current_invoice TEXT, license_revision INTEGER,
                license_invoice TEXT, signed_license TEXT
            ) STRICT;
            CREATE TABLE IF NOT EXISTS retired_subscriptions (
                subscription TEXT PRIMARY KEY NOT NULL, org TEXT NOT NULL REFERENCES accounts(org),
                retired_at INTEGER NOT NULL
            ) STRICT;
            CREATE TABLE IF NOT EXISTS checkout_attempts (
                org TEXT PRIMARY KEY REFERENCES accounts(org), attempt TEXT NOT NULL,
                interval TEXT NOT NULL, quantity INTEGER NOT NULL, expires_at INTEGER NOT NULL,
                session TEXT
            ) STRICT;
            CREATE TABLE IF NOT EXISTS quantity_attempts (
                org TEXT PRIMARY KEY REFERENCES accounts(org), attempt TEXT NOT NULL,
                quantity INTEGER NOT NULL
            ) STRICT;
            CREATE TABLE IF NOT EXISTS inbox (
                invoice TEXT PRIMARY KEY, state TEXT NOT NULL DEFAULT 'queued',
                failure TEXT
            ) STRICT;
            CREATE INDEX IF NOT EXISTS inbox_by_state ON inbox(state);
            CREATE TABLE IF NOT EXISTS reconciliation_scan (
                id INTEGER PRIMARY KEY CHECK (id=1), position INTEGER NOT NULL,
                through INTEGER NOT NULL
            ) STRICT;
            CREATE TABLE IF NOT EXISTS receipts (
                invoice TEXT PRIMARY KEY, org TEXT NOT NULL REFERENCES accounts(org), receipt TEXT NOT NULL
            ) STRICT;
            CREATE TABLE IF NOT EXISTS fulfillment_replies (
                invoice TEXT PRIMARY KEY REFERENCES receipts(invoice), signed TEXT NOT NULL
            ) STRICT;
            CREATE TABLE IF NOT EXISTS sales (
                id INTEGER PRIMARY KEY, created_at INTEGER NOT NULL, email TEXT NOT NULL, message TEXT NOT NULL
            ) STRICT;"
        )?;
        db.execute_batch(contact::SCHEMA)?;
        Ok(Self(Mutex::new(db)))
    }

    fn conn(&self) -> Result<MutexGuard<'_, Connection>> {
        self.0
            .lock()
            .map_err(|_| anyhow::anyhow!("billing store unavailable"))
    }

    pub fn create_account(&self, org: &str) -> Result<String> {
        ensure!(valid_id(org), "invalid organization ID");
        let raw = token()?;
        self.conn()?.execute(
            "INSERT INTO accounts (org,token_hash) VALUES (?1,?2)",
            params![org, digest(&raw)],
        )?;
        Ok(raw)
    }

    pub fn rotate_token(&self, org: &str) -> Result<String> {
        let raw = token()?;
        ensure!(
            self.conn()?.execute(
                "UPDATE accounts SET token_hash=?2 WHERE org=?1",
                params![org, digest(&raw)]
            )? == 1,
            "unknown account"
        );
        Ok(raw)
    }

    pub fn authenticate(&self, raw: &str) -> Result<Option<String>> {
        if raw.len() != 43 || !valid_id(raw) {
            return Ok(None);
        }
        Ok(self
            .conn()?
            .query_row(
                "SELECT org FROM accounts WHERE token_hash=?1",
                [digest(raw)],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn account(&self, org: &str) -> Result<Account> {
        let db = self.conn()?;
        let (subscription, invoice, fulfilled): (Option<String>, Option<String>, Option<String>) =
            db.query_row(
                "SELECT subscription,current_invoice,license_invoice FROM accounts WHERE org=?1",
                [org],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
        let receipt = invoice
            .as_deref()
            .map(|id| Self::lookup(&db, id))
            .transpose()?
            .flatten();
        Ok(Account {
            organization: org.into(),
            paid_until: receipt.as_ref().map(|p| p.expires_at),
            paid_machines: receipt.map(|p| p.quantity),
            license_available: fulfilled.is_some(),
            license_current: fulfilled.is_some() && fulfilled == invoice,
            has_subscription: subscription.is_some(),
            purchased_invoice: invoice,
        })
    }

    pub fn subscription(&self, org: &str) -> Result<Option<Subscription>> {
        let db = self.conn()?;
        Ok(db.query_row(
            "SELECT customer,subscription,item FROM accounts WHERE org=?1 AND subscription IS NOT NULL",
            [org], |r| Ok(Subscription { customer: r.get(0)?, subscription: r.get(1)?, item: r.get(2)? })
        ).optional()?)
    }

    pub fn checkout_attempt(
        &self,
        org: &str,
        interval: Interval,
        quantity: u32,
        now: i64,
    ) -> Result<Attempt> {
        self.reserve_checkout(org, interval, quantity, now, None)
    }

    pub(crate) fn reserve_checkout(
        &self,
        org: &str,
        interval: Interval,
        quantity: u32,
        now: i64,
        canceled: Option<&Subscription>,
    ) -> Result<Attempt> {
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (customer, subscription, invoice): (Option<String>, Option<String>, Option<String>) =
            tx.query_row(
                "SELECT customer,subscription,current_invoice FROM accounts WHERE org=?1",
                [org],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
        if let Some(subscription) = subscription {
            ensure!(
                canceled.is_some_and(|observed| observed.subscription == subscription
                    && customer.as_deref() == Some(&observed.customer)),
                "subscription changed or is still open"
            );
            let prior = Self::lookup(
                &tx,
                invoice.as_deref().context("subscription has no receipt")?,
            )?
            .context("subscription receipt missing")?;
            ensure!(prior.expires_at <= now, "paid term has not ended");
            tx.execute(
                "INSERT INTO retired_subscriptions (subscription,org,retired_at) VALUES (?1,?2,?3)",
                params![subscription, org, now],
            )?;
            tx.execute(
                "UPDATE accounts SET subscription=NULL,item=NULL WHERE org=?1",
                [org],
            )?;
            tx.execute("DELETE FROM checkout_attempts WHERE org=?1", [org])?;
            tx.execute("DELETE FROM quantity_attempts WHERE org=?1", [org])?;
        }
        let name = match interval {
            Interval::Monthly => "monthly",
            Interval::Annual => "annual",
        };
        let attempt: Option<(String, String, u32, i64, Option<String>)> = tx.query_row(
            "SELECT attempt,interval,quantity,expires_at,session FROM checkout_attempts WHERE org=?1",
            [org], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))
        ).optional()?;
        if let Some((reference, existing_interval, existing_quantity, expires_at, session)) =
            attempt
        {
            ensure!(
                (expires_at <= now && session.is_some())
                    || (name == existing_interval && quantity == existing_quantity),
                "another Checkout attempt is open"
            );
            return Ok(Attempt {
                reference,
                expires_at,
                session,
                customer,
            });
        }
        let attempt = token()?;
        let expires_at = now.saturating_add(35 * 60);
        tx.execute("INSERT INTO checkout_attempts (org,attempt,interval,quantity,expires_at) VALUES (?1,?2,?3,?4,?5)
            ON CONFLICT (org) DO UPDATE SET attempt=excluded.attempt,interval=excluded.interval,quantity=excluded.quantity,expires_at=excluded.expires_at",
            params![org, attempt, name, quantity, expires_at])?;
        tx.commit()?;
        Ok(Attempt {
            reference: attempt,
            expires_at,
            session: None,
            customer,
        })
    }

    pub(crate) fn purchase_binding(
        &self,
        org: &str,
        attempt: &str,
        subscription: &str,
    ) -> Result<PurchaseBinding> {
        let db = self.conn()?;
        Self::binding(&db, org, attempt, subscription)
    }

    fn binding(
        db: &Connection,
        org: &str,
        attempt: &str,
        subscription: &str,
    ) -> Result<PurchaseBinding> {
        let retired = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM retired_subscriptions WHERE subscription=?1)",
            [subscription],
            |row| row.get::<_, bool>(0),
        )?;
        if retired {
            return Ok(PurchaseBinding::Unrelated);
        }
        let account: Option<(Option<String>, Option<String>, bool)> = db.query_row(
            "SELECT customer,subscription,current_invoice IS NOT NULL FROM accounts WHERE org=?1",
            [org], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).optional()?;
        let Some((customer, current, paid_before)) = account else {
            return Ok(PurchaseBinding::Unrelated);
        };
        if let Some(current) = current {
            return Ok(if current == subscription {
                PurchaseBinding::Existing
            } else {
                PurchaseBinding::Unrelated
            });
        }
        let details: Option<(Option<String>, String, u32)> = db.query_row(
            "SELECT session,interval,quantity FROM checkout_attempts WHERE org=?1 AND attempt=?2",
            params![org, attempt], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        ).optional()?;
        let Some((session, interval, quantity)) = details else {
            return Ok(PurchaseBinding::Unrelated);
        };
        if !paid_before && customer.is_none() {
            return Ok(PurchaseBinding::First);
        }
        let (Some(session), Some(customer)) = (session, customer) else {
            return Ok(PurchaseBinding::Unrelated);
        };
        let interval = match interval.as_str() {
            "monthly" => Interval::Monthly,
            "annual" => Interval::Annual,
            _ => anyhow::bail!("unrecognized Checkout interval"),
        };
        Ok(PurchaseBinding::Replacement {
            session,
            customer,
            interval,
            quantity,
        })
    }

    pub fn save_checkout(&self, org: &str, attempt: &str, session: &str) -> Result<()> {
        ensure!(self.conn()?.execute("UPDATE checkout_attempts SET session=?3 WHERE org=?1 AND attempt=?2 AND (session IS NULL OR session=?3)", params![org,attempt,session])? == 1, "checkout attempt changed");
        Ok(())
    }

    // A completed Checkout with an incomplete_expired subscription never settled.
    pub(crate) fn retire_unpaid_checkout(
        &self,
        org: &str,
        attempt: &Attempt,
        customer: &str,
        subscription: &str,
        now: i64,
    ) -> Result<()> {
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            attempt
                .customer
                .as_deref()
                .is_none_or(|known| known == customer),
            "Checkout customer changed"
        );
        ensure!(tx.execute(
            "UPDATE accounts SET customer=?2
             WHERE org=?1 AND customer IS ?5 AND subscription IS NULL
             AND EXISTS(SELECT 1 FROM checkout_attempts WHERE org=?1 AND attempt=?3 AND session=?4)",
            params![org, customer, attempt.reference, attempt.session, attempt.customer],
        )? == 1, "Checkout state changed");
        tx.execute(
            "INSERT INTO retired_subscriptions (subscription,org,retired_at) VALUES (?1,?2,?3)",
            params![subscription, org, now],
        )?;
        tx.execute("DELETE FROM checkout_attempts WHERE org=?1", [org])?;
        tx.commit()?;
        Ok(())
    }

    pub fn clear_checkout(&self, org: &str, attempt: &str) -> Result<()> {
        self.conn()?.execute(
            "DELETE FROM checkout_attempts WHERE org=?1 AND attempt=?2",
            params![org, attempt],
        )?;
        Ok(())
    }

    pub(crate) fn quantity_attempt(
        &self,
        org: &str,
        subscription: &str,
        quantity: u32,
    ) -> Result<String> {
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM accounts WHERE org=?1 AND subscription=?2)",
                params![org, subscription],
                |row| row.get::<_, bool>(0),
            )?,
            "subscription changed"
        );
        let active: Option<(String, u32)> = tx
            .query_row(
                "SELECT attempt,quantity FROM quantity_attempts WHERE org=?1",
                [org],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((id, existing)) = active {
            ensure!(existing == quantity, "another quantity change is unsettled");
            return Ok(id);
        }
        let id = token()?;
        tx.execute(
            "INSERT INTO quantity_attempts (org,attempt,quantity) VALUES (?1,?2,?3)",
            params![org, id, quantity],
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn clear_quantity(&self, org: &str, attempt: &str) -> Result<()> {
        self.conn()?.execute(
            "DELETE FROM quantity_attempts WHERE org=?1 AND attempt=?2",
            params![org, attempt],
        )?;
        Ok(())
    }

    pub fn enqueue(&self, invoice: &str) -> Result<()> {
        ensure!(stripe_id(invoice, "in_"), "invalid invoice ID");
        self.conn()?.execute(
            "INSERT OR IGNORE INTO inbox (invoice) VALUES (?1)",
            [invoice],
        )?;
        Ok(())
    }

    pub fn pending(&self) -> Result<Vec<String>> {
        let db = self.conn()?;
        let mut stmt =
            db.prepare("SELECT invoice FROM inbox WHERE state='queued' ORDER BY rowid LIMIT 100")?;
        Ok(stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Advance only the scan position, never invoice state. A crash or a
    /// transient Stripe failure leaves the invoice eligible on the next pass.
    pub fn next_reconciliation_batch(&self) -> Result<Vec<String>> {
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (mut position, mut through): (i64, i64) = tx
            .query_row(
                "SELECT position,through FROM reconciliation_scan WHERE id=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .unwrap_or_default();
        let mut batch = Vec::new();
        for _ in 0..2 {
            if position >= through {
                // A busy stream of new invoices must not postpone retries indefinitely.
                position = 0;
                through = tx.query_row("SELECT coalesce(max(rowid),0) FROM inbox", [], |row| {
                    row.get(0)
                })?;
            }
            let mut select = tx.prepare(
                "SELECT rowid,invoice FROM inbox WHERE state='queued'
                 AND rowid>?1 AND rowid<=?2 ORDER BY rowid LIMIT 100",
            )?;
            let mut rows = select.query(params![position, through])?;
            while let Some(row) = rows.next()? {
                position = row.get(0)?;
                batch.push(row.get(1)?);
            }
            if batch.len() < 100 {
                position = through;
            }
            if !batch.is_empty() || through == 0 {
                break;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO reconciliation_scan(id,position,through) VALUES(1,?1,?2)",
            params![position, through],
        )?;
        tx.commit()?;
        Ok(batch)
    }

    pub fn ignore(&self, invoice: &str, reason: &str) -> Result<()> {
        self.conn()?.execute(
            "UPDATE inbox SET state='ignored', failure=?2 WHERE invoice=?1 AND state='queued'",
            params![invoice, reason],
        )?;
        Ok(())
    }

    fn lookup(db: &Connection, invoice: &str) -> Result<Option<Receipt>> {
        let payload: Option<String> = db
            .query_row(
                "SELECT receipt FROM receipts WHERE invoice=?1",
                [invoice],
                |r| r.get(0),
            )
            .optional()?;
        payload
            .map(|value| serde_json::from_str(&value).map_err(Into::into))
            .transpose()
    }

    pub fn record(
        &self,
        receipt: &Receipt,
        stripe: &Subscription,
        evidence: InvoiceEvidence<'_>,
    ) -> Result<()> {
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let binding = Self::binding(
            &tx,
            &receipt.organization,
            evidence.attempt,
            &stripe.subscription,
        )?;
        let ignore = |reason: &str| -> Result<()> {
            tx.execute(
                "UPDATE inbox SET state='ignored',failure=?2 WHERE invoice=?1 AND state='queued'",
                params![receipt.invoice_id, reason],
            )?;
            Ok(())
        };
        if binding == PurchaseBinding::Unrelated {
            ignore("unknown or retired purchase")?;
            tx.commit()?;
            return Ok(());
        }
        let (customer, existing): (Option<String>, Option<String>) = tx.query_row(
            "SELECT customer,current_invoice FROM accounts WHERE org=?1",
            [&receipt.organization],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        ensure!(
            customer.as_deref().is_none_or(|id| id == stripe.customer),
            "invoice refers to a different customer"
        );
        if let Some(prior) = Self::lookup(&tx, &receipt.invoice_id)? {
            ensure!(prior == *receipt, "paid invoice terms changed");
            return Ok(());
        }
        let prior = existing
            .as_deref()
            .map(|value| Self::lookup(&tx, value))
            .transpose()?
            .flatten();
        if let PurchaseBinding::Replacement {
            session, quantity, ..
        } = binding
            && (evidence.replacement_session != Some(&session)
                || !evidence.recurring
                || receipt.quantity != quantity
                || prior.as_ref().is_some_and(|prior| {
                    evidence.period_start < prior.expires_at || receipt.paid_at < prior.expires_at
                }))
        {
            ignore("replacement purchase does not match Checkout or overlaps a prior term")?;
            tx.commit()?;
            return Ok(());
        }
        let recurring = evidence.recurring;
        let advance = match prior.as_ref() {
            None => recurring,
            Some(prior) if recurring => paid_order(receipt) > paid_order(prior),
            Some(prior) => {
                receipt.paid_at >= prior.paid_at
                    && ((receipt.expires_at > prior.expires_at)
                        || (receipt.expires_at == prior.expires_at
                            && receipt.quantity > prior.quantity))
            }
        };
        if advance {
            tx.execute(
                "INSERT INTO receipts (invoice,org,receipt) VALUES (?1,?2,?3)",
                params![
                    receipt.invoice_id,
                    receipt.organization,
                    serde_json::to_string(receipt)?
                ],
            )?;
            tx.execute("UPDATE accounts SET customer=?2,subscription=?3,item=?4,current_invoice=?5 WHERE org=?1",
                params![receipt.organization,stripe.customer,stripe.subscription,stripe.item,receipt.invoice_id])?;
            tx.execute(
                "DELETE FROM quantity_attempts WHERE org=?1 AND quantity=?2",
                params![receipt.organization, receipt.quantity],
            )?;
        }
        if prior.is_some() || recurring {
            tx.execute(
                "UPDATE inbox SET state='processed' WHERE invoice=?1",
                [&receipt.invoice_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn receipt(&self, org: &str) -> Result<Option<Receipt>> {
        let db = self.conn()?;
        let id: Option<String> = db.query_row(
            "SELECT current_invoice FROM accounts WHERE org=?1",
            [org],
            |r| r.get(0),
        )?;
        id.as_deref()
            .map(|invoice| Self::lookup(&db, invoice))
            .transpose()
            .map(Option::flatten)
    }

    pub fn pending_fulfillment(&self, after: &str, limit: u32) -> Result<Vec<Receipt>> {
        ensure!(
            after.is_empty() || valid_id(after),
            "invalid organization cursor"
        );
        let db = self.conn()?;
        let mut query = db.prepare(
            "SELECT r.receipt FROM accounts a JOIN receipts r ON r.invoice=a.current_invoice
            WHERE a.org>?1 AND a.license_invoice IS NOT a.current_invoice
            ORDER BY a.org LIMIT ?2",
        )?;
        query
            .query_map(params![after, limit.clamp(1, 100)], |row| {
                row.get::<_, String>(0)
            })?
            .map(|row| Ok(serde_json::from_str(&row?)?))
            .collect()
    }

    pub fn import_fulfillment(
        &self,
        reply: &fulfillment::Reply,
        handoff: &[u8; 32],
        verifier: &LicenseVerifier,
    ) -> Result<FulfillmentStatus> {
        reply.verify(handoff)?;
        let terms = verifier.verify(&reply.signed_license)?;
        let receipt = &reply.receipt;
        let invoice = &receipt.invoice_id;
        ensure!(
            terms.organization_id == receipt.organization
                && terms.license_id == receipt.license_id
                && !terms.revoked
                && terms.expires_at == receipt.expires_at
                && terms.max_machines == receipt.quantity,
            "license does not match paid receipt"
        );
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            Self::lookup(&tx, invoice)?.as_ref() == Some(receipt),
            "unknown or mismatched paid receipt"
        );
        let prior: Option<String> = tx
            .query_row(
                "SELECT signed FROM fulfillment_replies WHERE invoice=?1",
                [invoice],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(prior) = &prior {
            ensure!(
                prior == &reply.signed_license,
                "invoice already acknowledged with a different license"
            );
        }
        let (current, old_invoice, old_revision, old_signed): (Option<String>, Option<String>, Option<i64>, Option<String>) =
            tx.query_row(
                "SELECT current_invoice,license_invoice,license_revision,signed_license FROM accounts WHERE org=?1",
                [&receipt.organization], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
        let current = current.as_ref() == Some(invoice);
        let revision = i64::try_from(terms.revision)?;
        if current && old_revision.is_none_or(|old| old < revision) {
            tx.execute(
                "UPDATE accounts SET license_revision=?2,license_invoice=?3,signed_license=?4 WHERE org=?1",
                params![receipt.organization, revision, invoice, reply.signed_license],
            )?;
        } else if current && old_invoice.as_ref() != Some(invoice) {
            anyhow::bail!("current paid invoice needs a newer license revision");
        } else if current && old_revision == Some(revision) {
            ensure!(
                old_signed.as_ref() == Some(&reply.signed_license),
                "conflicting license revision"
            );
        }
        tx.execute(
            "INSERT INTO fulfillment_replies (invoice,signed) VALUES (?1,?2) ON CONFLICT DO NOTHING",
            params![invoice, reply.signed_license],
        )?;
        tx.commit()?;
        Ok(FulfillmentStatus {
            invoice_id: invoice.clone(),
            published: current,
            duplicate: prior.is_some(),
        })
    }

    pub fn import(&self, org: &str, signed: &str, verifier: &LicenseVerifier) -> Result<()> {
        let terms = verifier.verify(signed)?;
        let mut db = self.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (invoice, old_revision, old_signed): (String, Option<i64>, Option<String>) = tx
            .query_row(
                "SELECT current_invoice,license_revision,signed_license FROM accounts WHERE org=?1",
                [org],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
        let receipt = Self::lookup(&tx, &invoice)?.context("no paid entitlement")?;
        ensure!(
            terms.organization_id == org
                && terms.license_id == receipt.license_id
                && !terms.revoked
                && terms.expires_at == receipt.expires_at
                && terms.max_machines == receipt.quantity,
            "license does not match current paid terms"
        );
        if old_signed.as_deref() == Some(signed) {
            return Ok(());
        }
        let revision = i64::try_from(terms.revision)?;
        ensure!(
            old_revision.is_none_or(|previous| revision > previous),
            "license revision must advance"
        );
        tx.execute("UPDATE accounts SET license_revision=?2,license_invoice=?3,signed_license=?4 WHERE org=?1",
            params![org,revision,invoice,signed])?;
        tx.commit()?;
        Ok(())
    }

    pub fn license(&self, org: &str) -> Result<Option<String>> {
        Ok(self.conn()?.query_row(
            "SELECT signed_license FROM accounts WHERE org=?1",
            [org],
            |r| r.get(0),
        )?)
    }

    pub fn sale(&self, email: &str, message: &str, now: i64) -> Result<()> {
        self.conn()?.execute(
            "INSERT INTO sales (created_at,email,message) VALUES (?1,?2,?3)",
            params![now, email, message],
        )?;
        Ok(())
    }

    pub fn sales(&self, after: i64) -> Result<Vec<serde_json::Value>> {
        let db = self.conn()?;
        let mut stmt = db.prepare(
            "SELECT id,created_at,email,message FROM sales WHERE id>?1 ORDER BY id LIMIT 100",
        )?;
        let rows = stmt.query_map([after], |row| {
            let id: i64 = row.get(0)?;
            let at: i64 = row.get(1)?;
            let email: String = row.get(2)?;
            let message: String = row.get(3)?;
            Ok(serde_json::json!({"id":id,"created_at":at,"email":email,"message":message}))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unresolved_invoices_cannot_starve_new_payments_or_lose_retries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("billing.sqlite");
        let db = Db::open(&path)?;
        for index in 0..100 {
            db.enqueue(&format!("in_awaiting_{index}"))?;
        }
        db.enqueue("in_paid")?;
        let stalled = db.next_reconciliation_batch()?;
        assert_eq!(stalled.len(), 100);
        // Simulate a worker exiting before Stripe replies to any of the requests.
        drop(db);
        let db = Db::open(&path)?;
        db.enqueue("in_paid")?;
        db.enqueue("in_later")?;
        assert_eq!(db.next_reconciliation_batch()?, ["in_paid"]);
        db.ignore("in_paid", "fixture settled")?;
        assert_eq!(db.next_reconciliation_batch()?, stalled);
        assert_eq!(db.next_reconciliation_batch()?, ["in_later"]);
        db.ignore("in_later", "fixture settled")?;
        assert_eq!(db.next_reconciliation_batch()?, stalled);
        // If a different worker settles the tail, the next scan wraps immediately.
        assert_eq!(db.next_reconciliation_batch()?, stalled);
        Ok(())
    }

    #[test]
    fn retirement_rechecks_the_latest_paid_term_and_exact_end_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("billing.sqlite")).unwrap();
        let org = "org";
        db.create_account(org).unwrap();
        let attempt = db.checkout_attempt(org, Interval::Monthly, 2, 10).unwrap();
        let stripe = Subscription {
            customer: "cus_term".into(),
            subscription: "sub_term".into(),
            item: "si_term".into(),
        };
        let first = Receipt {
            invoice_id: "in_first".into(),
            organization: org.into(),
            license_id: "license_org".into(),
            paid_at: 10,
            expires_at: 100,
            quantity: 2,
        };
        let record = |receipt: &Receipt, period_start| {
            db.record(
                receipt,
                &stripe,
                InvoiceEvidence {
                    attempt: &attempt.reference,
                    period_start,
                    recurring: true,
                    replacement_session: None,
                },
            )
            .unwrap()
        };
        record(&first, 10);
        assert!(
            db.reserve_checkout(org, Interval::Monthly, 2, 99, Some(&stripe))
                .is_err()
        );
        let renewal = Receipt {
            invoice_id: "in_racing_renewal".into(),
            paid_at: 98,
            expires_at: 200,
            ..first
        };
        record(&renewal, 100);
        assert!(
            db.reserve_checkout(org, Interval::Monthly, 2, 100, Some(&stripe))
                .is_err()
        );
        let replacement = db
            .reserve_checkout(org, Interval::Monthly, 2, 200, Some(&stripe))
            .unwrap();
        assert_eq!(replacement.customer.as_deref(), Some("cus_term"));
        assert_ne!(replacement.reference, attempt.reference);
        assert_eq!(db.receipt(org).unwrap(), Some(renewal));
    }

    #[test]
    fn paid_plan_change_advances_expiration_without_changing_quantity() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("billing.sqlite")).unwrap();
        let org = "org";
        db.create_account(org).unwrap();
        let attempt = db.checkout_attempt(org, Interval::Monthly, 2, 10).unwrap();
        let stripe = Subscription {
            customer: "cus_plan".into(),
            subscription: "sub_plan".into(),
            item: "si_plan".into(),
        };
        let monthly = Receipt {
            invoice_id: "in_monthly".into(),
            organization: org.into(),
            license_id: "license_org".into(),
            paid_at: 10,
            expires_at: 100,
            quantity: 2,
        };
        db.record(
            &monthly,
            &stripe,
            InvoiceEvidence {
                attempt: &attempt.reference,
                period_start: 10,
                recurring: true,
                replacement_session: None,
            },
        )
        .unwrap();
        let annual = Receipt {
            invoice_id: "in_annual_change".into(),
            paid_at: 110,
            expires_at: 500,
            ..monthly.clone()
        };
        db.record(
            &annual,
            &stripe,
            InvoiceEvidence {
                attempt: &attempt.reference,
                period_start: 100,
                recurring: false,
                replacement_session: None,
            },
        )
        .unwrap();
        assert_eq!(db.receipt(org).unwrap(), Some(annual));
    }
}
