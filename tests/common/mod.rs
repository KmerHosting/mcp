//! A local server standing in for the KmerHosting API, the public domain search and the OAuth
//! backend, with the same rules as the mock in `scripts/typescript-golden.ts` (keep both in sync),
//! and helpers to run the built binary.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::Write as _;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

/// Headers of upstream requests that the fixture records.
const RECORDED_UPSTREAM_HEADERS: [&str; 4] = ["accept", "authorization", "content-type", "idempotency-key"];

const ECHO_EXTRAS: &str = r#""price":1.50,"big":1e21,"small":1e-7,"neg":-0,"exp":2.5E+3,"text":"é✓😀 ""#;

/// Replaces every UUID v4 in `text` with `<uuid>`.
pub fn normalize(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 36 <= bytes.len() && text.is_char_boundary(i + 36) && is_uuid_v4(&text[i..i + 36]) {
            out.push_str("<uuid>");
            i += 36;
        } else {
            let c = text[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

fn is_uuid_v4(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    let lengths = [8, 4, 4, 4, 12];
    groups.len() == 5
        && groups
            .iter()
            .zip(lengths)
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        && groups[2].starts_with('4')
        && matches!(groups[3].as_bytes()[0], b'8' | b'9' | b'a' | b'b')
}

#[derive(Clone)]
pub struct Mock {
    pub base: String,
    upstream: Arc<Mutex<Vec<Value>>>,
}

impl Mock {
    pub async fn start() -> Self {
        let upstream = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new().fallback(handle).with_state(upstream.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Mock {
            base: format!("http://{addr}"),
            upstream,
        }
    }

    /// The upstream requests recorded since the last call, with the mock's base written `{{MOCK}}`.
    pub fn take(&self) -> Vec<Value> {
        std::mem::take(&mut *self.upstream.lock().unwrap())
    }

    pub fn symbolic(&self, text: &str) -> String {
        normalize(&text.replace(&self.base, "{{MOCK}}"))
    }

    pub fn concrete(&self, text: &str) -> String {
        text.replace("{{MOCK}}", &self.base)
    }
}

fn reply(status: u16, headers: &[(&str, &str)], body: impl Into<Body>) -> Response {
    let mut response = Response::new(body.into());
    *response.status_mut() = StatusCode::from_u16(status).unwrap();
    for (name, value) in headers {
        response.headers_mut().append(
            HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_str(value).unwrap(),
        );
    }
    response
}

fn text(status: u16, body: &str) -> Response {
    reply(status, &[("content-type", "text/plain;charset=utf-8")], body.to_string())
}

fn json_reply(status: u16, body: &str) -> Response {
    reply(status, &[("content-type", "application/json")], body.to_string())
}

/// `Response.json(value, { status })` in Bun.
fn bun_json(status: u16, value: Value) -> Response {
    reply(status, &[("content-type", "application/json;charset=utf-8")], value.to_string())
}

fn api(method: &str, path: &str, body: Option<&str>) -> Response {
    if path.contains("err-404") {
        return reply(
            404,
            &[("content-type", "application/json"), ("x-request-id", "req_header")],
            r#"{"error":{"code":"not_found","message":"Service not found.","request_id":"req_body"}}"#,
        );
    }
    if path.contains("err-500") {
        return reply(500, &[("content-type", "text/plain")], "upstream exploded");
    }
    if path.contains("err-hdr") {
        return reply(
            409,
            &[("content-type", "application/json"), ("x-request-id", "req_hdr_only")],
            r#"{"error":{}}"#,
        );
    }
    if path.contains("err-empty") {
        return reply(502, &[], Body::empty());
    }
    if path.contains("err-odd") {
        return reply(
            422,
            &[("content-type", "application/json"), ("x-request-id", "")],
            r#"{"error":{"code":42,"message":{"a":1},"request_id":0}}"#,
        );
    }
    if path.contains("err-array-msg") {
        return text(400, r#"{"error":{"message":["a","b"],"code":null,"request_id":"r"}}"#);
    }
    if path.contains("ok-empty") {
        return reply(200, &[], Body::empty());
    }
    if path.contains("ok-204") {
        return reply(204, &[], Body::empty());
    }
    if path.contains("ok-text") {
        return text(200, "plain text body");
    }
    if path.contains("ok-array") {
        return text(200, r#"[1,"two",{"3":3,"b":2,"a":1}]"#);
    }
    if path.contains("ok-null") {
        return text(200, "null");
    }
    if path.contains("ok-string") {
        return text(200, r#""just a string""#);
    }
    if path.contains("ok-bom") {
        return text(200, "\u{FEFF}{\"data\":{\"bom\":true}}");
    }
    let echo = body.unwrap_or("null");
    let method = serde_json::to_string(method).unwrap();
    let path = serde_json::to_string(path).unwrap();
    json_reply(
        200,
        &format!(r#"{{"data":{{"method":{method},"path":{path},"body":{echo},{ECHO_EXTRAS}}},"request_id":"req_ok"}}"#),
    )
}

fn search(query: Option<&str>) -> Response {
    let domains = query
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .find(|(k, _)| k == "domains")
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default()
        })
        .unwrap_or_default();
    if domains.contains("rate.cm") {
        return reply(
            429,
            &[("retry-after", "30"), ("content-type", "application/json")],
            r#"{"error":"search_rate_limited","message":"Too many searches."}"#,
        );
    }
    if domains.contains("limit.cm") {
        return text(429, "{}");
    }
    if domains.contains("bad.cm") {
        return text(400, "bad request text");
    }
    if domains.contains("down.cm") {
        return reply(503, &[("retry-after", "soon")], r#"{"error":{"code":"x"},"message":5}"#);
    }
    if domains.contains("nullbody.cm") {
        return text(500, "null");
    }
    if domains.contains("nullok.cm") {
        return text(200, "null");
    }
    if domains.contains("empty.cm") {
        return text(200, "");
    }
    if domains.contains("text.cm") {
        return text(200, "not json");
    }
    let query_suffix = query.filter(|q| !q.is_empty()).map(|q| format!("?{q}")).unwrap_or_default();
    json_reply(
        200,
        &format!(
            r#"{{"results":[{{"domain":{},"available":true,"price":{{"amount":5000.0,"currency":"XAF"}}}}],"query":{}}}"#,
            serde_json::to_string(&domains).unwrap(),
            serde_json::to_string(&query_suffix).unwrap()
        ),
    )
}

fn oauth(method: &str, path: &str, headers: &axum::http::HeaderMap, body: Option<&str>) -> Response {
    let header = |name: &str| headers.get(name).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
    if path == "/introspect" {
        let token = url::form_urlencoded::parse(body.unwrap_or_default().as_bytes())
            .find(|(k, _)| k == "token")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        if token.starts_with("kh_oauth_active") {
            return bun_json(200, json!({"active": true, "scope": "account:read"}));
        }
        if token.starts_with("kh_oauth_500") {
            return bun_json(500, json!({"active": true}));
        }
        if token.starts_with("kh_oauth_text") {
            return text(200, "active");
        }
        if token.starts_with("kh_oauth_truthy") {
            return bun_json(200, json!({"active": "yes"}));
        }
        return bun_json(200, json!({"active": false}));
    }
    let status = match path {
        "/register" => 201,
        "/revoke" => 400,
        _ => 200,
    };
    let payload = json!({"upstreamMethod": method, "upstreamPath": path, "contentType": header("content-type"), "body": body}).to_string();
    if body.is_some_and(|b| b.contains("gzip")) && header("accept-encoding").unwrap_or_default().contains("gzip") {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(payload.as_bytes()).unwrap();
        return reply(
            status,
            &[
                ("content-type", "application/json"),
                ("content-encoding", "gzip"),
                ("x-upstream", "gzip"),
            ],
            encoder.finish().unwrap(),
        );
    }
    reply(
        status,
        &[
            ("content-type", "application/json"),
            ("x-upstream", "yes"),
            ("cache-control", "public, max-age=60"),
        ],
        payload,
    )
}

async fn handle(State(upstream): State<Arc<Mutex<Vec<Value>>>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let method = parts.method.to_string();
    let bytes = if method == "GET" || method == "HEAD" {
        Default::default()
    } else {
        to_bytes(body, usize::MAX).await.unwrap()
    };
    let body = if bytes.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    let mut headers = serde_json::Map::new();
    for name in RECORDED_UPSTREAM_HEADERS {
        if let Some(value) = parts.headers.get(name) {
            headers.insert(name.into(), Value::String(normalize(&String::from_utf8_lossy(value.as_bytes()))));
        }
    }
    let pathname = parts.uri.path().to_string();
    let query = parts.uri.query();
    let query_suffix = query.filter(|q| !q.is_empty()).map(|q| format!("?{q}")).unwrap_or_default();
    let record = |path: String| {
        upstream.lock().unwrap().push(json!({
            "method": method,
            "path": path,
            "headers": headers.clone(),
            "body": body.as_deref().map(normalize),
        }));
    };
    if let Some(path) = pathname.strip_prefix("/api-root") {
        let path = format!("{path}{query_suffix}");
        record(path.clone());
        return api(&method, &path, body.as_deref());
    }
    if let Some(path) = pathname.strip_prefix("/search-root") {
        record(format!("{path}{query_suffix}"));
        return search(query);
    }
    if let Some(path) = pathname.strip_prefix("/oauth-backend") {
        record(format!("{path}{query_suffix}"));
        return oauth(&method, path, &parts.headers, body.as_deref());
    }
    text(599, "unexpected")
}

/// The environment of a run: `PATH` and `HOME` only, plus the given variables (no proxy settings).
pub fn environment(extra: &HashMap<String, String>) -> HashMap<String, String> {
    let mut env = HashMap::new();
    env.insert("PATH".to_string(), std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()));
    env.insert("HOME".to_string(), std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()));
    env.extend(extra.clone());
    env
}

pub const BINARY: &str = env!("CARGO_BIN_EXE_kmerhosting-mcp");

/// A free TCP port on 127.0.0.1.
pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}
