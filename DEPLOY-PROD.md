# Production cutover: mcp.kmerhosting.com

The Rust server is a drop-in replacement for the Bun one: same tools, OAuth flow, environment file,
user and port. It starts on port 28791 next to the running server, nginx switches only after the
health checks pass, and the Bun server keeps running so one nginx reload rolls back.

Supabase is not changed. Run everything as root on the production server.

The steps below use the `mcp.kmerhosting.com.service` layout (`/opt/mcp.kmerhosting.com`,
`/etc/mcp.kmerhosting.com.env`). If `ss -ltnp | grep 8791` shows `kmerhosting-mcp.service` instead,
replace those three names with `kmerhosting-mcp.service`, `/opt/kmerhosting-mcp` and
`/etc/kmerhosting-mcp.env`.

## What changes

| | Bun (now) | Rust (during cutover) | Rust (finished) |
| --- | --- | --- | --- |
| Unit | `mcp.kmerhosting.com.service` | `mcp.kmerhosting.com-rust.service` | `mcp.kmerhosting.com.service` |
| Port | `127.0.0.1:8791` | `127.0.0.1:28791` | `127.0.0.1:8791` |
| Code | `/opt/mcp.kmerhosting.com` | `/opt/mcp.kmerhosting.com-rust` | `/opt/mcp.kmerhosting.com` |
| Settings | `/etc/mcp.kmerhosting.com.env` | same file, unchanged | same |
| Health | `GET /health` | same | same |

## Environment

Same names as the Bun server, nothing renamed or new: `MCP_HTTP_HOST`, `MCP_HTTP_PORT`,
`MCP_PUBLIC_URL`, `KMERHOSTING_API_URL`, `KMERHOSTING_OAUTH_BACKEND_URL`, optional
`KMERHOSTING_DOMAIN_SEARCH_URL`. `KMERHOSTING_API_KEY` stays unset on the hosted server.

## 1. Stop the old auto-deploy and build

```sh
systemctl disable --now mcp.kmerhosting.com-auto-deploy.timer
runuser -u kmermcp -- git clone https://github.com/KmerHosting/mcp-rust /opt/mcp.kmerhosting.com-rust
cd /opt/mcp.kmerhosting.com-rust
runuser -u kmermcp -- cargo test --locked --quiet
runuser -u kmermcp -- cargo build --release --locked --quiet
runuser -u kmermcp -- install -D -m 0755 target/release/kmerhosting-mcp bin/kmerhosting-mcp
```

## 2. Start it on port 28791

```sh
sed -e 's#WorkingDirectory=/opt/mcp.kmerhosting.com#WorkingDirectory=/opt/mcp.kmerhosting.com-rust#' \
    -e 's#ReadWritePaths=/opt/mcp.kmerhosting.com#ReadWritePaths=/opt/mcp.kmerhosting.com-rust#' \
    -e 's#^ExecStart=.*#ExecStart=/usr/bin/env MCP_HTTP_HOST=127.0.0.1 MCP_HTTP_PORT=28791 /opt/mcp.kmerhosting.com-rust/bin/kmerhosting-mcp#' \
    -e 's#^Description=.*#Description=mcp.kmerhosting.com MCP server (Rust, cutover)#' \
    deploy/mcp.kmerhosting.com.service > /etc/systemd/system/mcp.kmerhosting.com-rust.service
systemctl daemon-reload && systemctl enable --now mcp.kmerhosting.com-rust
```

## 3. Health checks (all must pass)

```sh
curl -fsS http://127.0.0.1:28791/health
diff <(curl -fsS http://127.0.0.1:8791/.well-known/oauth-protected-resource) \
     <(curl -fsS http://127.0.0.1:28791/.well-known/oauth-protected-resource) && echo same-metadata
curl -s -o /dev/null -w '%{http_code}\n' -X POST http://127.0.0.1:28791/mcp   # 401: sign-in required
journalctl -u mcp.kmerhosting.com-rust -n 50 --no-pager
```

## 4. Switch nginx

```sh
site=$(readlink -f "$(grep -rl 'server_name mcp.kmerhosting.com' /etc/nginx/sites-enabled/ | head -n1)"); echo "$site"
cp -a "$site" /root/mcp.nginx.before-rust
sed -i 's#proxy_pass http://127.0.0.1:8791#proxy_pass http://127.0.0.1:28791#g' "$site"
nginx -t && systemctl reload nginx
curl -fsS https://mcp.kmerhosting.com/health
```

Connect an MCP client (Claude, sign in with OAuth) and list your services.

## Rollback (seconds)

```sh
cp -a /root/mcp.nginx.before-rust "$site" && nginx -t && systemctl reload nginx
```

## 5. Finish (after 48 hours without problems)

```sh
cp -a /etc/systemd/system/mcp.kmerhosting.com.service /root/mcp.kmerhosting.com.service.bun
systemctl stop mcp.kmerhosting.com.service
mv /opt/mcp.kmerhosting.com /opt/mcp.kmerhosting.com-bun && mv /opt/mcp.kmerhosting.com-rust /opt/mcp.kmerhosting.com
install -m 0644 /opt/mcp.kmerhosting.com/deploy/mcp.kmerhosting.com.service /opt/mcp.kmerhosting.com/deploy/mcp.kmerhosting.com-auto-deploy.* /etc/systemd/system/
install -m 0755 /opt/mcp.kmerhosting.com/deploy/mcp.kmerhosting.com-deploy /usr/local/sbin/mcp.kmerhosting.com-deploy
systemctl daemon-reload && systemctl start mcp.kmerhosting.com.service
curl -fsS http://127.0.0.1:8791/health
sed -i 's#proxy_pass http://127.0.0.1:28791#proxy_pass http://127.0.0.1:8791#g' "$site"
nginx -t && systemctl reload nginx
systemctl disable --now mcp.kmerhosting.com-rust && systemctl enable --now mcp.kmerhosting.com-auto-deploy.timer
```
