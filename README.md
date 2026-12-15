<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/logo-inline-white.png">
  <img src=".github/assets/logo-inline-blue.png" alt="KmerHosting" height="56">
</picture>

# KmerHosting MCP Server

**Let AI assistants manage your KmerHosting account, over the Model Context Protocol.**

[![CI](https://github.com/KmerHosting/mcp-rust/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/KmerHosting/mcp-rust/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange.svg?logo=rust)](https://www.rust-lang.org)
[![Ubuntu 24.04](https://img.shields.io/badge/CI-Ubuntu%2024.04-e95420.svg?logo=ubuntu&logoColor=white)](.github/workflows/ci.yml)

[Development](docs/DEVELOPMENT.md) · [Porting notes](PORTING.md) · [Test deployment](DEPLOY-TEST.md)

</div>

---

42 tools for account, services, domains and DNS, email, hosting, LXC and KVM, over stdio or
Streamable HTTP, as one native binary with no runtime to install.

## Connect

**Hosted, with OAuth** (no shared key): point an OAuth 2.1 MCP client at

```text
https://mcp.kmerhosting.com/mcp
```

You approve the scopes on the KmerHosting dashboard.

**Local, with stdio:**

```sh
cargo install --locked --git https://github.com/KmerHosting/mcp-rust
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
scopes follow the key's IPv4 allowlist.

## Self-host

Set `MCP_HTTP_PORT`, `MCP_PUBLIC_URL` and `KMERHOSTING_OAUTH_BACKEND_URL` to serve `/mcp` over
HTTP. `deploy/` holds the systemd units and the nginx site; [DEPLOY-TEST.md](DEPLOY-TEST.md)
runs a test copy on `mcp-test.kmerhosting.com`.

## Deploy

[DEPLOY-PROD.md](DEPLOY-PROD.md) is the step-by-step switch of production to this version, with rollback.

## License

[Apache License 2.0](LICENSE). KmerHosting trademarks are not granted by the license.
