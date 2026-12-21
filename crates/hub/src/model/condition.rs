//! Bounded, data-only subset of the upstream Hub workflow expression language.
use super::{Event, InputRule, valid_slug};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};

const MAX_BYTES: usize = 4096;
const MAX_TOKENS: usize = 512;
const MAX_DEPTH: usize = 32;
const SYNTAX: &str = "Invalid step condition expression.";
const LIMIT: &str = "Step condition exceeds its size or depth limit.";
const PATH: &str = "Unsupported step condition path.";
const STEP: &str = "Condition output must reference an earlier step with declared outputs.";
const PROPERTY: &str = "Condition output property must be declared.";
const MISSING: &str = "Step condition references unavailable output.";

type Result<T> = std::result::Result<T, &'static str>;

pub(crate) fn validate(
    source: &str,
    inputs: &BTreeMap<String, InputRule>,
    schemas: &BTreeMap<String, Value>,
) -> Result<()> {
    parse(source)?.validate(inputs, schemas)
}

pub(crate) fn evaluate(
    source: &str,
    inputs: &BTreeMap<&str, Value>,
    event: &Event,
    outputs: &BTreeMap<String, Value>,
) -> Result<bool> {
    let expr = parse(source)?;
    Ok(expr.evaluate(inputs, event, outputs)?.truthy())
}

#[derive(Clone, Copy)]
enum Binary {
    Equal,
    Unequal,
    And,
    Or,
    Coalesce,
}

impl Binary {
    fn precedence(self) -> u8 {
        match self {
            Self::Coalesce => 1,
            Self::Or => 2,
            Self::And => 3,
            Self::Equal | Self::Unequal => 4,
        }
    }
}

enum Literal {
    Null,
    Bool(bool),
    Number(f64),
    // JSON strings can contain lone UTF-16 surrogates, as in JavaScript.
    String(Vec<u16>),
}

enum Token<'a> {
    Literal(Literal),
    Word(&'a str),
    Operator(Binary),
    Not,
    Dot,
    Left,
    Right,
}

enum Path<'a> {
    Prompt,
    Context,
    Input(&'a str),
    Output(&'a str, Vec<&'a str>),
}

enum Node<'a> {
    Literal(Literal),
    Path(Path<'a>),
    Not(Box<Expr<'a>>),
    Binary(Binary, Box<Expr<'a>>, Box<Expr<'a>>),
}

struct Expr<'a> {
    node: Node<'a>,
    depth: usize,
}

impl<'a> Expr<'a> {
    fn new(node: Node<'a>, depth: usize) -> Result<Self> {
        if depth > MAX_DEPTH {
            return Err(LIMIT);
        }
        Ok(Self { node, depth })
    }

    fn validate(
        &self,
        inputs: &BTreeMap<String, InputRule>,
        schemas: &BTreeMap<String, Value>,
    ) -> Result<()> {
        match &self.node {
            Node::Path(Path::Input(name)) if !inputs.contains_key(*name) => {
                return Err("Step condition input must be declared.");
            }
            Node::Path(Path::Output(step, keys)) => {
                let mut schema = schemas.get(*step).ok_or(STEP)?;
                for key in keys {
                    schema = schema
                        .get("properties")
                        .and_then(Value::as_object)
                        .and_then(|properties| properties.get(*key))
                        .ok_or(PROPERTY)?;
                }
            }
            Node::Not(expr) => expr.validate(inputs, schemas)?,
            Node::Binary(_, left, right) => {
                left.validate(inputs, schemas)?;
                right.validate(inputs, schemas)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn evaluate<'b>(
        &'b self,
        inputs: &'b BTreeMap<&str, Value>,
        event: &'b Event,
        outputs: &'b BTreeMap<String, Value>,
    ) -> Result<Scalar<'b>> {
        match &self.node {
            Node::Literal(literal) => Ok(match literal {
                Literal::Null => Scalar::Null,
                Literal::Bool(value) => Scalar::Bool(*value),
                Literal::Number(value) => Scalar::Number(*value),
                Literal::String(value) => Scalar::Utf16(value),
            }),
            Node::Path(Path::Prompt) => Ok(Scalar::String(&event.body)),
            Node::Path(Path::Context) => Ok(Scalar::from_json(event.context.as_ref())),
            Node::Path(Path::Input(name)) => Ok(Scalar::from_json(inputs.get(*name))),
            Node::Path(Path::Output(step, keys)) => {
                let mut value = outputs.get(*step).ok_or(MISSING)?;
                for key in keys {
                    value = value
                        .as_object()
                        .and_then(|object| object.get(*key))
                        .ok_or(MISSING)?;
                }
                Ok(Scalar::from_json(Some(value)))
            }
            Node::Not(expr) => Ok(Scalar::Bool(
                !expr.evaluate(inputs, event, outputs)?.truthy(),
            )),
            Node::Binary(operator, left, right) => {
                let left = left.evaluate(inputs, event, outputs)?;
                match operator {
                    Binary::And if !left.truthy() => Ok(left),
                    Binary::Or if left.truthy() => Ok(left),
                    Binary::Coalesce if !matches!(left, Scalar::Null) => Ok(left),
                    Binary::And | Binary::Or | Binary::Coalesce => {
                        right.evaluate(inputs, event, outputs)
                    }
                    Binary::Equal | Binary::Unequal => {
                        let right = right.evaluate(inputs, event, outputs)?;
                        let same = left.same(right, 0)?;
                        Ok(Scalar::Bool(same == matches!(operator, Binary::Equal)))
                    }
                }
            }
        }
    }
}

enum Scalar<'a> {
    Null,
    Bool(bool),
    Number(f64),
    String(&'a str),
    Utf16(&'a [u16]),
    Container(&'a Value),
}

impl<'a> Scalar<'a> {
    fn from_json(value: Option<&'a Value>) -> Self {
        match value {
            None | Some(Value::Null) => Self::Null,
            Some(Value::Bool(value)) => Self::Bool(*value),
            Some(Value::Number(value)) => {
                Self::Number(value.as_f64().expect("JSON numbers are finite"))
            }
            Some(Value::String(value)) => Self::String(value),
            Some(value @ (Value::Array(_) | Value::Object(_))) => Self::Container(value),
        }
    }

    fn truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(value) => *value,
            Self::Number(value) => *value != 0.0,
            Self::String(value) => !value.is_empty(),
            Self::Utf16(value) => !value.is_empty(),
            Self::Container(_) => true,
        }
    }

    fn same(self, other: Self, depth: usize) -> Result<bool> {
        if depth > MAX_DEPTH {
            return Err(LIMIT);
        }
        Ok(match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            // The upstream equality compares the JSON encodings of numbers.
            (Self::Number(a), Self::Number(b)) => a == b || a.is_infinite() && b.is_infinite(),
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Utf16(a), Self::Utf16(b)) => a == b,
            (Self::String(a), Self::Utf16(b)) | (Self::Utf16(b), Self::String(a)) => {
                a.encode_utf16().eq(b.iter().copied())
            }
            (Self::Container(Value::Array(a)), Self::Container(Value::Array(b))) => {
                if a.len() != b.len() {
                    return Ok(false);
                }
                for (a, b) in a.iter().zip(b) {
                    if !Self::from_json(Some(a)).same(Self::from_json(Some(b)), depth + 1)? {
                        return Ok(false);
                    }
                }
                true
            }
            (Self::Container(Value::Object(a)), Self::Container(Value::Object(b))) => {
                if a.len() != b.len() {
                    return Ok(false);
                }
                for ((a_key, a_value), (b_key, b_value)) in a.iter().zip(b) {
                    if a_key != b_key
                        || !Self::from_json(Some(a_value))
                            .same(Self::from_json(Some(b_value)), depth + 1)?
                    {
                        return Ok(false);
                    }
                }
                true
            }
            _ => false,
        })
    }
}

fn parse(source: &str) -> Result<Expr<'_>> {
    if source.len() > MAX_BYTES {
        return Err(LIMIT);
    }
    let source = source.trim_matches(whitespace);
    let source = if let Some(inner) = source.strip_prefix("${{") {
        inner.strip_suffix("}}").ok_or(SYNTAX)?
    } else {
        source
    };
    let mut tokens = tokenize(source)?;
    let expr = parse_binary(&mut tokens, 0, 0)?;
    if !tokens.is_empty() {
        return Err(SYNTAX);
    }
    Ok(expr)
}

fn parse_binary<'a>(
    tokens: &mut VecDeque<Token<'a>>,
    minimum: u8,
    depth: usize,
) -> Result<Expr<'a>> {
    let mut left = parse_prefix(tokens, depth)?;
    while let Some(Token::Operator(operator)) = tokens.front() {
        let operator = *operator;
        let precedence = operator.precedence();
        if precedence < minimum {
            break;
        }
        tokens.pop_front();
        let right = parse_binary(tokens, precedence + 1, depth + 1)?;
        let next_depth = 1 + left.depth.max(right.depth);
        left = Expr::new(
            Node::Binary(operator, Box::new(left), Box::new(right)),
            next_depth,
        )?;
    }
    Ok(left)
}

fn parse_prefix<'a>(tokens: &mut VecDeque<Token<'a>>, depth: usize) -> Result<Expr<'a>> {
    if depth > MAX_DEPTH {
        return Err(LIMIT);
    }
    match tokens.pop_front() {
        Some(Token::Literal(literal)) => Expr::new(Node::Literal(literal), 0),
        Some(Token::Word(first)) => Expr::new(Node::Path(parse_path(first, tokens)?), 0),
        Some(Token::Not) => {
            let expr = parse_prefix(tokens, depth + 1)?;
            let next_depth = expr.depth + 1;
            Expr::new(Node::Not(Box::new(expr)), next_depth)
        }
        Some(Token::Left) => {
            let expr = parse_binary(tokens, 0, depth + 1)?;
            if !matches!(tokens.pop_front(), Some(Token::Right)) {
                return Err(SYNTAX);
            }
            Ok(expr)
        }
        _ => Err(SYNTAX),
    }
}

fn parse_path<'a>(first: &'a str, tokens: &mut VecDeque<Token<'a>>) -> Result<Path<'a>> {
    let mut keys = vec![first];
    while matches!(tokens.front(), Some(Token::Dot)) {
        tokens.pop_front();
        let Some(Token::Word(key)) = tokens.pop_front() else {
            return Err(SYNTAX);
        };
        if keys.len() == MAX_DEPTH {
            return Err(LIMIT);
        }
        keys.push(key);
    }
    match keys.as_slice() {
        ["paseo" | "pilsner", "prompt"] => Ok(Path::Prompt),
        ["paseo" | "pilsner", "context"] => Ok(Path::Context),
        ["paseo" | "pilsner", "inputs", key] if valid_slug(key) => Ok(Path::Input(key)),
        ["steps", step, "outputs", path @ ..] if valid_slug(step) && !path.is_empty() => {
            Ok(Path::Output(step, path.to_vec()))
        }
        _ => Err(PATH),
    }
}

fn tokenize(mut source: &str) -> Result<VecDeque<Token<'_>>> {
    let mut tokens = VecDeque::new();
    loop {
        source = source.trim_start_matches(whitespace);
        let Some(first) = source.as_bytes().first().copied() else {
            return Ok(tokens);
        };
        if tokens.len() == MAX_TOKENS {
            return Err(LIMIT);
        }
        let (token, length) = match source.as_bytes() {
            [b'!', b'=', ..] => (Token::Operator(Binary::Unequal), 2),
            [b'=', b'=', ..] => (Token::Operator(Binary::Equal), 2),
            [b'&', b'&', ..] => (Token::Operator(Binary::And), 2),
            [b'|', b'|', ..] => (Token::Operator(Binary::Or), 2),
            [b'?', b'?', ..] => (Token::Operator(Binary::Coalesce), 2),
            [b'!', ..] => (Token::Not, 1),
            [b'.', ..] => (Token::Dot, 1),
            [b'(', ..] => (Token::Left, 1),
            [b')', ..] => (Token::Right, 1),
            _ if source.starts_with("true") => (Token::Literal(Literal::Bool(true)), 4),
            _ if source.starts_with("false") => (Token::Literal(Literal::Bool(false)), 5),
            _ if source.starts_with("null") => (Token::Literal(Literal::Null), 4),
            _ if first == b'"' || first == b'\'' => {
                let (value, length) = string(source, char::from(first))?;
                (Token::Literal(Literal::String(value)), length)
            }
            _ if first == b'-' || first.is_ascii_digit() => {
                let length = number_len(source.as_bytes())?;
                let value = source[..length].parse().map_err(|_| SYNTAX)?;
                (Token::Literal(Literal::Number(value)), length)
            }
            _ if first.is_ascii_lowercase() => {
                let length = source
                    .bytes()
                    .take_while(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(b)
                    })
                    .count();
                (Token::Word(&source[..length]), length)
            }
            _ => return Err(SYNTAX),
        };
        source = &source[length..];
        tokens.push_back(token);
    }
}

fn whitespace(c: char) -> bool {
    // ECMAScript whitespace, including the BOM used by String.trim.
    matches!(
        c,
        '\t'..='\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
            | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

fn string(source: &str, quote: char) -> Result<(Vec<u16>, usize)> {
    let mut value = Vec::new();
    let mut chars = source.char_indices().skip(1);
    while let Some((index, c)) = chars.next() {
        if c == quote {
            return Ok((value, index + 1));
        }
        if c == '\\' {
            let (_, escaped) = chars.next().ok_or(SYNTAX)?;
            if matches!(escaped, '\r' | '\n' | '\u{2028}' | '\u{2029}') {
                return Err(SYNTAX);
            }
            if quote == '\'' {
                if !matches!(escaped, '\\' | '\'') {
                    value.push(u16::from(b'\\'));
                }
                value.extend_from_slice(escaped.encode_utf16(&mut [0; 2]));
            } else {
                value.push(match escaped {
                    '"' | '\\' | '/' => escaped as u16,
                    'b' => 8,
                    'f' => 12,
                    'n' => 10,
                    'r' => 13,
                    't' => 9,
                    'u' => {
                        let mut unit = 0;
                        for _ in 0..4 {
                            let (_, hex) = chars.next().ok_or(SYNTAX)?;
                            unit = (unit << 4) | hex.to_digit(16).ok_or(SYNTAX)? as u16;
                        }
                        unit
                    }
                    _ => return Err(SYNTAX),
                });
            }
        } else {
            if quote == '"' && c < '\u{20}' {
                return Err(SYNTAX);
            }
            value.extend_from_slice(c.encode_utf16(&mut [0; 2]));
        }
    }
    Err(SYNTAX)
}

fn number_len(source: &[u8]) -> Result<usize> {
    fn digits(source: &[u8], start: usize) -> usize {
        start
            + source[start..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count()
    }
    let start = usize::from(source[0] == b'-');
    let mut end = match source.get(start) {
        Some(b'0') => start + 1,
        Some(b'1'..=b'9') => digits(source, start),
        _ => return Err(SYNTAX),
    };
    if source.get(end) == Some(&b'.') && source.get(end + 1).is_some_and(u8::is_ascii_digit) {
        end = digits(source, end + 1);
    }
    if matches!(source.get(end), Some(b'e' | b'E')) {
        let exponent = end + 1 + usize::from(matches!(source.get(end + 1), Some(b'+' | b'-')));
        if source.get(exponent).is_some_and(u8::is_ascii_digit) {
            end = digits(source, exponent);
        }
    }
    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event() -> Event {
        let mut event = Event::manual(None, "fixture".into(), BTreeMap::new());
        event.context = Some(json!({"enabled": true}));
        event
    }

    #[test]
    fn matches_pinned_scalar_precedence_truthiness_and_escapes() {
        let mut event = event();
        event.body = "fixture \u{1f642}".into();
        let inputs = BTreeMap::from([("name", json!("hub")), ("count", json!(0))]);
        let outputs = BTreeMap::new();
        for (source, expected) in [
            (" ${{ true }} ", true),
            ("false", false),
            ("!0 && !'' && !null && 'false'", true),
            ("false && true || true", true),
            ("false ?? true || true", false),
            ("null ?? false || true", true),
            ("true || false && false", true),
            ("true == true == false", false),
            ("true == 1", false),
            ("-0 == 0.0", true),
            ("1 == 1e0 && 10e-1 == 1.0", true),
            ("1e999 == -1e999 && 1e999 != null", true),
            ("9007199254740993 == 9007199254740992", true),
            ("paseo.inputs.missing == null", true),
            ("pilsner.inputs.count ?? true", false),
            ("paseo.inputs.name == 'hub' && 'hub' != ''", true),
            ("(paseo.inputs.name || false) == 'hub'", true),
            ("(null ?? '') == ''", true),
            ("('hub' && 5) == 5", true),
            (r#"paseo.prompt == "fixture \ud83d\ude42""#, true),
            (r#""\ud800" == "\ud800" && "\ud800" != "\ud801""#, true),
            (r#"'it\'s \\ fine' == "it's \\ fine""#, true),
            (r#"'\n' != "\n" && '\q' == "\\q""#, true),
            (r#""\u0061\b\f\n\r\t\/" == "a\b\f\n\r\t/""#, true),
            ("pilsner.context && !false", true),
        ] {
            assert_eq!(
                evaluate(source, &inputs, &event, &outputs),
                Ok(expected),
                "{source}"
            );
        }
    }

    #[test]
    fn checks_every_reference_against_declared_inputs_and_prior_schemas() {
        let inputs = BTreeMap::from([(
            "repo".into(),
            serde_json::from_value(json!({"type":"string"})).unwrap(),
        )]);
        let schemas = BTreeMap::from([(
            "classify".into(),
            json!({"type":"object","properties":{
                "repo":{"type":"object","properties":{"name":{"type":"string"}}}
            }}),
        )]);
        let source = "${{ steps.classify.outputs.repo.name == paseo.inputs.repo }}";
        assert_eq!(validate(source, &inputs, &schemas), Ok(()));
        for (source, error) in [
            (
                "true || paseo.inputs.absent",
                "Step condition input must be declared.",
            ),
            ("false && steps.next.outputs.repo", STEP),
            ("true ?? steps.self.outputs.repo", STEP),
            ("steps.classify.outputs.repo.absent", PROPERTY),
            ("values.secret", PATH),
            ("paseo.execution.id", PATH),
            ("paseo.context.actor", PATH),
        ] {
            assert_eq!(validate(source, &inputs, &schemas), Err(error), "{source}");
        }
    }

    #[test]
    fn skipped_and_missing_outputs_fail_only_when_read() {
        let event = event();
        let inputs = BTreeMap::new();
        let empty = BTreeMap::new();
        let output = "steps.classify.outputs.repo.name";
        for (source, expected) in [
            (format!("true || {output}"), Ok(true)),
            (format!("false && {output}"), Ok(false)),
            (format!("false ?? {output}"), Ok(false)),
            (format!("null ?? {output}"), Err(MISSING)),
            (format!("false || {output}"), Err(MISSING)),
        ] {
            assert_eq!(evaluate(&source, &inputs, &event, &empty), expected);
        }
        let outputs = BTreeMap::from([(
            "classify".into(),
            json!({"repo":{"name":"private-fixture"}, "data":{"enabled":true}}),
        )]);
        assert_eq!(
            evaluate(
                &format!("{output} == 'private-fixture'"),
                &inputs,
                &event,
                &outputs
            ),
            Ok(true),
        );
        assert_eq!(
            evaluate(
                "paseo.context == steps.classify.outputs.data",
                &inputs,
                &event,
                &outputs
            ),
            Ok(true),
        );
        assert_eq!(
            evaluate(&format!("{output}.nope"), &inputs, &event, &outputs),
            Err(MISSING),
        );
    }

    #[test]
    fn rejects_unbounded_and_unsupported_expressions() {
        let inputs = BTreeMap::new();
        let schemas = BTreeMap::new();
        for source in [
            format!("{}true", " ".repeat(MAX_BYTES)),
            format!("{}true", "!".repeat(MAX_DEPTH + 1)),
            format!(
                "{}true{}",
                "(".repeat(MAX_DEPTH + 1),
                ")".repeat(MAX_DEPTH + 1)
            ),
            "true || ".repeat(MAX_DEPTH + 1) + "false",
            format!("steps.read.outputs.item{}", ".field".repeat(MAX_DEPTH)),
            "!".repeat(MAX_TOKENS + 1),
        ] {
            assert_eq!(validate(&source, &inputs, &schemas), Err(LIMIT));
        }
        for source in [
            "",
            "${{ true",
            "${{ true }} extra",
            "true true",
            "true === true",
            "fn()",
            "1e+",
            "01",
            r#""\x""#,
            "[]",
            "{}",
            "steps.a.outputs[0]",
        ] {
            assert!(validate(source, &inputs, &schemas).is_err(), "{source}");
        }
    }
}
