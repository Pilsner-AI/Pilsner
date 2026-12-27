use super::valid_slug;
use crate::replies::Service;
use serde::{Deserialize, Deserializer, Serialize, de};
use std::collections::{BTreeMap, BTreeSet};

pub type Grants = BTreeMap<Provider, Grant>;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Slack,
    Discord,
}

impl Provider {
    pub(crate) fn service(self) -> Service {
        match self {
            Self::Slack => Service::Slack,
            Self::Discord => Service::Discord,
        }
    }

    pub(crate) fn channel_id(self, channel: &str) -> bool {
        match self {
            Self::Slack => {
                (2..=32).contains(&channel.len())
                    && matches!(channel.as_bytes()[0], b'C' | b'G' | b'D')
                    && channel
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            }
            Self::Discord => snowflake(channel),
        }
    }

    pub(crate) fn content_limit(self) -> usize {
        match self {
            Self::Slack => 4_000,
            Self::Discord => 2_000,
        }
    }
}

pub(crate) fn snowflake(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 20
        && id.bytes().all(|b| b.is_ascii_digit())
        && id
            .parse::<u64>()
            .is_ok_and(|value| value > 0 && !id.starts_with('0'))
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Read,
    Post,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub connection: String,
    pub actions: Vec<Action>,
    #[serde(deserialize_with = "channel_ids")]
    pub channels: Vec<String>,
}

pub(super) fn validate(grants: &mut Grants) -> Result<(), String> {
    for (provider, grant) in grants {
        let field = format!("run.tools.{}", provider.service().as_str());
        if !valid_slug(&grant.connection) {
            return Err(format!("{field}.connection must be an integration slug"));
        }
        if !(1..=2).contains(&grant.actions.len())
            || grant.actions.iter().collect::<BTreeSet<_>>().len() != grant.actions.len()
        {
            return Err(format!(
                "{field}.actions must list read, post, or both once"
            ));
        }
        if !(1..=50).contains(&grant.channels.len())
            || !grant.channels.iter().all(|id| provider.channel_id(id))
            || grant.channels.iter().collect::<BTreeSet<_>>().len() != grant.channels.len()
        {
            return Err(format!(
                "{field}.channels must list 1 to 50 distinct channel IDs as strings"
            ));
        }
        // The session contract is independent of order in authored YAML.
        grant.actions.sort_unstable();
        grant.channels.sort_unstable();
    }
    Ok(())
}

fn channel_ids<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<String>, D::Error> {
    struct ChannelId(String);
    impl<'de> Deserialize<'de> for ChannelId {
        fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
            struct StringOnly;
            impl de::Visitor<'_> for StringOnly {
                type Value = ChannelId;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a channel ID as a string")
                }
                fn visit_str<E: de::Error>(self, value: &str) -> Result<ChannelId, E> {
                    Ok(ChannelId(value.into()))
                }
            }
            de.deserialize_any(StringOnly)
        }
    }
    Vec::<ChannelId>::deserialize(de).map(|ids| ids.into_iter().map(|id| id.0).collect())
}
