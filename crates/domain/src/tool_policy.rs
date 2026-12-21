//! Validated policy for requests that the provider could not authorize itself.
use serde::{Deserialize, Deserializer, Serialize, de};

const MAX_APPROVALS: usize = 128;
const MAX_NAME_BYTES: usize = 256;
const MAX_MESSAGE_BYTES: usize = 2048;
const DEFAULT_DENY_MESSAGE: &str =
    "This request was refused automatically. Continue without this tool or question.";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum ToolRef {
    Tool {
        #[serde(deserialize_with = "deserialize_name")]
        name: String,
    },
    Mcp {
        #[serde(deserialize_with = "deserialize_name")]
        server: String,
        #[serde(deserialize_with = "deserialize_name")]
        tool: String,
    },
}

impl ToolRef {
    fn is_valid(&self) -> bool {
        match self {
            Self::Tool { name } => valid_name(name),
            Self::Mcp { server, tool } => valid_name(server) && valid_name(tool),
        }
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name.trim() == name
        && !name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '*' | '?' | '[' | ']'))
}

fn deserialize_name<'de, D: Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let name = String::deserialize(input)?;
    if !valid_name(&name) {
        return Err(de::Error::custom("invalid tool identity"));
    }
    Ok(name)
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Unmatched {
    #[default]
    Ask,
    Deny,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolPolicy {
    #[serde(deserialize_with = "deserialize_approvals")]
    preapproved: Vec<ToolRef>,
    #[serde(default)]
    unmatched: Unmatched,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_message"
    )]
    deny_message: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision<'a> {
    Ask,
    Allow,
    Deny { message: &'a str },
}

impl ToolPolicy {
    pub fn decide(&self, identity: Option<&ToolRef>) -> Decision<'_> {
        if let Some(identity) = identity
            && identity.is_valid()
            && self.preapproved.contains(identity)
        {
            return Decision::Allow;
        }
        match self.unmatched {
            Unmatched::Ask => Decision::Ask,
            Unmatched::Deny => Decision::Deny {
                message: self
                    .deny_message
                    .as_deref()
                    .map(str::trim)
                    .filter(|message| !message.is_empty())
                    .unwrap_or(DEFAULT_DENY_MESSAGE),
            },
        }
    }
}

pub fn inherit_tool_policy(
    own: Option<ToolPolicy>,
    parent: Option<&ToolPolicy>,
) -> Option<ToolPolicy> {
    let Some(parent) = parent.filter(|p| p.unmatched == Unmatched::Deny) else {
        return own;
    };
    let mut own = own.unwrap_or(ToolPolicy {
        preapproved: Vec::new(),
        unmatched: Unmatched::Deny,
        deny_message: None,
    });
    own.unmatched = Unmatched::Deny;
    if own.deny_message.is_none() {
        own.deny_message.clone_from(&parent.deny_message);
    }
    Some(own)
}

fn deserialize_approvals<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<ToolRef>, D::Error> {
    struct Approvals;

    impl<'de> de::Visitor<'de> for Approvals {
        type Value = Vec<ToolRef>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("at most 128 distinct exact tool references")
        }

        fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut refs = Vec::new();
            while let Some(reference) = seq.next_element()? {
                if refs.len() >= MAX_APPROVALS || refs.contains(&reference) {
                    return Err(de::Error::custom("too many or duplicate tool references"));
                }
                refs.push(reference);
            }
            Ok(refs)
        }
    }

    input.deserialize_seq(Approvals)
}

fn deserialize_message<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    let message = String::deserialize(input)?;
    if message.len() > MAX_MESSAGE_BYTES
        || message
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
        return Err(de::Error::custom("invalid tool policy refusal message"));
    }
    Ok(Some(message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn policy(value: Value) -> ToolPolicy {
        serde_json::from_value(value).unwrap()
    }

    fn tool(name: &str) -> ToolRef {
        ToolRef::Tool { name: name.into() }
    }

    fn mcp(server: &str, tool: &str) -> ToolRef {
        ToolRef::Mcp {
            server: server.into(),
            tool: tool.into(),
        }
    }

    #[test]
    fn matches_authoritative_identity_without_inference() {
        let rules = policy(json!({"preapproved":[
            {"kind":"tool","name":"Read"},
            {"kind":"mcp","server":"first","tool":"Find"}
        ],"unmatched":"deny","denyMessage":" Refused "}));
        assert_eq!(rules.decide(Some(&tool("Read"))), Decision::Allow);
        assert_eq!(rules.decide(Some(&mcp("first", "Find"))), Decision::Allow);
        for identity in [
            mcp("first", "Read"),
            mcp("second", "Find"),
            tool("read"),
            tool("Find"),
            tool("*"),
        ] {
            assert_eq!(
                rules.decide(Some(&identity)),
                Decision::Deny { message: "Refused" }
            );
        }
        assert_eq!(rules.decide(None), Decision::Deny { message: "Refused" });
        assert_eq!(
            policy(json!({"preapproved":[]})).decide(None),
            Decision::Ask
        );
        assert!(matches!(
            policy(json!({"preapproved":[],"unmatched":"deny","denyMessage":"  "})).decide(None),
            Decision::Deny {message} if !message.is_empty()
        ));
    }

    #[test]
    fn child_inherits_denial_but_never_parent_approvals() {
        let parent = policy(json!({"preapproved":[{"kind":"tool","name":"Parent"}],
            "unmatched":"deny","denyMessage":"Parent refusal"}));
        let own = policy(json!({"preapproved":[{"kind":"tool","name":"Child"}],
            "unmatched":"ask","denyMessage":"Child refusal"}));
        let child = inherit_tool_policy(Some(own), Some(&parent)).unwrap();
        assert_eq!(child.decide(Some(&tool("Child"))), Decision::Allow);
        assert_eq!(
            child.decide(Some(&tool("Parent"))),
            Decision::Deny {
                message: "Child refusal"
            }
        );
        let child = inherit_tool_policy(None, Some(&parent)).unwrap();
        assert_eq!(
            child.decide(None),
            Decision::Deny {
                message: "Parent refusal"
            }
        );
        assert_eq!(
            child.decide(Some(&tool("Parent"))),
            Decision::Deny {
                message: "Parent refusal"
            }
        );
        assert!(inherit_tool_policy(None, None).is_none());
    }

    #[test]
    fn rejects_invalid_scope_and_round_trips_legacy_mcp_policy() {
        for value in [
            json!({}),
            json!({"preapproved":[],"unexpected":true}),
            json!({"preapproved":[],"unmatched":"allow"}),
            json!({"preapproved":[],"denyMessage":null}),
            json!({"preapproved":[],"denyMessage":"\u{1b}"}),
            json!({"preapproved":[{"kind":"mcp","server":"server","tool":""}]}),
            json!({"preapproved":[{"kind":"tool","name":"Bash*"}]}),
            json!({"preapproved":[{"kind":"tool","name":" Read"}]}),
            json!({"preapproved":[{"kind":"tool","name":"Read","server":"other"}]}),
            json!({"preapproved":[{"kind":"tool","name":"Read"},{"kind":"tool","name":"Read"}]}),
            json!({"preapproved": (0..=MAX_APPROVALS).map(|i| json!({"kind":"tool","name":i.to_string()})).collect::<Vec<_>>() }),
        ] {
            assert!(serde_json::from_value::<ToolPolicy>(value).is_err());
        }
        let legacy = policy(json!({"preapproved":[{"kind":"mcp","server":"repo","tool":"read"}]}));
        let round_trip: ToolPolicy =
            serde_json::from_str(&serde_json::to_string(&legacy).unwrap()).unwrap();
        assert_eq!(round_trip, legacy);
        assert_eq!(legacy.decide(Some(&mcp("repo", "read"))), Decision::Allow);
        assert_eq!(legacy.decide(Some(&tool("read"))), Decision::Ask);
    }
}
