use crate::{LaunchRequest, Provider, ProviderError};
use serde_json::{Value, json};
use std::collections::HashSet;

const MAX_BYTES: usize = 64 * 1024;
const MAX_DEPTH: usize = 32;
const MAX_NODES: usize = 8192;

pub(crate) fn prepare(request: &mut LaunchRequest) -> Result<(), ProviderError> {
    let Some(schema) = request.output_schema.as_mut() else {
        return Ok(());
    };
    if request.provider != Provider::Codex {
        return Err(ProviderError::Unsupported("native output schemas"));
    }
    check_size(schema)?;
    if !object_schema(schema) {
        return Err(invalid("requires a root object schema"));
    }
    normalize(schema)?;
    check_size(schema)
}

fn invalid(reason: &str) -> ProviderError {
    ProviderError::Protocol(format!("Codex output schema {reason}"))
}

fn check_size(value: &Value) -> Result<(), ProviderError> {
    // Check depths and lower bounds before asking serde to encode the JSON.
    let (mut nodes, mut text) = (0usize, 0usize);
    let mut stack = vec![(value, 0)];
    while let Some((value, depth)) = stack.pop() {
        nodes += 1;
        if depth > MAX_DEPTH || nodes > MAX_NODES {
            return Err(invalid("exceeds its complexity limit"));
        }
        match value {
            Value::Object(fields) => {
                if nodes + stack.len() + fields.len() > MAX_NODES {
                    return Err(invalid("exceeds its complexity limit"));
                }
                for (name, value) in fields {
                    text = text.saturating_add(name.len());
                    stack.push((value, depth + 1));
                }
            }
            Value::Array(items) => {
                if nodes + stack.len() + items.len() > MAX_NODES {
                    return Err(invalid("exceeds its complexity limit"));
                }
                stack.extend(items.iter().map(|value| (value, depth + 1)));
            }
            Value::String(value) => text = text.saturating_add(value.len()),
            _ => {}
        }
        if text > MAX_BYTES {
            return Err(invalid("exceeds its byte limit"));
        }
    }
    if serde_json::to_vec(value)
        .map_err(|_| invalid("could not be serialized"))?
        .len()
        > MAX_BYTES
    {
        return Err(invalid("exceeds its byte limit"));
    }
    Ok(())
}

fn object_schema(schema: &Value) -> bool {
    schema.is_object()
        && (schema["properties"].is_object()
            || schema["type"] == "object"
            || schema["type"]
                .as_array()
                .is_some_and(|types| types.iter().any(|kind| kind == "object")))
}

fn normalize(schema: &mut Value) -> Result<(), ProviderError> {
    let needs_properties = object_schema(schema);
    let Some(fields) = schema.as_object_mut() else {
        return if schema.is_boolean() {
            Ok(())
        } else {
            Err(invalid("contains a malformed subschema"))
        };
    };
    if let Some(kind) = fields.get("type") {
        let known = |kind: &Value| {
            matches!(
                kind.as_str(),
                Some("null" | "boolean" | "object" | "array" | "number" | "string" | "integer")
            )
        };
        if !known(kind)
            && !kind
                .as_array()
                .is_some_and(|kinds| !kinds.is_empty() && kinds.iter().all(known))
        {
            return Err(invalid("contains a malformed type"));
        }
    }
    for key in ["$ref", "$dynamicRef", "$recursiveRef"] {
        if fields.get(key).is_some_and(|value| {
            value
                .as_str()
                .is_none_or(|reference| !reference.starts_with('#'))
        }) {
            return Err(invalid("contains a nonlocal or malformed reference"));
        }
    }
    for key in [
        "properties",
        "patternProperties",
        "$defs",
        "definitions",
        "dependentSchemas",
    ] {
        if let Some(children) = fields.get_mut(key) {
            let map = children
                .as_object_mut()
                .ok_or_else(|| invalid("contains a malformed schema map"))?;
            for child in map.values_mut() {
                normalize(child)?;
            }
        }
    }
    for key in [
        "items",
        "prefixItems",
        "additionalItems",
        "contains",
        "additionalProperties",
        "unevaluatedProperties",
        "unevaluatedItems",
        "propertyNames",
        "allOf",
        "anyOf",
        "oneOf",
        "not",
        "if",
        "then",
        "else",
    ] {
        if let Some(child) = fields.get_mut(key) {
            if matches!(key, "items" | "prefixItems" | "allOf" | "anyOf" | "oneOf")
                && let Some(children) = child.as_array_mut()
            {
                for child in children {
                    normalize(child)?;
                }
            } else {
                normalize(child)?;
            }
        }
    }
    if let Some(required) = fields.get("required")
        && !required
            .as_array()
            .is_some_and(|items| items.iter().all(Value::is_string))
    {
        return Err(invalid("requires an array of property names for required"));
    }
    if !needs_properties {
        return Ok(());
    }
    if let Some(value) = fields.get("additionalProperties")
        && value != false
    {
        return Err(invalid(
            "requires additionalProperties=false for object schemas",
        ));
    }
    fields.insert("additionalProperties".into(), Value::Bool(false));
    if let Some(properties) = fields.get("properties").and_then(Value::as_object) {
        let mut seen = HashSet::new();
        let names = fields
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(properties.keys().map(String::as_str))
            .filter(|name| seen.insert(*name))
            .collect::<Vec<_>>();
        fields.insert("required".into(), json!(names));
    }
    Ok(())
}
