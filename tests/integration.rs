//! Port of `tests/integration.test.ts`: the remote tenant-isolation contract against the live API
//! and MCP server. Opt-in: it does nothing unless `RUN_KMERHOSTING_INTEGRATION=1` is set (see
//! tests/INTEGRATION.md). It only reads and lists; it never writes.

use serde_json::{Value, json};

fn setting(name: &str, default: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
        .trim_end_matches('/')
        .to_string()
}

struct Remote {
    client: reqwest::Client,
    api_url: String,
    mcp_url: String,
}

impl Remote {
    async fn api(&self, path: &str, token: &str) -> (u16, Value) {
        let response = self
            .client
            .get(format!("{}{path}", self.api_url))
            .header("Accept", "application/json")
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        (status, serde_json::from_str(&response.text().await.unwrap()).unwrap())
    }

    async fn mcp(&self, token: &str, body: Value) -> (u16, Value) {
        let response = self
            .client
            .post(&self.mcp_url)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json")
            .header("Authorization", format!("Bearer {token}"))
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let is_sse = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("text/event-stream"));
        let text = response.text().await.unwrap();
        let payload = if is_sse {
            text.lines()
                .find_map(|l| l.strip_prefix("data: "))
                .map(|d| serde_json::from_str(d).unwrap())
                .unwrap_or(Value::Null)
        } else if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap()
        };
        (status, payload)
    }
}

#[tokio::test]
async fn validates_two_tenants_through_api_sdk_backed_mcp_and_revocation_boundaries() {
    if std::env::var("RUN_KMERHOSTING_INTEGRATION").as_deref() != Ok("1") {
        eprintln!("skipped: set RUN_KMERHOSTING_INTEGRATION=1 to run the remote integration test");
        return;
    }
    let token_a = std::env::var("KH_TEST_TOKEN_A").unwrap_or_default();
    let token_b = std::env::var("KH_TEST_TOKEN_B").unwrap_or_default();
    assert!(
        !token_a.is_empty() && !token_b.is_empty(),
        "KH_TEST_TOKEN_A and KH_TEST_TOKEN_B are required for integration tests."
    );

    let remote = Remote {
        client: reqwest::Client::new(),
        api_url: setting("KH_INTEGRATION_API_URL", "https://api.kmerhosting.com"),
        mcp_url: setting("KH_INTEGRATION_MCP_URL", "https://mcp.kmerhosting.com/mcp"),
    };

    let (status_a, account_a) = remote.api("/v1/account", &token_a).await;
    let (status_b, account_b) = remote.api("/v1/account", &token_b).await;
    assert_eq!(status_a, 200);
    assert_eq!(status_b, 200);
    assert!(account_a["data"]["id"].is_string());
    assert!(account_b["data"]["id"].is_string());
    assert_ne!(account_a["data"]["id"], account_b["data"]["id"]);

    if let (Ok(service_a), Ok(service_b)) = (std::env::var("KH_TEST_SERVICE_ID_A"), std::env::var("KH_TEST_SERVICE_ID_B"))
        && !service_a.is_empty()
        && !service_b.is_empty()
    {
        for (service, token) in [(&service_a, &token_b), (&service_b, &token_a)] {
            let (status, payload) = remote.api(&format!("/v1/services/{service}"), token).await;
            assert_eq!(status, 404);
            assert_eq!(payload["error"]["code"], "service_not_found");
        }
    }

    for (index, token) in [&token_a, &token_b].into_iter().enumerate() {
        let (status, initialize) = remote
            .mcp(
                token,
                json!({"jsonrpc": "2.0", "id": index + 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "kmerhosting-integration", "version": "1.0.0"}}}),
            )
            .await;
        assert_eq!(status, 200);
        assert_eq!(initialize["result"]["serverInfo"]["name"], "kmerhosting");

        let (status, tools) = remote
            .mcp(
                token,
                json!({"jsonrpc": "2.0", "id": index + 10, "method": "tools/list", "params": {}}),
            )
            .await;
        assert_eq!(status, 200);
        // The TypeScript test still expected 41 tools, but the server lists 42; compare with the real list.
        assert_eq!(
            tools["result"]["tools"].as_array().unwrap().len(),
            kmerhosting_mcp::tools::names().len()
        );

        let (status, account) = remote
            .mcp(token, json!({"jsonrpc": "2.0", "id": index + 20, "method": "tools/call", "params": {"name": "kmerhosting_account_get", "arguments": {}}}))
            .await;
        assert_eq!(status, 200);
        let envelope: Value = serde_json::from_str(account["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        let expected = if index == 0 { &account_a } else { &account_b };
        assert_eq!(envelope["data"]["id"], expected["data"]["id"]);
    }

    for variable in ["KH_TEST_REVOKED_TOKEN", "KH_TEST_EXPIRED_TOKEN"] {
        let Ok(token) = std::env::var(variable) else { continue };
        if token.is_empty() {
            continue;
        }
        let (status, _) = remote.api("/v1/account", &token).await;
        assert_eq!(status, 401, "{variable}");
        let (status, _) = remote
            .mcp(&token, json!({"jsonrpc": "2.0", "id": 90, "method": "tools/list", "params": {}}))
            .await;
        assert_eq!(status, 401, "{variable}");
    }
}
