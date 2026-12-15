//! The stdio transport: newline-delimited JSON-RPC on stdin and stdout, logs on stderr.
//!
//! As with the SDK's `serveStdio`, the connection is pinned to an era by its first request or
//! notification. A server is created for it at that moment (which needs `KMERHOSTING_API_KEY`); until
//! that succeeds, every message is refused and logged, and responses from the client are discarded.

use std::task::Poll;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::client::{self, Client};
use crate::protocol::{self, Kind};
use crate::schemas;
use crate::tools::Context;
use crate::{js, zod};

/// What the server reads from its environment for a stdio connection.
#[derive(Clone, Default)]
pub struct Settings {
    /// `KMERHOSTING_API_KEY`.
    pub api_key: Option<String>,
    /// `KMERHOSTING_API_URL`.
    pub api_url: Option<String>,
    /// `KMERHOSTING_DOMAIN_SEARCH_URL`.
    pub search_url: Option<String>,
}

impl Settings {
    pub fn from_env() -> Self {
        Settings {
            api_key: std::env::var("KMERHOSTING_API_KEY").ok(),
            api_url: std::env::var("KMERHOSTING_API_URL").ok(),
            search_url: std::env::var("KMERHOSTING_DOMAIN_SEARCH_URL").ok(),
        }
    }

    /// `createServer()`: the tools' context, or the error `clientFromEnvironment` throws.
    fn context(&self, http: &reqwest::Client) -> Result<Context, &'static str> {
        let api_key = self
            .api_key
            .clone()
            .filter(|key| !key.is_empty())
            .ok_or("KMERHOSTING_API_KEY is required.")?;
        Ok(Context {
            api: Client::new(api_key, self.api_url.clone(), http.clone()),
            http: http.clone(),
            search_url: self.search_url.clone(),
        })
    }
}

fn log(message: &str) {
    eprintln!("MCP transport error: {message}");
}

/// Serves one connection until `input` ends, then waits for the requests still running.
pub async fn serve<R, W>(settings: Settings, input: R, output: W)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let http = client::http_client();
    let (sender, mut receiver) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut output = output;
        while let Some(message) = receiver.recv().await {
            let line = format!("{}\n", js::stringify(&message));
            if output.write_all(line.as_bytes()).await.is_err() || output.flush().await.is_err() {
                break;
            }
        }
    });
    let mut context: Option<Context> = None;
    let mut running = JoinSet::new();
    let mut lines = BufReader::new(input).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let line = line.strip_suffix('\r').unwrap_or(&line);
        // The SDK's read buffer drops lines that are not JSON.
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match protocol::kind(&message) {
            Kind::Invalid => log(&zod::dump(&schemas::JSONRPC_MESSAGE.parse(Some(&message)).issues)),
            Kind::Response => {
                if context.is_none() {
                    log("Discarded a JSON-RPC response received before the connection negotiated an era");
                }
            }
            Kind::Notification(_) => {
                if context.is_none() {
                    match settings.context(&http) {
                        Ok(created) => context = Some(created),
                        Err(error) => log(error),
                    }
                }
            }
            Kind::Request(request) => {
                if context.is_none() {
                    if let Some(answer) = opening_envelope(request) {
                        let _ = sender.send(answer);
                        continue;
                    }
                    match settings.context(&http) {
                        Ok(created) => context = Some(created),
                        Err(error) => {
                            log(error);
                            let id = request.get("id").cloned().unwrap_or(Value::Null);
                            let _ = sender.send(protocol::error(&id, protocol::INTERNAL_ERROR, "Internal server error", None));
                            continue;
                        }
                    }
                }
                if let Some(current) = &context {
                    dispatch(request.clone(), current.clone(), &sender, &mut running).await;
                }
            }
        }
    }
    while running.join_next().await.is_some() {}
    drop(sender);
    let _ = writer.await;
}

/// The answer to an opening request that claims a 2026-07-28 `_meta` envelope: the envelope's first
/// problem, or `UnsupportedProtocolVersion` for a valid claim. The connection stays unpinned.
fn opening_envelope(request: &serde_json::Map<String, Value>) -> Option<Value> {
    let params = request.get("params");
    if !protocol::has_envelope_claim(params) {
        return None;
    }
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let meta = protocol::request_meta(params)?;
    if let Some(issue) = protocol::validate_envelope(meta).into_iter().next() {
        let message = format!(
            "Invalid _meta envelope for protocol revision 2026-07-28: {}: {}",
            issue.key, issue.problem
        );
        let data = serde_json::json!({"envelope": {"key": issue.key, "problem": issue.problem}});
        return Some(protocol::error(&id, protocol::INVALID_PARAMS, &message, Some(data)));
    }
    let claimed = protocol::envelope_claim_version(params).unwrap_or("unknown");
    let (code, message, data) = protocol::unsupported_modern_request(claimed);
    Some(protocol::error(&id, code, &message, Some(data)))
}

/// Answers a request: at once when its handler needs no I/O (so such answers keep message order),
/// otherwise in the background, in completion order.
async fn dispatch(
    request: serde_json::Map<String, Value>,
    context: Context,
    sender: &mpsc::UnboundedSender<Value>,
    running: &mut JoinSet<()>,
) {
    let mut answer = Box::pin(async move { protocol::handle_request(&request, &context).await });
    match futures_util::poll!(answer.as_mut()) {
        Poll::Ready(response) => {
            let _ = sender.send(response);
        }
        Poll::Pending => {
            let sender = sender.clone();
            running.spawn(async move {
                let _ = sender.send(answer.await);
            });
        }
    }
}
