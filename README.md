<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/logo-inline-white.png">
  <img src=".github/assets/logo-inline-blue.png" alt="KmerHosting" height="56">
</picture>

# KmerHosting MCP Server

**Let AI assistants work with your KmerHosting services, over the Model Context Protocol.**

[![CI](https://github.com/KmerHosting/mcp/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/KmerHosting/mcp/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange.svg?logo=rust)](https://www.rust-lang.org)
[![Ubuntu 24.04](https://img.shields.io/badge/CI-Ubuntu%2024.04-e95420.svg?logo=ubuntu&logoColor=white)](.github/workflows/ci.yml)

[API reference](https://api.kmerhosting.com/docs) · [Development](docs/DEVELOPMENT.md) · [Production](DEPLOY-PROD.md)

</div>

---

Manage your KmerHosting services from an AI assistant: domains, DNS, email, hosting, VPS, billing
and support. Some actions stay in the Dashboard on purpose.

45 tools for account, services, domains and DNS, email, hosting, LXC and KVM, over stdio or
Streamable HTTP, as one native binary with no runtime to install. Three of them reach every
operation of the API by name: `kmerhosting_operations_list`, `kmerhosting_operation_read` and
`kmerhosting_operation_write`, pending orders and failed recharges included. The full list of
operations, with their fields and scopes, is in the [API reference](https://api.kmerhosting.com/docs).

## Connect

**Hosted, with OAuth** (no shared key): point an OAuth 2.1 MCP client at

```text
https://mcp.kmerhosting.com/mcp
```

You approve the scopes on the KmerHosting dashboard.

**Local, with stdio:**

```sh
cargo install --locked --git https://github.com/KmerHosting/mcp
```

```json
{
  "mcpServers": {
    "kmerhosting": {
      "command": "kmerhosting-mcp",
      "env": { "KMERHOSTING_API_KEY": "kh_live_..." }
    }
  }
}
```

Destructive, credential and subscription tools ask for explicit confirmation, and dangerous
scopes follow the key's IPv4 allowlist. `kmerhosting_operation_write` needs `confirm: true` for
anything paid from the account credit or that cannot be undone.

## Limits

The server follows the [API limits](https://github.com/KmerHosting/api#limits):

- Free plans are ordered in the Dashboard, and free hosting and a Free VPS are read-only through the
  API (`403 free_plan_dashboard_only`). Free hosting can still be upgraded, cancelled or kept.
- Some operations are capped per account, for all its keys and tokens together: new services,
  paid changes, recharges, support tickets and replies, DNS changes, reinstalls, password resets
  and a few more. A capped call answers `429 operation_quota_exceeded`; retry after `Retry-After`.
- Account security, refund requests, payouts, referral codes, partner activation and support
  ratings stay in the Dashboard.

## Self-host

Set `MCP_HTTP_PORT`, `MCP_PUBLIC_URL` and `KMERHOSTING_OAUTH_BACKEND_URL` to serve `/mcp` over
HTTP. `deploy/` holds the systemd units and the nginx site.

## Production

Serves `https://mcp.kmerhosting.com/mcp`. [DEPLOY-PROD.md](DEPLOY-PROD.md) covers deployment,
health checks, rollback and updates from GitHub releases.

## License

[Apache License 2.0](LICENSE). KmerHosting trademarks are not granted by the license.
