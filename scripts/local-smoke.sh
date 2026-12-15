#!/usr/bin/env bash
# Smoke test of a built binary, offline: HTTP mode (health, OAuth discovery, anonymous /mcp refused)
# and stdio mode (ping answered with a key, refused without one).
#
# Usage: scripts/local-smoke.sh [path/to/kmerhosting-mcp]   (default target/release/kmerhosting-mcp)
set -Eeuo pipefail

bin="${1:-target/release/kmerhosting-mcp}"
port="${SMOKE_PORT:-18791}"
log="$(mktemp)"
server_pid=""
cleanup() {
  if [[ -n "$server_pid" ]]; then
    kill "$server_pid" 2>/dev/null || true
  fi
  rm -f "$log"
}
trap cleanup EXIT

env -i PATH="$PATH" MCP_HTTP_PORT="$port" MCP_PUBLIC_URL=https://mcp.example.test "$bin" 2>"$log" &
server_pid=$!
for _ in $(seq 50); do
  grep -q "listening on" "$log" && break
  sleep 0.1
done
grep -qF "KmerHosting MCP server listening on http://127.0.0.1:$port/mcp" "$log"

base="http://127.0.0.1:$port"
local_curl() { curl --noproxy "*" "$@"; }
test "$(local_curl -fsS "$base/health")" = '{"status":"ok","service":"kmerhosting-mcp","transport":"streamable-http"}'
local_curl -fsS "$base/.well-known/oauth-protected-resource" | grep -qF '"resource":"https://mcp.example.test/mcp"'
local_curl -fsS "$base/.well-known/oauth-authorization-server" | grep -qF '"issuer":"https://mcp.example.test"'
test "$(local_curl -s -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/json' -d '{}' "$base/mcp")" = 401
echo "http ok"

ping='{"jsonrpc":"2.0","id":1,"method":"ping"}'
answer="$(echo "$ping" | env -i PATH="$PATH" KMERHOSTING_API_KEY=kh_live_smoke "$bin" 2>/dev/null)"
test "$answer" = '{"result":{},"jsonrpc":"2.0","id":1}'
answer="$(echo "$ping" | env -i PATH="$PATH" "$bin" 2>/dev/null)"
test "$answer" = '{"jsonrpc":"2.0","id":1,"error":{"code":-32603,"message":"Internal server error"}}'
echo "stdio ok"
