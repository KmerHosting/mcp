//! The 45 KmerHosting tools: their definitions, argument validation and handlers.
//!
//! `tools.json` holds the `tools/list` entries: the 42 tools exactly as the TypeScript server listed
//! them (name, description and the JSON Schema zod generated), then the three tools that list and run
//! every other operation of the API ([`crate::operations`]). Each tool's argument validator is built from that
//! same JSON Schema, so the advertised schema and the validation cannot drift apart.

use std::sync::LazyLock;

use reqwest::Method;
use serde_json::{Map, Value, json};

use crate::client::{ApiError, Client, Payload, Result, ToolError, encode, search_domains};
use crate::js;
use crate::zod::{self, Schema};

/// The `tools/list` entries, in registration order.
pub static TOOLS: LazyLock<Vec<Value>> =
    LazyLock::new(|| serde_json::from_str(include_str!("tools.json")).expect("tools.json is a JSON array of tools"));

/// One validator per tool, in the same order as [`TOOLS`].
static VALIDATORS: LazyLock<Vec<(String, Schema)>> = LazyLock::new(|| {
    TOOLS
        .iter()
        .map(|tool| {
            let name = tool["name"].as_str().expect("every tool has a name").to_string();
            (name, zod::from_json_schema(&tool["inputSchema"]))
        })
        .collect()
});

/// The tool names, in registration order (`MCP_TOOL_NAMES`).
pub fn names() -> Vec<&'static str> {
    TOOLS.iter().filter_map(|tool| tool["name"].as_str()).collect()
}

/// The OAuth scopes advertised in discovery (`MCP_SUPPORTED_SCOPES`): the scopes the dashboard's
/// OAuth server grants, in its order.
pub const SUPPORTED_SCOPES: &[&str] = &[
    "account:read",
    "account:usage:read",
    "services:read",
    "domains:read",
    "domains:write",
    "domains:dns:write",
    "email:read",
    "email:write",
    "hosting:read",
    "hosting:panel:access",
    "lxc:read",
    "lxc:power:write",
    "lxc:snapshots:write",
    "lxc:credentials:write",
    "lxc:reinstall",
    "lxc:terminal:access",
    "lxc:subscription:write",
    "kvm:read",
    "kvm:credentials:write",
    "kvm:power:write",
    "kvm:snapshots:write",
    "kvm:subscription:write",
    "account:write",
    "support:read",
    "support:write",
    "billing:read",
    "billing:write",
    "orders:write",
    "domains:transfer:write",
    "email:credentials:write",
    "hosting:write",
    "hosting:credentials:write",
    "reseller:read",
    "reseller:write",
    "affiliate:read",
    "affiliate:write",
    "affiliate:payouts:write",
    "offline_access",
];

/// Names a JavaScript object inherits from `Object.prototype`. The SDK keeps registered tools in a
/// plain object, so `tools/call` with one of these names finds an inherited value instead of a
/// tool and reports it as disabled rather than not found.
const OBJECT_PROTOTYPE_NAMES: [&str; 12] = [
    "constructor",
    "__defineGetter__",
    "__defineSetter__",
    "hasOwnProperty",
    "__lookupGetter__",
    "__lookupSetter__",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "valueOf",
    "__proto__",
    "toLocaleString",
];

/// Where the tools send their requests.
#[derive(Clone)]
pub struct Context {
    pub api: Client,
    pub http: reqwest::Client,
    /// `KMERHOSTING_DOMAIN_SEARCH_URL`, when set.
    pub search_url: Option<String>,
}

/// What `tools/call` does with a tool name.
pub enum Lookup {
    Found(&'static Schema),
    NotFound,
    Disabled,
}

pub fn lookup(name: &str) -> Lookup {
    if let Some((_, schema)) = VALIDATORS.iter().find(|(tool, _)| tool == name) {
        Lookup::Found(schema)
    } else if OBJECT_PROTOTYPE_NAMES.contains(&name) {
        Lookup::Disabled
    } else {
        Lookup::NotFound
    }
}

/// A tool result with one text block.
fn text_result(text: String, is_error: bool) -> Value {
    let mut result = Map::new();
    result.insert("content".into(), json!([{ "type": "text", "text": text }]));
    if is_error {
        result.insert("isError".into(), Value::Bool(true));
    }
    Value::Object(result)
}

/// `Input validation error: ...`, the result of a call whose arguments fail the tool's schema.
pub fn validation_error(name: &str, issues: &[zod::Issue]) -> Value {
    text_result(
        format!("Input validation error: Invalid arguments for tool {name}: {}", zod::format(issues)),
        true,
    )
}

/// `errorText(error)`.
fn error_result(error: ToolError) -> Value {
    let body = match error {
        ToolError::Api(api) => {
            let ApiError {
                code,
                status,
                message,
                request_id,
            } = *api;
            let mut error = Map::new();
            error.insert("code".into(), code);
            error.insert("status".into(), Value::from(status));
            error.insert("message".into(), Value::String(message));
            if let Some(id) = request_id.filter(|id| js::truthy(Some(id))) {
                error.insert("request_id".into(), id);
            }
            json!({ "error": error })
        }
        ToolError::Message(message) => json!({ "error": { "code": "mcp_error", "message": message } }),
    };
    text_result(js::stringify_pretty(&body), true)
}

/// The result of a successful call, or `None` when the handler produced no value (an empty API
/// body), which the protocol layer reports as an invalid tool result, as the SDK did.
pub type CallOutcome = Option<Value>;

/// `execute(work)`: runs a handler and turns its value or error into a tool result.
pub async fn call(name: &str, args: &Value, context: &Context) -> CallOutcome {
    match run(name, args, context).await {
        Ok(Some(payload)) => Some(text_result(js::stringify_pretty(&payload), false)),
        // `JSON.stringify(undefined)` is `undefined`: the text block has no text.
        Ok(None) => None,
        Err(error) => Some(error_result(error)),
    }
}

fn arg<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    args.get(key)
}

fn text(args: &Value, key: &str) -> String {
    arg(args, key).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn path_id(args: &Value, key: &str) -> String {
    encode(&text(args, key))
}

fn key(args: &Value) -> Option<String> {
    arg(args, "idempotencyKey").and_then(Value::as_str).map(str::to_string)
}

/// A body object with the given fields, leaving out the ones that are `undefined`.
fn body(fields: &[(&str, Option<&Value>)]) -> Value {
    let mut map = Map::new();
    for (name, value) in fields {
        if let Some(value) = value {
            map.insert((*name).to_string(), (*value).clone());
        }
    }
    Value::Object(map)
}

async fn run(name: &str, args: &Value, context: &Context) -> Result<Payload> {
    let api = &context.api;
    let k = key(args);
    let k = k.as_deref();
    let confirmed = arg(args, "confirm") == Some(&Value::Bool(true));
    let action = text(args, "action");
    match name {
        "kmerhosting_account_get" => api.get("/v1/account").await,
        "kmerhosting_account_api_usage" => api.get("/v1/account/api-usage").await,
        "kmerhosting_services_list" => api.get("/v1/services").await,
        "kmerhosting_service_get" => api.get(&format!("/v1/services/{}", path_id(args, "id"))).await,
        "kmerhosting_domains_list" => api.get("/v1/domains").await,
        "kmerhosting_domain_get" => api.get(&format!("/v1/domains/{}", path_id(args, "id"))).await,
        "kmerhosting_domains_search" => {
            let domains: Vec<String> = arg(args, "domains")
                .and_then(Value::as_array)
                .map(|d| d.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            search_domains(&context.http, context.search_url.as_deref(), &domains)
                .await
                .map(Some)
        }
        "kmerhosting_domain_dns_list" => api.get(&format!("/v1/domains/{}/dns", path_id(args, "domainId"))).await,
        "kmerhosting_domain_dns_create" => {
            let path = format!("/v1/domains/{}/dns", path_id(args, "domainId"));
            api.mutate(Method::POST, &path, arg(args, "record").cloned(), k).await
        }
        "kmerhosting_domain_dns_update" => {
            let path = format!("/v1/domains/{}/dns/{}", path_id(args, "domainId"), path_id(args, "recordId"));
            api.mutate(Method::PUT, &path, arg(args, "record").cloned(), k).await
        }
        "kmerhosting_domain_dns_delete" => {
            let path = format!("/v1/domains/{}/dns/{}", path_id(args, "domainId"), path_id(args, "recordId"));
            api.mutate(Method::DELETE, &path, None, k).await
        }
        "kmerhosting_domain_auto_renew" => {
            let path = format!("/v1/domains/{}/auto-renew", path_id(args, "domainId"));
            api.mutate(Method::PUT, &path, Some(body(&[("enabled", arg(args, "enabled"))])), k)
                .await
        }
        "kmerhosting_domain_nameservers" => {
            let path = format!("/v1/domains/{}/nameservers", path_id(args, "domainId"));
            api.mutate(Method::PUT, &path, Some(body(&[("nameServers", arg(args, "nameservers"))])), k)
                .await
        }
        "kmerhosting_email_services_list" => api.get("/v1/email/services").await,
        "kmerhosting_email_provision" => {
            let path = format!("/v1/email/services/{}/provision", path_id(args, "serviceId"));
            api.mutate(Method::POST, &path, Some(json!({})), k).await
        }
        "kmerhosting_email_dns_sync" => {
            let path = format!("/v1/email/services/{}/dns/sync", path_id(args, "serviceId"));
            api.mutate(Method::POST, &path, Some(json!({})), k).await
        }
        "kmerhosting_hosting_services_list" => api.get("/v1/hosting/services").await,
        "kmerhosting_hosting_stats" => api.get(&format!("/v1/hosting/services/{}/stats", path_id(args, "serviceId"))).await,
        "kmerhosting_hosting_panel_access" => {
            let path = format!("/v1/hosting/services/{}/panel-access", path_id(args, "serviceId"));
            let target = arg(args, "target").cloned().unwrap_or_else(|| Value::String("panel".into()));
            api.mutate(Method::POST, &path, Some(json!({ "target": target })), k).await
        }
        "kmerhosting_lxc_list" => api.get("/v1/lxc/instances").await,
        "kmerhosting_lxc_get" => api.get(&format!("/v1/lxc/instances/{}", path_id(args, "id"))).await,
        "kmerhosting_lxc_metrics" => api.get(&format!("/v1/lxc/instances/{}/metrics", path_id(args, "id"))).await,
        "kmerhosting_lxc_action" => {
            if (action == "stop" || action == "freeze") && !confirmed {
                return Err("Set confirm=true to run this disruptive LXC action.".into());
            }
            let path = format!("/v1/lxc/instances/{}/actions", path_id(args, "id"));
            api.mutate(Method::POST, &path, Some(body(&[("action", arg(args, "action"))])), k)
                .await
        }
        "kmerhosting_lxc_snapshots" => {
            let path = format!("/v1/lxc/instances/{}/snapshots", path_id(args, "id"));
            if action == "list" {
                return api.get(&path).await;
            }
            if !js::truthy(arg(args, "name")) {
                return Err("A snapshot name is required.".into());
            }
            if (action == "delete" || action == "restore") && !confirmed {
                return Err("Set confirm=true for snapshot deletion or restoration.".into());
            }
            api.mutate(
                Method::POST,
                &path,
                Some(body(&[("action", arg(args, "action")), ("name", arg(args, "name"))])),
                k,
            )
            .await
        }
        "kmerhosting_lxc_password" => {
            let path = format!("/v1/lxc/instances/{}/password", path_id(args, "id"));
            api.mutate(Method::POST, &path, Some(body(&[("password", arg(args, "password"))])), k)
                .await
        }
        "kmerhosting_lxc_reinstall" => {
            let path = format!("/v1/lxc/instances/{}/reinstall", path_id(args, "id"));
            api.mutate(Method::POST, &path, Some(body(&[("distribution", arg(args, "distribution"))])), k)
                .await
        }
        "kmerhosting_lxc_terminal_ticket" => {
            let path = format!("/v1/lxc/instances/{}/terminal-ticket", path_id(args, "id"));
            api.mutate(Method::POST, &path, Some(json!({})), k).await
        }
        "kmerhosting_lxc_auto_renew" => {
            if !js::truthy(arg(args, "enabled")) && !confirmed {
                return Err("Set confirm=true to disable LXC auto-renew and schedule cancellation.".into());
            }
            let path = format!("/v1/lxc/instances/{}/auto-renew", path_id(args, "id"));
            api.mutate(Method::PUT, &path, Some(body(&[("enabled", arg(args, "enabled"))])), k)
                .await
        }
        "kmerhosting_lxc_billing_period" => {
            let path = format!("/v1/lxc/instances/{}/billing-period", path_id(args, "id"));
            api.mutate(Method::PUT, &path, Some(body(&[("billingMonths", arg(args, "billingMonths"))])), k)
                .await
        }
        "kmerhosting_kvm_list" => api.get("/v1/kvm/instances").await,
        "kmerhosting_kvm_get" => api.get(&format!("/v1/kvm/instances/{}", path_id(args, "id"))).await,
        "kmerhosting_kvm_action" => {
            if (action == "stop" || action == "shutdown") && !confirmed {
                return Err(ToolError::Message(format!("{action} requires confirm=true.")));
            }
            let path = format!("/v1/kvm/instances/{}/actions", path_id(args, "serviceId"));
            api.mutate(Method::POST, &path, Some(body(&[("action", arg(args, "action"))])), k)
                .await
        }
        "kmerhosting_kvm_auto_renew" => {
            let path = format!("/v1/kvm/instances/{}/auto-renew", path_id(args, "serviceId"));
            api.mutate(Method::PUT, &path, Some(body(&[("enabled", arg(args, "enabled"))])), k)
                .await
        }
        "kmerhosting_kvm_password" => {
            let path = format!("/v1/kvm/instances/{}/password", path_id(args, "serviceId"));
            api.mutate(Method::POST, &path, Some(body(&[("password", arg(args, "password"))])), k)
                .await
        }
        "kmerhosting_kvm_renew" => {
            let path = format!("/v1/kvm/instances/{}/renew", path_id(args, "serviceId"));
            let months = arg(args, "billingMonths").filter(|m| js::truthy(Some(m)));
            api.mutate(Method::POST, &path, Some(body(&[("billingMonths", months)])), k).await
        }
        "kmerhosting_kvm_cancel" => {
            let path = format!("/v1/kvm/instances/{}/cancel", path_id(args, "serviceId"));
            api.mutate(Method::POST, &path, Some(json!({})), k).await
        }
        "kmerhosting_kvm_keep_service" => {
            let path = format!("/v1/kvm/instances/{}/keep-service", path_id(args, "serviceId"));
            api.mutate(Method::POST, &path, Some(json!({})), k).await
        }
        "kmerhosting_kvm_snapshots_list" => {
            api.get(&format!("/v1/kvm/instances/{}/snapshots", path_id(args, "serviceId")))
                .await
        }
        "kmerhosting_kvm_snapshot_create" => {
            let path = format!("/v1/kvm/instances/{}/snapshots", path_id(args, "serviceId"));
            let snapshot = body(&[("name", arg(args, "name")), ("description", arg(args, "description"))]);
            api.mutate(Method::POST, &path, Some(snapshot), k).await
        }
        "kmerhosting_kvm_snapshot_update" => {
            let path = format!(
                "/v1/kvm/instances/{}/snapshots/{}",
                path_id(args, "serviceId"),
                path_id(args, "snapshotId")
            );
            let snapshot = body(&[("name", arg(args, "name")), ("description", arg(args, "description"))]);
            api.mutate(Method::PATCH, &path, Some(snapshot), k).await
        }
        "kmerhosting_kvm_snapshot_delete" => {
            let path = format!(
                "/v1/kvm/instances/{}/snapshots/{}",
                path_id(args, "serviceId"),
                path_id(args, "snapshotId")
            );
            api.mutate(Method::DELETE, &path, None, k).await
        }
        "kmerhosting_kvm_snapshot_rollback" => {
            let path = format!("/v1/kvm/instances/{}/snapshots/rollback", path_id(args, "serviceId"));
            api.mutate(Method::POST, &path, Some(body(&[("snapshotId", arg(args, "snapshotId"))])), k)
                .await
        }
        "kmerhosting_operations_list" => Ok(Some(crate::operations::list(args))),
        "kmerhosting_operation_read" => crate::operations::run(api, false, args).await,
        "kmerhosting_operation_write" => crate::operations::run(api, true, args).await,
        other => Err(ToolError::Message(format!("Tool {other} not found"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_the_45_tools_in_order() {
        let names = names();
        assert_eq!(names.len(), 45);
        assert_eq!(names[0], "kmerhosting_account_get");
        assert_eq!(names[41], "kmerhosting_kvm_snapshot_rollback");
        assert_eq!(names[44], "kmerhosting_operation_write");
        assert_eq!(VALIDATORS.len(), 45);
    }

    #[test]
    fn the_operation_tools_offer_exactly_the_operations_they_run() {
        let listed = |tool: &str| -> Vec<String> {
            let schema = &TOOLS.iter().find(|t| t["name"] == tool).unwrap()["inputSchema"];
            schema["properties"]["operation"]["enum"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(listed("kmerhosting_operation_read"), crate::operations::names(false));
        assert_eq!(listed("kmerhosting_operation_write"), crate::operations::names(true));
    }

    #[test]
    fn prototype_names_are_disabled_not_missing() {
        assert!(matches!(lookup("toString"), Lookup::Disabled));
        assert!(matches!(lookup("missing"), Lookup::NotFound));
        assert!(matches!(lookup("kmerhosting_lxc_get"), Lookup::Found(_)));
    }

    #[test]
    fn panel_access_defaults_its_target() {
        let Lookup::Found(schema) = lookup("kmerhosting_hosting_panel_access") else {
            panic!()
        };
        let parsed = schema.parse(Some(&json!({ "serviceId": "s", "extra": 1 })));
        assert_eq!(parsed.value, Some(json!({ "serviceId": "s", "target": "panel" })));
    }
}
