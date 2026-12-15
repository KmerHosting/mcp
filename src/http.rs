//! The Streamable HTTP transport: OAuth discovery and proxy, bearer authentication, and `/mcp`.
//!
//! `/mcp` follows the SDK's `createMcpHandler(..., { legacy: "stateless" })`: every POST is classified
//! (JSON-RPC shape, protocol version header, 2026-07-28 `_meta` envelope), then served statelessly
//! by a fresh server, which streams its responses as Server-Sent Events in completion order.

use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::client::{self, Client};
use crate::js;
use crate::protocol::{self, Kind};
use crate::schemas::{self, PROTOCOL_VERSION_META_KEY};
use crate::tools::{self, Context};

/// `DEFAULT_MAX_REQUEST_BODY_SIZE`: 4 MiB.
pub const MAX_REQUEST_BODY_SIZE: usize = 4 * 1024 * 1024;
/// `MAX_BATCH_SIZE`.
pub const MAX_BATCH_SIZE: usize = 100;
/// `DEFAULT_SSE_KEEP_ALIVE_MS`.
pub const KEEP_ALIVE: Duration = Duration::from_secs(15);

const DEFAULT_PUBLIC_URL: &str = "https://mcp.kmerhosting.com";
pub const DEFAULT_AUTHORIZE_URL: &str = "https://dash.kmerhosting.com/oauth/authorize";
const JSON_UTF8: &str = "application/json; charset=utf-8";
/// `Response.json(...)` in Bun.
const RESPONSE_JSON: &str = "application/json;charset=utf-8";
const EXPOSE_HEADERS: &str = "MCP-Session-Id, WWW-Authenticate";

/// The server's environment, read once at startup.
#[derive(Clone)]
pub struct Config {
    /// `MCP_PUBLIC_URL` (default `https://mcp.kmerhosting.com`), without trailing slashes.
    pub public_url: String,
    /// `MCP_AUTHORIZE_URL` (default the dashboard's `/oauth/authorize`): where clients send people
    /// to approve access. A test copy points it to its test dashboard (DEPLOY-TEST.md).
    pub authorize_url: String,
    /// `KMERHOSTING_OAUTH_BACKEND_URL`, without trailing slashes; empty when unset.
    pub oauth_backend: String,
    /// `KMERHOSTING_API_URL`.
    pub api_url: Option<String>,
    /// `KMERHOSTING_DOMAIN_SEARCH_URL`.
    pub search_url: Option<String>,
    pub http: reqwest::Client,
}

impl Config {
    pub fn from_env() -> Self {
        let non_empty = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        Config {
            public_url: non_empty("MCP_PUBLIC_URL")
                .unwrap_or_else(|| DEFAULT_PUBLIC_URL.into())
                .trim_end_matches('/')
                .to_string(),
            authorize_url: non_empty("MCP_AUTHORIZE_URL").unwrap_or_else(|| DEFAULT_AUTHORIZE_URL.into()),
            oauth_backend: non_empty("KMERHOSTING_OAUTH_BACKEND_URL")
                .unwrap_or_default()
                .trim_end_matches('/')
                .to_string(),
            api_url: std::env::var("KMERHOSTING_API_URL").ok(),
            search_url: std::env::var("KMERHOSTING_DOMAIN_SEARCH_URL").ok(),
            http: client::http_client(),
        }
    }

    fn context(&self, api_key: String) -> Context {
        Context {
            api: Client::new(api_key, self.api_url.clone(), self.http.clone()),
            http: self.http.clone(),
            search_url: self.search_url.clone(),
        }
    }
}

/// Every route; the handler dispatches on the path itself, as the TypeScript `fetch` handler did.
pub fn router(config: Config) -> Router {
    Router::new().fallback(handle).with_state(Arc::new(config))
}

/// A header's value as `Headers#get` returns it: every value joined with `", "`, bytes read as Latin-1.
fn header_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let values: Vec<String> = headers
        .get_all(name)
        .iter()
        .map(|v| v.as_bytes().iter().map(|b| char::from(*b)).collect())
        .collect();
    if values.is_empty() { None } else { Some(values.join(", ")) }
}

fn response(status: u16, headers: &[(&str, &str)], body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) = (HeaderName::try_from(*name), HeaderValue::try_from(*value)) {
            response.headers_mut().append(name, value);
        }
    }
    response
}

/// `jsonResponse(body, status, extra)`.
fn json_response(body: &Value, status: u16, extra: &[(&str, &str)]) -> Response {
    let mut headers = vec![("content-type", JSON_UTF8), ("cache-control", "no-store")];
    headers.extend_from_slice(extra);
    response(status, &headers, Body::from(js::stringify(body)))
}

/// `jsonRpcErrorResponse(...)`: the classifier's errors (`{"jsonrpc","error","id"}`, `Response.json`).
fn rpc_error_response(status: u16, code: i64, message: &str, data: Option<Value>, id: &Value) -> Response {
    let body = protocol::transport_error(id, code, message, data);
    let mut headers = vec![("content-type", RESPONSE_JSON)];
    if status == 405 {
        headers.push(("allow", "POST"));
    }
    response(status, &headers, Body::from(js::stringify(&body)))
}

/// `createJsonErrorResponse(...)`: the legacy transport's errors (always `"id": null`).
fn transport_error_response(status: u16, code: i64, message: &str) -> Response {
    let body = protocol::transport_error(&Value::Null, code, message, None);
    response(status, &[("content-type", "application/json")], Body::from(js::stringify(&body)))
}

async fn handle(State(config): State<Arc<Config>>, request: Request) -> Response {
    let pathname = pathname(request.uri());
    if request.method() == Method::OPTIONS {
        return response(
            204,
            &[
                ("access-control-allow-origin", "*"),
                (
                    "access-control-allow-headers",
                    "Authorization, Content-Type, MCP-Protocol-Version, MCP-Session-Id",
                ),
                ("access-control-allow-methods", "GET, POST, DELETE, OPTIONS"),
                ("access-control-expose-headers", EXPOSE_HEADERS),
            ],
            Body::empty(),
        );
    }
    let public = &config.public_url;
    match pathname.as_str() {
        "/health" => {
            return json_response(
                &json!({"status": "ok", "service": "kmerhosting-mcp", "transport": "streamable-http"}),
                200,
                &[],
            );
        }
        "/.well-known/oauth-protected-resource" | "/.well-known/oauth-protected-resource/mcp" => {
            return json_response(
                &json!({
                    "resource": format!("{public}/mcp"),
                    "authorization_servers": [public],
                    "scopes_supported": tools::SUPPORTED_SCOPES,
                }),
                200,
                &[],
            );
        }
        "/.well-known/oauth-authorization-server" => {
            return json_response(
                &json!({
                    "issuer": public,
                    "authorization_endpoint": config.authorize_url,
                    "token_endpoint": format!("{public}/oauth/token"),
                    "registration_endpoint": format!("{public}/oauth/register"),
                    "revocation_endpoint": format!("{public}/oauth/revoke"),
                    "response_types_supported": ["code"],
                    "grant_types_supported": ["authorization_code", "refresh_token"],
                    "code_challenge_methods_supported": ["S256"],
                    "scopes_supported": tools::SUPPORTED_SCOPES,
                    "token_endpoint_auth_methods_supported": ["none"],
                }),
                200,
                &[],
            );
        }
        "/oauth/register" | "/oauth/token" | "/oauth/revoke" => return proxy_oauth(&config, request, &pathname).await,
        "/mcp" => {}
        _ => return json_response(&json!({"error": "not_found", "message": "Not found."}), 404, &[]),
    }
    let challenge = format!("Bearer resource_metadata=\"{public}/.well-known/oauth-protected-resource\"");
    let Some(token) = bearer_token(request.headers()) else {
        return json_response(
            &json!({"error": "invalid_token", "message": "OAuth bearer token required."}),
            401,
            &[("www-authenticate", &challenge)],
        );
    };
    if token.starts_with("kh_oauth_") && !oauth_token_active(&config, &token).await {
        return json_response(
            &json!({"error": "invalid_token", "message": "The OAuth access token is invalid, revoked, or expired."}),
            401,
            &[("www-authenticate", &challenge)],
        );
    }
    let mut response = serve_mcp(&config, request, token).await;
    response
        .headers_mut()
        .insert("access-control-expose-headers", HeaderValue::from_static(EXPOSE_HEADERS));
    response
}

/// `new URL(request.url).pathname`: the path with dot segments resolved, percent-encoding kept.
fn pathname(uri: &axum::http::Uri) -> String {
    url::Url::parse("http://localhost")
        .and_then(|base| base.join(uri.path()))
        .map(|url| url.path().to_string())
        .unwrap_or_else(|_| uri.path().to_string())
}

/// `bearerToken(request)`: `/^Bearer\s+(kh_(?:live|oauth)_[A-Za-z0-9_-]+)$/i`.
pub fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = header_value(headers, "authorization")?;
    let scheme = value.get(..6)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let rest = &value[6..];
    let token = rest.trim_start_matches(is_js_space);
    if token.len() == rest.len() {
        return None;
    }
    let lower = token.to_ascii_lowercase();
    let body = lower.strip_prefix("kh_live_").or_else(|| lower.strip_prefix("kh_oauth_"))?;
    let valid = !body.is_empty() && body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    valid.then(|| token.to_string())
}

/// JavaScript's `\s`.
fn is_js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{FEFF}'
}

/// `oauthTokenActive(token)`: RFC 7662 introspection at the OAuth backend.
async fn oauth_token_active(config: &Config, token: &str) -> bool {
    if config.oauth_backend.is_empty() {
        return false;
    }
    let body: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("token", token)
        .finish();
    let Ok(url) = client::fetch_url(&format!("{}/introspect", config.oauth_backend)) else {
        return false;
    };
    let sent = config
        .http
        .post(url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(body)
        .send()
        .await;
    let Ok(response) = sent else { return false };
    if !response.status().is_success() {
        return false;
    }
    let Ok(bytes) = response.bytes().await else { return false };
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|payload| payload.get("active").cloned())
        == Some(Value::Bool(true))
}

/// `proxyOAuth(request, path)`: forwards `/oauth/{register,token,revoke}` to the OAuth backend
/// without the `/oauth` prefix (and without the query string).
async fn proxy_oauth(config: &Config, request: Request, path: &str) -> Response {
    if config.oauth_backend.is_empty() {
        return json_response(
            &json!({"error": "server_configuration_error", "message": "OAuth backend is not configured."}),
            503,
            &[],
        );
    }
    let backend_path = path.strip_prefix("/oauth").unwrap_or(path);
    let (parts, body) = request.into_parts();
    let content_type = header_value(&parts.headers, "content-type")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "application/json".into());
    let Ok(url) = client::fetch_url(&format!("{}{}", config.oauth_backend, backend_path)) else {
        return server_error("fetch() URL is invalid");
    };
    let Ok(method) = reqwest::Method::from_bytes(parts.method.as_str().as_bytes()) else {
        return server_error("invalid method");
    };
    let mut upstream = config
        .http
        .request(method, url.clone())
        .header("Content-Type", content_type)
        .header("Accept", "application/json");
    if parts.method != Method::GET && parts.method != Method::HEAD {
        match axum::body::to_bytes(body, usize::MAX).await {
            Ok(bytes) => upstream = upstream.body(bytes),
            Err(error) => return server_error(&error.to_string()),
        }
    }
    let answer = match upstream.send().await {
        Ok(answer) => answer,
        Err(error) => {
            let message = match client::fetch_error(&error, &url) {
                client::ToolError::Message(message) => message,
                client::ToolError::Api(error) => error.message,
            };
            return server_error(&message);
        }
    };
    let status = answer.status().as_u16();
    let mut headers = HeaderMap::new();
    for (name, value) in answer.headers() {
        if name == header::CONTENT_ENCODING || name == header::CONTENT_LENGTH || name == header::TRANSFER_ENCODING {
            continue;
        }
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_str().as_bytes()),
            HeaderValue::from_bytes(value.as_bytes()),
        ) {
            headers.append(name, value);
        }
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static("content-type"));
    let mut response = Response::new(Body::from_stream(answer.bytes_stream()));
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    *response.headers_mut() = headers;
    response
}

/// What Bun answers when a `fetch` handler throws (in production mode), after logging the error.
fn server_error(message: &str) -> Response {
    eprintln!("error: {message}");
    response(500, &[("content-type", "text/plain")], Body::from("Something went wrong!"))
}

/// `isJsonContentType(header)`: the media type, without parameters, is `application/json`.
fn is_json_content_type(value: Option<&str>) -> bool {
    let Some(value) = value else { return false };
    if value == "application/json" {
        return true;
    }
    let essence = value.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    essence == "application/json" && !value[value.find(';').unwrap_or(value.len())..].contains(',')
}

/// `stripHttpOws`: leading and trailing spaces and tabs.
fn strip_ows(value: &str) -> &str {
    value.trim_matches(|c| c == ' ' || c == '\t')
}

/// The standard MCP headers, as the classifier reads them.
struct StandardHeaders {
    protocol_version: Option<String>,
    method: Option<String>,
    name: Option<String>,
}

impl StandardHeaders {
    fn read(headers: &HeaderMap) -> Self {
        let get = |name: &str| header_value(headers, name).map(|v| strip_ows(&v).to_string());
        StandardHeaders {
            protocol_version: get("mcp-protocol-version"),
            method: get("mcp-method"),
            name: get("mcp-name"),
        }
    }
}

/// `echoableRequestId(body)`.
fn echoable_id(body: &Value) -> Value {
    let Value::Object(map) = body else { return Value::Null };
    if !matches!(map.get("method"), Some(Value::String(_))) {
        return Value::Null;
    }
    match map.get("id") {
        Some(id @ (Value::String(_) | Value::Number(_))) => id.clone(),
        _ => Value::Null,
    }
}

/// The classifier's verdict on a POST body.
enum Route {
    Reject {
        status: u16,
        code: i64,
        message: String,
        data: Option<Value>,
    },
    Legacy,
    /// A request or notification of the 2026-07-28 era; `revision` is the version it names.
    Modern {
        revision: Option<String>,
        request: bool,
    },
}

fn reject(status: u16, code: i64, message: impl Into<String>, data: Option<Value>) -> Route {
    Route::Reject {
        status,
        code,
        message: message.into(),
        data,
    }
}

fn mismatch(header: &str, body: String) -> Route {
    let message = format!("Bad Request: the request headers and body disagree: {body}");
    reject(
        400,
        protocol::HEADER_MISMATCH,
        message,
        Some(json!({"mismatch": {"header": header, "body": body}})),
    )
}

/// `classifyInboundRequest` for a POST with a JSON body.
fn classify(body: &Value, headers: &StandardHeaders) -> Route {
    if let Value::Array(items) = body {
        if items.is_empty() {
            return reject(400, protocol::INVALID_REQUEST, "Bad Request: empty JSON-RPC batch", None);
        }
        for item in items {
            if protocol::has_envelope_claim(item.get("params")) {
                return reject(
                    400,
                    protocol::INVALID_REQUEST,
                    "Bad Request: JSON-RPC batches may not contain requests for protocol revision 2026-07-28 or later",
                    None,
                );
            }
            if matches!(protocol::kind(item), Kind::Invalid) {
                return reject(
                    400,
                    protocol::INVALID_REQUEST,
                    "Bad Request: JSON-RPC batch contains an invalid message",
                    None,
                );
            }
        }
        return Route::Legacy;
    }
    match protocol::kind(body) {
        Kind::Response => Route::Legacy,
        Kind::Request(map) => classify_request(map, headers),
        Kind::Notification(map) => classify_notification(map, headers),
        Kind::Invalid => reject(
            400,
            protocol::INVALID_REQUEST,
            "Bad Request: the request body is not a valid JSON-RPC message",
            None,
        ),
    }
}

fn classify_request(body: &serde_json::Map<String, Value>, headers: &StandardHeaders) -> Route {
    let params = body.get("params");
    let method = body.get("method").and_then(Value::as_str).unwrap_or_default();
    let header_version = headers.protocol_version.as_deref();
    let header_modern = header_version.is_some_and(protocol::is_modern);
    if method == "initialize" && !protocol::carries_valid_modern_claim(params) {
        if header_modern {
            return mismatch(
                header_version.unwrap_or_default(),
                "an initialize request (legacy handshake) was sent with a modern MCP-Protocol-Version header".into(),
            );
        }
        return Route::Legacy;
    }
    if protocol::has_envelope_claim(params) {
        let meta = protocol::request_meta(params);
        if let Some(issue) = meta.map(protocol::validate_envelope).and_then(|issues| issues.into_iter().next()) {
            return reject(
                400,
                protocol::INVALID_PARAMS,
                format!(
                    "Invalid _meta envelope for protocol revision 2026-07-28: {}: {}",
                    issue.key, issue.problem
                ),
                Some(json!({"envelope": {"key": issue.key, "problem": issue.problem}})),
            );
        }
        let claimed = protocol::envelope_claim_version(params);
        if let (Some(header), Some(claimed)) = (header_version, claimed)
            && header != claimed
        {
            return mismatch(
                header,
                format!("the body envelope names protocol version {claimed} but the MCP-Protocol-Version header names {header}"),
            );
        }
        if let Some(header) = headers.method.as_deref()
            && header != method
        {
            return mismatch(
                header,
                format!("the body names method {method} but the Mcp-Method header names {header}"),
            );
        }
        return Route::Modern {
            revision: claimed.map(str::to_string),
            request: true,
        };
    }
    if header_modern {
        let header = header_version.unwrap_or_default();
        let meta = protocol::request_meta(params);
        let missing: Vec<String> = match meta {
            None => vec!["_meta".into()],
            Some(meta) => {
                let missing: Vec<String> = protocol::validate_envelope(meta)
                    .into_iter()
                    .filter(|i| i.problem == "missing")
                    .map(|i| i.key)
                    .collect();
                if missing.is_empty() {
                    vec![PROTOCOL_VERSION_META_KEY.into()]
                } else {
                    missing
                }
            }
        };
        return reject(
            400,
            protocol::INVALID_PARAMS,
            format!(
                "Invalid params: the MCP-Protocol-Version header names protocol revision {header}, but the request is missing the required per-request envelope key(s): {}",
                missing.join(", ")
            ),
            Some(json!({"envelope": {"missing": missing}})),
        );
    }
    Route::Legacy
}

fn classify_notification(body: &serde_json::Map<String, Value>, headers: &StandardHeaders) -> Route {
    let params = body.get("params");
    let method = body.get("method").and_then(Value::as_str).unwrap_or_default();
    let header_version = headers.protocol_version.as_deref();
    let method_mismatch = || {
        headers.method.as_deref().filter(|header| *header != method).map(|header| {
            mismatch(
                header,
                format!("the notification body names method {method} but the Mcp-Method header names {header}"),
            )
        })
    };
    if protocol::has_envelope_claim(params) {
        let Some(claimed) = protocol::envelope_claim_version(params) else {
            let issue = protocol::request_meta(params)
                .map(protocol::validate_envelope)
                .and_then(|issues| issues.into_iter().find(|i| i.key == PROTOCOL_VERSION_META_KEY))
                .unwrap_or(protocol::EnvelopeIssue {
                    key: PROTOCOL_VERSION_META_KEY.into(),
                    problem: "expected a protocol version string".into(),
                });
            return reject(
                400,
                protocol::INVALID_PARAMS,
                format!(
                    "Invalid _meta envelope for protocol revision 2026-07-28: {}: {}",
                    issue.key, issue.problem
                ),
                Some(json!({"envelope": {"key": issue.key, "problem": issue.problem}})),
            );
        };
        if let Some(header) = header_version
            && header != claimed
        {
            return mismatch(
                header,
                format!("the notification envelope names protocol version {claimed} but the MCP-Protocol-Version header names {header}"),
            );
        }
        if protocol::is_modern(claimed)
            && let Some(rejection) = method_mismatch()
        {
            return rejection;
        }
        return Route::Modern {
            revision: Some(claimed.into()),
            request: false,
        };
    }
    if let Some(header) = header_version.filter(|h| protocol::is_modern(h)) {
        if let Some(rejection) = method_mismatch() {
            return rejection;
        }
        return Route::Modern {
            revision: Some(header.into()),
            request: false,
        };
    }
    Route::Legacy
}

/// Reads and discards a rejected request body (up to a bound and a few seconds) so that the client,
/// still sending it, gets the error response instead of a reset connection, as with Bun.
async fn drain(body: Body) {
    const DRAIN_LIMIT: usize = 4 * MAX_REQUEST_BODY_SIZE;
    let mut stream = body.into_data_stream();
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        let mut seen = 0;
        while let Some(Ok(chunk)) = stream.next().await {
            seen += chunk.len();
            if seen > DRAIN_LIMIT {
                break;
            }
        }
    })
    .await;
}

/// The `/mcp` endpoint, after authentication.
async fn serve_mcp(config: &Config, request: Request, token: String) -> Response {
    let (parts, body) = request.into_parts();
    let content_type = header_value(&parts.headers, "content-type");
    if parts.method != Method::POST {
        return rpc_error_response(405, protocol::CONNECTION_CLOSED, "Method not allowed.", None, &Value::Null);
    }
    if !is_json_content_type(content_type.as_deref()) {
        eprintln!("MCP HTTP error: Unsupported Media Type: Content-Type must be application/json");
        return rpc_error_response(
            415,
            protocol::CONNECTION_CLOSED,
            "Unsupported Media Type: Content-Type must be application/json",
            None,
            &Value::Null,
        );
    }
    let too_large = || {
        rpc_error_response(
            413,
            protocol::CONNECTION_CLOSED,
            &format!("Payload Too Large: Request body must not exceed {MAX_REQUEST_BODY_SIZE} bytes"),
            None,
            &Value::Null,
        )
    };
    let declared = header_value(&parts.headers, "content-length")
        .map(|v| js::to_number(&v))
        .unwrap_or(0.0);
    if declared > MAX_REQUEST_BODY_SIZE as f64 {
        drain(body).await;
        return too_large();
    }
    let bytes = match axum::body::to_bytes(body, MAX_REQUEST_BODY_SIZE).await {
        Ok(bytes) => bytes,
        Err(error) if is_length_limit(&error) => return too_large(),
        Err(_) => {
            return rpc_error_response(
                400,
                protocol::PARSE_ERROR,
                "Parse error: the request body could not be read",
                None,
                &Value::Null,
            );
        }
    };
    let text = decode(&bytes);
    let accepts = accepts_json_and_sse(&parts.headers);
    let parsed = if text.is_empty() {
        None
    } else {
        serde_json::from_str::<Value>(&text).ok()
    };
    let Some(body) = parsed else {
        // No JSON body: the legacy transport answers (Accept first, then the parse error).
        if !accepts {
            return not_acceptable();
        }
        eprintln!("MCP HTTP error: JSON Parse error");
        return transport_error_response(400, protocol::PARSE_ERROR, "Parse error: Invalid JSON");
    };
    let headers = StandardHeaders::read(&parts.headers);
    match classify(&body, &headers) {
        Route::Reject {
            status,
            code,
            message,
            data,
        } => {
            eprintln!("MCP HTTP error: Rejected inbound request: {message}");
            rpc_error_response(status, code, &message, data, &echoable_id(&body))
        }
        Route::Modern { revision, request } => serve_modern(&body, revision, request, &headers),
        Route::Legacy => {
            if !accepts {
                return not_acceptable();
            }
            serve_legacy(config, body, &parts.headers, token)
        }
    }
}

fn is_length_limit(error: &axum::Error) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(cause) = source {
        if cause.to_string().contains("length limit exceeded") {
            return true;
        }
        source = cause.source();
    }
    false
}

/// `TextDecoder#decode`: UTF-8 with replacement characters, without a leading BOM.
fn decode(bytes: &Bytes) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_string()
}

fn accepts_json_and_sse(headers: &HeaderMap) -> bool {
    header_value(headers, "accept").is_some_and(|accept| accept.contains("application/json") && accept.contains("text/event-stream"))
}

fn not_acceptable() -> Response {
    let message = "Not Acceptable: Client must accept both application/json and text/event-stream";
    eprintln!("MCP HTTP error: {message}");
    transport_error_response(406, protocol::CONNECTION_CLOSED, message)
}

/// A request or notification of the 2026-07-28 era. Notifications are accepted and dropped, as the
/// TypeScript server did; requests get the standard header checks, then `UnsupportedProtocolVersion`
/// (this port serves the legacy era only; see PORTING.md).
fn serve_modern(body: &Value, revision: Option<String>, request: bool, headers: &StandardHeaders) -> Response {
    let id = echoable_id(body);
    let revision = revision.unwrap_or_else(|| "unknown".into());
    let unsupported = |revision: &str| {
        let (code, message, data) = protocol::unsupported_modern_request(revision);
        eprintln!("MCP HTTP error: {message}");
        rpc_error_response(400, code, &message, Some(data), &id)
    };
    if revision != protocol::MODERN_PROTOCOL_VERSION {
        return unsupported(&revision);
    }
    if !request {
        return response(202, &[], Body::empty());
    }
    let method = body.get("method").and_then(Value::as_str).unwrap_or_default();
    let rejection = if headers.protocol_version.is_none() {
        Some((
            "(missing)".to_string(),
            format!("the body envelope names protocol version {revision} but the required MCP-Protocol-Version header is absent"),
        ))
    } else if headers.method.is_none() {
        Some((
            "(missing)".to_string(),
            format!("the body names method {method} but the required Mcp-Method header is absent"),
        ))
    } else {
        let field = match method {
            "tools/call" | "prompts/get" => Some("name"),
            "resources/read" => Some("uri"),
            "tasks/get" | "tasks/update" | "tasks/cancel" => Some("taskId"),
            _ => None,
        };
        let value = field.and_then(|f| body.get("params").and_then(|p| p.get(f)).and_then(Value::as_str));
        match (field, value, headers.name.as_deref()) {
            (Some(field), Some(value), None) => Some((
                "(missing)".to_string(),
                format!("the body carries params.{field}=\"{value}\" but the required Mcp-Name header is absent"),
            )),
            (Some(field), Some(value), Some(header)) if header != value => Some((
                header.to_string(),
                format!("the body carries params.{field}=\"{value}\" but the Mcp-Name header names \"{header}\""),
            )),
            _ => None,
        }
    };
    if let Some((header, message)) = rejection {
        let Route::Reject {
            status,
            code,
            message,
            data,
        } = mismatch(&header, message)
        else {
            unreachable!()
        };
        return rpc_error_response(status, code, &message, data, &id);
    }
    unsupported(&revision)
}

/// `isInitializeRequest(message)`.
fn is_initialize_request(message: &Value) -> bool {
    message.get("method").and_then(Value::as_str) == Some("initialize") && schemas::INITIALIZE_REQUEST.accepts(Some(message))
}

/// The legacy stateless transport: one fresh server for this POST, responses streamed over SSE.
fn serve_legacy(config: &Config, body: Value, headers: &HeaderMap, token: String) -> Response {
    let messages = match body {
        Value::Array(items) if items.len() > MAX_BATCH_SIZE => {
            let message = format!("Invalid Request: Batch must not exceed {MAX_BATCH_SIZE} messages");
            eprintln!("MCP HTTP error: {message}");
            return transport_error_response(400, protocol::INVALID_REQUEST, &message);
        }
        Value::Array(items) => items,
        other => vec![other],
    };
    let initializing = messages.iter().any(is_initialize_request);
    if initializing && messages.len() > 1 {
        let message = "Invalid Request: Only one initialization request is allowed";
        eprintln!("MCP HTTP error: {message}");
        return transport_error_response(400, protocol::INVALID_REQUEST, message);
    }
    if !initializing
        && let Some(version) = header_value(headers, "mcp-protocol-version")
        && !protocol::SUPPORTED_PROTOCOL_VERSIONS.contains(&version.as_str())
    {
        let message = format!(
            "Bad Request: Unsupported protocol version: {version} (supported versions: {})",
            protocol::SUPPORTED_PROTOCOL_VERSIONS.join(", ")
        );
        eprintln!("MCP HTTP error: {message}");
        return transport_error_response(400, protocol::CONNECTION_CLOSED, &message);
    }
    let requests: Vec<serde_json::Map<String, Value>> = messages
        .into_iter()
        .filter_map(|message| match message {
            Value::Object(map) if schemas::JSONRPC_REQUEST.accepts(Some(&Value::Object(map.clone()))) => Some(map),
            _ => None,
        })
        .collect();
    if requests.is_empty() {
        return response(202, &[], Body::empty());
    }
    let context = config.context(token);
    let (sender, receiver) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
    tokio::spawn(stream_responses(requests, context, sender));
    response(
        200,
        &[
            ("content-type", "text/event-stream"),
            ("cache-control", "no-cache, no-transform"),
            ("connection", "keep-alive"),
            ("x-accel-buffering", "no"),
        ],
        Body::from_stream(ReceiverStream::new(receiver)),
    )
}

/// Answers every request and sends each response as an SSE `message` event as soon as it is ready
/// (handlers that need no I/O answer in message order), with a keep-alive comment every 15 s.
async fn stream_responses(
    requests: Vec<serde_json::Map<String, Value>>,
    context: Context,
    sender: mpsc::Sender<Result<Bytes, std::io::Error>>,
) {
    let event = |response: Value| Ok(Bytes::from(format!("event: message\ndata: {}\n\n", js::stringify(&response))));
    let context = Arc::new(context);
    let mut pending = FuturesUnordered::new();
    for request in requests {
        let context = context.clone();
        let mut answer = Box::pin(async move { protocol::handle_request(&request, &context).await });
        match futures_util::poll!(answer.as_mut()) {
            Poll::Ready(response) => {
                if sender.send(event(response)).await.is_err() {
                    return;
                }
            }
            Poll::Pending => pending.push(answer),
        }
    }
    let mut keep_alive = tokio::time::interval_at(tokio::time::Instant::now() + KEEP_ALIVE, KEEP_ALIVE);
    while !pending.is_empty() {
        tokio::select! {
            Some(response) = pending.next() => {
                if sender.send(event(response)).await.is_err() {
                    return;
                }
            }
            _ = keep_alive.tick() => {
                if sender.send(Ok(Bytes::from_static(b": keepalive\n\n"))).await.is_err() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", HeaderValue::from_str(value).unwrap());
        headers
    }

    #[test]
    fn parses_bearer_tokens_like_the_typescript_regex() {
        assert_eq!(bearer_token(&auth("Bearer kh_live_abc")), Some("kh_live_abc".into()));
        assert_eq!(bearer_token(&auth("bearer  kh_oauth_a-b_c")), Some("kh_oauth_a-b_c".into()));
        assert_eq!(bearer_token(&auth("BEARER\tKH_LIVE_X")), Some("KH_LIVE_X".into()));
        for value in [
            "Bearer kh_test_abc",
            "Basic kh_live_abc",
            "Bearer kh_live_",
            "Bearer kh_live_a b",
            "Bearerkh_live_a",
            "Bearer kh_live_a.b",
        ] {
            assert_eq!(bearer_token(&auth(value)), None, "{value}");
        }
    }

    #[test]
    fn json_content_types() {
        assert!(is_json_content_type(Some("application/json")));
        assert!(is_json_content_type(Some("Application/JSON; charset=utf-8")));
        assert!(!is_json_content_type(Some("application/json-patch+json")));
        assert!(!is_json_content_type(Some("text/plain")));
        assert!(!is_json_content_type(None));
    }

    #[test]
    fn resolves_dot_segments_in_paths() {
        assert_eq!(pathname(&"/mcp/../health?x=1".parse().unwrap()), "/health");
        assert_eq!(pathname(&"/mcp/".parse().unwrap()), "/mcp/");
    }
}
