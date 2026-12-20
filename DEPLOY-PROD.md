# Production: mcp.kmerhosting.com

> **New server from zero:** follow `NEW-SERVER.md` in the private `KmerHosting/kmerhosting-supabase`
> (what runs where, ports, DNS, values to copy, final checks). This file describes the server as it
> runs now and how to update it.

The hosted MCP server runs as one static binary under systemd; nginx keeps TLS and proxies
`mcp.kmerhosting.com` to it. The Bun server it replaced (switch of 2026-12-15) has been removed.
Supabase is not changed by an update. Run everything as root.

## Production layout

| | |
| --- | --- |
| Unit | `mcp.kmerhosting.com.service` (user `kmermcp`) |
| Port | `127.0.0.1:28791` (nginx `mcp.kmerhosting.com` → 28791) |
| Binary | `/opt/mcp.kmerhosting.com/bin/kmerhosting-mcp` |
| Settings | `/etc/mcp.kmerhosting.com.env` |
| Releases | `/var/lib/mcp.kmerhosting.com/releases` (last three) |
| Health | `GET /health` |

## Environment

Read from `/etc/mcp.kmerhosting.com.env`: `MCP_HTTP_HOST`, `MCP_HTTP_PORT` (the unit sets both last,
so they win), `MCP_PUBLIC_URL`, `KMERHOSTING_API_URL`, `KMERHOSTING_OAUTH_BACKEND_URL`, optional
`KMERHOSTING_DOMAIN_SEARCH_URL`. `KMERHOSTING_API_KEY` stays unset on the hosted server.

## Update from a GitHub release

Each release that Release Please publishes gets a static build attached by GitHub Actions
(`artifacts.yml`). The server only downloads it: no compiler, no checkout, no token (public
repository). No timer is enabled: each release is installed by hand, one service at a time
(replace `vX.Y.Z` with the tag):

```sh
install -d -m 0700 /root/kh-release && cd /root/kh-release
raw=https://raw.githubusercontent.com/KmerHosting/mcp/vX.Y.Z/deploy
curl -fsSLo release-deploy.sh "$raw/release-deploy.sh" && chmod 0700 release-deploy.sh
curl -fsSLO "$raw/mcp.kmerhosting.com.release.env"
./release-deploy.sh /root/kh-release/mcp.kmerhosting.com.release.env vX.Y.Z
```

The script checks the SHA-256 of the download, copies the binary over the live one (the previous one stays as `.previous`), restarts `mcp.kmerhosting.com.service` and checks
`http://127.0.0.1:28791/health`; a release whose health check fails is switched back at once. Then run the checks
of `.github/smoke-checks.txt` (or the Smoke workflow). It keeps the last three releases in
`/var/lib/mcp.kmerhosting.com/releases`.

## Rollback

```sh
cp -a /opt/mcp.kmerhosting.com/bin/kmerhosting-mcp.previous /opt/mcp.kmerhosting.com/bin/kmerhosting-mcp
systemctl restart mcp.kmerhosting.com && curl -fsS http://127.0.0.1:28791/health
```

Or install the previous tag with `release-deploy.sh` as above.

## Automatic updates (optional)

```sh
cd /opt/mcp.kmerhosting.com    # holds deploy/
install -d -m 0755 /etc/kmerhosting
install -m 0755 deploy/release-deploy.sh /usr/local/sbin/kh-release-deploy
install -m 0644 deploy/mcp.kmerhosting.com.release.env /etc/kmerhosting/
install -m 0644 deploy/systemd/mcp.kmerhosting.com-release-deploy.service deploy/systemd/mcp.kmerhosting.com-release-deploy.timer /etc/systemd/system/
systemctl daemon-reload && systemctl enable --now mcp.kmerhosting.com-release-deploy.timer
systemctl start mcp.kmerhosting.com-release-deploy && journalctl -u mcp.kmerhosting.com-release-deploy -n 20 --no-pager
```

Check the paths in `/etc/kmerhosting/mcp.kmerhosting.com.release.env` against the server first. To retry a release
that failed here, add `KH_FORCE=1` in front of the command. To pause updates:
`systemctl disable --now mcp.kmerhosting.com-release-deploy.timer`.
