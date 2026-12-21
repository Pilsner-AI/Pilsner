//! Pinned provider snapshot encoding and connection-scoped negotiation.

use crate::{Entry, Mode, ProviderSnapshot};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{borrow::Cow, collections::HashMap};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub compact: bool,
    pub references: bool,
    pub custom_mode_icons: bool,
}

impl Capabilities {
    /// Interpret the negotiated client capability object from the connection.
    pub fn from_client(caps: &Value) -> Self {
        Self {
            compact: caps["compact_provider_snapshots"] == true,
            references: caps["provider_snapshot_references"] == true,
            custom_mode_icons: caps["custom_mode_icons"] == true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Global,
    Workspace,
}

pub enum Delivery<'a> {
    Get(&'a Value),
    Update { subscription_id: Option<&'a str> },
}

/// Only downgrade icons unknown to clients without custom mode icon support.
pub fn modes_for_client(modes: &[Mode], custom_mode_icons: bool) -> Cow<'_, [Mode]> {
    let unknown_icon = |mode: &Mode| {
        mode.icon.as_deref().is_some_and(|icon| {
            !matches!(
                icon,
                "ShieldCheck" | "ShieldAlert" | "ShieldOff" | "ShieldQuestionMark"
            )
        })
    };
    if custom_mode_icons || !modes.iter().any(unknown_icon) {
        return Cow::Borrowed(modes);
    }
    let mut modes = modes.to_vec();
    for mode in &mut modes {
        if unknown_icon(mode) {
            mode.icon = Some("ShieldCheck".into());
        }
    }
    Cow::Owned(modes)
}

fn entry_for_client(entry: &Entry, caps: Capabilities) -> serde_json::Result<Value> {
    let mut value = serde_json::to_value(entry)?;
    if let Cow::Owned(modes) = modes_for_client(&entry.modes, caps.custom_mode_icons) {
        value["modes"] = serde_json::to_value(modes)?;
    }
    Ok(value)
}

/// Encode only the snapshot entries the recipient is entitled to see.
/// The caller wraps the payload in the corresponding get response or update.
pub fn payload(
    snapshot: &ProviderSnapshot,
    caps: Capabilities,
    scope: Scope,
    delivery: Delivery<'_>,
) -> serde_json::Result<Value> {
    let mut envelope = json!({"generatedAt":snapshot.generated_at});
    if scope == Scope::Workspace {
        envelope["cwd"] = serde_json::to_value(&snapshot.cwd)?;
    }
    let request = match delivery {
        Delivery::Get(request) => {
            envelope["requestId"] = json!(snapshot.request_id);
            Some(request)
        }
        Delivery::Update { subscription_id } => {
            if let Some(id) = subscription_id {
                envelope["subscriptionId"] = json!(id);
            }
            None
        }
    };
    if !caps.compact {
        envelope["entries"] = snapshot
            .entries
            .iter()
            .map(|entry| entry_for_client(entry, caps))
            .collect::<serde_json::Result<Vec<_>>>()?
            .into();
        return Ok(envelope);
    }
    let hash = snapshot_hash(&snapshot.entries, caps)?;
    envelope["entries"] = json!([]);
    envelope["snapshotHash"] = json!(hash);
    if caps.references {
        envelope["fetchedAt"] = Value::Object(
            snapshot
                .entries
                .iter()
                .filter_map(|entry| {
                    Some((entry.provider.clone(), json!(entry.fetched_at.as_ref()?)))
                })
                .collect(),
        );
    }
    if request.is_some_and(|request| {
        request["ifNoneMatch"].as_str() == Some(&hash)
            || request["knownHashes"]
                .as_array()
                .is_some_and(|known| known.iter().any(|item| item.as_str() == Some(&hash)))
    }) {
        envelope["notModified"] = json!(true);
    } else if request.is_some() || !caps.references {
        envelope["compactSnapshot"] = compact_entries(&snapshot.entries, caps)?;
    }
    Ok(envelope)
}

/// Identify the ordered visible catalog body. Workspace paths, request IDs, and
/// generation timestamps do not affect the hash.
pub fn snapshot_hash(entries: &[Entry], caps: Capabilities) -> serde_json::Result<String> {
    let records: Vec<_> = entries
        .iter()
        .map(|entry| {
            let mut content = entry.clone();
            content.fetched_at = None;
            let hash = hash_json(&("paseo.provider-result/1", &content))?;
            Ok((
                &entry.provider,
                hash,
                if caps.references {
                    None
                } else {
                    entry.fetched_at.as_deref()
                },
            ))
        })
        .collect::<serde_json::Result<_>>()?;
    hash_json(&(
        "paseo.providers-snapshot/1",
        if caps.references {
            "references"
        } else {
            "embedded"
        },
        if caps.custom_mode_icons {
            "icons"
        } else {
            "legacy-icons"
        },
        records,
    ))
}

fn compact_entries(entries: &[Entry], caps: Capabilities) -> serde_json::Result<Value> {
    let mut views = Vec::with_capacity(entries.len());
    let mut sets = Vec::new();
    let mut indexes = HashMap::new();
    for entry in entries {
        let mut view = entry_for_client(entry, caps)?;
        let fields = view.as_object_mut().expect("serialized entry object");
        if caps.references {
            fields.remove("fetchedAt");
        }
        if let Some(models) = fields.get_mut("models").and_then(Value::as_array_mut) {
            for model in models {
                let fields = model.as_object_mut().expect("serialized model object");
                fields.remove("provider");
                if let Some(options) = fields.remove("thinkingOptions") {
                    let mut set = json!({"options":options});
                    if let Some(default) = fields.remove("defaultThinkingOptionId") {
                        set["defaultOptionId"] = default;
                    }
                    let index = *indexes
                        .entry(serde_json::to_string(&set)?)
                        .or_insert_with(|| {
                            let n = sets.len();
                            sets.push(set);
                            n
                        });
                    fields.insert("thinkingSet".into(), json!(index));
                }
            }
        }
        views.push(view);
    }
    Ok(json!({"entries":views,"thinkingSets":sets}))
}

fn hash_json(input: &impl serde::Serialize) -> serde_json::Result<String> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let digest = Sha256::digest(serde_json::to_vec(input)?);
    let mut encoded = String::with_capacity(43);
    for chunk in digest.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        let mut push = |index: u8| encoded.push(char::from(ALPHABET[usize::from(index)]));
        push(a >> 2);
        push(((a & 3) << 4) | (b >> 4));
        if chunk.len() > 1 {
            push(((b & 15) << 2) | (c >> 6));
        }
        if chunk.len() > 2 {
            push(c & 63);
        }
    }
    Ok(encoded)
}
