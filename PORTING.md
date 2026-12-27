# Porting notes: KmerHosting/mcp (TypeScript) to Rust

Source: KmerHosting/mcp at `304cf05` (`@kmerhosting/mcp` 0.4.0, `src/index.ts`), with the parts of its dependencies it relies on: `@modelcontextprotocol/server` 2.4.0 (the MCP server, its HTTP handler and its stdio transport), `zod` 4.6.7 (validation and error messages) and `@kmerhosting/sdk` 0.3.0 (API paths, request bodies, headers and errors), as locked by the source's `bun.lock`. Target: this crate, library `kmerhosting_mcp` and binary `kmerhosting-mcp` (the `bin` name in the source's `package.json`).

The source has no Supabase migrations or Edge Functions of its own. The OAuth backend it talks to (`dashboard-mcp-oauth`) and the API's OAuth tables stay where they are, in the KmerHosting Dashboard and API repositories; nothing was deployed or migrated.

## How parity is checked

A one-off script (removed since, see git history) ran the real TypeScript server (`bun dist/index.js`, Bun 1.4.4) as a process, over HTTP and over stdio, against a local mock of the KmerHosting API, the public domain search and the OAuth backend, and records everything observable: for HTTP the status, headers (except `date`, `content-length`, `transfer-encoding`, `connection`, `keep-alive`) and body bytes of each response; for stdio every line written to stdout after each line sent, and stderr; and in both cases every upstream request (method, path and query, `Accept`, `Authorization`, `Content-Type`, `Idempotency-Key`, body). The result is `tests/fixtures/typescript-golden.json`: 316 HTTP exchanges over five environment profiles, 9 stdio sessions and the 42 `tools/list` entries.

`tests/typescript_golden.rs` replays every case against the Rust binary with the same mock (`tests/common/mod.rs`, kept in sync with the recorder) and requires identical status, headers, body bytes and upstream requests, and identical stdout lines and stderr for stdio. All 316 HTTP cases and 8 of the 9 stdio sessions match exactly; the ninth is the 2026-07-28 opening handshake described below, for which the test checks the documented Rust answer.

The cases cover: health, CORS preflight, OAuth discovery for every profile, the OAuth proxy (methods, query strings, content types, gzip upstream answers), every bearer form and OAuth introspection outcome, every Streamable HTTP rule (methods, `Content-Type`, `Accept`, body size, parse errors, batches and their limits, notifications, posted responses, ids of every JSON type including unsafe integers, `MCP-Protocol-Version` values), `initialize` with every protocol version and malformed params, `ping`, `tools/list`, unknown and prototype method names, every `tools/call` shape, every tool with valid arguments, every handler-side confirmation branch, over 60 argument validation failures (zod's exact messages and issue lists), every API and domain-search error mapping, refused connections and invalid base URLs, and stdio framing, pinning and error reporting.

## rmcp or direct JSON-RPC

The brief allowed either the `rmcp` crate or direct JSON-RPC. This port implements JSON-RPC directly (`src/protocol.rs`, `src/http.rs`, `src/stdio.rs`), because the goal is that existing clients see no difference, and rmcp could not give that:

- Error texts are part of the contract. Invalid requests and arguments are answered with zod's issue lists and messages (`Input validation error: Invalid arguments for tool ...: id: Too small: expected string to have >=1 characters`, `-32603` with the full issue dump for a malformed `initialize`), and the published input schemas are the ones zod generated. rmcp validates with serde and schemars and words errors its own way. `src/zod.rs` reproduces zod 4's semantics (issue order, `continue`/abort rules, unions, strict objects, safe integers, code-point lengths) and its English messages; the tool validators are built from the published JSON Schemas, which carry everything the source's zod schemas checked (the source uses no refinements or transforms).
- The SDK's HTTP handler serves the legacy stateless era in a specific way: an SSE stream per POST, events in completion order, a 15 s keep-alive comment, `202` for notification-only bodies, its own classifier ladder for malformed bodies (`415`, `413`, `406`, `400 -32700`, the batch limit of 100, one `initialize` per batch, unsupported `MCP-Protocol-Version`), and key orders in JSON (`{"result","jsonrpc","id"}` for results, `{"jsonrpc","id","error"}` for errors, `{"jsonrpc","error","id"}` for transport rejections). rmcp's Streamable HTTP server has different session, framing and rejection behaviour.
- stdio pins the connection's era on the first request or notification, reports invalid messages with zod's union dump on stderr, and needs `KMERHOSTING_API_KEY` only at that first message (without it, every request is answered `-32603 Internal server error` and the error is logged again for each message), which rmcp's service loop does not do.

The protocol surface used here is small (initialize, ping, tools/list, tools/call and notifications), so a direct implementation is short and keeps every byte under test.

## Parity table

| Source | Rust | Status |
| --- | --- | --- |
| `bin: kmerhosting-mcp` | `[[bin]] name = "kmerhosting-mcp"` | ported |
| transport choice: Streamable HTTP when `MCP_HTTP_PORT` is a non-zero number, else stdio | `main.rs` | ported, same `Number()` reading of the port and Bun's port error messages |
| `MCP_HTTP_PORT`, `MCP_HTTP_HOST` (default `127.0.0.1`), `MCP_PUBLIC_URL`, `KMERHOSTING_API_URL`, `KMERHOSTING_DOMAIN_SEARCH_URL`, `KMERHOSTING_OAUTH_BACKEND_URL`, `KMERHOSTING_API_KEY` | same | ported, same defaults and trimming |
| start-up lines on stderr (`listening on http://host:port/mcp`, `running on stdio`, `failed: ...`) | same | ported |
| `/health`, `OPTIONS` preflight, `404` for other paths | `http.rs` | ported, same bodies and headers |
| `/.well-known/oauth-protected-resource[/mcp]`, `/.well-known/oauth-authorization-server` | `http.rs` | ported, same metadata, 23 scopes in the same order |
| `/oauth/register`, `/oauth/token`, `/oauth/revoke` proxy to the OAuth backend | `proxy_oauth` | ported (prefix stripped, query dropped, same forwarded and returned headers, `cache-control: no-store`, CORS headers); an unreachable backend gives Bun's `500 Something went wrong!` |
| bearer parsing (`kh_live_`/`kh_oauth_` regex), `401` with `WWW-Authenticate` | `bearer_token`, `unauthorized` | ported |
| OAuth token introspection (`active === true`) before any API client is built | `oauth_token_active` | ported |
| Streamable HTTP, legacy stateless serving (protocol versions 2025-11-25 down to 2024-10-07) | `serve_mcp`, `serve_legacy`, `stream_responses` | ported, including every rejection, SSE framing, completion order and keep-alive |
| 2026-07-28 ("modern") era | `serve_modern`, `protocol.rs` | partly ported, see below |
| stdio transport (line framing, `\r` stripping, era pinning, error lines on stderr) | `stdio.rs` | ported |
| `initialize` (version negotiation, `serverInfo` kmerhosting 0.4.0, `capabilities.tools.listChanged`), `ping`, `tools/list` | `protocol.rs` | ported |
| `tools/call` order: wire validation, lookup, disabled names, argument validation (`arguments ?? {}`), handler, result validation | `call_tool` | ported, same messages (`Tool X not found`, `Tool X disabled` for `Object.prototype` names, `Invalid tools/call result` for an empty API body) |
| JSON-RPC message validation with zod (`JSONRPCMessageSchema`, `InitializeRequestSchema`, ...) | `schemas.rs`, `zod.rs` | ported, same issue dumps |
| 42 tools: names, descriptions, input JSON schemas | `tools.json` (the recorded `tools/list` entries), `tools.rs` | ported byte for byte |
| tool handlers: SDK calls, paths, `encodeURIComponent`, bodies, `Idempotency-Key` (UUID v4 or the given key), confirmation guards and their messages | `tools.rs`, `client.rs` | ported |
| results: `JSON.stringify(payload, null, 2)` text content, `isError` with `{error: {code, status, message, request_id}}` | `tools.rs`, `js.rs` | ported, including JavaScript number formatting and key order |
| SDK errors (`KmerHostingError` from the envelope or `X-Request-Id`, `request_failed`) and domain-search errors (`search_rate_limited`, `Retry-After`) | `client.rs` | ported |
| network errors (Bun's `fetch` wording) | `client::fetch_error` | ported for invalid URLs, unsupported schemes, DNS failures and refused connections; other failures are worded best effort |
| `MCP_TOOL_NAMES`, `MCP_SUPPORTED_SCOPES` exports | `tools::names()`, `tools::SUPPORTED_SCOPES` | ported |
| `createHttpHandler()` export | `http::router(Config)` | ported (an axum `Router`) |
| `tests/server.test.ts` (2 tests) | `tests/server.rs` (2 tests, same assertions, handler served in process with a local stand-in for `fetch`) | ported |
| `tests/integration.test.ts` (opt-in with `RUN_KMERHOSTING_INTEGRATION=1`) | `tests/integration.rs` (same switch, same secrets and variables) | ported; see the note on the tool count below |
| `tests/INTEGRATION.md` | same | ported (commands changed to cargo) |
| none | `tests/typescript_golden.rs`, unit tests, `scripts/local-smoke.sh` | added |
| `.github/workflows/ci.yml` (`bun test`, `tsc`, `dist/` up to date) | same file | replaced by fmt, clippy, tests, release build, offline smoke, shellcheck and `cargo audit` on ubuntu-24.04 |
| `.github/workflows/integration.yml` (nightly and on demand) | same file | ported (Rust toolchain, `cargo test --test integration`) |
| `.github/workflows/smoke.yml`, `.github/scripts/smoke.sh`, `.github/smoke-checks.txt` | same files | ported; the workflow runs on demand only until the Rust server is deployed (see notes) |
| `deploy/` (two systemd units, auto-deploy service, timer and script, Nginx site, README) | same files | ported: same port 8791, domain, paths, users and environment files; `ExecStart` runs `bin/kmerhosting-mcp`, the deploy script runs `cargo test` and `cargo build --release` instead of Bun; Nginx unchanged |
| `.env.example` | same | copied (placeholders only) |
| install with `bun add --global github:KmerHosting/mcp` (bundled `dist/`) | `cargo install --locked --git https://github.com/KmerHosting/mcp` | changed |

## The 2026-07-28 era

`@modelcontextprotocol/server` 2.4.0 also serves a draft protocol revision, 2026-07-28, in which a request carries its protocol version, client info and capabilities in `params._meta` (an "envelope") with matching `MCP-Protocol-Version`, `Mcp-Method` and `Mcp-Name` headers, discovered through `server/discover` instead of `initialize`. This port serves the legacy era only. What it does with 2026-07-28 traffic:

- Every rejection the TypeScript server makes before serving the modern era is ported: invalid envelopes (`-32602` with the envelope issues), a claim of a revision other than 2026-07-28, envelope claims inside batches, and the standard header checks (`-32020` when `MCP-Protocol-Version` or `Mcp-Method` is missing, or `Mcp-Name` is missing or differs). These cases match the TypeScript server exactly (the recorded "envelope claim" cases).
- A 2026-07-28 notification is accepted with `202`, as in TypeScript.
- A fully valid 2026-07-28 request (all headers present and consistent) is answered `400` with `-32022 Unsupported protocol version: 2026-07-28` and `data: {"supported": [the five legacy versions], "requested": "2026-07-28"}`. The TypeScript server would serve it. A conforming client then falls back to `initialize`, which works as before. Over stdio, an opening 2026-07-28 request gets the same `-32022` answer.
- `Mcp-Name` values in the `=?base64?...?=` encoding are compared as sent, not decoded (only reachable on the modern path).

The revision was still a draft in the SDK used by the source, and no recorded client depends on it. Implementing it fully means porting `server/discover`, per-request capabilities and the modern result shapes; see "Notes for the owner".

## Differences on purpose

- A `User-Agent: kmerhosting-mcp/0.4.0` header is sent upstream (Bun sends `Bun/1.4.x`).
- Upstream requests have 300 s connect and read timeouts; the TypeScript code set none. `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` are honoured, as Bun's `fetch` does.
- Bun's default 10 s idle timeout on HTTP connections is not reproduced: an SSE response waiting on a slow upstream call is no longer cut before the 15 s keep-alive comment.
- When stdin closes, the stdio server finishes the requests already running and writes their responses before exiting; the TypeScript server exited and dropped them.
- A legacy batch with two requests sharing one id gets a response for each. The SDK's transport closed the stream after the first response for that id and dropped the second.
- Diagnostic lines written to stderr in HTTP mode (`MCP HTTP error: ...`) are close to, but not always worded like, the SDK's `onerror` output. They are not part of the protocol and are not compared by the golden test.
- A `POST /mcp` whose declared `Content-Length` is over 4 MiB is answered `413` after the body is read and discarded (bounded to 16 MiB and 5 s), so the client receives the `413` instead of a reset connection, as with Bun.
- The `tools/list` entries follow the API since the port: three operation tools were added, and some descriptions now say what the API keeps in the Dashboard (a Free VPS and free hosting are read-only through it). The recorded `tools/list` bodies in the fixture are updated with them.
- `MCP_AUTHORIZE_URL` (added) sets the authorization endpoint published in the OAuth metadata; unset, it stays `https://dash.kmerhosting.com/oauth/authorize`. Test copies use it (DEPLOY-TEST.md).

## Edge cases that differ from the TypeScript server

- Network errors other than an invalid URL, an unsupported scheme, a DNS failure or a refused connection (TLS failures, resets mid-body, timeouts) are worded by `client::fetch_error` in Bun's style, not necessarily with Bun's exact text.
- A JSON body with a lone UTF-16 surrogate escape (`"\ud800"`) or nested more than 128 levels deep is not JSON for the Rust parser (`serde_json`), so it gets the parse error instead of being processed.

## Notes for the owner

- **Modern era.** Decide whether the hosted server must accept 2026-07-28 requests natively. Clients that support it fall back to `initialize` on the `-32022` answer, so nothing breaks today; serving it natively would mean porting the SDK's modern server path (`server/discover` and friends) once that revision is final.
- **Integration test tool count.** `tests/integration.test.ts` still expects 41 tools, but the server lists 42, so the nightly TypeScript run fails at that assertion when it gets that far. The Rust test compares with the real list (`tools::names()`).
- **Integration workflow target.** `integration.yml` checks the live `KH_INTEGRATION_MCP_URL` (default `https://mcp.kmerhosting.com/mcp`), which runs the TypeScript server until this port is deployed. It needs the same repository secrets as before (`KH_TEST_TOKEN_A`, `KH_TEST_TOKEN_B`, and optionally the service ids and revoked or expired tokens).
- **Smoke workflow.** It runs on demand only while `mcp.kmerhosting.com` still runs the TypeScript server; once the Rust server is deployed, add back the schedule (`17 */6 * * *`), the push trigger and the 240 s wait, as in KmerHosting/mcp.
- **Server toolchain.** The auto-deploy script now builds with cargo on the server, so the `kmermcp` user needs a Rust toolchain (1.88 or newer). The first release build there takes a few minutes. Building in CI and shipping the binary would avoid this; that was not set up, since the source deploys from a checkout too.
- **Install from GitHub.** The TypeScript README installed the server with `bun add --global github:KmerHosting/mcp`. The Rust README uses `cargo install --git https://github.com/KmerHosting/mcp` (adjust if the repository gets another name). No prebuilt binaries or crates.io package are published; if the repository is private, `cargo install --git` needs the user's GitHub credentials.
- **Body size.** The server accepts bodies up to 4 MiB, as the SDK does, while the Nginx site still limits them to 1 MiB (`client_max_body_size 1m`), unchanged from the source.
