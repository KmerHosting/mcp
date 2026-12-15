# Hosted MCP rollout

> **Production today:** `mcp.kmerhosting.com-rust.service` on `127.0.0.1:28791`, updated from GitHub
> releases as [DEPLOY-PROD.md](../DEPLOY-PROD.md) says. The steps below are the original first install.

Run the database and Edge Function changes before starting the VPS service.

## Supabase

The OAuth function `dashboard-mcp-oauth` and its migrations are in the private
KmerHosting/kmerhosting-supabase (`supabase/`, and `api/migrations/0003_oauth_access_tokens.sql`).
Both are already in production; a new Supabase project gets them from that repository's
`deploy-supabase.yml`.

The OAuth function must use the existing Dash secrets `SUPABASE_URL` and `SUPABASE_SERVICE_ROLE_KEY`. Do not copy either secret into the MCP repository.

## VPS

The service listens privately on 127.0.0.1:8791. Keep the existing API listener unchanged, even if it uses 8790.

The service runs the Rust binary `bin/kmerhosting-mcp` built in the checkout; Bun is no longer needed. Building needs a Rust toolchain (1.88 or newer) for the `kmermcp` user, for example rustup installed as that user, or `cargo` at `/usr/local/bin/cargo`.

```bash
sudo useradd --system --home /opt/kmerhosting-mcp --shell /usr/sbin/nologin kmermcp || true
sudo install -d -o kmermcp -g kmermcp /opt/kmerhosting-mcp
sudo -u kmermcp git clone https://github.com/KmerHosting/mcp-rust.git /opt/kmerhosting-mcp
cd /opt/kmerhosting-mcp
sudo -u kmermcp cargo test --locked
sudo -u kmermcp cargo build --release --locked
sudo -u kmermcp install -D -m 0755 target/release/kmerhosting-mcp bin/kmerhosting-mcp
sudo install -o root -g root -m 0600 .env.example /etc/kmerhosting-mcp.env
sudoedit /etc/kmerhosting-mcp.env
sudo install -o root -g root -m 0644 deploy/kmerhosting-mcp.service /etc/systemd/system/kmerhosting-mcp.service
sudo install -o root -g root -m 0644 deploy/nginx/mcp.kmerhosting.com.conf /etc/nginx/sites-available/mcp.kmerhosting.com.conf
sudo ln -s /etc/nginx/sites-available/mcp.kmerhosting.com.conf /etc/nginx/sites-enabled/mcp.kmerhosting.com.conf
sudo nginx -t
sudo systemctl daemon-reload
sudo systemctl enable --now kmerhosting-mcp
sudo systemctl reload nginx
```

Set `KMERHOSTING_OAUTH_BACKEND_URL` in `/etc/kmerhosting-mcp.env` to the real Supabase URL:

```
https://YOUR_PROJECT.supabase.co/functions/v1/dashboard-mcp-oauth
```

The certificate paths in the Nginx template must exist before `nginx -t`. If the certificate does not already exist, issue it first with your existing ACME method (for example, temporarily stop Nginx and use standalone mode):

```bash
sudo systemctl stop nginx
sudo certbot certonly --standalone -d mcp.kmerhosting.com
sudo systemctl start nginx
```

## Updates

Production installs the static build of each GitHub release with `release-deploy.sh` and
`mcp.kmerhosting.com.release.env` (see [DEPLOY-PROD.md](../DEPLOY-PROD.md)); the server needs no
compiler. `mcp.kmerhosting.com-deploy` and its auto-deploy timer build `main` on the server: they
belong to the Bun layout and are not enabled in production.

## Smoke test

```bash
curl -fsS https://mcp.kmerhosting.com/health
curl -fsS https://mcp.kmerhosting.com/.well-known/oauth-protected-resource
curl -fsS https://mcp.kmerhosting.com/.well-known/oauth-authorization-server
```

The public endpoint must not contain `KMERHOSTING_API_KEY`; every hosted user receives an individual OAuth token after Dashboard consent.
