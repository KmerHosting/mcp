//! Every operation of the KmerHosting API, by name: the table behind `kmerhosting_operations_list`,
//! `kmerhosting_operation_read` and `kmerhosting_operation_write`.
//!
//! `operations.json` is written by `scripts/sync-operations.py` from the API's OpenAPI document, the
//! same table the SDK and the CLI use.

use std::sync::LazyLock;

use reqwest::Method;
use serde_json::{Map, Value, json};

use crate::client::{Client, Payload, Result, ToolError, encode};

static OPERATIONS: LazyLock<Vec<Value>> =
    LazyLock::new(|| serde_json::from_str(include_str!("operations.json")).expect("operations.json lists the operations"));

fn text<'a>(op: &'a Value, key: &str) -> &'a str {
    op[key].as_str().unwrap_or("")
}

/// Operations a tool can run: authenticated, answering JSON (not the invoice PDF), and not one of
/// the merchant-only charge requests.
fn callable(op: &Value) -> bool {
    !op["public"].as_bool().unwrap_or(false) && !text(op, "name").ends_with(".pdf") && text(op, "tag") != "Charge Requests"
}

/// The names of the reads (`write: false`) or the changes (`write: true`) the tools run.
pub fn names(write: bool) -> Vec<&'static str> {
    OPERATIONS
        .iter()
        .filter(|op| callable(op) && op["write"].as_bool() == Some(write))
        .map(|op| text(op, "name"))
        .collect()
}

fn find(name: &str) -> Option<&'static Value> {
    OPERATIONS.iter().find(|op| text(op, "name") == name && callable(op))
}

/// Why a change needs `confirm: true`: it spends account credit or cannot be undone from the API.
pub fn confirmation(op: &Value) -> Option<&'static str> {
    if text(op, "scope") == "orders:write" {
        return Some("it is paid from the account credit");
    }
    let name = text(op, "name");
    let irreversible = ["domains:transfer:write", "lxc:reinstall", "lxc:credentials:write"].contains(&text(op, "scope"))
        || text(op, "method") == "DELETE"
        || ["delete", "cancel", "remove", "terminate", "reinstall", "password"]
            .iter()
            .any(|word| name.split(['.', '_']).any(|part| part == *word));
    irreversible.then_some("it cannot be undone from the API")
}

/// `kmerhosting_operations_list`: the operations, optionally of one tag or matching words.
pub fn list(args: &Value) -> Value {
    let tag = args.get("tag").and_then(Value::as_str).map(str::to_lowercase);
    let search = args
        .get("search")
        .and_then(Value::as_str)
        .map(str::to_lowercase)
        .unwrap_or_default();
    let words: Vec<&str> = search.split_whitespace().collect();
    let listed: Vec<Value> = OPERATIONS
        .iter()
        .filter(|op| callable(op))
        .filter(|op| tag.as_deref().is_none_or(|t| text(op, "tag").to_lowercase() == t))
        .filter(|op| {
            let haystack = format!("{} {} {}", text(op, "name"), text(op, "path"), text(op, "summary")).to_lowercase();
            words.iter().all(|w| haystack.contains(w))
        })
        .map(|op| {
            let mut entry = json!({
                "name": op["name"], "summary": op["summary"], "tag": op["tag"], "method": op["method"], "path": op["path"],
                "scope": op["scope"], "tool": if op["write"] == true { "kmerhosting_operation_write" } else { "kmerhosting_operation_read" },
                "params": op["params"], "fields": op["fields"],
            });
            if let Some(reason) = (op["write"] == true).then(|| confirmation(op)).flatten() {
                entry["needsConfirm"] = json!(reason);
            }
            if op["query"].as_array().is_some_and(|q| !q.is_empty()) {
                entry["query"] = op["query"].clone();
            }
            entry
        })
        .collect();
    json!({ "count": listed.len(), "operations": listed })
}

fn message(text: String) -> ToolError {
    ToolError::Message(text)
}

/// The request of an operation: the path with its parameters, the query of a `GET`, the body of
/// anything else. Missing parameters and required fields are refused before anything is sent.
pub fn request(op: &Value, args: &Value) -> Result<(Method, String, Option<Value>)> {
    let name = text(op, "name");
    let params = args.get("params").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut input: Map<String, Value> = args.get("input").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut path = text(op, "path").to_string();
    for param in op["params"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let value = params
            .get(param)
            .or_else(|| input.get(param))
            .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))
            .filter(|v| !v.is_empty())
            .ok_or_else(|| message(format!("{name} needs params.{param}.")))?;
        input.remove(param);
        path = path.replace(&format!("{{{param}}}"), &encode(&value));
    }
    for field in op["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(op["query"].as_array().into_iter().flatten())
    {
        if field["required"] == true && !input.contains_key(text(field, "name")) {
            return Err(message(format!("{name} needs input.{}.", text(field, "name"))));
        }
    }
    let method = Method::from_bytes(text(op, "method").as_bytes()).map_err(|_| message("Unknown method.".into()))?;
    if method == Method::GET {
        if !input.is_empty() {
            let pairs: Vec<String> = input
                .iter()
                .flat_map(|(key, value)| {
                    let values = match value {
                        Value::Array(items) => items.clone(),
                        other => vec![other.clone()],
                    };
                    values.into_iter().map(move |v| {
                        let v = v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
                        format!("{}={}", encode(key), encode(&v))
                    })
                })
                .collect();
            path = format!("{path}?{}", pairs.join("&"));
        }
        return Ok((method, path, None));
    }
    Ok((method, path, Some(Value::Object(input))))
}

/// `kmerhosting_operation_read` and `kmerhosting_operation_write`.
pub async fn run(api: &Client, write: bool, args: &Value) -> Result<Payload> {
    let name = args.get("operation").and_then(Value::as_str).unwrap_or_default();
    let op = find(name).ok_or_else(|| message(format!("Unknown operation {name}. List them with kmerhosting_operations_list.")))?;
    if op["write"].as_bool() != Some(write) {
        let tool = if write {
            "kmerhosting_operation_read"
        } else {
            "kmerhosting_operation_write"
        };
        return Err(message(format!("{name} runs with {tool}.")));
    }
    if write
        && let Some(reason) = confirmation(op)
        && args.get("confirm") != Some(&Value::Bool(true))
    {
        return Err(message(format!(
            "{name} needs confirm=true because {reason}. Ask the user before setting it."
        )));
    }
    let (method, path, body) = request(op, args)?;
    if write {
        let key = args.get("idempotencyKey").and_then(Value::as_str);
        api.mutate(method, &path, body, key).await
    } else if method == Method::GET {
        api.get(&path).await
    } else {
        api.read_with(method, &path, body).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_reads_and_changes() {
        let reads = names(false);
        let writes = names(true);
        assert!(reads.contains(&"support.tickets.list") && reads.contains(&"lxc.upgrade.quote"));
        assert!(writes.contains(&"billing.recharges.create") && writes.contains(&"lxc.ssh_keys.add"));
        assert!(!reads.contains(&"billing.documents.pdf") && !writes.contains(&"charge_requests.create"));
        assert!(!reads.iter().any(|n| writes.contains(n)));
    }

    #[test]
    fn builds_requests_from_params_and_input() {
        let op = find("lxc.domains.update").unwrap();
        let args = json!({ "params": { "serviceId": "a b", "id": "r-1" }, "input": { "targetPort": 8080 } });
        let (method, path, body) = request(op, &args).unwrap();
        assert_eq!((method, path.as_str()), (Method::PATCH, "/v1/lxc/instances/a%20b/domains/r-1"));
        assert_eq!(body, Some(json!({ "targetPort": 8080 })));
        let list = find("support.tickets.list").unwrap();
        let (_, path, body) = request(list, &json!({ "input": { "status": "open" } })).unwrap();
        assert_eq!((path.as_str(), body), ("/v1/support/tickets?status=open", None));
        let create = find("support.tickets.create").unwrap();
        assert!(request(create, &json!({ "input": { "subject": "x" } })).is_err());
    }

    #[test]
    fn covers_pending_orders_and_failed_recharges() {
        let reads = names(false);
        let writes = names(true);
        assert!(reads.contains(&"billing.orders.list") && reads.contains(&"billing.recharges.list"));
        assert!(writes.contains(&"billing.orders.pay") && writes.contains(&"billing.recharges.abandon"));
        let pay = find("billing.orders.pay").unwrap();
        assert_eq!(confirmation(pay), Some("it is paid from the account credit"));
        let (method, path, body) = request(pay, &json!({ "input": { "token": "t" } })).unwrap();
        assert_eq!(
            (method, path.as_str(), body),
            (Method::POST, "/v1/billing/orders/pay", Some(json!({ "token": "t" })))
        );
        assert!(request(pay, &json!({})).is_err());
        let retry = find("billing.recharges.create").unwrap();
        let args = json!({ "input": { "amountUsd": 5, "gateway": "camerpay", "retryOf": ["r-1"] } });
        let (_, _, body) = request(retry, &args).unwrap();
        assert_eq!(body.unwrap()["retryOf"], json!(["r-1"]));
    }

    #[test]
    fn follows_the_240_operations_of_the_api() {
        assert_eq!(OPERATIONS.len(), 240);
        let reads = names(false);
        let writes = names(true);
        assert!(reads.contains(&"lxc.usage"));
        let usage = find("lxc.usage").unwrap();
        assert_eq!(request(usage, &json!({})).unwrap(), (Method::GET, "/v1/lxc/usage".into(), None));
        // These stay in the Dashboard: referral codes, support ratings, refund requests, partner
        // activation and payouts.
        for gone in [
            "referral.attach",
            "support.tickets.rate",
            "billing.refunds.create",
            "partner.activate",
            "affiliate.payouts.request",
        ] {
            assert!(find(gone).is_none() && !writes.contains(&gone) && !reads.contains(&gone), "{gone}");
        }
        // An LXC domain route takes a domain the customer owns, never a free KmerHosting subdomain.
        let route = find("lxc.domains.create").unwrap();
        let fields: Vec<&str> = route["fields"].as_array().unwrap().iter().map(|f| text(f, "name")).collect();
        assert!(fields.contains(&"domain") && !fields.contains(&"free"));
    }

    #[test]
    fn purchases_and_irreversible_changes_need_confirmation() {
        assert!(confirmation(find("hosting.services.purchase").unwrap()).is_some());
        assert!(confirmation(find("lxc.domains.delete").unwrap()).is_some());
        assert!(confirmation(find("support.tickets.create").unwrap()).is_none());
        for name in ["lxc.backups.restore", "lxc.backups.enable", "lxc.backups.disable"] {
            assert!(confirmation(find(name).unwrap()).is_some(), "{name}");
        }
        assert!(confirmation(find("lxc.backups.run").unwrap()).is_none());
        let listed = list(&json!({ "tag": "billing" }));
        assert!(
            listed["operations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|op| op["name"] == "billing.recharges.create")
        );
        let searched = list(&json!({ "search": "ssh key" }));
        assert!(searched["count"].as_u64().unwrap() >= 3);
    }
}
