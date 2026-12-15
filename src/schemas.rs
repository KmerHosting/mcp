//! The MCP SDK's wire schemas (protocol revisions up to 2025-11-25) that the server validates with.
//!
//! They mirror `@modelcontextprotocol/core` 2.4: the four JSON-RPC message shapes, the `_meta` of a
//! request, and the `params` of the requests this server answers. Key order matters: zod reports
//! issues in the order of a schema's shape.

use std::sync::LazyLock;

use serde_json::{Value, json};

use crate::zod::{Schema, UnknownKeys};

pub const RELATED_TASK_META_KEY: &str = "io.modelcontextprotocol/related-task";
pub const PROTOCOL_VERSION_META_KEY: &str = "io.modelcontextprotocol/protocolVersion";
pub const CLIENT_CAPABILITIES_META_KEY: &str = "io.modelcontextprotocol/clientCapabilities";

fn object(shape: Vec<(&str, Schema)>, unknown_keys: UnknownKeys) -> Schema {
    Schema::Object {
        shape: shape.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        unknown_keys,
    }
}

fn strip(shape: Vec<(&str, Schema)>) -> Schema {
    object(shape, UnknownKeys::Strip)
}

fn loose(shape: Vec<(&str, Schema)>) -> Schema {
    object(shape, UnknownKeys::Loose)
}

fn strict(shape: Vec<(&str, Schema)>) -> Schema {
    object(shape, UnknownKeys::Strict)
}

fn optional(schema: Schema) -> Schema {
    Schema::Optional(Box::new(schema))
}

fn string() -> Schema {
    Schema::String { min: None, max: None }
}

fn int() -> Schema {
    Schema::Number { int: true }
}

fn boolean() -> Schema {
    Schema::Boolean
}

/// `JSONObjectSchema`: `z.record(z.string(), JSONValueSchema)`; every parsed JSON value is a JSON value.
fn json_object() -> Schema {
    Schema::Record(Box::new(Schema::Unknown))
}

fn literal(value: Value) -> Schema {
    Schema::Values(vec![value])
}

/// `RequestIdSchema` and `ProgressTokenSchema`: a string or a safe integer.
fn id() -> Schema {
    Schema::Union(vec![string(), int()])
}

/// `RequestMetaSchema`.
fn request_meta() -> Schema {
    loose(vec![
        ("progressToken", optional(id())),
        (RELATED_TASK_META_KEY, optional(strip(vec![("taskId", string())]))),
    ])
}

/// `BaseRequestParamsSchema` (`params` of a request with nothing but `_meta`).
fn base_params(extra: Vec<(&'static str, Schema)>) -> Vec<(&'static str, Schema)> {
    let mut shape = vec![("_meta", optional(request_meta()))];
    shape.extend(extra);
    shape
}

fn jsonrpc_request() -> Schema {
    strict(vec![
        ("jsonrpc", literal(json!("2.0"))),
        ("id", id()),
        ("method", string()),
        ("params", optional(loose(base_params(Vec::new())))),
    ])
}

fn jsonrpc_notification() -> Schema {
    strict(vec![
        ("jsonrpc", literal(json!("2.0"))),
        ("method", string()),
        ("params", optional(loose(base_params(Vec::new())))),
    ])
}

fn jsonrpc_result() -> Schema {
    strict(vec![
        ("jsonrpc", literal(json!("2.0"))),
        ("id", id()),
        // `ResultSchema`'s `_meta` only ever drops a bad server-info entry, so it never fails.
        ("result", loose(Vec::new())),
    ])
}

fn jsonrpc_error() -> Schema {
    strict(vec![
        ("jsonrpc", literal(json!("2.0"))),
        ("id", optional(id())),
        (
            "error",
            strip(vec![("code", int()), ("message", string()), ("data", optional(Schema::Unknown))]),
        ),
    ])
}

pub static JSONRPC_REQUEST: LazyLock<Schema> = LazyLock::new(jsonrpc_request);
pub static JSONRPC_NOTIFICATION: LazyLock<Schema> = LazyLock::new(jsonrpc_notification);
pub static JSONRPC_RESULT: LazyLock<Schema> = LazyLock::new(jsonrpc_result);
pub static JSONRPC_ERROR: LazyLock<Schema> = LazyLock::new(jsonrpc_error);
/// `JSONRPCMessageSchema`: the union of the four message shapes, in this order.
pub static JSONRPC_MESSAGE: LazyLock<Schema> =
    LazyLock::new(|| Schema::Union(vec![jsonrpc_request(), jsonrpc_notification(), jsonrpc_result(), jsonrpc_error()]));

/// `ImplementationSchema` (`clientInfo`).
fn implementation() -> Schema {
    let icon = strip(vec![
        ("src", string()),
        ("mimeType", optional(string())),
        (
            "sizes",
            optional(Schema::Array {
                item: Box::new(string()),
                min: None,
                max: None,
            }),
        ),
        ("theme", optional(Schema::Values(vec![json!("light"), json!("dark")]))),
    ]);
    strip(vec![
        ("name", string()),
        ("title", optional(string())),
        (
            "icons",
            optional(Schema::Array {
                item: Box::new(icon),
                min: None,
                max: None,
            }),
        ),
        ("version", string()),
        ("websiteUrl", optional(string())),
        ("description", optional(string())),
    ])
}

/// `ElicitationCapabilitySchema`'s preprocess step: `{}` means form elicitation.
fn elicitation_default(value: Option<&Value>) -> Option<Value> {
    match value {
        Some(Value::Object(map)) if map.is_empty() => Some(json!({"form": {}})),
        other => other.cloned(),
    }
}

/// `ClientCapabilitiesSchema`.
fn client_capabilities() -> Schema {
    let form = Schema::Intersection(
        Box::new(strip(vec![("applyDefaults", optional(boolean()))])),
        Box::new(json_object()),
    );
    let elicitation = Schema::Preprocess(
        elicitation_default,
        Box::new(Schema::Intersection(
            Box::new(strip(vec![("form", optional(form)), ("url", optional(json_object()))])),
            Box::new(optional(json_object())),
        )),
    );
    let tasks = loose(vec![
        ("list", optional(json_object())),
        ("cancel", optional(json_object())),
        (
            "requests",
            optional(loose(vec![
                ("sampling", optional(loose(vec![("createMessage", optional(json_object()))]))),
                ("elicitation", optional(loose(vec![("create", optional(json_object()))]))),
            ])),
        ),
    ]);
    strip(vec![
        ("experimental", optional(Schema::Record(Box::new(json_object())))),
        (
            "sampling",
            optional(strip(vec![
                ("context", optional(json_object())),
                ("tools", optional(json_object())),
            ])),
        ),
        ("elicitation", optional(elicitation)),
        ("roots", optional(strip(vec![("listChanged", optional(boolean()))]))),
        ("tasks", optional(tasks)),
        ("extensions", optional(Schema::Record(Box::new(json_object())))),
    ])
}

/// A spec request as the protocol layer validates it: `{ method, params }`, so paths start at `params`.
fn request(params: Schema) -> Schema {
    strip(vec![("method", string()), ("params", params)])
}

/// `InitializeRequestSchema`.
pub static INITIALIZE_REQUEST: LazyLock<Schema> = LazyLock::new(|| {
    request(strip(base_params(vec![
        ("protocolVersion", string()),
        ("capabilities", client_capabilities()),
        ("clientInfo", implementation()),
    ])))
});

/// `PingRequestSchema`.
pub static PING_REQUEST: LazyLock<Schema> = LazyLock::new(|| request(optional(strip(base_params(Vec::new())))));

/// `ListToolsRequestSchema` (a paginated request).
pub static LIST_TOOLS_REQUEST: LazyLock<Schema> =
    LazyLock::new(|| request(optional(strip(base_params(vec![("cursor", optional(string()))])))));

/// `CallToolRequestSchema`.
pub static CALL_TOOL_REQUEST: LazyLock<Schema> = LazyLock::new(|| {
    request(strip(base_params(vec![
        ("task", optional(strip(vec![("ttl", optional(Schema::Number { int: false }))]))),
        ("name", string()),
        ("arguments", optional(Schema::Record(Box::new(Schema::Unknown)))),
    ])))
});

/// The 2026-07-28 `RequestMetaEnvelopeSchema`, reduced to what decides its first issue here: the
/// protocol version must be a string and the client capabilities an object.
pub static ENVELOPE_META: LazyLock<Schema> = LazyLock::new(|| {
    loose(vec![
        ("progressToken", optional(id())),
        (PROTOCOL_VERSION_META_KEY, string()),
        ("io.modelcontextprotocol/clientInfo", optional(implementation())),
        (CLIENT_CAPABILITIES_META_KEY, loose(Vec::new())),
    ])
});
