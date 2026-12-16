//! Format shared by local Hub deployment discovery and server-side validation.
//! References are bundle names, never local paths to be opened by the server.
use serde::{
    Deserialize, Deserializer,
    de::{Error, MapAccess, SeqAccess, Visitor, value::MapAccessDeserializer},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

pub const MAX_PARTIALS: usize = 100;
pub const MAX_PROMPT_BYTES: usize = 64 * 1024;
const MAX_BLOCKS: usize = 1024;
const TOO_LONG: &str = "A resolved prompt cannot exceed 64 KiB.";

pub fn valid_partial_path(relative: &str) -> bool {
    relative.len() <= 512
        && relative.strip_prefix("partials/").is_some_and(|rest| {
            rest.split('/').all(|part| {
                !part.is_empty()
                    && part.len() <= 255
                    && !part.starts_with('.')
                    && !part.ends_with('.')
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                    && !device_name(part)
            })
        })
}

// Keep names portable: a bundle created on Unix can also be deployed on Windows.
fn device_name(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    matches!(stem.as_str(), "AUX" | "NUL" | "CON" | "PRN")
        || matches!(
            stem.as_bytes(),
            [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
        )
}

#[derive(Debug, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Block {
    Text { text: String },
    Include { include: String },
}

#[derive(Debug)]
pub struct Prompt(Vec<Block>);

impl<'de> Deserialize<'de> for Prompt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Decode;
        impl<'de> Visitor<'de> for Decode {
            type Value = Prompt;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string or an ordered list of text and include blocks")
            }

            fn visit_str<E: Error>(self, value: &str) -> Result<Self::Value, E> {
                if value.len() > MAX_PROMPT_BYTES {
                    return Err(E::custom(TOO_LONG));
                }
                Ok(Prompt(vec![Block::Text {
                    text: value.to_owned(),
                }]))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut blocks = Vec::new();
                let mut text_bytes = 0;
                while let Some(block) = seq.next_element::<Block>()? {
                    if blocks.len() == MAX_BLOCKS {
                        return Err(A::Error::custom("Too many prompt blocks."));
                    }
                    match &block {
                        Block::Include { include } if !valid_partial_path(include) => {
                            return Err(A::Error::custom("Invalid prompt partial path."));
                        }
                        Block::Text { text } => {
                            text_bytes += text.len();
                            if text_bytes + blocks.len() > MAX_PROMPT_BYTES {
                                return Err(A::Error::custom(TOO_LONG));
                            }
                        }
                        _ => {}
                    }
                    blocks.push(block);
                }
                if blocks.is_empty() {
                    return Err(A::Error::custom("Provide at least one prompt block."));
                }
                Ok(Prompt(blocks))
            }
        }
        deserializer.deserialize_any(Decode)
    }
}

impl Prompt {
    pub fn resolve(
        &self,
        partials: &BTreeMap<String, &str>,
        used: &mut BTreeSet<String>,
    ) -> Result<String, &'static str> {
        let mut prompt = String::new();
        for (index, block) in self.0.iter().enumerate() {
            let value = match block {
                Block::Text { text } => text.as_str(),
                Block::Include { include } => {
                    let value = partials
                        .get(include)
                        .ok_or("A referenced prompt partial is missing.")?;
                    used.insert(include.clone());
                    *value
                }
            };
            if prompt.len() + usize::from(index != 0) + value.len() > MAX_PROMPT_BYTES {
                return Err(TOO_LONG);
            }
            if index != 0 {
                prompt.push('\n');
            }
            prompt.push_str(value);
        }
        Ok(prompt)
    }
}

/// Inspect only the prompt fields. Hub owns validation of the remaining workflow.
pub fn includes(yaml: &str) -> Result<Vec<String>, &'static str> {
    #[derive(Deserialize)]
    struct Workflow {
        #[serde(default)]
        steps: Vec<Step>,
    }
    #[derive(Deserialize)]
    struct Step {
        prompt: Prompt,
    }
    // serde_yaml otherwise treats an empty document like a defaulted struct.
    struct Document;
    impl<'de> Visitor<'de> for Document {
        type Value = Workflow;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a workflow mapping")
        }

        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            Workflow::deserialize(MapAccessDeserializer::new(map))
        }
    }
    let workflow = serde_yaml::Deserializer::from_str(yaml)
        .deserialize_any(Document)
        .map_err(|_| "Invalid workflow prompts.")?;
    let mut paths = BTreeSet::new();
    for step in workflow.steps {
        for block in step.prompt.0 {
            if let Block::Include { include } = block {
                paths.insert(include);
                if paths.len() > MAX_PARTIALS {
                    return Err("Too many referenced prompt partials.");
                }
            }
        }
    }
    Ok(paths.into_iter().collect())
}
