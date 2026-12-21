//! Finite routing expressions. Authority can come only from proved input and output choices.
use super::{
    CYCLE, Evaluation, Event, Expr, Graph, LIMIT, Literal, MAX_BYTES, MAX_DEPTH, MAX_WORK, Node,
    PATH, Path, Scalar, compile_values, parse,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const FINITE: &str = "Workflow route expressions require finite scalar choices.";

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Dependency {
    Input(String),
    Output { step: String, path: Vec<String> },
}

pub(crate) struct Compiled<'a> {
    expression: Expr<'a>,
    graph: Graph<'a>,
    dependencies: BTreeSet<Dependency>,
    work: usize,
}

impl<'a> Compiled<'a> {
    pub(crate) fn new(
        source: &'a str,
        values: &'a BTreeMap<String, String>,
    ) -> Result<Self, &'static str> {
        let expression = parse(source)?;
        let graph = compile_values(values)?;
        let mut inspection = Inspection {
            graph: &graph,
            active: BTreeSet::new(),
            checked: BTreeMap::new(),
            dependencies: BTreeSet::new(),
            work: 0,
        };
        inspection.walk(&expression, 0)?;
        let Inspection {
            dependencies, work, ..
        } = inspection;
        Ok(Self {
            expression,
            graph,
            dependencies,
            work,
        })
    }

    pub(crate) fn dependencies(&self) -> &BTreeSet<Dependency> {
        &self.dependencies
    }

    /// Unique expression nodes, counting the path segments as well as the output lookup.
    pub(crate) fn work(&self) -> usize {
        self.work
    }

    pub(crate) fn render(
        &self,
        inputs: &BTreeMap<&str, Value>,
        outputs: &BTreeMap<String, Value>,
    ) -> Result<String, &'static str> {
        for dependency in &self.dependencies {
            let value = match dependency {
                Dependency::Input(name) => inputs.get(name.as_str()),
                Dependency::Output { step, path } => {
                    let mut value = outputs.get(step);
                    for key in path {
                        value = value.and_then(|value| value.as_object()?.get(key));
                    }
                    value
                }
            };
            match value {
                None | Some(Value::Null | Value::Bool(_)) => {}
                Some(Value::String(value)) if value.len() <= MAX_BYTES => {}
                Some(Value::String(_)) => return Err(LIMIT),
                _ => return Err(FINITE),
            }
        }

        // Prompt and context are structurally unreachable in a compiled route.
        let event = Event::manual(None, String::new(), BTreeMap::new());
        let result =
            Evaluation::new(inputs, &event, outputs, &self.graph).walk(&self.expression, 0)?;
        match result {
            Scalar::Bool(value) => Ok(value.to_string()),
            Scalar::String(value) => Ok(value.into()),
            Scalar::Utf16(value) => String::from_utf16(value).map_err(|_| FINITE),
            _ => Err(FINITE),
        }
    }
}

#[cfg(test)]
pub(crate) fn dependencies(
    source: &str,
    values: &BTreeMap<String, String>,
) -> Result<BTreeSet<Dependency>, &'static str> {
    Ok(Compiled::new(source, values)?.dependencies)
}

#[cfg(test)]
pub(crate) fn render(
    source: &str,
    inputs: &BTreeMap<&str, Value>,
    outputs: &BTreeMap<String, Value>,
    values: &BTreeMap<String, String>,
) -> Result<String, &'static str> {
    Compiled::new(source, values)?.render(inputs, outputs)
}

struct Inspection<'a> {
    graph: &'a Graph<'a>,
    active: BTreeSet<&'a str>,
    checked: BTreeMap<&'a str, usize>,
    dependencies: BTreeSet<Dependency>,
    work: usize,
}

impl<'a> Inspection<'a> {
    fn add_work(&mut self, amount: usize) -> Result<(), &'static str> {
        self.work += amount;
        if self.work > MAX_WORK {
            return Err(LIMIT);
        }
        Ok(())
    }

    fn named(&mut self, name: &'a str, depth: usize) -> Result<usize, &'static str> {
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

    fn walk(&mut self, expression: &'a Expr<'a>, depth: usize) -> Result<usize, &'static str> {
        if depth > MAX_DEPTH {
            return Err(LIMIT);
        }
        self.add_work(1)?;
        match &expression.node {
            Node::Literal(Literal::Null | Literal::Bool(_)) => {}
            Node::Literal(Literal::String(text)) => {
                // Surrogates are usable in legacy comparisons, but not finite JSON strings.
                String::from_utf16(text).map_err(|_| FINITE)?;
            }
            Node::Literal(Literal::Number(..)) | Node::Path(Path::Prompt | Path::Context) => {
                return Err(FINITE);
            }
            Node::Path(Path::Input(name)) => {
                self.dependencies.insert(Dependency::Input((*name).into()));
            }
            Node::Path(Path::Output(step, keys)) => {
                self.add_work(keys.len())?;
                self.dependencies.insert(Dependency::Output {
                    step: (*step).into(),
                    path: keys.iter().map(|key| (*key).into()).collect(),
                });
            }
            Node::Path(Path::Named(name)) => return Ok(1 + self.named(name, depth + 1)?),
            Node::Not(child) => return Ok(1 + self.walk(child, depth + 1)?),
            Node::Binary(_, left, right) => {
                let left = self.walk(left, depth + 1)?;
                let right = self.walk(right, depth + 1)?;
                return Ok(1 + left.max(right));
            }
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn gathers_all_dependencies_but_reads_missing_outputs_only_when_used() {
        let values = BTreeMap::from([
            (
                "first".into(),
                "paseo.inputs.worker ?? steps.find.outputs.pool.name".into(),
            ),
            ("second".into(), "values.first".into()),
        ]);
        let text = "values.second ?? 'fallback'";
        assert_eq!(
            dependencies(text, &values),
            Ok(BTreeSet::from([
                Dependency::Input("worker".into()),
                Dependency::Output {
                    step: "find".into(),
                    path: vec!["pool".into(), "name".into()]
                },
            ]))
        );
        let inputs = BTreeMap::from([("worker", json!("override"))]);
        let compiled = Compiled::new(text, &values).unwrap();
        assert_eq!(compiled.dependencies().len(), 2);
        assert_eq!(
            compiled.render(&inputs, &BTreeMap::new()),
            Ok("override".into())
        );
        assert!(compiled.render(&BTreeMap::new(), &BTreeMap::new()).is_err());
        let outputs = BTreeMap::from([("find".into(), json!({"pool":{"name":true}}))]);
        assert_eq!(
            compiled.render(&BTreeMap::new(), &outputs),
            Ok("true".into())
        );
    }

    #[test]
    fn rejects_unproven_branches_and_non_scalar_results() {
        let empty = BTreeMap::new();
        let values = BTreeMap::from([("cycle".into(), "true || values.cycle".into())]);
        assert_eq!(dependencies("false && values.cycle", &values), Err(CYCLE));
        for text in [
            "true || paseo.prompt",
            "false && paseo.context",
            "true || 7",
            r#"false && "\ud800""#,
        ] {
            assert_eq!(dependencies(text, &empty), Err(FINITE));
        }
        assert_eq!(
            render("null", &BTreeMap::new(), &BTreeMap::new(), &empty),
            Err(FINITE)
        );
        assert_eq!(
            render(
                "null ?? 'known'",
                &BTreeMap::new(),
                &BTreeMap::new(),
                &empty
            ),
            Ok("known".into())
        );
        let unsupported = BTreeMap::from([("worker", json!({"private":42}))]);
        assert_eq!(
            render(
                "true || paseo.inputs.worker",
                &unsupported,
                &BTreeMap::new(),
                &empty
            ),
            Err(FINITE)
        );
    }

    #[test]
    fn work_counts_shared_aliases_once() {
        let mut values = BTreeMap::from([("a0".into(), "true".into())]);
        for index in 1..16 {
            let child = index - 1;
            values.insert(
                format!("a{index}"),
                format!("values.a{child} == values.a{child}"),
            );
        }
        let compiled = Compiled::new("values.a15", &values).unwrap();
        assert_eq!(compiled.work(), 47);
        for _ in 0..256 {
            assert_eq!(
                compiled.render(&BTreeMap::new(), &BTreeMap::new()),
                Ok("true".into())
            );
        }
    }
}
