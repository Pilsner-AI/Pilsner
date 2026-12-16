use crate::Db;
use anyhow::Result;
use rusqlite::{TransactionBehavior, params};
use serde::{Deserialize, Serialize};

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS contact_inquiries (
        id INTEGER PRIMARY KEY,
        request_id TEXT NOT NULL UNIQUE,
        created_at INTEGER NOT NULL,
        name TEXT NOT NULL,
        email TEXT NOT NULL,
        topic TEXT NOT NULL,
        message TEXT NOT NULL
    ) STRICT;";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Submission {
    request_id: String,
    name: String,
    email: String,
    topic: String,
    message: String,
    website: String,
}

pub(crate) struct Inquiry {
    request_id: String,
    name: String,
    email: String,
    topic: String,
    message: String,
}

#[derive(Serialize)]
pub struct ContactRecord {
    id: i64,
    request_id: String,
    created_at: i64,
    name: String,
    email: String,
    topic: String,
    message: String,
}

impl Submission {
    pub(crate) fn validate(self) -> Option<Inquiry> {
        let name = self.name.trim();
        let email = self.email.trim();
        let message = self.message.trim();
        if !self.website.is_empty()
            || !uuid_v4(&self.request_id)
            || !(1..=100).contains(&name.chars().count())
            || name.chars().any(char::is_control)
            || !valid_email(email)
            || !matches!(
                self.topic.as_str(),
                "general" | "support" | "sales" | "security" | "legal" | "feedback"
            )
            || !(10..=3000).contains(&message.chars().count())
            || message
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
        {
            return None;
        }
        Some(Inquiry {
            request_id: self.request_id.to_ascii_lowercase(),
            name: name.to_owned(),
            email: email.to_owned(),
            topic: self.topic,
            message: message.to_owned(),
        })
    }
}

fn uuid_v4(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes[14] == b'4'
        && matches!(bytes[19].to_ascii_lowercase(), b'8' | b'9' | b'a' | b'b')
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn valid_email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    value.len() <= 254
        && local.len() <= 64
        && local.split('.').all(|atom| {
            !atom.is_empty()
                && atom
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~".contains(&ch))
        })
        && domain.contains('.')
        && domain.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
        })
}

impl Db {
    pub(crate) fn record_contact(&self, inquiry: Inquiry, now: i64) -> Result<bool> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let fields = params![
            inquiry.request_id,
            inquiry.name,
            inquiry.email,
            inquiry.topic,
            inquiry.message
        ];
        let inserted = tx.execute(
            "INSERT INTO contact_inquiries (request_id,name,email,topic,message,created_at)
             VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(request_id) DO NOTHING",
            params![
                inquiry.request_id,
                inquiry.name,
                inquiry.email,
                inquiry.topic,
                inquiry.message,
                now
            ],
        )?;
        let matches: bool = inserted == 1
            || tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM contact_inquiries WHERE request_id=?1
                   AND name=?2 AND email=?3 AND topic=?4 AND message=?5)",
                fields,
                |row| row.get(0),
            )?;
        tx.commit()?;
        Ok(matches)
    }

    /// Read the next 100 private inquiries in ID order for the local operator.
    pub fn contacts(&self, after: i64) -> Result<Vec<ContactRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id,request_id,created_at,name,email,topic,message FROM contact_inquiries
             WHERE id>?1 ORDER BY id LIMIT 100",
        )?;
        let rows = stmt.query_map([after], |row| {
            Ok(ContactRecord {
                id: row.get(0)?,
                request_id: row.get(1)?,
                created_at: row.get(2)?,
                name: row.get(3)?,
                email: row.get(4)?,
                topic: row.get(5)?,
                message: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
