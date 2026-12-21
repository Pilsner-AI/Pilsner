//! Validates direct, bounded Draft 7 contracts for project workflow results.
mod normalize;

pub(crate) use normalize::normalize_schema;
use serde_json::{Map, Value};
use std::{collections::BTreeSet, io};

const MAX_SCHEMA_BYTES: usize = 16 * 1024;
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_DEPTH: usize = 32;
const MAX_SCHEMA_DEPTH: usize = 8;
const MAX_ENUM_VALUES: usize = 32;

const INVALID: &str = "Invalid step output schema.";
const UNSUPPORTED: &str = "Unsupported step output schema.";
const SIZE_LIMIT: &str = "Step output schema exceeds its size or depth limit.";

pub(crate) fn validate_schema(schema: &Value) -> Result<(), &'static str> {
    compile(schema).map(|_| ())
}

pub(crate) fn accepts(schema: &Value, output: &Value) -> bool {
    output.is_object()
        && bounded(output, MAX_OUTPUT_BYTES)
        && compile(schema).is_ok_and(|validator| validator.is_valid(output))
}

fn compile(schema: &Value) -> Result<jsonschema::Validator, &'static str> {
    if !bounded(schema, MAX_SCHEMA_BYTES) {
        return Err(SIZE_LIMIT);
    }
    if schema.get("type").and_then(Value::as_str) != Some("object") {
        return Err("Step output schema must declare an object.");
    }
    check_schema(schema, 0)?;
    jsonschema::draft7::options()
        .with_retriever(NoRetrieval)
        .build(schema)
        .map_err(|_| INVALID)
}

struct NoRetrieval;

impl jsonschema::Retrieve for NoRetrieval {
    fn retrieve(
        &self,
        _: &jsonschema::Uri<String>,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        Err(UNSUPPORTED.into())
    }
}

fn check_schema(schema: &Value, depth: usize) -> Result<(), &'static str> {
    if depth > MAX_SCHEMA_DEPTH {
        return Err("Step output schema is too deeply nested.");
    }
    let schema = schema.as_object().ok_or(INVALID)?;
    match check_node(schema, false)? {
        Children::Properties(properties) => {
            for property in properties.values() {
                check_schema(property, depth + 1)?;
            }
        }
        Children::Items(items) => check_schema(items, depth + 1)?,
        Children::None => {}
    }
    Ok(())
}

enum Children<'a> {
    Properties(&'a Map<String, Value>),
    Items(&'a Value),
    None,
}

fn check_node(
    schema: &Map<String, Value>,
    declarations: bool,
) -> Result<Children<'_>, &'static str> {
    let kind = schema.get("type").and_then(Value::as_str).ok_or(INVALID)?;
    let specific: &[&str] = match kind {
        "object" => &["properties", "required", "additionalProperties"],
        "array" => &["items", "minItems", "maxItems"],
        "string" => &["minLength", "maxLength"],
        "integer" | "number" => &["minimum", "maximum"],
        "boolean" => &[],
        _ => return Err(UNSUPPORTED),
    };
    for (key, value) in schema {
        match key.as_str() {
            "type" => {}
            "definitions" | "$defs" if declarations => {}
            "title" | "description" if value.is_string() => {}
            "title" | "description" => return Err(INVALID),
            "const" if scalar_matches(kind, value) => {}
            "enum"
                if value.as_array().is_some_and(|choices| {
                    (1..=MAX_ENUM_VALUES).contains(&choices.len())
                        && choices.iter().enumerate().all(|(index, choice)| {
                            scalar_matches(kind, choice)
                                && choices[..index]
                                    .iter()
                                    .all(|earlier| !same_scalar(earlier, choice))
                        })
                }) => {}
            "enum" | "const" => return Err(INVALID),
            keyword if specific.contains(&keyword) => {}
            _ => return Err(UNSUPPORTED),
        }
    }
    match kind {
        "object" => Ok(Children::Properties(check_object(schema)?)),
        "array" => {
            check_lengths(schema, "minItems", "maxItems")?;
            Ok(Children::Items(schema.get("items").ok_or(INVALID)?))
        }
        "string" => {
            check_lengths(schema, "minLength", "maxLength")?;
            Ok(Children::None)
        }
        "integer" | "number" => {
            check_numbers(schema)?;
            Ok(Children::None)
        }
        _ => Ok(Children::None),
    }
}

fn check_object(schema: &Map<String, Value>) -> Result<&Map<String, Value>, &'static str> {
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .ok_or(INVALID)?;
    if schema
        .get("additionalProperties")
        .is_some_and(|value| !value.is_boolean())
    {
        return Err(INVALID);
    }
    if let Some(required) = schema.get("required") {
        let mut names = BTreeSet::new();
        for name in required.as_array().ok_or(INVALID)? {
            let name = name.as_str().ok_or(INVALID)?;
            if !properties.contains_key(name) || !names.insert(name) {
                return Err(INVALID);
            }
        }
    }
    Ok(properties)
}

fn scalar_matches(kind: &str, value: &Value) -> bool {
    match kind {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "number" => value.is_number(),
        "integer" => {
            value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|n| n.fract() == 0.0)
        }
        _ => false,
    }
}

fn same_scalar(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    // Draft 7 compares integral floats and integers by numerical value.
    let integer_and_float = |integer: &Value, float: &Value| {
        let integer = integer
            .as_i64()
            .map(i128::from)
            .or_else(|| integer.as_u64().map(i128::from));
        float.is_f64()
            && float
                .as_f64()
                .is_some_and(|n| n.fract() == 0.0 && integer == Some(n as i128))
    };
    integer_and_float(a, b) || integer_and_float(b, a)
}

fn check_lengths(schema: &Map<String, Value>, min: &str, max: &str) -> Result<(), &'static str> {
    let read = |key| {
        schema
            .get(key)
            .map(|value| {
                value
                    .as_u64()
                    .filter(|n| *n <= MAX_OUTPUT_BYTES as u64)
                    .ok_or(INVALID)
            })
            .transpose()
    };
    if read(min)?
        .zip(read(max)?)
        .is_some_and(|(min, max)| min > max)
    {
        return Err(INVALID);
    }
    Ok(())
}

fn check_numbers(schema: &Map<String, Value>) -> Result<(), &'static str> {
    let read = |key| {
        schema
            .get(key)
            .map(|value| value.as_f64().ok_or(INVALID))
            .transpose()
    };
    if read("minimum")?
        .zip(read("maximum")?)
        .is_some_and(|(min, max)| min > max)
    {
        return Err(INVALID);
    }
    Ok(())
}

fn bounded(value: &Value, bytes: usize) -> bool {
    // Every JSON node occupies at least one byte. Check depth before using
    // serde's recursive serializer, and stop counting once the budget is used.
    fn check(value: &Value, depth: usize, nodes: &mut usize) -> bool {
        if depth > MAX_DEPTH || *nodes == 0 {
            return false;
        }
        *nodes -= 1;
        match value {
            Value::Object(map) => map.values().all(|item| check(item, depth + 1, nodes)),
            Value::Array(items) => items.iter().all(|item| check(item, depth + 1, nodes)),
            _ => true,
        }
    }

    struct Budget(usize);
    impl io::Write for Budget {
        fn write(&mut self, chunk: &[u8]) -> io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(chunk.len())
                .ok_or(io::ErrorKind::WriteZero)?;
            Ok(chunk.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut nodes = bytes;
    check(value, 0, &mut nodes) && serde_json::to_writer(Budget(bytes), value).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(properties: Value) -> Value {
        json!({"type":"object","properties":properties,"additionalProperties":false})
    }

    #[test]
    fn validates_nested_output_against_a_direct_contract() {
        let mut schema = object(json!({
            "decision": {"type":"string","enum":["continue","stop"]},
            "review": {
                "type":"object",
                "properties":{
                    "scores":{"type":"array","items":{"type":"number","minimum":0,"maximum":1},"minItems":1,"maxItems":2},
                    "count":{"type":"integer"},
                    "verified":{"type":"boolean","const":true}
                },
                "required":["scores","count","verified"],
                "additionalProperties": false
            }
        }));
        schema["required"] = json!(["decision", "review"]);
        assert!(validate_schema(&schema).is_ok());
        let output =
            json!({"decision":"continue","review":{"scores":[0.5,1],"count":2,"verified":true}});
        assert!(accepts(&schema, &output));
        for (key, value) in [
            ("scores", json!([1.1])),
            ("scores", json!([])),
            ("scores", json!([0, 0, 0])),
            ("count", json!(2.5)),
            ("verified", json!(false)),
            ("extra", json!("synthetic")),
        ] {
            let mut changed = output.clone();
            changed["review"][key] = value;
            assert!(!accepts(&schema, &changed), "{key}");
        }
        assert!(!accepts(&schema, &json!({"decision":"continue"})));
        assert!(!accepts(&schema, &json!(["continue"])));
    }

    #[test]
    fn rejects_unsupported_or_invalid_schemas_at_every_depth() {
        assert!(validate_schema(&json!({"type":"array","items":{"type":"number"}})).is_err());
        assert!(validate_schema(&json!({"type":"object"})).is_err());
        assert!(
            validate_schema(&json!({"type":"object","properties":{},"required":["absent"]}))
                .is_err()
        );
        for child in [
            json!({"type":"string","$ref":"#/properties/sample"}),
            json!({"type":"string","$ref":"file:///fixture/synthetic.json"}),
            json!({"type":"string","$ref":"https://example.invalid/synthetic.json"}),
            json!({"type":"string","pattern":"fixture"}),
            json!({"type":"string","format":"email"}),
            json!({"type":"string","allOf":[{"type":"string"}]}),
            json!({"type":"string","enum":["repeated","repeated"]}),
            json!({"type":"integer","enum":[1,1.0]}),
            json!({"type":"string","enum":["declared",false]}),
            json!({"type":"string","minLength":4,"maxLength":2}),
            json!({"type":"array","items":[{"type":"number"}]}),
            json!({"type":"array","items":{"type":"number"},"uniqueItems":true}),
            json!({"type":"object","properties":{},"additionalProperties":{"type":"string"}}),
            json!({"type":"object","properties":{},"unknown":"PRIVATE-KEYWORD"}),
        ] {
            let schema = object(json!({"sample":child}));
            assert!(!validate_schema(&schema).unwrap_err().contains("PRIVATE-"));
            assert!(!accepts(&schema, &json!({})));
        }
    }

    #[test]
    fn bounds_serialized_bytes_and_depth() {
        let schema = object(json!({"value":{"type":"string"}}));
        let template = |n: usize| json!({"value":"x".repeat(n)});
        let overhead = serde_json::to_vec(&template(0)).unwrap().len();
        assert!(accepts(&schema, &template(MAX_OUTPUT_BYTES - overhead)));
        assert!(!accepts(
            &schema,
            &template(MAX_OUTPUT_BYTES - overhead + 1)
        ));
        assert!(!accepts(
            &schema,
            &json!({"value":"\n".repeat(MAX_OUTPUT_BYTES / 2)})
        ));

        let mut large_schema = schema.clone();
        large_schema["description"] = json!("");
        let overhead = serde_json::to_vec(&large_schema).unwrap().len();
        large_schema["description"] = json!("x".repeat(MAX_SCHEMA_BYTES - overhead));
        assert!(validate_schema(&large_schema).is_ok());
        large_schema["description"] = json!("x".repeat(MAX_SCHEMA_BYTES - overhead + 1));
        assert!(validate_schema(&large_schema).is_err());

        let mut nested_schema = json!({"type":"string"});
        for _ in 0..MAX_SCHEMA_DEPTH {
            nested_schema = json!({"type":"array","items":nested_schema});
        }
        assert!(validate_schema(&object(json!({"value":nested_schema}))).is_err());
        let mut deep_output = json!("fixture");
        for _ in 0..=MAX_DEPTH {
            deep_output = json!([deep_output]);
        }
        assert!(!accepts(
            &json!({"type":"object","properties":{}}),
            &json!({"value":deep_output})
        ));
    }
}
