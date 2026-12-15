//! The part of `@kmerhosting/sdk` 0.3.0 the server uses, and the public domain search.
//!
//! Every API request sends `Accept: application/json` and `Authorization: Bearer <key>`; a request
//! with a body adds `Content-Type: application/json`; a mutation adds `Idempotency-Key` (the tool's
//! `idempotencyKey`, or a new UUID v4). Path segments are encoded with `encodeURIComponent`. A
//! non-2xx answer becomes [`ToolError::Api`] with the fields of the SDK's `KmerHostingError`.

use std::error::Error as _;
use std::time::Duration;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::{Method, header::HeaderMap};
use serde_json::{Map, Value};

use crate::js;

pub const DEFAULT_BASE_URL: &str = "https://api.kmerhosting.com";

/// Characters `encodeURIComponent` leaves as they are.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// `encodeURIComponent(value)`.
pub fn encode(value: &str) -> String {
    utf8_percent_encode(value, URI_COMPONENT).to_string()
}

/// The fields of the SDK's `KmerHostingError`.
#[derive(Debug)]
pub struct ApiError {
    /// `error.code` from the body as it was (any JSON value), or `"request_failed"`.
    pub code: Value,
    pub status: u16,
    pub message: String,
    /// `error.request_id` from the body, or the `X-Request-Id` header; printed only when truthy.
    pub request_id: Option<Value>,
}

/// Why a tool call failed. Both become a tool result with `isError: true`.
#[derive(Debug)]
pub enum ToolError {
    /// The SDK's `KmerHostingError`: the API (or the domain search) answered with a non-2xx status.
    Api(Box<ApiError>),
    /// Any other error, reported with code `mcp_error`.
    Message(String),
}

impl From<String> for ToolError {
    fn from(message: String) -> Self {
        ToolError::Message(message)
    }
}

impl From<&str> for ToolError {
    fn from(message: &str) -> Self {
        ToolError::Message(message.to_string())
    }
}

pub type Result<T> = std::result::Result<T, ToolError>;

/// A response body as the SDK returns it: `None` for an empty body (`undefined`), the parsed JSON
/// value, or the text itself when it is not JSON.
pub type Payload = Option<Value>;

/// The HTTP client shared by the API calls, the domain search and the OAuth backend calls.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(20))
        .connect_timeout(Duration::from_secs(300))
        .read_timeout(Duration::from_secs(300))
        .user_agent(concat!("kmerhosting-mcp/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("the HTTP client configuration is valid")
}

/// A parsed URL for `fetch(url)`, with the messages Bun's fetch gives.
pub fn fetch_url(url: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(url).map_err(|_| ToolError::from("fetch() URL is invalid"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("protocol must be http:, https: or s3:".into());
    }
    Ok(parsed)
}

/// The message Bun's fetch rejects with for a failed request, as closely as reqwest lets us tell.
pub fn fetch_error(error: &reqwest::Error, url: &reqwest::Url) -> ToolError {
    if error.is_timeout() {
        return "The operation timed out.".into();
    }
    let mut source = error.source();
    while let Some(cause) = source {
        let text = cause.to_string();
        if text.contains("dns error") || text.contains("failed to lookup address") {
            return ToolError::Message(format!("getaddrinfo ENOTFOUND {}", url.host_str().unwrap_or_default()));
        }
        source = cause.source();
    }
    if error.is_connect() {
        return "ECONNREFUSED: Unable to connect. Is the computer able to access the url?".into();
    }
    "The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch()".into()
}

/// `response.text()`: the body decoded as UTF-8 (invalid bytes replaced, a leading BOM dropped).
async fn body_text(response: reqwest::Response, url: &reqwest::Url) -> Result<String> {
    let bytes = response.bytes().await.map_err(|error| fetch_error(&error, url))?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_string())
}

/// `headers.get(name)`: every value of the header joined with `", "`, or `None` when absent.
pub fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    let values: Vec<String> = headers
        .get_all(name)
        .iter()
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
        .collect();
    if values.is_empty() { None } else { Some(values.join(", ")) }
}

/// `new KmerHostingClient({ apiKey, baseUrl: process.env.KMERHOSTING_API_URL })`.
#[derive(Clone)]
pub struct Client {
    api_key: String,
    base_url: String,
    http: reqwest::Client,
}

impl Client {
    pub fn new(api_key: String, base_url: Option<String>, http: reqwest::Client) -> Self {
        let base_url = base_url
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_string())
            .trim_end_matches('/')
            .to_string();
        Client { api_key, base_url, http }
    }

    pub async fn get(&self, path: &str) -> Result<Payload> {
        self.request(Method::GET, path, None, None).await
    }

    /// A mutation: the tool's `idempotencyKey`, or a new UUID v4 (an empty key sends no header).
    pub async fn mutate(&self, method: Method, path: &str, body: Option<Value>, idempotency_key: Option<&str>) -> Result<Payload> {
        let key = idempotency_key
            .map(str::to_string)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        self.request(method, path, body, Some(key).filter(|k| !k.is_empty())).await
    }

    /// A read sent with another method than GET (an operation that only computes, like a quote).
    pub async fn read_with(&self, method: Method, path: &str, body: Option<Value>) -> Result<Payload> {
        self.request(method, path, body, None).await
    }

    async fn request(&self, method: Method, path: &str, body: Option<Value>, idempotency_key: Option<String>) -> Result<Payload> {
        let url = fetch_url(&format!("{}{}", self.base_url, path))?;
        let mut request = self
            .http
            .request(method, url.clone())
            .header("Accept", "application/json")
            .header("Authorization", format!("Bearer {}", self.api_key));
        if let Some(body) = &body {
            request = request.header("Content-Type", "application/json").body(js::stringify(body));
        }
        if let Some(key) = idempotency_key {
            request = request.header("Idempotency-Key", key);
        }
        let response = request.send().await.map_err(|error| fetch_error(&error, &url))?;
        let status = response.status();
        let request_id_header = header(response.headers(), "X-Request-Id");
        let text = body_text(response, &url).await?;
        let payload = if text.is_empty() {
            None
        } else {
            Some(serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text)))
        };
        if !status.is_success() {
            let error = js::prop(payload.as_ref(), "error");
            return Err(ToolError::Api(Box::new(ApiError {
                code: js::nullish(js::prop(error, "code"))
                    .cloned()
                    .unwrap_or_else(|| Value::String("request_failed".into())),
                status: status.as_u16(),
                message: js::nullish(js::prop(error, "message"))
                    .map(js::string)
                    .unwrap_or_else(|| format!("KmerHosting API request failed with status {}.", status.as_u16())),
                request_id: js::nullish(js::prop(error, "request_id"))
                    .cloned()
                    .or_else(|| request_id_header.map(Value::String)),
            })));
        }
        Ok(payload)
    }
}

/// `searchDomains(domains)`: `GET <base>/api/domain-search?domains=a,b` with no credential. The
/// answer is `{}` for an empty body and `{ "message": text }` for a body that is not JSON.
pub async fn search_domains(http: &reqwest::Client, base_url: Option<&str>, domains: &[String]) -> Result<Value> {
    let base = base_url.unwrap_or(DEFAULT_BASE_URL).trim_end_matches('/');
    let list: Vec<&str> = domains.iter().map(|d| js::trim(d)).filter(|d| !d.is_empty()).collect();
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("domains", &list.join(","))
        .finish();
    let url = fetch_url(&format!("{base}/api/domain-search?{query}"))?;
    let response = http
        .get(url.clone())
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|error| fetch_error(&error, &url))?;
    let status = response.status();
    let text = body_text(response, &url).await?;
    let payload = if text.is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(&text).unwrap_or_else(|_| {
            let mut map = Map::new();
            map.insert("message".into(), Value::String(text));
            Value::Object(map)
        })
    };
    if !status.is_success() {
        let status = status.as_u16();
        // `body.message` on a `null` body throws in JavaScript; this is JavaScriptCore's wording.
        if payload.is_null() {
            return Err("null is not an object (evaluating 'body.message')".into());
        }
        let message = match js::prop(Some(&payload), "message") {
            Some(Value::String(message)) => message.clone(),
            _ => format!("Domain search failed with status {status}."),
        };
        let code = match js::prop(Some(&payload), "error") {
            Some(Value::String(code)) => code.clone(),
            _ if status == 429 => "search_rate_limited".into(),
            _ => "request_failed".into(),
        };
        return Err(ToolError::Api(Box::new(ApiError {
            code: Value::String(code),
            status,
            message,
            request_id: None,
        })));
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_like_encode_uri_component() {
        assert_eq!(encode("a b/c?d#é"), "a%20b%2Fc%3Fd%23%C3%A9");
        assert_eq!(encode("-_.!~*'()"), "-_.!~*'()");
    }

    #[test]
    fn trims_the_base_url() {
        let client = Client::new("kh_live_x".into(), Some("http://localhost:8787//".into()), reqwest::Client::new());
        assert_eq!(client.base_url, "http://localhost:8787");
        let client = Client::new("kh_live_x".into(), None, reqwest::Client::new());
        assert_eq!(client.base_url, DEFAULT_BASE_URL);
    }

    #[test]
    fn reports_url_errors_like_bun() {
        assert!(matches!(fetch_url("/v1/account"), Err(ToolError::Message(m)) if m == "fetch() URL is invalid"));
        assert!(matches!(fetch_url("not a url/v1"), Err(ToolError::Message(m)) if m == "fetch() URL is invalid"));
        assert!(matches!(fetch_url("ftp://example.com/v1"), Err(ToolError::Message(m)) if m == "protocol must be http:, https: or s3:"));
        assert!(fetch_url("https://api.kmerhosting.com/v1/account").is_ok());
    }
}
