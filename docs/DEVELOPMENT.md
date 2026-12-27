# Development guide

The details behind the [README](../README.md): architecture, configuration, scripts, CI and deployment.

## Choose a connection method

| Method | Best for | Authentication |
| --- | --- | --- |
| Hosted OAuth | MCP clients with OAuth 2.1 support | Sign in to your KmerHosting account; no shared API key |
| Local stdio | Local clients, development and controlled automation | A scoped KmerHosting API key stored in the client environment |

## Method 1 — Hosted OAuth

Connect an OAuth 2.1-compatible MCP client to:

```text
https://mcp.kmerhosting.com/mcp
```

The server publishes OAuth discovery and Dynamic Client Registration metadata. Your client redirects you to `https://dash.kmerhosting.com/oauth/authorize` for PKCE consent. Sign in, select only the scopes the client needs, and approve the request. Hosted clients do **not** need a shared `KMERHOSTING_API_KEY`.

Use this method when the client supports hosted MCP servers and OAuth. Request `offline_access` only when the client genuinely needs refresh access.

## Method 2 — Local stdio

Build and install from the official GitHub repository (needs a Rust toolchain, 1.88 or newer):

```bash
cargo install --locked --git https://github.com/KmerHosting/mcp
```

The installed executable is `kmerhosting-mcp` (in `~/.cargo/bin`). Put a scoped API key in the MCP client's protected environment, never in its configuration file or source control:

```bash
export KMERHOSTING_API_KEY='kh_live_...'
```

Configure the local MCP client to start the server:

```json
{
  "mcpServers": {
    "kmerhosting": {
      "command": "kmerhosting-mcp",
      "env": {
        "KMERHOSTING_API_KEY": "kh_live_..."
      }
    }
  }
}
```

Optional API URL override for staging:

```bash
export KMERHOSTING_API_URL='https://api.kmerhosting.com'
```

Keep stdout reserved for MCP protocol messages in stdio mode; diagnostics are written to stderr.

## Hosted deployment (operators)

The server uses stdio by default. Set these variables only when operating a Streamable HTTP deployment at `/mcp`:

```bash
MCP_HTTP_PORT=8791
MCP_HTTP_HOST=127.0.0.1
MCP_PUBLIC_URL=https://mcp.kmerhosting.com
KMERHOSTING_OAUTH_BACKEND_URL=https://YOUR_PROJECT.supabase.co/functions/v1/dashboard-mcp-oauth
```

The systemd units, the release settings and the Nginx site are in [deploy/](../deploy/README.md). Production runs the static build attached to each GitHub release (`mcp.kmerhosting.com.service` on `127.0.0.1:28791` today); [DEPLOY-PROD.md](../DEPLOY-PROD.md) says how a release is installed and rolled back. The OAuth backend is the Supabase Edge Function `dashboard-mcp-oauth`: Supabase stays the backend, and **the Supabase schema and Edge Functions remain in the KmerHosting Dashboard and API repositories** (this repository, like KmerHosting/mcp, has none); this repository only talks to them over HTTPS.

[DEPLOY-TEST.md](../DEPLOY-TEST.md) runs a test copy on `mcp-test.kmerhosting.com` against the read-only test API (`MCP_AUTHORIZE_URL` points OAuth to the test dashboard).

## Tools

The server exposes account details and API activity (including operation routes and source IPv4s), service, domain/DNS, email hosting, shared hosting, LXC management, and KVM management tools. A Free VPS and free hosting are read-only through the API (free hosting can still be upgraded, cancelled or kept), so other write tools answer `403 free_plan_dashboard_only` for them. `kmerhosting_domains_search` checks availability and price of 1 to 20 domain names through the public search service (no scope needed, 20 searches per minute per IP; override the service with `KMERHOSTING_DOMAIN_SEARCH_URL`). Mutations accept an optional `idempotencyKey`. Destructive, credential, terminal and subscription-changing tools require explicit confirmation; dangerous API scopes are additionally restricted by the key's IPv4 allowlist.

`kmerhosting_operations_list`, `kmerhosting_operation_read` and `kmerhosting_operation_write` reach every customer operation of the API from `src/operations.json`, which `scripts/sync-operations.py` writes from the API's OpenAPI document (`python3 -I scripts/sync-operations.py https://api.kmerhosting.com/openapi.json src/operations.json`; CI runs it with `--check`). Public operations, PDF downloads and charge requests stay out. Purchases (`orders:write`) and irreversible changes need `confirm: true`. Some operations are capped per account by the API (`429 operation_quota_exceeded` with `Retry-After`, see the [API limits](https://github.com/KmerHosting/api#limits)); the tools return that answer as it is. Actions the API keeps in the Dashboard (account security, free plans, refund requests, payouts, referral codes, partner activation, support ratings) have no operation here.

## Security

The API key is read only from the environment and is never returned by a tool or written to logs. Use a secret manager or the MCP client's protected environment configuration. Never place the key in source control or a client-side application.

## Development

```bash
cargo fmt --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --locked
cargo build --release --locked
scripts/local-smoke.sh target/release/kmerhosting-mcp
```

`cargo test` includes the ported tests of the TypeScript server, and replays every case recorded from the TypeScript server (`tests/fixtures/typescript-golden.json`: 316 HTTP exchanges and 9 stdio sessions) against the binary. The remote integration test is opt-in; see [tests/INTEGRATION.md](../tests/INTEGRATION.md).
