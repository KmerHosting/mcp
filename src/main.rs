//! `kmerhosting-mcp`: stdio by default, Streamable HTTP on `/mcp` when `MCP_HTTP_PORT` is set.

use std::process::ExitCode;

use kmerhosting_mcp::{http, js, stdio};

/// `Number(process.env.MCP_HTTP_PORT || 0)`.
fn http_port() -> f64 {
    let value = std::env::var("MCP_HTTP_PORT").unwrap_or_default();
    if value.is_empty() { 0.0 } else { js::to_number(&value) }
}

/// `Bun.serve({ port })`'s own checks on the port number.
fn check_port(port: f64) -> Result<u16, String> {
    if port.fract() != 0.0 {
        return Err(format!(
            "The value of \"options.port\" is out of range. It must be an integer. Received {}",
            js::number(port)
        ));
    }
    if !(0.0..=65535.0).contains(&port) {
        return Err(format!(
            "The value of \"options.port\" is out of range. It must be >= 0 and <= 65535. Received {}",
            js::number(port)
        ));
    }
    Ok(port as u16)
}

async fn start_http(port: f64) -> Result<(), String> {
    let port = check_port(port)?;
    let host = std::env::var("MCP_HTTP_HOST")
        .ok()
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "127.0.0.1".into());
    let listener = tokio::net::TcpListener::bind((host.as_str(), port))
        .await
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::AddrInUse => format!("Failed to start server. Is port {port} in use?"),
            _ => error.to_string(),
        })?;
    eprintln!("KmerHosting MCP server listening on http://{host}:{port}/mcp");
    axum::serve(listener, http::router(http::Config::from_env()))
        .await
        .map_err(|error| error.to_string())
}

#[tokio::main]
async fn main() -> ExitCode {
    let port = http_port();
    if port > 0.0 {
        if let Err(message) = start_http(port).await {
            eprintln!("KmerHosting MCP server failed: {message}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }
    eprintln!("KmerHosting MCP server running on stdio");
    stdio::serve(stdio::Settings::from_env(), tokio::io::stdin(), tokio::io::stdout()).await;
    ExitCode::SUCCESS
}
