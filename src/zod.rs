//! A small validator with the semantics and error wording of zod 4, which the TypeScript server used.
//!
//! The TypeScript server validated every JSON-RPC message, every request's `params` and every tool's
//! arguments with zod schemas, and it sent zod's issues back to the client: as `JSON.stringify(issues,
//! null, 2)` in protocol errors, and as `path: message` lines in tool results. To answer with the same
//! bytes, this module reproduces the parts of zod 4.6 those schemas use: the issue codes and their
//! English messages, the order in which issues are collected, which checks still run after a type
//! error, how unions report, and the key order of an issue when it is printed.

use serde_json::{Map, Value};

use crate::js;

/// A zod schema, limited to the constructs the server's schemas use.
#[derive(Clone, Debug)]
pub enum Schema {
    /// `z.unknown()` and the JSON value schema: every parsed JSON value passes.
    Unknown,
    /// `z.string()` with optional `.min(n)` and `.max(n)`, checked in that order.
    String { min: Option<u64>, max: Option<u64> },
    /// `z.number()`, with `.int()` when `int` is set.
    Number { int: bool },
    /// `z.boolean()`.
    Boolean,
    /// `z.literal(v)` or `z.enum([...])`: the value must equal one of these.
    Values(Vec<Value>),
    /// `z.union([...])`.
    Union(Vec<Schema>),
    /// `.optional()`.
    Optional(Box<Schema>),
    /// `.default(value)`.
    Default(Box<Schema>, Value),
    /// `z.object(shape)`, `.strict()` or `z.looseObject(shape)`.
    Object {
        shape: Vec<(String, Schema)>,
        unknown_keys: UnknownKeys,
    },
    /// `z.record(z.string(), value)`.
    Record(Box<Schema>),
    /// `z.array(item)` with optional `.min(n)` and `.max(n)`.
    Array {
        item: Box<Schema>,
        min: Option<u64>,
        max: Option<u64>,
    },
    /// `z.intersection(left, right)`.
    Intersection(Box<Schema>, Box<Schema>),
    /// `z.preprocess(transform, schema)`.
    Preprocess(fn(Option<&Value>) -> Option<Value>, Box<Schema>),
}

/// What an object schema does with keys its shape does not name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnknownKeys {
    /// `z.object`: drop them.
    Strip,
    /// `.strict()`: report them.
    Strict,
    /// `z.looseObject`: keep them.
    Loose,
}

/// One zod issue.
#[derive(Clone, Debug)]
pub struct Issue {
    /// The issue's own fields in the order zod creates them (`expected`, `code`, `values`, ...).
    pub fields: Vec<(&'static str, Value)>,
    /// Where the issue is, from the outside in.
    pub path: Vec<Value>,
    pub message: String,
    /// zod's `continue` flag: `Some(true)` lets later checks run, `Some(false)` stops even the
    /// checks that would otherwise run after a type error, `None` stops ordinary checks.
    pub cont: Option<bool>,
}

impl Issue {
    /// The issue as `JSON.stringify` prints a finalized zod issue: its own fields, then `path`, then `message`.
    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        for (key, value) in &self.fields {
            map.insert((*key).to_string(), value.clone());
        }
        map.insert("path".into(), Value::Array(self.path.clone()));
        map.insert("message".into(), Value::String(self.message.clone()));
        Value::Object(map)
    }
}

/// `JSON.stringify(error.issues, null, 2)`, as zod's `ZodError#message` and the SDK print issues.
pub fn dump(issues: &[Issue]) -> String {
    js::stringify_pretty(&Value::Array(issues.iter().map(Issue::to_value).collect()))
}

/// The MCP SDK's `formatIssue`, joined with `", "`: `a.b: message`, or the message alone at the root.
pub fn format(issues: &[Issue]) -> String {
    issues
        .iter()
        .map(|issue| {
            if issue.path.is_empty() {
                issue.message.clone()
            } else {
                let path: Vec<String> = issue.path.iter().map(js::string).collect();
                format!("{}: {}", path.join("."), issue.message)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The outcome of a parse: the parsed value (`None` is `undefined`) and the issues found.
#[derive(Debug)]
pub struct Parsed {
    pub value: Option<Value>,
    pub issues: Vec<Issue>,
}

impl Parsed {
    pub fn ok(&self) -> bool {
        self.issues.is_empty()
    }
}

/// zod's `util.aborted`: an issue that does not explicitly let later checks continue.
fn aborted(issues: &[Issue]) -> bool {
    issues.iter().any(|issue| issue.cont != Some(true))
}

/// zod's `util.explicitlyAborted`: an issue that explicitly stops every later check.
fn explicitly_aborted(issues: &[Issue]) -> bool {
    issues.iter().any(|issue| issue.cont == Some(false))
}

/// zod's `util.parsedType`, as used in `invalid_type` messages.
pub fn parsed_type(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

/// zod's `util.stringifyPrimitive`.
fn stringify_primitive(value: &Value) -> String {
    match value {
        Value::String(s) => format!("\"{s}\""),
        other => js::string(other),
    }
}

fn invalid_type(expected: &str, input: Option<&Value>) -> Issue {
    Issue {
        fields: vec![
            ("expected", Value::String(expected.into())),
            ("code", Value::String("invalid_type".into())),
        ],
        path: Vec::new(),
        message: format!("Invalid input: expected {expected}, received {}", parsed_type(input)),
        cont: None,
    }
}

fn invalid_value(values: &[Value]) -> Issue {
    let message = if values.len() == 1 {
        format!("Invalid input: expected {}", stringify_primitive(&values[0]))
    } else {
        let joined: Vec<String> = values.iter().map(stringify_primitive).collect();
        format!("Invalid option: expected one of {}", joined.join("|"))
    };
    Issue {
        fields: vec![
            ("code", Value::String("invalid_value".into())),
            ("values", Value::Array(values.to_vec())),
        ],
        path: Vec::new(),
        message,
        cont: None,
    }
}

/// `util.getLengthableOrigin`.
fn lengthable_origin(value: &Value) -> &'static str {
    match value {
        Value::String(_) => "string",
        Value::Array(_) => "array",
        _ => "unknown",
    }
}

fn unit(origin: &str) -> Option<&'static str> {
    match origin {
        "string" => Some("characters"),
        "array" => Some("items"),
        _ => None,
    }
}

fn size_issue(code: &'static str, origin: &'static str, bound: u64) -> Issue {
    let (key, adj, word) = if code == "too_small" {
        ("minimum", ">=", "Too small")
    } else {
        ("maximum", "<=", "Too big")
    };
    let message = match unit(origin) {
        Some(unit) => format!("{word}: expected {origin} to have {adj}{bound} {unit}"),
        None => format!("{word}: expected {origin} to be {adj}{bound}"),
    };
    Issue {
        fields: vec![
            ("origin", Value::String(origin.into())),
            ("code", Value::String(code.into())),
            (key, Value::from(bound)),
            ("inclusive", Value::Bool(true)),
        ],
        path: Vec::new(),
        message,
        cont: Some(true),
    }
}

/// `input.length` as zod's length checks read it, or `None` when the check does not apply
/// (the value is nullish or has no `length` property).
///
/// Strings are measured in code points, arrays by their length, and an object's own `length`
/// property is compared as JavaScript compares it to a number.
fn length_of(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::String(s) => Some(s.chars().count() as f64),
        Value::Array(items) => Some(items.len() as f64),
        Value::Object(map) => map.get("length").map(to_number),
        _ => None,
    }
}

/// `Number(value)` for a JSON value.
fn to_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => js::to_number(s),
        Value::Array(_) => js::to_number(&js::string(value)),
        Value::Object(_) => f64::NAN,
    }
}

/// Runs zod's length checks (`.min(n)` then `.max(n)`) on `value`, after the type check.
fn length_checks(value: Option<&Value>, min: Option<u64>, max: Option<u64>, issues: &mut Vec<Issue>) {
    for (code, bound) in [("too_small", min), ("too_big", max)] {
        let Some(bound) = bound else { continue };
        // Length checks run even after a type error, unless an issue explicitly aborted.
        if explicitly_aborted(issues) {
            continue;
        }
        let Some(length) = length_of(value) else { continue };
        // Written as zod does (`!(length >= min)`), so that a NaN length fails both checks.
        let ordering = length.partial_cmp(&(bound as f64));
        let fails = if code == "too_small" {
            !matches!(ordering, Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal))
        } else {
            !matches!(ordering, Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal))
        };
        if fails {
            let origin = lengthable_origin(value.unwrap_or(&Value::Null));
            issues.push(size_issue(code, origin, bound));
        }
    }
}

fn prefix(issues: &mut [Issue], segment: Value) {
    for issue in issues {
        issue.path.insert(0, segment.clone());
    }
}

const MAX_SAFE_INTEGER: f64 = 9007199254740991.0;

impl Schema {
    /// Parses `input` (`None` is `undefined`).
    pub fn parse(&self, input: Option<&Value>) -> Parsed {
        let mut issues = Vec::new();
        let value = self.run(input, &mut issues);
        Parsed { value, issues }
    }

    /// Whether `input` passes, without building its parsed value's issues for the caller.
    pub fn accepts(&self, input: Option<&Value>) -> bool {
        self.parse(input).ok()
    }

    fn run(&self, input: Option<&Value>, issues: &mut Vec<Issue>) -> Option<Value> {
        match self {
            Schema::Unknown => input.cloned(),
            Schema::String { min, max } => {
                if !matches!(input, Some(Value::String(_))) {
                    issues.push(invalid_type("string", input));
                }
                length_checks(input, *min, *max, issues);
                input.cloned()
            }
            Schema::Number { int } => {
                let number = match input {
                    Some(Value::Number(n)) => n.as_f64(),
                    _ => None,
                };
                let Some(number) = number else {
                    issues.push(invalid_type("number", input));
                    return input.cloned();
                };
                if *int && !aborted(issues) {
                    if number.fract() != 0.0 {
                        let mut issue = invalid_type("int", input);
                        issue.fields.insert(1, ("format", Value::String("safeint".into())));
                        issue.cont = Some(false);
                        issues.push(issue);
                    } else if number.abs() > MAX_SAFE_INTEGER {
                        let (code, key, bound) = if number > 0.0 {
                            ("too_big", "maximum", MAX_SAFE_INTEGER)
                        } else {
                            ("too_small", "minimum", -MAX_SAFE_INTEGER)
                        };
                        let adj = if number > 0.0 { "<=" } else { ">=" };
                        let word = if number > 0.0 { "Too big" } else { "Too small" };
                        issues.push(Issue {
                            fields: vec![
                                ("code", Value::String(code.into())),
                                (key, js::number_value(bound)),
                                ("note", Value::String("Integers must be within the safe integer range.".into())),
                                ("origin", Value::String("int".into())),
                                ("inclusive", Value::Bool(true)),
                            ],
                            path: Vec::new(),
                            message: format!("{word}: expected int to be {adj}{}", js::number(bound)),
                            cont: Some(true),
                        });
                    }
                }
                input.cloned()
            }
            Schema::Boolean => {
                if !matches!(input, Some(Value::Bool(_))) {
                    issues.push(invalid_type("boolean", input));
                }
                input.cloned()
            }
            Schema::Values(values) => {
                let matches = input.is_some_and(|value| values.iter().any(|candidate| same_value(candidate, value)));
                if !matches {
                    issues.push(invalid_value(values));
                }
                input.cloned()
            }
            Schema::Union(options) => {
                let mut results = Vec::new();
                for option in options {
                    let parsed = option.parse(input);
                    if parsed.ok() {
                        return parsed.value;
                    }
                    results.push(parsed);
                }
                let non_aborted: Vec<&Parsed> = results.iter().filter(|r| !aborted(&r.issues)).collect();
                if non_aborted.len() == 1 {
                    let parsed = non_aborted[0];
                    issues.extend(parsed.issues.iter().cloned());
                    return parsed.value.clone();
                }
                let errors: Vec<Value> = results
                    .iter()
                    .map(|r| Value::Array(r.issues.iter().map(Issue::to_value).collect()))
                    .collect();
                issues.push(Issue {
                    fields: vec![("code", Value::String("invalid_union".into())), ("errors", Value::Array(errors))],
                    path: Vec::new(),
                    message: "Invalid input".into(),
                    cont: None,
                });
                input.cloned()
            }
            Schema::Optional(inner) => match input {
                None => None,
                Some(_) => inner.run(input, issues),
            },
            Schema::Default(inner, default) => match input {
                None => Some(default.clone()),
                Some(_) => inner.run(input, issues),
            },
            Schema::Object { shape, unknown_keys } => {
                let Some(Value::Object(map)) = input else {
                    issues.push(invalid_type("object", input));
                    return input.cloned();
                };
                let mut out = Map::new();
                for (key, schema) in shape {
                    let present = map.get(key);
                    // An absent key of an optional schema contributes nothing.
                    if present.is_none() && matches!(schema, Schema::Optional(_)) {
                        continue;
                    }
                    let mut property = Vec::new();
                    let value = schema.run(present, &mut property);
                    prefix(&mut property, Value::String(key.clone()));
                    issues.extend(property);
                    if let Some(value) = value {
                        out.insert(key.clone(), value);
                    }
                }
                let known = |key: &String| shape.iter().any(|(name, _)| name == key);
                match unknown_keys {
                    UnknownKeys::Strip => {}
                    UnknownKeys::Loose => {
                        for key in js::ordered_keys(map) {
                            if !known(key) {
                                out.insert(key.clone(), map[key].clone());
                            }
                        }
                    }
                    UnknownKeys::Strict => {
                        let unrecognized: Vec<Value> = js::ordered_keys(map)
                            .into_iter()
                            .filter(|key| !known(key))
                            .map(|key| Value::String(key.clone()))
                            .collect();
                        if !unrecognized.is_empty() {
                            let names: Vec<String> = unrecognized.iter().map(stringify_primitive).collect();
                            let plural = if unrecognized.len() > 1 { "s" } else { "" };
                            issues.push(Issue {
                                fields: vec![
                                    ("code", Value::String("unrecognized_keys".into())),
                                    ("keys", Value::Array(unrecognized)),
                                ],
                                path: Vec::new(),
                                message: format!("Unrecognized key{plural}: {}", names.join(", ")),
                                cont: None,
                            });
                        }
                    }
                }
                Some(Value::Object(out))
            }
            Schema::Record(item) => {
                let Some(Value::Object(map)) = input else {
                    issues.push(invalid_type("record", input));
                    return input.cloned();
                };
                let mut out = Map::new();
                for key in js::ordered_keys(map) {
                    if key == "__proto__" {
                        continue;
                    }
                    let mut property = Vec::new();
                    let value = item.run(Some(&map[key]), &mut property);
                    prefix(&mut property, Value::String(key.clone()));
                    issues.extend(property);
                    out.insert(key.clone(), value.unwrap_or(Value::Null));
                }
                Some(Value::Object(out))
            }
            Schema::Array { item, min, max } => {
                let Some(Value::Array(items)) = input else {
                    issues.push(invalid_type("array", input));
                    return input.cloned();
                };
                // An oversized array fails its size cap before any element is parsed.
                if let Some(max) = max
                    && items.len() as u64 > *max
                {
                    let mut issue = size_issue("too_big", "array", *max);
                    issue.cont = Some(false);
                    issues.push(issue);
                    return input.cloned();
                }
                let mut out = Vec::with_capacity(items.len());
                for (index, element) in items.iter().enumerate() {
                    let mut element_issues = Vec::new();
                    let value = item.run(Some(element), &mut element_issues);
                    prefix(&mut element_issues, Value::from(index));
                    issues.extend(element_issues);
                    out.push(value.unwrap_or(Value::Null));
                }
                length_checks(input, *min, *max, issues);
                Some(Value::Array(out))
            }
            Schema::Intersection(left, right) => {
                let left = left.parse(input);
                let right = right.parse(input);
                let ok = left.ok() && right.ok();
                issues.extend(left.issues);
                issues.extend(right.issues);
                if !ok {
                    return input.cloned();
                }
                match (left.value, right.value) {
                    (Some(Value::Object(mut a)), Some(Value::Object(b))) => {
                        for (key, value) in b {
                            a.entry(key).or_insert(value);
                        }
                        Some(Value::Object(a))
                    }
                    (left, _) => left,
                }
            }
            Schema::Preprocess(transform, inner) => {
                let transformed = transform(input);
                inner.run(transformed.as_ref(), issues)
            }
        }
    }
}

/// `Set.prototype.has` equality (SameValueZero) between JSON values used as literals.
fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(_), _) | (Value::Object(_), _) => false,
        _ => a == b,
    }
}

/// Builds the schema a tool's `inputSchema` (zod's JSON Schema output) was generated from.
///
/// The server's tool schemas use objects, strings with lengths, booleans, `z.literal(true)`, enums,
/// unions of number literals, arrays of strings and string-keyed records; anything else is a bug in
/// `tools.json` and panics in the tests that load every tool.
pub fn from_json_schema(schema: &Value) -> Schema {
    if let Some(options) = schema.get("anyOf").and_then(Value::as_array) {
        return Schema::Union(options.iter().map(from_json_schema).collect());
    }
    if let Some(value) = schema.get("const") {
        return Schema::Values(vec![value.clone()]);
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        return Schema::Values(values.clone());
    }
    let bound = |key: &str| schema.get(key).and_then(Value::as_u64);
    match schema.get("type").and_then(Value::as_str) {
        Some("string") => Schema::String {
            min: bound("minLength"),
            max: bound("maxLength"),
        },
        Some("boolean") => Schema::Boolean,
        Some("number") => Schema::Number { int: false },
        Some("integer") => Schema::Number { int: true },
        Some("array") => Schema::Array {
            item: Box::new(schema.get("items").map(from_json_schema).unwrap_or(Schema::Unknown)),
            min: bound("minItems"),
            max: bound("maxItems"),
        },
        Some("object") if schema.get("properties").is_none() && schema.get("additionalProperties").is_some() => {
            Schema::Record(Box::new(Schema::Unknown))
        }
        Some("object") => {
            let required: Vec<&str> = schema
                .get("required")
                .and_then(Value::as_array)
                .map(|r| r.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let shape = schema
                .get("properties")
                .and_then(Value::as_object)
                .map(|properties| {
                    properties
                        .iter()
                        .map(|(name, property)| {
                            let inner = from_json_schema(property);
                            let schema = if required.contains(&name.as_str()) {
                                inner
                            } else if let Some(default) = property.get("default") {
                                Schema::Default(Box::new(inner), default.clone())
                            } else {
                                Schema::Optional(Box::new(inner))
                            };
                            (name.clone(), schema)
                        })
                        .collect()
                })
                .unwrap_or_default();
            Schema::Object {
                shape,
                unknown_keys: UnknownKeys::Strip,
            }
        }
        other => panic!("unsupported JSON Schema type in tools.json: {other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn string(min: Option<u64>, max: Option<u64>) -> Schema {
        Schema::String { min, max }
    }

    #[test]
    fn type_errors_still_run_length_checks() {
        let parsed = string(Some(1), None).parse(Some(&json!([])));
        assert_eq!(
            format(&parsed.issues),
            "Invalid input: expected string, received array, Too small: expected array to have >=1 items"
        );
    }

    #[test]
    fn strings_are_measured_in_code_points() {
        let schema = string(Some(2), Some(3));
        assert!(schema.accepts(Some(&json!("😀😀"))));
        assert_eq!(
            format(&schema.parse(Some(&json!("😀"))).issues),
            "Too small: expected string to have >=2 characters"
        );
    }

    #[test]
    fn oversized_arrays_report_only_their_cap() {
        let schema = Schema::Array {
            item: Box::new(string(Some(3), None)),
            min: Some(1),
            max: Some(2),
        };
        let parsed = schema.parse(Some(&json!(["a", "b", "c"])));
        assert_eq!(format(&parsed.issues), "Too big: expected array to have <=2 items");
        let parsed = schema.parse(Some(&json!(["a"])));
        assert_eq!(format(&parsed.issues), "0: Too small: expected string to have >=3 characters");
    }

    #[test]
    fn literal_unions_report_one_union_issue() {
        let schema = Schema::Union(vec![Schema::Values(vec![json!(1)]), Schema::Values(vec![json!(3)])]);
        let parsed = schema.parse(Some(&json!(2)));
        assert_eq!(parsed.issues.len(), 1);
        assert_eq!(parsed.issues[0].message, "Invalid input");
        assert!(schema.accepts(Some(&json!(3.0))));
    }

    #[test]
    fn strict_objects_report_unknown_keys_last() {
        let schema = Schema::Object {
            shape: vec![("method".into(), string(None, None))],
            unknown_keys: UnknownKeys::Strict,
        };
        let parsed = schema.parse(Some(&json!({"id": 1, "x": 2})));
        assert_eq!(
            format(&parsed.issues),
            "method: Invalid input: expected string, received undefined, Unrecognized keys: \"id\", \"x\""
        );
        assert_eq!(
            js::stringify(&parsed.issues[1].to_value()),
            r#"{"code":"unrecognized_keys","keys":["id","x"],"path":[],"message":"Unrecognized keys: \"id\", \"x\""}"#
        );
    }

    #[test]
    fn defaults_fill_absent_keys_only() {
        let schema = Schema::Object {
            shape: vec![(
                "target".into(),
                Schema::Default(Box::new(Schema::Values(vec![json!("panel"), json!("filemanager")])), json!("panel")),
            )],
            unknown_keys: UnknownKeys::Strip,
        };
        assert_eq!(schema.parse(Some(&json!({}))).value, Some(json!({"target": "panel"})));
        assert_eq!(
            format(&schema.parse(Some(&json!({"target": null}))).issues),
            "target: Invalid option: expected one of \"panel\"|\"filemanager\""
        );
    }

    #[test]
    fn unsafe_integers_are_too_big() {
        let parsed = Schema::Number { int: true }.parse(Some(&json!(9007199254740993u64)));
        assert_eq!(parsed.issues[0].message, "Too big: expected int to be <=9007199254740991");
        let parsed = Schema::Number { int: true }.parse(Some(&json!(1.5)));
        assert_eq!(parsed.issues[0].message, "Invalid input: expected int, received number");
    }
}
