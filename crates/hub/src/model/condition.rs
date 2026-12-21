//! Bounded, data-only subset of the upstream Hub workflow expression language.
pub(crate) mod authority;
use super::{Event, InputRule, valid_slug};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const MAX_BYTES: usize = 4096;
const MAX_TOKENS: usize = 512;
const MAX_DEPTH: usize = 32;
const MAX_VALUES: usize = 64;
const MAX_VALUE_BYTES: usize = 64 * 1024;
const MAX_WORK: usize = 32 * 1024;
const MAX_JSON_BYTES: usize = 1024 * 1024;
const SYNTAX: &str = "Invalid step condition expression.";
const LIMIT: &str = "Step condition exceeds its size or depth limit.";
const PATH: &str = "Unsupported step condition path.";
const STEP: &str = "Condition output must reference an earlier step with declared outputs.";
const PROPERTY: &str = "Condition output property must be declared.";
const MISSING: &str = "Step condition references unavailable output.";
const NAME: &str = "Invalid workflow value name.";
const CYCLE: &str = "Workflow values contain a dependency cycle.";
const JSON: &str = "Workflow expression did not produce a JSON value.";

type Result<T> = std::result::Result<T, &'static str>;

#[cfg(test)]
pub(crate) fn validate(
    source: &str,
    inputs: &BTreeMap<String, InputRule>,
    schemas: &BTreeMap<String, Value>,
) -> Result<()> {
    validate_with_values(source, inputs, schemas, &BTreeMap::new())
}

#[cfg(test)]
pub(crate) fn evaluate(
    source: &str,
    inputs: &BTreeMap<&str, Value>,
    event: &Event,
    outputs: &BTreeMap<String, Value>,
) -> Result<bool> {
    evaluate_with_values(source, inputs, event, outputs, &BTreeMap::new())
}

pub(crate) fn validate_values(
    values: &BTreeMap<String, String>,
    inputs: &BTreeMap<String, InputRule>,
    schemas: &BTreeMap<String, Value>,
) -> Result<()> {
    let graph = compile_values(values)?;
    let mut state = Validation::new(inputs, schemas, &graph);
    for name in graph.keys() {
        state.named(name, 0)?;
    }
    Ok(())
}

pub(crate) fn validate_with_values(
    source: &str,
    inputs: &BTreeMap<String, InputRule>,
    schemas: &BTreeMap<String, Value>,
    values: &BTreeMap<String, String>,
) -> Result<()> {
    let graph = compile_values(values)?;
    Validation::new(inputs, schemas, &graph)
        .walk(&parse(source)?, 0)
        .map(|_| ())
}

pub(super) fn validate_prompt_expressions(
    sources: &[String],
    inputs: &BTreeMap<String, InputRule>,
    schemas: &BTreeMap<String, Value>,
    values: &BTreeMap<String, String>,
) -> Result<()> {
    let graph = compile_values(values)?;
    let expressions = sources
        .iter()
        .map(|source| parse(source))
        .collect::<Result<Vec<_>>>()?;
    let mut validation = Validation::new(inputs, schemas, &graph);
    for expression in &expressions {
        validation.walk(expression, 0)?;
    }
    Ok(())
}

pub(super) fn render_prompt_expressions(
    sources: &[String],
    inputs: &BTreeMap<&str, Value>,
    event: &Event,
    event_prompt: &str,
    outputs: &BTreeMap<String, Value>,
    values: &BTreeMap<String, String>,
    mut remaining: usize,
) -> Result<Vec<String>> {
    let graph = compile_values(values)?;
    let expressions = sources
        .iter()
        .map(|source| parse(source))
        .collect::<Result<Vec<_>>>()?;
    let mut state = Evaluation::new(inputs, event, outputs, &graph);
    state.prompt = event_prompt;
    let mut rendered = Vec::with_capacity(expressions.len());
    for expression in &expressions {
        let value = state.walk(expression, 0)?;
        let text = match value {
            Scalar::String(text) if text.len() <= remaining => text.to_owned(),
            Scalar::String(_) => return Err(LIMIT),
            Scalar::Utf16(units) => String::from_utf16(units).map_err(|_| JSON)?,
            value => {
                let json = value.into_json(&mut state.budget)?;
                let mut buffer = PromptBuffer {
                    bytes: Vec::new(),
                    limit: remaining,
                };
                serde_json::to_writer(&mut buffer, &json).map_err(|_| LIMIT)?;
                String::from_utf8(buffer.bytes).map_err(|_| JSON)?
            }
        };
        remaining = remaining.checked_sub(text.len()).ok_or(LIMIT)?;
        rendered.push(text);
    }
    Ok(rendered)
}

struct PromptBuffer {
    bytes: Vec<u8>,
    limit: usize,
}

impl std::io::Write for PromptBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn evaluate_with_values(
    source: &str,
    inputs: &BTreeMap<&str, Value>,
    event: &Event,
    outputs: &BTreeMap<String, Value>,
    values: &BTreeMap<String, String>,
) -> Result<bool> {
    let graph = compile_values(values)?;
    let expr = parse(source)?;
    let result = Evaluation::new(inputs, event, outputs, &graph).walk(&expr, 0)?;
    Ok(result.truthy())
}

// Resolve only the names a prompt consumes. All final values are requested
// together so shared dependencies are evaluated once per projection.
pub(crate) fn project<'a>(
    names: impl IntoIterator<Item = &'a str>,
    inputs: &BTreeMap<&str, Value>,
    event: &Event,
    outputs: &BTreeMap<String, Value>,
    values: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, Value>> {
    let graph = compile_values(values)?;
    let mut state = Evaluation::new(inputs, event, outputs, &graph);
    let mut projection = BTreeMap::new();
    let mut remaining = MAX_JSON_BYTES;
    for name in names {
        let value = state.named(name, 0)?.into_json(&mut state.budget)?;
        remaining = remaining
            .checked_sub(value.to_string().len() + name.len() + 4)
            .ok_or(LIMIT)?;
        projection.insert(name.to_owned(), value);
    }
    Ok(projection)
}

#[cfg(test)]
pub(crate) fn evaluate_json(
    source: &str,
    inputs: &BTreeMap<&str, Value>,
    event: &Event,
    outputs: &BTreeMap<String, Value>,
    values: &BTreeMap<String, String>,
) -> Result<Value> {
    let graph = compile_values(values)?;
    let expr = parse(source)?;
    let mut state = Evaluation::new(inputs, event, outputs, &graph);
    state.walk(&expr, 0)?.into_json(&mut state.budget)
}

type Graph<'a> = BTreeMap<&'a str, Result<Expr<'a>>>;

fn compile_values(values: &BTreeMap<String, String>) -> Result<Graph<'_>> {
    if values.len() > MAX_VALUES {
        return Err(LIMIT);
    }
    let mut remaining = MAX_VALUE_BYTES;
    values
        .iter()
        .map(|(name, source)| {
            if !valid_slug(name) {
                return Err(NAME);
            }
            remaining = remaining.checked_sub(source.len()).ok_or(LIMIT)?;
            // Store parse results so an unvisited branch still short-circuits.
            Ok((name.as_str(), parse(source)))
        })
        .collect()
}

fn spend(budget: &mut usize) -> Result<()> {
    *budget = budget.checked_sub(1).ok_or(LIMIT)?;
    Ok(())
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
    Number(f64, Option<serde_json::Number>),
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
    Named(&'a str),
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
}

struct Validation<'a> {
    inputs: &'a BTreeMap<String, InputRule>,
    schemas: &'a BTreeMap<String, Value>,
    graph: &'a Graph<'a>,
    active: BTreeSet<&'a str>,
    checked: BTreeMap<&'a str, usize>,
    budget: usize,
}

impl<'a> Validation<'a> {
    fn new(
        inputs: &'a BTreeMap<String, InputRule>,
        schemas: &'a BTreeMap<String, Value>,
        graph: &'a Graph<'a>,
    ) -> Self {
        Self {
            inputs,
            schemas,
            graph,
            active: BTreeSet::new(),
            checked: BTreeMap::new(),
            budget: MAX_WORK,
        }
    }

    fn named(&mut self, name: &'a str, depth: usize) -> Result<usize> {
        if let Some(&height) = self.checked.get(name) {
            return if depth + height <= MAX_DEPTH {
                Ok(height)
            } else {
                Err(LIMIT)
            };
        }
        if !self.active.insert(name) {
            return Err(CYCLE);
        }
        let expression = self
            .graph
            .get(name)
            .ok_or(PATH)?
            .as_ref()
            .map_err(|error| *error)?;
        let height = self.walk(expression, depth)?;
        self.active.remove(name);
        self.checked.insert(name, height);
        Ok(height)
    }

    fn walk(&mut self, expression: &'a Expr<'a>, depth: usize) -> Result<usize> {
        spend(&mut self.budget)?;
        if depth > MAX_DEPTH {
            return Err(LIMIT);
        }
        match &expression.node {
            Node::Path(Path::Input(name)) if !self.inputs.contains_key(*name) => {
                return Err("Step condition input must be declared.");
            }
            Node::Path(Path::Output(step, keys)) => {
                let mut schema = self.schemas.get(*step).ok_or(STEP)?;
                for key in keys {
                    schema = schema
                        .get("properties")
                        .and_then(Value::as_object)
                        .and_then(|properties| properties.get(*key))
                        .ok_or(PROPERTY)?;
                }
            }
            Node::Path(Path::Named(name)) => return Ok(1 + self.named(name, depth + 1)?),
            Node::Not(expr) => return Ok(1 + self.walk(expr, depth + 1)?),
            Node::Binary(_, left, right) => {
                let left = self.walk(left, depth + 1)?;
                let right = self.walk(right, depth + 1)?;
                return Ok(1 + left.max(right));
            }
            _ => {}
        }
        Ok(0)
    }
}

struct Evaluation<'a> {
    inputs: &'a BTreeMap<&'a str, Value>,
    event: &'a Event,
    prompt: &'a str,
    outputs: &'a BTreeMap<String, Value>,
    graph: &'a Graph<'a>,
    active: BTreeSet<&'a str>,
    cached: BTreeMap<&'a str, Scalar<'a>>,
    budget: usize,
}

impl<'a> Evaluation<'a> {
    fn new(
        inputs: &'a BTreeMap<&'a str, Value>,
        event: &'a Event,
        outputs: &'a BTreeMap<String, Value>,
        graph: &'a Graph<'a>,
    ) -> Self {
        Self {
            inputs,
            event,
            prompt: &event.body,
            outputs,
            graph,
            active: BTreeSet::new(),
            cached: BTreeMap::new(),
            budget: MAX_WORK,
        }
    }

    fn named(&mut self, name: &'a str, depth: usize) -> Result<Scalar<'a>> {
        if let Some(value) = self.cached.get(name) {
            return Ok(*value);
        }
        if !self.active.insert(name) {
            return Err(CYCLE);
        }
        let expression = self
            .graph
            .get(name)
            .ok_or(PATH)?
            .as_ref()
            .map_err(|error| *error)?;
        let value = self.walk(expression, depth)?;
        self.active.remove(name);
        self.cached.insert(name, value);
        Ok(value)
    }

    fn walk(&mut self, expression: &'a Expr<'a>, depth: usize) -> Result<Scalar<'a>> {
        spend(&mut self.budget)?;
        if depth > MAX_DEPTH {
            return Err(LIMIT);
        }
        match &expression.node {
            Node::Literal(literal) => Ok(match literal {
                Literal::Null => Scalar::Null,
                Literal::Bool(value) => Scalar::Bool(*value),
                Literal::Number(value, json) => Scalar::Number(*value, json.as_ref()),
                Literal::String(value) => Scalar::Utf16(value),
            }),
            Node::Path(Path::Prompt) => Ok(Scalar::String(self.prompt)),
            Node::Path(Path::Context) => Ok(Scalar::from_json(self.event.context.as_ref())),
            Node::Path(Path::Input(name)) => Ok(Scalar::from_json(self.inputs.get(*name))),
            Node::Path(Path::Named(name)) => self.named(name, depth + 1),
            Node::Path(Path::Output(step, keys)) => {
                let mut value = self.outputs.get(*step).ok_or(MISSING)?;
                for key in keys {
                    value = value
                        .as_object()
                        .and_then(|object| object.get(*key))
                        .ok_or(MISSING)?;
                }
                Ok(Scalar::from_json(Some(value)))
            }
            Node::Not(expr) => Ok(Scalar::Bool(!self.walk(expr, depth + 1)?.truthy())),
            Node::Binary(operator, left, right) => {
                let left = self.walk(left, depth + 1)?;
                match operator {
                    Binary::And if !left.truthy() => Ok(left),
                    Binary::Or if left.truthy() => Ok(left),
                    Binary::Coalesce if !matches!(left, Scalar::Null) => Ok(left),
                    Binary::And | Binary::Or | Binary::Coalesce => self.walk(right, depth + 1),
                    Binary::Equal | Binary::Unequal => {
                        let right = self.walk(right, depth + 1)?;
                        let same = left.same(right, 0, &mut self.budget)?;
                        Ok(Scalar::Bool(same == matches!(operator, Binary::Equal)))
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Scalar<'a> {
    Null,
    Bool(bool),
    Number(f64, Option<&'a serde_json::Number>),
    String(&'a str),
    Utf16(&'a [u16]),
    Container(&'a Value),
}

impl<'a> Scalar<'a> {
    fn from_json(value: Option<&'a Value>) -> Self {
        match value {
            None | Some(Value::Null) => Self::Null,
            Some(Value::Bool(value)) => Self::Bool(*value),
            Some(Value::Number(value)) => Self::Number(
                value.as_f64().expect("JSON numbers are finite"),
                Some(value),
            ),
            Some(Value::String(value)) => Self::String(value),
            Some(value @ (Value::Array(_) | Value::Object(_))) => Self::Container(value),
        }
    }

    fn truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(value) => *value,
            Self::Number(value, _) => *value != 0.0,
            Self::String(value) => !value.is_empty(),
            Self::Utf16(value) => !value.is_empty(),
            Self::Container(_) => true,
        }
    }

    fn into_json(self, budget: &mut usize) -> Result<Value> {
        Ok(match self {
            Self::Null => Value::Null,
            Self::Bool(value) => Value::Bool(value),
            Self::Number(_, Some(value)) => Value::Number(value.clone()),
            Self::Number(_, None) => return Err(JSON),
            Self::String(value) if value.len() <= MAX_JSON_BYTES => Value::String(value.into()),
            Self::String(_) => return Err(LIMIT),
            Self::Utf16(value) => Value::String(String::from_utf16(value).map_err(|_| JSON)?),
            Self::Container(value) => {
                let mut bytes = MAX_JSON_BYTES;
                bounded_json(value, 0, budget, &mut bytes)?;
                value.clone()
            }
        })
    }

    fn same(self, other: Self, depth: usize, budget: &mut usize) -> Result<bool> {
        spend(budget)?;
        if depth > MAX_DEPTH {
            return Err(LIMIT);
        }
        Ok(match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            // The upstream equality compares the JSON encodings of numbers.
            (Self::Number(a, _), Self::Number(b, _)) => {
                a == b || a.is_infinite() && b.is_infinite()
            }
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
                    if !Self::from_json(Some(a)).same(
                        Self::from_json(Some(b)),
                        depth + 1,
                        budget,
                    )? {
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
                        || !Self::from_json(Some(a_value)).same(
                            Self::from_json(Some(b_value)),
                            depth + 1,
                            budget,
                        )?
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

fn bounded_json(value: &Value, depth: usize, budget: &mut usize, bytes: &mut usize) -> Result<()> {
    spend(budget)?;
    if depth > MAX_DEPTH {
        return Err(LIMIT);
    }
    let length = match value {
        Value::String(text) => text.len(),
        Value::Array(array) => {
            for value in array {
                bounded_json(value, depth + 1, budget, bytes)?;
            }
            0
        }
        Value::Object(object) => {
            for (key, value) in object {
                *bytes = bytes.checked_sub(key.len()).ok_or(LIMIT)?;
                bounded_json(value, depth + 1, budget, bytes)?;
            }
            0
        }
        _ => 0,
    };
    *bytes = bytes.checked_sub(length).ok_or(LIMIT)?;
    Ok(())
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
        let key = match tokens.pop_front() {
            Some(Token::Word(key)) => key,
            Some(Token::Literal(Literal::Bool(true))) => "true",
            Some(Token::Literal(Literal::Bool(false))) => "false",
            Some(Token::Literal(Literal::Null)) => "null",
            _ => return Err(SYNTAX),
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
        ["values", key] if valid_slug(key) => Ok(Path::Named(key)),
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
            _ if first == b'"' || first == b'\'' => {
                let (value, length) = string(source, char::from(first))?;
                (Token::Literal(Literal::String(value)), length)
            }
            _ if first == b'-' || first.is_ascii_digit() => {
                let length = number_len(source.as_bytes())?;
                let raw = &source[..length];
                let value = raw.parse().map_err(|_| SYNTAX)?;
                (
                    Token::Literal(Literal::Number(value, serde_json::from_str(raw).ok())),
                    length,
                )
            }
            _ if first.is_ascii_lowercase() => {
                let length = source
                    .bytes()
                    .take_while(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(b)
                    })
                    .count();
                let token = match &source[..length] {
                    "true" => Token::Literal(Literal::Bool(true)),
                    "false" => Token::Literal(Literal::Bool(false)),
                    "null" => Token::Literal(Literal::Null),
                    word => Token::Word(word),
                };
                (token, length)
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
    #[test]
    fn follows_indirect_paths_at_use_sites_and_checks_unused_values() {
        let inputs = BTreeMap::from([(
            "repo".into(),
            serde_json::from_value(json!({"type":"string"})).unwrap(),
        )]);
        let schema = json!({"type":"object","properties":{"repo":{"type":"string"}}});
        let early = BTreeMap::from([("classify".into(), schema.clone())]);
        let complete = BTreeMap::from([
            ("classify".into(), schema.clone()),
            ("later".into(), schema),
        ]);
        let values = BTreeMap::from([
            (
                "selected".into(),
                "paseo.inputs.repo ?? steps.classify.outputs.repo".into(),
            ),
            ("another".into(), "values.selected".into()),
            ("unused".into(), "steps.later.outputs.repo".into()),
        ]);
        assert_eq!(validate_values(&values, &inputs, &complete), Ok(()));
        assert_eq!(
            validate_with_values("values.another == 'hub'", &inputs, &early, &values),
            Ok(())
        );
        assert_eq!(
            validate_with_values("true || values.another", &inputs, &BTreeMap::new(), &values),
            Err(STEP)
        );
        assert_eq!(
            validate_with_values("values.unused", &inputs, &early, &values),
            Err(STEP)
        );
        assert_eq!(validate_values(&values, &inputs, &early), Err(STEP));
    }

    #[test]
    fn preserves_lazy_results_and_outputs_only_representable_json() {
        let event = event();
        let inputs = BTreeMap::new();
        let outputs = BTreeMap::from([(
            "classify".into(),
            json!({"data":{"exact":9007199254740993_u64,"items":[true,null]}}),
        )]);
        let values = BTreeMap::from([
            ("null".into(), "null".into()),
            (
                "true-result".into(),
                "values.null ?? steps.classify.outputs.data".into(),
            ),
            ("broken".into(), "broken(".into()),
            ("cyclic".into(), "values.cyclic".into()),
        ]);
        assert_eq!(
            evaluate_json("values.true-result", &inputs, &event, &outputs, &values),
            Ok(outputs["classify"]["data"].clone())
        );
        assert_eq!(
            evaluate_json("17", &inputs, &event, &outputs, &values),
            Ok(json!(17))
        );
        assert_eq!(
            evaluate_json("true || values.broken", &inputs, &event, &outputs, &values),
            Ok(json!(true))
        );
        assert_eq!(
            evaluate_json("false && values.cyclic", &inputs, &event, &outputs, &values),
            Ok(json!(false))
        );
        assert_eq!(
            evaluate_with_values("values.cyclic", &inputs, &event, &outputs, &values),
            Err(CYCLE)
        );
        assert_eq!(
            evaluate_json("values.broken", &inputs, &event, &outputs, &values),
            Err(PATH)
        );
        assert_eq!(
            evaluate_json(r#""\ud800""#, &inputs, &event, &outputs, &values),
            Err(JSON)
        );
        assert_eq!(
            evaluate_json("1e999", &inputs, &event, &outputs, &values),
            Err(JSON)
        );
        assert_eq!(
            evaluate_with_values("1e999", &inputs, &event, &outputs, &values),
            Ok(true)
        );
    }

    #[test]
    fn memoizes_diamond_dependencies_and_bounds_expanded_depth() {
        let event = event();
        let inputs = BTreeMap::new();
        let outputs = BTreeMap::new();
        let mut values = BTreeMap::from([("a0".into(), "true".into())]);
        for step in 1..24 {
            let previous = step - 1;
            values.insert(
                format!("a{step}"),
                format!("values.a{previous} == values.a{previous}"),
            );
        }
        // Repeated equality doubles naive evaluation work at each level. Count
        // the reached DAG once, with the parser's expanded depth kept bounded.
        assert_eq!(
            validate_values(&values, &BTreeMap::new(), &outputs),
            Err(LIMIT)
        );
        values.retain(|name, _| name[1..].parse::<usize>().unwrap() <= 15);
        assert_eq!(validate_values(&values, &BTreeMap::new(), &outputs), Ok(()));
        assert_eq!(
            evaluate_with_values("values.a15", &inputs, &event, &outputs, &values),
            Ok(true)
        );
        values.insert("unused-cycle".into(), "true || values.unused-cycle".into());
        assert_eq!(
            validate_values(&values, &BTreeMap::new(), &outputs),
            Err(CYCLE)
        );
        assert_eq!(
            evaluate_with_values("values.a15", &inputs, &event, &outputs, &values),
            Ok(true)
        );
        values.insert("bad.path".into(), "true".into());
        assert_eq!(
            validate_values(&values, &BTreeMap::new(), &outputs),
            Err(NAME)
        );
    }
}
