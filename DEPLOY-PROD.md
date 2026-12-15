# Production cutover: mcp.kmerhosting.com

> **New server from zero:** follow `NEW-SERVER.md` in the private `KmerHosting/kmerhosting-supabase`
> (what runs where, ports, DNS, values to copy, final checks). This file covers the switch on the
> current server.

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

## 1. Stop the old auto-deploy and get the binary

Production has no Rust toolchain and needs none: the binary comes from a GitHub release, or from the
build host (host77). The Rust service reuses the account of the running service.

```sh
systemctl disable --now mcp.kmerhosting.com-auto-deploy.timer
svc_user=$(systemctl show -p User --value mcp.kmerhosting.com.service); echo "${svc_user:?the old unit has no User=}"
install -d -o "$svc_user" -g "$svc_user" /opt/mcp.kmerhosting.com-rust /opt/mcp.kmerhosting.com-rust/bin
```

**From a GitHub release** (each release carries a static x86_64 Linux build and its SHA-256):

```sh
cd "$(mktemp -d)"
base=https://github.com/KmerHosting/mcp-rust/releases/latest/download   # or .../releases/download/<tag>
curl -fsSLO "$base/kmerhosting-mcp-x86_64-linux.tar.gz" && curl -fsSLO "$base/kmerhosting-mcp-x86_64-linux.tar.gz.sha256"
sha256sum -c kmerhosting-mcp-x86_64-linux.tar.gz.sha256
tar -xzf kmerhosting-mcp-x86_64-linux.tar.gz -C /opt/mcp.kmerhosting.com-rust    # bin/, deploy/, VERSION
```

**Or from the build host**, if no release is published yet:

```sh
# On host77:
git clone https://github.com/KmerHosting/mcp-rust && cd mcp-rust
cargo test --locked --quiet && cargo build --release --locked
scp target/release/kmerhosting-mcp root@PRODUCTION:/opt/mcp.kmerhosting.com-rust/bin/
scp -r deploy root@PRODUCTION:/opt/mcp.kmerhosting.com-rust/
```

A glibc build from host77 runs on production when host77's Ubuntu is not newer
(`ldd --version | head -n1` on both). The release build is static and runs on any x86_64 Linux.

```sh
chown -R "$svc_user:$svc_user" /opt/mcp.kmerhosting.com-rust && chmod 0755 /opt/mcp.kmerhosting.com-rust/bin/kmerhosting-mcp
```

## 2. Start it on port 28791

The unit is made from the running one, so it keeps its account, settings file and limits. `env`
sets the port last, so it wins over the settings file.

```sh
old=$(systemctl show -p FragmentPath --value mcp.kmerhosting.com.service); echo "$old"
sed -e 's#^WorkingDirectory=.*#WorkingDirectory=/opt/mcp.kmerhosting.com-rust#' \
    -e 's#^ReadWritePaths=/opt/mcp.kmerhosting.com$#ReadWritePaths=/opt/mcp.kmerhosting.com-rust#' \
    -e 's#^ExecStart=.*#ExecStart=/usr/bin/env MCP_HTTP_HOST=127.0.0.1 MCP_HTTP_PORT=28791 /opt/mcp.kmerhosting.com-rust/bin/kmerhosting-mcp#' \
    -e '/^ExecStartPre=/d' \
    -e 's#^Description=.*#Description=mcp.kmerhosting.com MCP server (Rust, cutover)#' \
    "$old" > /etc/systemd/system/mcp.kmerhosting.com-rust.service
diff "$old" /etc/systemd/system/mcp.kmerhosting.com-rust.service   # only these lines differ; fix any other path by hand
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
site=$(readlink -f "$(grep -Rl 'server_name mcp.kmerhosting.com' /etc/nginx/sites-enabled/ /etc/nginx/conf.d/ | head -n1)"); echo "$site"
grep -n proxy_pass "$site"   # the old port must be there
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

The Rust build moves to the usual folder, unit and port (a restart of a few seconds), and the
Bun folder and unit are kept aside to go back if ever needed.

```sh
old=$(systemctl show -p FragmentPath --value mcp.kmerhosting.com.service); echo "$old"
cp -a "$old" /root/mcp.kmerhosting.com.service.bun
systemctl stop mcp.kmerhosting.com.service
mv /opt/mcp.kmerhosting.com /opt/mcp.kmerhosting.com-bun && mv /opt/mcp.kmerhosting.com-rust /opt/mcp.kmerhosting.com
sed -e 's#/opt/mcp.kmerhosting.com-rust#/opt/mcp.kmerhosting.com#g' -e 's#MCP_HTTP_PORT=28791 #MCP_HTTP_PORT=8791 #' -e 's# (Rust, cutover)##' \
    /etc/systemd/system/mcp.kmerhosting.com-rust.service > "$old"
systemctl daemon-reload && systemctl start mcp.kmerhosting.com.service
curl -fsS http://127.0.0.1:8791/health
site=$(readlink -f "$(grep -Rl 'server_name mcp.kmerhosting.com' /etc/nginx/sites-enabled/ /etc/nginx/conf.d/ | head -n1)")
sed -i 's#proxy_pass http://127.0.0.1:28791#proxy_pass http://127.0.0.1:8791#g' "$site"
nginx -t && systemctl reload nginx
systemctl disable --now mcp.kmerhosting.com-rust && rm /etc/systemd/system/mcp.kmerhosting.com-rust.service && systemctl daemon-reload
```

## Updates from GitHub releases

Each release that Release Please publishes gets a static build attached by GitHub Actions
(`artifacts.yml`). The server only downloads it: no compiler, no checkout, no token (public
repository). The timer checks every five minutes; a release whose health check fails is switched
back at once and not retried.

**Production today: the cutover layout.** Step 5 is not done yet. nginx sends the traffic to
`mcp.kmerhosting.com-rust.service` on `127.0.0.1:28791`, the live binary is
`/opt/mcp.kmerhosting.com-rust/bin/kmerhosting-mcp`, and the Bun unit `mcp.kmerhosting.com.service` (port 8791) still
runs without traffic: leave it alone. `deploy/mcp.kmerhosting.com.release.env` targets this layout. No timer is
enabled: each release is installed by hand, one service at a time (replace `vX.Y.Z` with the tag):

```sh
install -d -m 0700 /root/kh-release && cd /root/kh-release
raw=https://raw.githubusercontent.com/KmerHosting/mcp-rust/vX.Y.Z/deploy
curl -fsSLo release-deploy.sh "$raw/release-deploy.sh" && chmod 0700 release-deploy.sh
curl -fsSLO "$raw/mcp.kmerhosting.com.release.env"
cp -a /opt/mcp.kmerhosting.com-rust/bin/kmerhosting-mcp /opt/mcp.kmerhosting.com-rust/bin/kmerhosting-mcp.before-vX.Y.Z
./release-deploy.sh /root/kh-release/mcp.kmerhosting.com.release.env vX.Y.Z
```

Then run the checks of `.github/smoke-checks.txt` (or the Smoke workflow). If one fails, put the
`.before-vX.Y.Z` copy back and `systemctl restart mcp.kmerhosting.com-rust`. The script keeps its own `.previous`
copy and the last three releases in `/var/lib/mcp.kmerhosting.com/releases`; the `.before-*` copies are only
removed by hand.

**After step 5**, set the three paths of the settings file back to the finished layout
(`/opt/mcp.kmerhosting.com/bin/kmerhosting-mcp`, `mcp.kmerhosting.com.service`, `http://127.0.0.1:8791/health`). Then the
updates can run from the timer:

```sh
cd /opt/mcp.kmerhosting.com                         # the unpacked release (or a checkout) that holds deploy/
install -d -m 0755 /etc/kmerhosting
install -m 0755 deploy/release-deploy.sh /usr/local/sbin/kh-release-deploy
install -m 0644 deploy/mcp.kmerhosting.com.release.env /etc/kmerhosting/
install -m 0644 deploy/systemd/mcp.kmerhosting.com-release-deploy.service deploy/systemd/mcp.kmerhosting.com-release-deploy.timer /etc/systemd/system/
systemctl daemon-reload && systemctl enable --now mcp.kmerhosting.com-release-deploy.timer
systemctl start mcp.kmerhosting.com-release-deploy && journalctl -u mcp.kmerhosting.com-release-deploy -n 20 --no-pager
```

Check the paths in `/etc/kmerhosting/mcp.kmerhosting.com.release.env` against the server first. To install a
given release by hand: `kh-release-deploy /etc/kmerhosting/mcp.kmerhosting.com.release.env v1.2.3`; to retry a
release that failed here: add `KH_FORCE=1` in front. To pause updates:
`systemctl disable --now mcp.kmerhosting.com-release-deploy.timer`.
