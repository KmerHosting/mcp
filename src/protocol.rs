//! The MCP server itself: JSON-RPC messages, and the four methods it answers.
//!
//! This is the SDK's `Protocol` and `McpServer` for protocol revisions up to 2025-11-25 (the
//! "legacy era"): `initialize`, `ping`, `tools/list` and `tools/call` are answered, every other
//! request gets `Method not found`, and notifications are accepted and ignored. Responses keep the
//! SDK's key order: `{"result","jsonrpc","id"}` and `{"jsonrpc","id","error"}`.

use serde_json::{Map, Value, json};

use crate::schemas::{self, CLIENT_CAPABILITIES_META_KEY, PROTOCOL_VERSION_META_KEY};
use crate::tools::{self, Context, Lookup};
use crate::zod::{self, Schema};

pub const SERVER_NAME: &str = "kmerhosting";
pub const SERVER_VERSION: &str = "0.4.0";

/// `SUPPORTED_PROTOCOL_VERSIONS`, newest first.
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 5] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05", "2024-10-07"];
pub const LATEST_PROTOCOL_VERSION: &str = SUPPORTED_PROTOCOL_VERSIONS[0];
/// The first protocol revision of the "modern era" (per-request `_meta` envelope, no `initialize`).
pub const MODERN_PROTOCOL_VERSION: &str = "2026-07-28";

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
pub const CONNECTION_CLOSED: i64 = -32000;
pub const HEADER_MISMATCH: i64 = -32020;
pub const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

/// The `Invalid tools/call result` issues the SDK reported when a tool's text was `undefined`
/// (an API answer with an empty body): the `CallToolResult` content union failing on `content.0`.
const EMPTY_TOOL_RESULT_ISSUES: &str = include_str!("empty_tool_result_issues.json");

/// What a JSON value is, as a JSON-RPC message.
pub enum Kind<'a> {
    Request(&'a Map<String, Value>),
    Notification(&'a Map<String, Value>),
    Response,
    Invalid,
}

/// Classifies one message with the SDK's strict message schemas.
pub fn kind(value: &Value) -> Kind<'_> {
    let Value::Object(map) = value else { return Kind::Invalid };
    if schemas::JSONRPC_REQUEST.accepts(Some(value)) {
        Kind::Request(map)
    } else if schemas::JSONRPC_NOTIFICATION.accepts(Some(value)) {
        Kind::Notification(map)
    } else if schemas::JSONRPC_RESULT.accepts(Some(value)) || schemas::JSONRPC_ERROR.accepts(Some(value)) {
        Kind::Response
    } else {
        Kind::Invalid
    }
}

/// `{"result": result, "jsonrpc": "2.0", "id": id}`.
pub fn success(id: &Value, result: Value) -> Value {
    json!({ "result": result, "jsonrpc": "2.0", "id": id })
}

/// `{"jsonrpc": "2.0", "id": id, "error": {code, message, data?}}`, as the protocol layer sends it.
pub fn error(id: &Value, code: i64, message: &str, data: Option<Value>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": error_object(code, message, data) })
}

/// `{"jsonrpc": "2.0", "error": {...}, "id": id}`, as the HTTP transport and classifier send errors.
pub fn transport_error(id: &Value, code: i64, message: &str, data: Option<Value>) -> Value {
    json!({ "jsonrpc": "2.0", "error": error_object(code, message, data), "id": id })
}

fn error_object(code: i64, message: &str, data: Option<Value>) -> Value {
    let mut error = Map::new();
    error.insert("code".into(), Value::from(code));
    error.insert("message".into(), Value::String(message.into()));
    if let Some(data) = data {
        error.insert("data".into(), data);
    }
    Value::Object(error)
}

/// Whether a protocol version names the modern era (`isModernProtocolVersion`: a string comparison).
pub fn is_modern(version: &str) -> bool {
    version >= MODERN_PROTOCOL_VERSION
}

/// `params._meta`, when `params` is an object whose `_meta` is an object.
pub fn request_meta(params: Option<&Value>) -> Option<&Map<String, Value>> {
    params?.as_object()?.get("_meta")?.as_object()
}

/// `hasEnvelopeClaim`: `params._meta` names a protocol version key (whatever its value).
pub fn has_envelope_claim(params: Option<&Value>) -> bool {
    request_meta(params).is_some_and(|meta| meta.contains_key(PROTOCOL_VERSION_META_KEY))
}

/// `envelopeClaimVersion`: the claimed protocol version, when it is a string.
pub fn envelope_claim_version(params: Option<&Value>) -> Option<&str> {
    request_meta(params)?.get(PROTOCOL_VERSION_META_KEY)?.as_str()
}

/// One problem with a 2026-07-28 `_meta` envelope.
#[derive(Clone, Debug)]
pub struct EnvelopeIssue {
    pub key: String,
    pub problem: String,
}

/// `validateEnvelopeMeta`: the required keys that are missing, then the schema's issues.
pub fn validate_envelope(meta: &Map<String, Value>) -> Vec<EnvelopeIssue> {
    let mut issues: Vec<EnvelopeIssue> = [PROTOCOL_VERSION_META_KEY, CLIENT_CAPABILITIES_META_KEY]
        .into_iter()
        .filter(|key| !meta.contains_key(*key))
        .map(|key| EnvelopeIssue {
            key: key.into(),
            problem: "missing".into(),
        })
        .collect();
    let parsed = schemas::ENVELOPE_META.parse(Some(&Value::Object(meta.clone())));
    for issue in parsed.issues {
        let path: Vec<String> = issue.path.iter().map(crate::js::string).collect();
        let key = if path.is_empty() { "_meta".to_string() } else { path.join(".") };
        if path.len() == 1 && issues.iter().any(|existing| existing.key == key && existing.problem == "missing") {
            continue;
        }
        issues.push(EnvelopeIssue {
            key,
            problem: issue.message,
        });
    }
    issues
}

/// `carriesValidModernEnvelopeClaim`.
pub fn carries_valid_modern_claim(params: Option<&Value>) -> bool {
    envelope_claim_version(params).is_some_and(is_modern) && request_meta(params).is_some_and(|meta| validate_envelope(meta).is_empty())
}

/// The error a valid 2026-07-28 envelope request gets: this port serves the legacy era only, so it
/// answers as a server that does not support the claimed revision, which tells a client to fall
/// back to the `initialize` handshake.
pub fn unsupported_modern_request(claimed: &str) -> (i64, String, Value) {
    (
        UNSUPPORTED_PROTOCOL_VERSION,
        format!("Unsupported protocol version: {claimed}"),
        json!({ "supported": SUPPORTED_PROTOCOL_VERSIONS, "requested": claimed }),
    )
}

/// Answers one JSON-RPC request (already known to be a valid request message).
pub async fn handle_request(request: &Map<String, Value>, context: &Context) -> Value {
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request.get("method").and_then(Value::as_str).unwrap_or_default();
    let params = request.get("params");
    match answer(method, params, context).await {
        Ok(result) => success(&id, result),
        Err((code, message)) => error(&id, code, &message, None),
    }
}

/// The request as the SDK validates it: `{ method, params }`.
fn wire_request(method: &str, params: Option<&Value>) -> Value {
    let mut map = Map::new();
    map.insert("method".into(), Value::String(method.into()));
    if let Some(params) = params {
        map.insert("params".into(), params.clone());
    }
    Value::Object(map)
}

/// Validates a spec request's params; a failure is the SDK's internal error with zod's message.
fn validate(schema: &Schema, method: &str, params: Option<&Value>) -> Result<Value, (i64, String)> {
    let parsed = schema.parse(Some(&wire_request(method, params)));
    if parsed.ok() {
        Ok(parsed.value.unwrap_or(Value::Null))
    } else {
        Err((INTERNAL_ERROR, zod::dump(&parsed.issues)))
    }
}

async fn answer(method: &str, params: Option<&Value>, context: &Context) -> Result<Value, (i64, String)> {
    match method {
        "initialize" => {
            let request = validate(&schemas::INITIALIZE_REQUEST, method, params)?;
            let requested = request["params"]["protocolVersion"].as_str().unwrap_or_default();
            let version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
                requested
            } else {
                LATEST_PROTOCOL_VERSION
            };
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": true } },
                "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION },
            }))
        }
        "ping" => {
            validate(&schemas::PING_REQUEST, method, params)?;
            Ok(json!({}))
        }
        "tools/list" => {
            validate(&schemas::LIST_TOOLS_REQUEST, method, params)?;
            Ok(json!({ "tools": *tools::TOOLS }))
        }
        "tools/call" => call_tool(params, context).await,
        _ => Err((METHOD_NOT_FOUND, "Method not found".into())),
    }
}

async fn call_tool(params: Option<&Value>, context: &Context) -> Result<Value, (i64, String)> {
    let parsed = schemas::CALL_TOOL_REQUEST.parse(Some(&wire_request("tools/call", params)));
    if !parsed.ok() {
        return Err((INVALID_PARAMS, format!("Invalid tools/call request: {}", zod::dump(&parsed.issues))));
    }
    let request = parsed.value.unwrap_or(Value::Null);
    let name = request["params"]["name"].as_str().unwrap_or_default();
    let schema = match tools::lookup(name) {
        Lookup::Found(schema) => schema,
        Lookup::NotFound => return Err((INVALID_PARAMS, format!("Tool {name} not found"))),
        Lookup::Disabled => return Err((INVALID_PARAMS, format!("Tool {name} disabled"))),
    };
    let arguments = request["params"].get("arguments").cloned().unwrap_or_else(|| json!({}));
    let validated = schema.parse(Some(&arguments));
    if !validated.ok() {
        return Ok(tools::validation_error(name, &validated.issues));
    }
    let args = validated.value.unwrap_or_else(|| json!({}));
    match tools::call(name, &args, context).await {
        Some(result) => Ok(result),
        None => Err((INVALID_PARAMS, format!("Invalid tools/call result: {EMPTY_TOOL_RESULT_ISSUES}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modern_versions_compare_as_strings() {
        assert!(is_modern("2026-07-28"));
        assert!(is_modern("latest"));
        assert!(!is_modern("2025-11-25"));
    }

    #[test]
    fn envelope_reports_missing_keys_first() {
        let meta = json!({ PROTOCOL_VERSION_META_KEY: 5 });
        let issues = validate_envelope(meta.as_object().unwrap());
        assert_eq!(issues[0].key, CLIENT_CAPABILITIES_META_KEY);
        assert_eq!(issues[0].problem, "missing");
        assert_eq!(issues[1].problem, "Invalid input: expected string, received number");
    }

    #[test]
    fn responses_keep_the_sdk_key_order() {
        assert_eq!(
            crate::js::stringify(&success(&json!(1), json!({}))),
            r#"{"result":{},"jsonrpc":"2.0","id":1}"#
        );
        assert_eq!(
            crate::js::stringify(&error(&json!("a"), METHOD_NOT_FOUND, "Method not found", None)),
            r#"{"jsonrpc":"2.0","id":"a","error":{"code":-32601,"message":"Method not found"}}"#
        );
    }
}
