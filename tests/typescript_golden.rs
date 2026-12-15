//! Replays every case recorded from the TypeScript server (`tests/fixtures/typescript-golden.json`,
//! written by `scripts/typescript-golden.ts`) against the Rust binary, over HTTP and stdio, with
//! the same mock upstream. Cases marked `divergent` in the fixture are where the Rust port answers
//! differently on purpose (see PORTING.md); for those the test checks the documented Rust answer.

mod common;

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{BINARY, Mock, environment, free_port};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};

const IGNORED_RESPONSE_HEADERS: [&str; 5] = ["date", "content-length", "transfer-encoding", "connection", "keep-alive"];

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/typescript-golden.json")).unwrap()
}

fn profile(mock: &Mock, name: &str) -> HashMap<String, String> {
    let entries: Vec<(&str, String)> = match name {
        "main" => vec![
            ("KMERHOSTING_API_URL", mock.concrete("{{MOCK}}/api-root/")),
            ("KMERHOSTING_DOMAIN_SEARCH_URL", mock.concrete("{{MOCK}}/search-root//")),
            ("KMERHOSTING_OAUTH_BACKEND_URL", mock.concrete("{{MOCK}}/oauth-backend/")),
            ("MCP_PUBLIC_URL", "https://mcp.example.test/".into()),
        ],
        "defaults" => vec![],
        "refused" => vec![
            ("KMERHOSTING_API_URL", "http://127.0.0.1:9".into()),
            ("KMERHOSTING_DOMAIN_SEARCH_URL", "http://127.0.0.1:9".into()),
        ],
        "badurl" => vec![
            ("KMERHOSTING_API_URL", "not a url".into()),
            ("KMERHOSTING_DOMAIN_SEARCH_URL", String::new()),
        ],
        "host" => vec![
            ("MCP_HTTP_HOST", "127.0.0.1".into()),
            ("MCP_PUBLIC_URL", "http://localhost:8791".into()),
            ("KMERHOSTING_OAUTH_BACKEND_URL", mock.concrete("{{MOCK}}/oauth-backend")),
        ],
        other => panic!("unknown profile {other}"),
    };
    entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

struct HttpServer {
    port: u16,
    banner: String,
    _child: Child,
}

async fn start_http(mock: &Mock, name: &str) -> HttpServer {
    let port = free_port();
    let mut env = profile(mock, name);
    env.insert("MCP_HTTP_PORT".into(), port.to_string());
    let mut child = Command::new(BINARY)
        .env_clear()
        .envs(environment(&env))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let banner = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let line = lines
                .next_line()
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("server for profile {name} exited"));
            if line.contains("listening on") {
                return line;
            }
        }
    })
    .await
    .expect("server banner");
    // Keep draining stderr so that the server never blocks on a full pipe.
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
    HttpServer {
        port,
        banner: banner.replace(&port.to_string(), "{{PORT}}"),
        _child: child,
    }
}

fn request_body(recorded: &Value) -> Option<String> {
    match recorded {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Object(object) => {
            let length = object["repeat_pad"].as_u64().unwrap() as usize;
            let prefix = r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{"pad":""#;
            let suffix = r#""}}"#;
            let body = format!("{prefix}{}{suffix}", "x".repeat(length - prefix.len() - suffix.len()));
            assert_eq!(body.len(), length);
            Some(body)
        }
        other => panic!("unexpected recorded body {other}"),
    }
}

/// The Rust answer to the cases where the port deliberately differs (status, body).
fn divergent_answer(name: &str) -> Option<(u16, String)> {
    let unsupported = |id: u64| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":-32022,"message":"Unsupported protocol version: 2026-07-28","data":{{"supported":["2025-11-25","2025-06-18","2025-03-26","2024-11-05","2024-10-07"],"requested":"2026-07-28"}}}}}}"#
        )
    };
    match name {
        "stdio modern envelope" => Some((0, unsupported(1))),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn http_cases_match_the_typescript_server() {
    let golden = fixture();
    let mock = Mock::start().await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut servers: HashMap<String, HttpServer> = HashMap::new();
    let mut failures = Vec::new();
    let cases = golden["http"].as_array().unwrap();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let profile_name = case["profile"].as_str().unwrap();
        if !servers.contains_key(profile_name) {
            let server = start_http(&mock, profile_name).await;
            assert_eq!(
                server.banner,
                golden["http_banners"][profile_name].as_str().unwrap(),
                "banner for {profile_name}"
            );
            servers.insert(profile_name.to_string(), server);
        }
        let server = &servers[profile_name];
        let request = &case["request"];
        let method = reqwest::Method::from_bytes(request["method"].as_str().unwrap().as_bytes()).unwrap();
        let url = format!("http://127.0.0.1:{}{}", server.port, request["path"].as_str().unwrap());
        let mut builder = client.request(method, url);
        for (key, value) in request["headers"].as_object().unwrap() {
            let value = value.as_str().unwrap();
            if !value.is_empty() {
                builder = builder.header(key.as_str(), value);
            }
        }
        if let Some(body) = request_body(&request["body"]) {
            builder = builder.body(body);
        }
        mock.take();
        let response = builder.send().await.unwrap_or_else(|error| panic!("{name}: {error}"));
        let status = response.status().as_u16();
        let mut headers = serde_json::Map::new();
        for key in response.headers().keys() {
            if IGNORED_RESPONSE_HEADERS.contains(&key.as_str()) {
                continue;
            }
            let joined = response
                .headers()
                .get_all(key)
                .iter()
                .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
                .collect::<Vec<_>>();
            headers.insert(key.as_str().to_string(), Value::String(mock.symbolic(&joined.join(", "))));
        }
        let body = mock.symbolic(&String::from_utf8_lossy(&response.bytes().await.unwrap()));
        tokio::time::sleep(Duration::from_millis(5)).await;
        let upstream: Vec<Value> = mock.take().into_iter().map(|u| symbolic_upstream(&mock, u)).collect();

        let expected = &case["response"];
        let actual = json!({"status": status, "headers": headers, "body": body});
        let matches = actual == *expected && Value::Array(upstream.clone()) == case["upstream"];
        if !matches {
            failures.push(format!(
                "--- {name}\nexpected: {}\n  actual: {}\nexpected upstream: {}\n  actual upstream: {}",
                expected,
                actual,
                case["upstream"],
                Value::Array(upstream)
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} HTTP cases differ:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

fn symbolic_upstream(mock: &Mock, mut record: Value) -> Value {
    for key in ["path", "body"] {
        if let Some(text) = record[key].as_str() {
            record[key] = Value::String(mock.symbolic(text));
        }
    }
    record
}

#[tokio::test(flavor = "multi_thread")]
async fn stdio_sessions_match_the_typescript_server() {
    let golden = fixture();
    let mock = Mock::start().await;
    let mut failures = Vec::new();
    let sessions = golden["stdio"].as_array().unwrap();
    for session in sessions {
        let name = session["name"].as_str().unwrap();
        let mut env = profile(&mock, session["profile"].as_str().unwrap());
        for (key, value) in session["env"].as_object().unwrap() {
            env.insert(key.clone(), value.as_str().unwrap().to_string());
        }
        mock.take();
        let mut child = Command::new(BINARY)
            .env_clear()
            .envs(environment(&env))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let lines: Arc<Mutex<Vec<String>>> = Arc::default();
        let reader = {
            let lines = lines.clone();
            let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
            tokio::spawn(async move {
                while let Ok(Some(line)) = stdout.next_line().await {
                    lines.lock().unwrap().push(line);
                }
            })
        };
        let mut stderr_pipe = child.stderr.take().unwrap();
        let stderr_task = tokio::spawn(async move {
            let mut text = String::new();
            stderr_pipe.read_to_string(&mut text).await.unwrap();
            text
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut steps = Vec::new();
        for step in session["steps"].as_array().unwrap() {
            let send = step["send"].as_str().unwrap();
            let wanted = step["receive"].as_array().unwrap().len();
            let before = lines.lock().unwrap().len();
            stdin.write_all(format!("{send}\n").as_bytes()).await.unwrap();
            stdin.flush().await.unwrap();
            let deadline = Instant::now() + Duration::from_millis(if wanted > 0 { 3000 } else { 0 });
            while lines.lock().unwrap().len() - before < wanted && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            tokio::time::sleep(Duration::from_millis(if wanted == 0 { 300 } else { 100 })).await;
            let received: Vec<Value> = lines.lock().unwrap()[before..]
                .iter()
                .map(|l| Value::String(mock.symbolic(l)))
                .collect();
            steps.push(json!({"send": send, "receive": received}));
        }
        drop(stdin);
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .expect("stdio server exits at EOF")
            .unwrap();
        reader.await.unwrap();
        let stderr = mock.symbolic(&stderr_task.await.unwrap());
        let upstream: Vec<Value> = mock.take().into_iter().map(|u| symbolic_upstream(&mock, u)).collect();

        if let Some((_, answer)) = divergent_answer(name) {
            let received = &steps[0]["receive"];
            if *received != json!([answer]) {
                failures.push(format!("--- {name} (divergent)\nexpected: {answer}\n  actual: {received}"));
            }
            continue;
        }
        let actual = json!({"steps": steps, "stderr": stderr, "upstream": upstream});
        let expected = json!({"steps": session["steps"], "stderr": session["stderr"], "upstream": session["upstream"]});
        if actual != expected {
            failures.push(format!("--- {name}\nexpected: {expected}\n  actual: {actual}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} stdio sessions differ:\n{}",
        failures.len(),
        sessions.len(),
        failures.join("\n")
    );
}
