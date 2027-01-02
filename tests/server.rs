//! Port of `tests/server.test.ts`: the HTTP handler served in process, with the KmerHosting API,
//! the domain search and the OAuth backend replaced by a local stand-in (the TypeScript test
//! replaced `globalThis.fetch`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use kmerhosting_mcp::http::{Config, router};
use kmerhosting_mcp::tools::{SUPPORTED_SCOPES, names};
use reqwest::header::HeaderMap;
use serde_json::{Value, json};

#[derive(Default)]
struct Upstream {
    api_error_mode: AtomicBool,
    introspection_active: AtomicBool,
    /// Calls to the API and the domain search: (path and query, Authorization header).
    api_calls: Mutex<Vec<(String, Option<String>)>>,
}

fn json_response(status: u16, body: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap(),
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
}

async fn json_body(response: reqwest::Response) -> Value {
    serde_json::from_str(&response.text().await.unwrap()).unwrap()
}

async fn upstream(State(state): State<Arc<Upstream>>, request: Request) -> Response {
    let path = request.uri().path_and_query().map(|p| p.as_str().to_string()).unwrap_or_default();
    let authorization = request
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    if path == "/oauth/introspect" {
        return json_response(200, json!({"active": state.introspection_active.load(Ordering::SeqCst)}));
    }
    if path.starts_with("/domain/api/domain-search") {
        state.api_calls.lock().unwrap().push((path, authorization));
        return json_response(
            200,
            json!({"results": [{"domainName": "example.com", "registrar": {"available": true}}]}),
        );
    }
    if path.starts_with("/api/") {
        state.api_calls.lock().unwrap().push((path, authorization));
        if state.api_error_mode.load(Ordering::SeqCst) {
            let body = json!({"error": {"code": "insufficient_scope", "message": "The services:read scope is missing.", "request_id": "api-request-1"}});
            return json_response(403, body);
        }
        return json_response(
            200,
            json!({"data": {"email": "user@example.test", "services": []}, "request_id": "api-request-1"}),
        );
    }
    panic!("Unexpected network request in MCP test: {path}");
}

/// Serves the stand-in upstream and the MCP handler on two local ports; returns (MCP base URL, state).
async fn start(introspection_active: bool) -> (String, Arc<Upstream>) {
    let state = Arc::new(Upstream::default());
    state.introspection_active.store(introspection_active, Ordering::SeqCst);
    let upstream_app = Router::new().fallback(upstream).with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, upstream_app).await.unwrap() });

    let config = Config {
        public_url: "https://mcp.example.test".into(),
        authorize_url: kmerhosting_mcp::http::DEFAULT_AUTHORIZE_URL.into(),
        oauth_backend: format!("{upstream_base}/oauth"),
        api_url: Some(format!("{upstream_base}/api")),
        search_url: Some(format!("{upstream_base}/domain")),
        http: reqwest::Client::builder().no_proxy().build().unwrap(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router(config)).await.unwrap() });
    (base, state)
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

/// Reads a JSON-RPC message from a JSON or SSE response.
async fn read_mcp_response(response: reqwest::Response) -> Value {
    let is_sse = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/event-stream"));
    let text = response.text().await.unwrap();
    if is_sse {
        let data = text
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap_or_else(|| panic!("no SSE data event: {text}"));
        return serde_json::from_str(data).unwrap();
    }
    serde_json::from_str(&text).unwrap()
}

async fn mcp_request(base: &str, body: Value) -> reqwest::Response {
    client()
        .post(format!("{base}/mcp"))
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json")
        .header("MCP-Protocol-Version", "2025-06-18")
        .header("Authorization", "Bearer kh_oauth_test")
        .body(body.to_string())
        .send()
        .await
        .unwrap()
}

fn www_authenticate(headers: &HeaderMap) -> String {
    headers
        .get("www-authenticate")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

fn tool_arguments(name: &str) -> Value {
    match name {
        "kmerhosting_service_get" => json!({"id": "service-1"}),
        "kmerhosting_domain_get" => json!({"id": "domain-1"}),
        "kmerhosting_domains_search" => json!({"domains": ["example.com"]}),
        "kmerhosting_domain_dns_list" => json!({"domainId": "domain-1"}),
        "kmerhosting_domain_dns_create" => json!({"domainId": "domain-1", "record": {"type": "A"}}),
        "kmerhosting_domain_dns_update" => json!({"domainId": "domain-1", "recordId": "record-1", "record": {"content": "192.0.2.1"}}),
        "kmerhosting_domain_dns_delete" => json!({"domainId": "domain-1", "recordId": "record-1", "confirm": true}),
        "kmerhosting_domain_auto_renew" => json!({"domainId": "domain-1", "enabled": true}),
        "kmerhosting_domain_nameservers" => json!({"domainId": "domain-1", "nameservers": ["ns1.example.test"]}),
        "kmerhosting_email_provision" | "kmerhosting_email_dns_sync" => json!({"serviceId": "email-1"}),
        "kmerhosting_hosting_stats" => json!({"serviceId": "hosting-1"}),
        "kmerhosting_hosting_panel_access" => json!({"serviceId": "hosting-1", "target": "panel"}),
        "kmerhosting_lxc_get" | "kmerhosting_lxc_metrics" => json!({"id": "lxc-1"}),
        "kmerhosting_lxc_action" => json!({"id": "lxc-1", "action": "restart"}),
        "kmerhosting_lxc_snapshots" => json!({"id": "lxc-1", "action": "list"}),
        "kmerhosting_lxc_password" => json!({"id": "lxc-1", "password": "StrongPass123!", "confirm": true}),
        "kmerhosting_lxc_reinstall" => json!({"id": "lxc-1", "distribution": "ubuntu-24.04", "confirm": true}),
        "kmerhosting_lxc_terminal_ticket" => json!({"id": "lxc-1", "confirm": true}),
        "kmerhosting_lxc_auto_renew" => json!({"id": "lxc-1", "enabled": true}),
        "kmerhosting_lxc_billing_period" => json!({"id": "lxc-1", "billingMonths": 3, "confirm": true}),
        "kmerhosting_kvm_get" => json!({"id": "vps-1"}),
        "kmerhosting_kvm_action" => json!({"serviceId": "vps-1", "action": "restart"}),
        "kmerhosting_kvm_auto_renew" => json!({"serviceId": "vps-1", "enabled": true}),
        "kmerhosting_kvm_password" => json!({"serviceId": "vps-1", "password": "StrongPass123!", "confirm": true}),
        "kmerhosting_kvm_renew" => json!({"serviceId": "vps-1", "billingMonths": 1}),
        "kmerhosting_kvm_cancel" => json!({"serviceId": "vps-1", "confirm": true}),
        "kmerhosting_kvm_keep_service" | "kmerhosting_kvm_snapshots_list" => json!({"serviceId": "vps-1"}),
        "kmerhosting_kvm_snapshot_create" => json!({"serviceId": "vps-1", "name": "test"}),
        "kmerhosting_kvm_snapshot_update" => json!({"serviceId": "vps-1", "snapshotId": "snapshot-1", "name": "renamed"}),
        "kmerhosting_kvm_snapshot_delete" | "kmerhosting_kvm_snapshot_rollback" => {
            json!({"serviceId": "vps-1", "snapshotId": "snapshot-1", "confirm": true})
        }
        "kmerhosting_operation_read" => json!({"operation": "support.tickets.list", "input": {"status": "open"}}),
        "kmerhosting_operation_write" => {
            json!({"operation": "support.tickets.create", "input": {"recipient": "support@kmerhosting.com", "subject": "DNS", "message": "Hello"}})
        }
        _ => json!({}),
    }
}

#[tokio::test]
async fn serves_oauth_discovery_validates_users_exposes_all_tools_and_preserves_api_errors() {
    let (base, state) = start(true).await;

    let protected_resource = client()
        .get(format!("{base}/.well-known/oauth-protected-resource"))
        .send()
        .await
        .unwrap();
    assert_eq!(protected_resource.status(), 200);
    let protected_resource = json_body(protected_resource).await;
    assert_eq!(protected_resource["resource"], "https://mcp.example.test/mcp");

    let authorization_server = client()
        .get(format!("{base}/.well-known/oauth-authorization-server"))
        .send()
        .await
        .unwrap();
    assert_eq!(authorization_server.status(), 200);
    let authorization_server = json_body(authorization_server).await;
    assert_eq!(authorization_server["issuer"], "https://mcp.example.test");
    assert_eq!(
        authorization_server["authorization_endpoint"],
        "https://dash.kmerhosting.com/oauth/authorize"
    );
    assert_eq!(authorization_server["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(
        authorization_server["grant_types_supported"],
        json!(["authorization_code", "refresh_token"])
    );
    assert_eq!(authorization_server["scopes_supported"], json!(SUPPORTED_SCOPES));

    assert_eq!(protected_resource["scopes_supported"], json!(SUPPORTED_SCOPES));
    for scope in ["lxc:reinstall", "lxc:terminal:access", "kvm:credentials:write"] {
        assert!(
            protected_resource["scopes_supported"].as_array().unwrap().contains(&json!(scope)),
            "{scope}"
        );
    }

    let unauthenticated = client().post(format!("{base}/mcp")).body("{}").send().await.unwrap();
    assert_eq!(unauthenticated.status(), 401);
    assert!(www_authenticate(unauthenticated.headers()).contains("oauth-protected-resource"));

    let initialize = read_mcp_response(
        mcp_request(
            &base,
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "contract-test", "version": "1.0.0"}}}),
        )
        .await,
    )
    .await;
    assert_eq!(initialize["result"]["serverInfo"]["name"], "kmerhosting");
    assert_eq!(initialize["result"]["serverInfo"]["version"], "0.4.0");

    let listed =
        read_mcp_response(mcp_request(&base, json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}})).await).await;
    let listed_names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(listed_names.len(), 45);
    assert_eq!(listed_names, names());

    let tool_result = read_mcp_response(
        mcp_request(
            &base,
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "kmerhosting_account_get", "arguments": {}}}),
        )
        .await,
    )
    .await;
    assert_ne!(tool_result["result"]["isError"], true);
    let text: Value = serde_json::from_str(tool_result["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text["data"]["email"], "user@example.test");
    let last = state.api_calls.lock().unwrap().last().cloned().unwrap();
    assert_eq!(last.1.as_deref(), Some("Bearer kh_oauth_test"));

    for (index, name) in names().into_iter().enumerate() {
        let result = read_mcp_response(
            mcp_request(
                &base,
                json!({"jsonrpc": "2.0", "id": 10 + index, "method": "tools/call", "params": {"name": name, "arguments": tool_arguments(name)}}),
            )
            .await,
        )
        .await;
        assert_ne!(result["result"]["isError"], true, "{name}: {result}");
    }

    state.api_error_mode.store(true, Ordering::SeqCst);
    let failed = read_mcp_response(
        mcp_request(
            &base,
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "kmerhosting_account_get", "arguments": {}}}),
        )
        .await,
    )
    .await;
    assert_eq!(failed["result"]["isError"], true);
    let error: Value = serde_json::from_str(failed["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(error["error"]["code"], "insufficient_scope");
    assert_eq!(error["error"]["status"], 403);
    assert_eq!(error["error"]["request_id"], "api-request-1");

    state.api_error_mode.store(false, Ordering::SeqCst);
    let calls_before_destructive = state.api_calls.lock().unwrap().len();
    let destructive = read_mcp_response(
        mcp_request(
            &base,
            json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "kmerhosting_kvm_action", "arguments": {"serviceId": "instance-1", "action": "stop"}}}),
        )
        .await,
    )
    .await;
    assert!(destructive["result"]["isError"] == true || !destructive["error"].is_null());
    assert_eq!(state.api_calls.lock().unwrap().len(), calls_before_destructive);

    // A purchase paid from credit is refused until the user agreed (confirm=true).
    let purchase = json!({"operation": "lxc.upgrade.purchase", "params": {"serviceId": "lxc-1"}, "input": {"targetPlan": "t2g"}});
    let refused = read_mcp_response(
        mcp_request(
            &base,
            json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "kmerhosting_operation_write", "arguments": purchase}}),
        )
        .await,
    )
    .await;
    assert_eq!(refused["result"]["isError"], true);
    assert!(refused["result"]["content"][0]["text"].as_str().unwrap().contains("confirm=true"));
    assert_eq!(state.api_calls.lock().unwrap().len(), calls_before_destructive);
    let mut confirmed = purchase.clone();
    confirmed["confirm"] = json!(true);
    let bought = read_mcp_response(
        mcp_request(
            &base,
            json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "kmerhosting_operation_write", "arguments": confirmed}}),
        )
        .await,
    )
    .await;
    assert_ne!(bought["result"]["isError"], true, "{bought}");
    assert_eq!(state.api_calls.lock().unwrap().len(), calls_before_destructive + 1);
}

#[tokio::test]
async fn rejects_inactive_oauth_tokens_before_constructing_an_api_client() {
    let (base, state) = start(false).await;
    let response = mcp_request(&base, json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})).await;
    assert_eq!(response.status(), 401);
    assert!(www_authenticate(response.headers()).contains("oauth-protected-resource"));
    assert!(state.api_calls.lock().unwrap().is_empty());
}
