# Test deployment: mcp-test.kmerhosting.com

A copy of the MCP server on its own domain, next to production. Its tools call the
**read-only test API** (`api-test.kmerhosting.com`, see api-rust's DEPLOY-TEST.md), so every
tool that reads works and every tool that would change something answers `read_only`. Deploy
the test API first.

## Rules

- Never stop, restart, edit or replace `mcp.kmerhosting.com.service`, its auto-deploy timer,
  `/etc/mcp.kmerhosting.com.env`, its nginx site or its certificate. Everything here is new.
- Never change Supabase (no migration, function deploy, secret or setting).
- Run `nginx -t` before every `systemctl reload nginx`; if it fails, remove the new site and stop.

## Layout

| What | Where |
| --- | --- |
| Checkout | `/opt/kmerhosting-test/mcp-rust` |
| Binary | `/opt/kmerhosting-test/bin/kmerhosting-mcp` |
| Settings | `/etc/kmerhosting-test/mcp.env` (mode 640, owner `root:kmermcp`) |
| Unit | `kmerhosting-mcp-test.service` ([deploy/test/](deploy/test/kmerhosting-mcp-test.service)) |
| Port | `127.0.0.1:18791`; check it is free with `ss -ltn` |
| nginx | [deploy/test/mcp-test.kmerhosting.com.conf](deploy/test/mcp-test.kmerhosting.com.conf) |
| Health | `curl -fsS https://mcp-test.kmerhosting.com/health` |

The unit sets `MCP_HTTP_HOST`, `MCP_HTTP_PORT` and `KMERHOSTING_API_URL=https://api-test.kmerhosting.com`
on its command line, so `mcp.env` cannot point the tools at the production API.

## Requirements

- DNS: `mcp-test.kmerhosting.com` points to this server.
- Rust stable (1.85 or later). The `kmermcp` user of production (`useradd --system kmermcp` if
  this server has none).

## Build

```sh
git clone https://github.com/KmerHosting/mcp-rust /opt/kmerhosting-test/mcp-rust
cd /opt/kmerhosting-test/mcp-rust
cargo build --release --locked
install -D -m 0755 target/release/kmerhosting-mcp /opt/kmerhosting-test/bin/kmerhosting-mcp
```

## Settings

`/etc/kmerhosting-test/mcp.env`:

| Variable | Test value |
| --- | --- |
| `MCP_PUBLIC_URL` | `https://mcp-test.kmerhosting.com` |
| `MCP_AUTHORIZE_URL` | `https://dash-test.kmerhosting.com/oauth/authorize` |
| `KMERHOSTING_OAUTH_BACKEND_URL` | production value (the `dashboard-mcp-oauth` function) |
| `KMERHOSTING_DOMAIN_SEARCH_URL` | unset (public availability search, read only) |

`MCP_HTTP_HOST`, `MCP_HTTP_PORT` and `KMERHOSTING_API_URL` are ignored in this file.

## Install

```sh
install -d -m 750 /etc/kmerhosting-test
# write /etc/kmerhosting-test/mcp.env, then:
chown root:kmermcp /etc/kmerhosting-test/mcp.env && chmod 640 /etc/kmerhosting-test/mcp.env
certbot certonly --nginx -d mcp-test.kmerhosting.com
cp deploy/test/mcp-test.kmerhosting.com.conf /etc/nginx/sites-available/
ln -s /etc/nginx/sites-available/mcp-test.kmerhosting.com.conf /etc/nginx/sites-enabled/
nginx -t && systemctl reload nginx
cp deploy/test/kmerhosting-mcp-test.service /etc/systemd/system/
systemctl daemon-reload && systemctl enable --now kmerhosting-mcp-test
curl -fsS http://127.0.0.1:18791/health
curl -fsS https://mcp-test.kmerhosting.com/.well-known/oauth-authorization-server
```

Connect an MCP client to `https://mcp-test.kmerhosting.com/mcp`, either with an API key
(`Authorization: Bearer kh_…`) or through OAuth, which opens the test dashboard.

## Update

```sh
cd /opt/kmerhosting-test/mcp-rust && git pull --ff-only
# then the Build section again, and:
systemctl restart kmerhosting-mcp-test
```

## What is still real

- OAuth client registration, approval and tokens are stored in production: a token issued
  through the test copy also works on the production API. Revoke it in the dashboard after
  testing.
- API keys are the production ones; reads mark them as used and are recorded in API usage.
- Reads return real customer data: test with your own account.

No Supabase or Cloudflare setting is needed beyond dash-rust's DEPLOY-TEST.md.

## Remove

```sh
systemctl disable --now kmerhosting-mcp-test
rm /etc/systemd/system/kmerhosting-mcp-test.service /etc/nginx/sites-enabled/mcp-test.kmerhosting.com.conf
nginx -t && systemctl reload nginx && systemctl daemon-reload
rm /etc/kmerhosting-test/mcp.env
```
