use super::{
    Children, INVALID, MAX_SCHEMA_BYTES, MAX_SCHEMA_DEPTH, SIZE_LIMIT, UNSUPPORTED, bounded,
    check_node, validate_schema,
};
use serde_json::{Map, Value};
use std::{collections::BTreeMap, rc::Rc};

const DEFINITIONS: [&str; 2] = ["definitions", "$defs"];
const MAX_RESOLUTION_DEPTH: usize = 128;

/// Resolve allowed references once at the configuration boundary. Runtime
/// contracts remain direct schemas and cannot perform any reference lookup.
pub(crate) fn normalize_schema(schema: &Value) -> Result<Value, &'static str> {
    if DEFINITIONS
        .into_iter()
        .all(|name| schema.get(name).is_none())
    {
        validate_schema(schema)?;
        return Ok(schema.clone());
    }
    if !bounded(schema, MAX_SCHEMA_BYTES) {
        return Err(SIZE_LIMIT);
    }
    let root = schema.as_object().ok_or(INVALID)?;
    let mut resolver = Resolver::default();
    for name in DEFINITIONS {
        if let Some(value) = root.get(name) {
            resolver
                .maps
                .insert(name, value.as_object().ok_or(INVALID)?);
        }
    }
    // Even unused declarations must obey the same schema and reference rules.
    for (name, map) in resolver.maps.clone() {
        for (key, target) in map {
            resolver.definition(name, key, target, 0)?;
        }
    }
    // Shared plans track expanded size without copying reused definitions.
    let plan = resolver.node(schema, true, 0)?;
    let expanded = plan.expand();
    validate_schema(&expanded)?;
    Ok(expanded)
}

type NodeRef<'a> = Rc<Node<'a>>;
type Properties<'a> = Rc<BTreeMap<&'a str, NodeRef<'a>>>;

#[derive(Clone)]
enum Field<'a> {
    Plain(&'a Value, usize),
    Properties(Properties<'a>, usize, usize),
    Items(NodeRef<'a>),
}

impl Field<'_> {
    fn size(&self) -> usize {
        match self {
            Self::Plain(_, bytes) | Self::Properties(_, bytes, _) => *bytes,
            Self::Items(node) => node.bytes,
        }
    }

    fn depth(&self) -> usize {
        match self {
            Self::Plain(..) => 0,
            Self::Properties(_, _, depth) => *depth,
            Self::Items(node) => node.depth + 1,
        }
    }

    fn expand(&self) -> Value {
        match self {
            Self::Plain(value, _) => (*value).clone(),
            Self::Properties(properties, _, _) => Value::Object(
                properties
                    .iter()
                    .map(|(key, node)| ((*key).to_owned(), node.expand()))
                    .collect(),
            ),
            Self::Items(node) => node.expand(),
        }
    }
}

struct Node<'a> {
    fields: BTreeMap<&'a str, Field<'a>>,
    bytes: usize,
    depth: usize,
}

impl<'a> Node<'a> {
    fn new(fields: BTreeMap<&'a str, Field<'a>>) -> Result<NodeRef<'a>, &'static str> {
        let mut bytes = 2 + fields.len().saturating_sub(1);
        let mut depth = 0;
        for (key, field) in &fields {
            bytes = add_bytes(bytes, json_len(key)? + 1 + field.size())?;
            depth = depth.max(field.depth());
        }
        if depth > MAX_SCHEMA_DEPTH {
            return Err("Step output schema is too deeply nested.");
        }
        Ok(Rc::new(Self {
            fields,
            bytes,
            depth,
        }))
    }

    fn expand(&self) -> Value {
        Value::Object(
            self.fields
                .iter()
                .map(|(key, field)| ((*key).to_owned(), field.expand()))
                .collect(),
        )
    }
}

#[derive(Default)]
struct Resolver<'a> {
    maps: BTreeMap<&'static str, &'a Map<String, Value>>,
    definitions: BTreeMap<(&'static str, &'a str), Option<NodeRef<'a>>>,
}

impl<'a> Resolver<'a> {
    fn definition(
        &mut self,
        namespace: &'static str,
        name: &'a str,
        value: &'a Value,
        depth: usize,
    ) -> Result<NodeRef<'a>, &'static str> {
        let key = (namespace, name);
        if let Some(known) = self.definitions.get(&key) {
            return known
                .as_ref()
                .cloned()
                .ok_or("Recursive step output schema reference.");
        }
        self.definitions.insert(key, None);
        let node = self.node(value, false, depth)?;
        self.definitions.insert(key, Some(Rc::clone(&node)));
        Ok(node)
    }

    fn node(
        &mut self,
        value: &'a Value,
        root: bool,
        depth: usize,
    ) -> Result<NodeRef<'a>, &'static str> {
        if depth > MAX_RESOLUTION_DEPTH {
            return Err(SIZE_LIMIT);
        }
        let schema = value.as_object().ok_or(INVALID)?;
        if let Some(reference) = schema.get("$ref") {
            let mut annotations = BTreeMap::new();
            for (key, value) in schema {
                match key.as_str() {
                    "$ref" => {}
                    "definitions" | "$defs" if root => {}
                    "title" | "description" if value.is_string() => {
                        annotations.insert(key.as_str(), Field::Plain(value, json_len(value)?));
                    }
                    _ => return Err(UNSUPPORTED),
                }
            }
            let (namespace, key) = local_pointer(reference.as_str().ok_or(INVALID)?)?;
            let map = self.maps.get(namespace).ok_or(INVALID)?;
            let (key, value) = map.get_key_value(&key).ok_or(INVALID)?;
            let target = self.definition(namespace, key, value, depth + 1)?;
            if annotations.is_empty() {
                return Ok(target);
            }
            let mut fields = target.fields.clone();
            fields.extend(annotations);
            return Node::new(fields);
        }
        let children = check_node(schema, root)?;
        let mut fields = BTreeMap::new();
        for (key, value) in schema {
            let field = match (key.as_str(), &children) {
                ("definitions" | "$defs", _) if root => continue,
                ("properties", Children::Properties(properties)) => {
                    let mut children = BTreeMap::new();
                    let mut bytes = 2 + properties.len().saturating_sub(1);
                    let mut height = 0;
                    for (name, value) in properties.iter() {
                        let child = self.node(value, false, depth + 1)?;
                        bytes = add_bytes(bytes, json_len(name)? + 1 + child.bytes)?;
                        height = height.max(child.depth + 1);
                        children.insert(name.as_str(), child);
                    }
                    Field::Properties(Rc::new(children), bytes, height)
                }
                ("items", Children::Items(items)) => {
                    Field::Items(self.node(items, false, depth + 1)?)
                }
                _ => Field::Plain(value, json_len(value)?),
            };
            fields.insert(key.as_str(), field);
        }
        Node::new(fields)
    }
}

fn add_bytes(total: usize, bytes: usize) -> Result<usize, &'static str> {
    total
        .checked_add(bytes)
        .filter(|&size| size <= MAX_SCHEMA_BYTES)
        .ok_or(SIZE_LIMIT)
}

fn json_len(value: &impl serde::Serialize) -> Result<usize, &'static str> {
    Ok(serde_json::to_vec(value).map_err(|_| INVALID)?.len())
}

fn local_pointer(reference: &str) -> Result<(&'static str, String), &'static str> {
    let (namespace, key) = reference
        .strip_prefix("#/")
        .and_then(|path| path.split_once('/'))
        .ok_or(UNSUPPORTED)?;
    let namespace = DEFINITIONS
        .into_iter()
        .find(|&name| name == namespace)
        .ok_or(UNSUPPORTED)?;
    let mut key = key.chars();
    let mut decoded = String::new();
    while let Some(ch) = key.next() {
        decoded.push(match ch {
            '~' => match key.next() {
                Some('0') => '~',
                Some('1') => '/',
                _ => return Err(INVALID),
            },
            '/' | '#' | '%' => return Err(UNSUPPORTED),
            ch if ch.is_control() => return Err(INVALID),
            ch => ch,
        });
    }
    Ok((namespace, decoded))
}

#[cfg(test)]
mod tests {
    use super::{MAX_SCHEMA_BYTES, MAX_SCHEMA_DEPTH};
    use crate::step_output::{accepts, normalize_schema};
    use serde_json::{Map, Value, json};

    #[test]
    fn resolves_reused_escaped_and_chained_references_at_each_schema_position() {
        let authored = json!({
            "$ref":"#/definitions/root", "title":"Root title",
            "definitions":{
                "root":{"type":"object", "properties":{
                    "flags":{"type":"array", "items":{"$ref":"#/$defs/a~1b~0c"}},
                    "flag":{"$ref":"#/$defs/a~1b~0c", "description":"Property note"},
                    "$ref":{"type":"string", "const":"#/definitions/missing"}
                }, "required":["flags","flag"], "additionalProperties":false},
                "active":{"type":"boolean", "const":true, "description":"Default note"}
            },
            "$defs":{
                "a/b~c":{"$ref":"#/definitions/active"}
            }
        });
        let direct = normalize_schema(&authored).unwrap();
        assert_eq!(
            direct,
            json!({"type":"object", "properties":{
            "flags":{"type":"array", "items":{"type":"boolean", "const":true,"description":"Default note"}},
            "flag":{"type":"boolean", "const":true, "description":"Property note"},
            "$ref":{"type":"string", "const":"#/definitions/missing"}
        }, "required":["flags","flag"], "additionalProperties":false,"title":"Root title"})
        );
        assert!(!accepts(&authored, &json!({"flags":[true],"flag":true})));
        assert!(accepts(&direct, &json!({"flags":[true],"flag":true})));
        assert!(!accepts(&direct, &json!({"flags":[false],"flag":true})));
        assert_eq!(normalize_schema(&direct).unwrap(), direct);
    }

    #[test]
    fn rejects_bad_pointers_siblings_and_unused_declarations() {
        let wrapper = |child: Value| json!({"type":"object","properties":{"value":child},"definitions":{"plain":{"type":"string"}}});
        for reference in [
            "http://example.invalid/schema#/$defs/plain",
            "#/properties/value",
            "#",
            "#/definitions/missing",
            "#/definitions/plain/extra",
            "#/definitions/plain~",
            "#/definitions/plain~2",
            "#/definitions/plain%2Fnext",
        ] {
            assert!(
                normalize_schema(&wrapper(json!({"$ref":reference}))).is_err(),
                "{reference}"
            );
        }
        for reference in [
            json!({"$ref":false}),
            json!({"$ref":"#/definitions/plain", "type":"string"}),
            json!({"$ref":"#/definitions/plain", "maxLength":12}),
            json!({"$ref":"#/definitions/plain", "description":12}),
            json!({"$ref":"#/definitions/plain", "$defs":{}}),
            json!({"type":"string","definitions":{}}),
        ] {
            assert!(normalize_schema(&wrapper(reference)).is_err());
        }
        for declaration in [
            json!(false),
            json!({"type":"object","properties":{},"required":["missing"]}),
            json!({"type":"string","minLength":9,"maxLength":1}),
            json!({"$ref":"#/definitions/unused"}),
            json!({"type":"array","items":{"$ref":"#/$defs/alias"}}),
        ] {
            let mut schema = wrapper(json!({"type":"number"}));
            schema["definitions"]["unused"] = declaration;
            schema["$defs"] = json!({"alias":{"$ref":"#/definitions/unused"}});
            assert!(normalize_schema(&schema).is_err());
        }
        assert!(
            normalize_schema(&json!({"$ref":"#/$defs/s", "$defs":{"s":{"type":"string"}}}))
                .is_err()
        );
        assert!(
            normalize_schema(&json!({"type":"object", "properties":{}, "definitions":[]})).is_err()
        );
    }

    #[test]
    fn bounds_depth_source_and_expansion_before_materializing_copies() {
        let mut schema = json!({
            "type":"object", "properties":{"large":{"$ref":"#/$defs/leaf"}},
            "$defs":{"leaf":{"type":"string","description":""}}
        });
        let base = serde_json::to_vec(&schema).unwrap().len();
        schema["$defs"]["leaf"]["description"] = json!("x".repeat(MAX_SCHEMA_BYTES - base));
        assert!(normalize_schema(&schema).is_ok());
        schema["$defs"]["leaf"]["description"] = json!("x".repeat(MAX_SCHEMA_BYTES - base + 1));
        assert!(normalize_schema(&schema).is_err());

        let mut schema = json!({"$ref":"#/$defs/root", "$defs":{
            "root":{"type":"object", "properties":{"a":{"$ref":"#/$defs/leaf"}, "b":{"$ref":"#/$defs/leaf"}}},
            "leaf":{"type":"string","description":""}
        }});
        let base = serde_json::to_vec(&normalize_schema(&schema).unwrap())
            .unwrap()
            .len();
        schema["$defs"]["leaf"]["description"] = json!("\n".repeat((MAX_SCHEMA_BYTES - base) / 4));
        assert!(normalize_schema(&schema).is_ok());
        schema["$defs"]["leaf"]["description"] =
            json!("\n".repeat((MAX_SCHEMA_BYTES - base) / 4 + 1));
        assert!(normalize_schema(&schema).is_err());

        let mut defs = Map::new();
        defs.insert("d0".into(), json!({"type":"string"}));
        for n in 1..=MAX_SCHEMA_DEPTH {
            defs.insert(
                format!("d{n}"),
                json!({"type":"object","properties":{
                    "x":{"$ref":format!("#/$defs/d{}", n - 1)}
                }}),
            );
        }
        assert!(normalize_schema(&json!({"$ref":"#/$defs/d8", "$defs":defs})).is_ok());
        assert!(
            normalize_schema(&json!({"type":"object","properties":{
            "extra":{"$ref":"#/$defs/d8"}
        }, "$defs":defs}))
            .is_err()
        );

        for n in 1..=8 {
            let child = json!({"$ref":format!("#/$defs/d{}", n - 1)});
            defs.insert(
                format!("d{n}"),
                json!({"type":"object","properties":{
                    "x":child,"y":child,"z":child
                }}),
            );
        }
        assert!(normalize_schema(&json!({"$ref":"#/$defs/d8", "$defs":defs})).is_err());
    }
}
