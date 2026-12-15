// Records the observable behaviour of the TypeScript MCP server into
// tests/fixtures/typescript-golden.json. The Rust test suite replays every
// case against the Rust binary (tests/typescript_golden.rs).
//
// Usage (from a checkout of KmerHosting/mcp with `bun install` and `bun run build` done):
//   bun scripts/typescript-golden.ts /path/to/KmerHosting/mcp > tests/fixtures/typescript-golden.json
//
// The TypeScript server runs as a real process (`bun dist/index.js`), over HTTP and stdio,
// against a local mock of the KmerHosting API, the public domain search and the OAuth backend.
// The mock rules are mirrored in tests/common/mod.rs; keep both in sync.

import { gzipSync } from "node:zlib";

const sourceDir = process.argv[2];
if (!sourceDir) throw new Error("usage: bun scripts/typescript-golden.ts <KmerHosting/mcp checkout>");
const entry = `${sourceDir.replace(/\/+$/, "")}/dist/index.js`;

const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}/g;
const normalize = (text: string) => text.replace(UUID, "<uuid>");

// ---------------------------------------------------------------- mock upstream

type Upstream = { method: string; path: string; headers: Record<string, string>; body: string | null };
let upstream: Upstream[] = [];

const RECORDED_UPSTREAM_HEADERS = ["accept", "authorization", "content-type", "idempotency-key"];

const ECHO_EXTRAS = '"price":1.50,"big":1e21,"small":1e-7,"neg":-0,"exp":2.5E+3,"text":"\\u00e9\\u2713\\ud83d\\ude00\\u2028"';

function api(method: string, path: string, body: string | null): Response {
  if (path.includes("err-404")) {
    return new Response('{"error":{"code":"not_found","message":"Service not found.","request_id":"req_body"}}', {
      status: 404, headers: { "Content-Type": "application/json", "X-Request-Id": "req_header" },
    });
  }
  if (path.includes("err-500")) return new Response("upstream exploded", { status: 500, headers: { "Content-Type": "text/plain" } });
  if (path.includes("err-hdr")) return new Response('{"error":{}}', { status: 409, headers: { "Content-Type": "application/json", "X-Request-Id": "req_hdr_only" } });
  if (path.includes("err-empty")) return new Response(null, { status: 502 });
  if (path.includes("err-odd")) {
    return new Response('{"error":{"code":42,"message":{"a":1},"request_id":0}}', { status: 422, headers: { "Content-Type": "application/json", "X-Request-Id": "" } });
  }
  if (path.includes("err-array-msg")) return new Response('{"error":{"message":["a","b"],"code":null,"request_id":"r"}}', { status: 400 });
  if (path.includes("ok-empty")) return new Response(null, { status: 200 });
  if (path.includes("ok-204")) return new Response(null, { status: 204 });
  if (path.includes("ok-text")) return new Response("plain text body", { status: 200 });
  if (path.includes("ok-array")) return new Response("[1,\"two\",{\"3\":3,\"b\":2,\"a\":1}]", { status: 200 });
  if (path.includes("ok-null")) return new Response("null", { status: 200 });
  if (path.includes("ok-string")) return new Response('"just a string"', { status: 200 });
  if (path.includes("ok-bom")) return new Response("﻿{\"data\":{\"bom\":true}}", { status: 200 });
  const echoBody = body === null ? "null" : body;
  return new Response(`{"data":{"method":${JSON.stringify(method)},"path":${JSON.stringify(path)},"body":${echoBody},${ECHO_EXTRAS}},"request_id":"req_ok"}`, {
    status: 200, headers: { "Content-Type": "application/json" },
  });
}

function search(url: URL): Response {
  const domains = url.searchParams.get("domains") ?? "";
  if (domains.includes("rate.cm")) {
    return new Response('{"error":"search_rate_limited","message":"Too many searches."}', { status: 429, headers: { "Retry-After": "30", "Content-Type": "application/json" } });
  }
  if (domains.includes("limit.cm")) return new Response("{}", { status: 429 });
  if (domains.includes("bad.cm")) return new Response("bad request text", { status: 400 });
  if (domains.includes("down.cm")) return new Response('{"error":{"code":"x"},"message":5}', { status: 503, headers: { "Retry-After": "soon" } });
  if (domains.includes("nullbody.cm")) return new Response("null", { status: 500 });
  if (domains.includes("nullok.cm")) return new Response("null", { status: 200 });
  if (domains.includes("empty.cm")) return new Response("", { status: 200 });
  if (domains.includes("text.cm")) return new Response("not json", { status: 200 });
  return new Response(`{"results":[{"domain":${JSON.stringify(domains)},"available":true,"price":{"amount":5000.0,"currency":"XAF"}}],"query":${JSON.stringify(url.search)}}`, {
    status: 200, headers: { "Content-Type": "application/json" },
  });
}

function oauth(method: string, path: string, headers: Headers, body: string | null): Response {
  if (path === "/introspect") {
    const token = new URLSearchParams(body ?? "").get("token") ?? "";
    if (token.startsWith("kh_oauth_active")) return Response.json({ active: true, scope: "account:read" });
    if (token.startsWith("kh_oauth_500")) return Response.json({ active: true }, { status: 500 });
    if (token.startsWith("kh_oauth_text")) return new Response("active", { status: 200 });
    if (token.startsWith("kh_oauth_truthy")) return Response.json({ active: "yes" });
    return Response.json({ active: false });
  }
  const status = path === "/register" ? 201 : path === "/revoke" ? 400 : 200;
  const payload = JSON.stringify({ upstreamMethod: method, upstreamPath: path, contentType: headers.get("content-type"), body });
  if (body?.includes("gzip") && (headers.get("accept-encoding") ?? "").includes("gzip")) {
    return new Response(gzipSync(payload), {
      status, headers: { "Content-Type": "application/json", "Content-Encoding": "gzip", "X-Upstream": "gzip" },
    });
  }
  return new Response(payload, { status, headers: { "Content-Type": "application/json", "X-Upstream": "yes", "Cache-Control": "public, max-age=60" } });
}

const mock = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  async fetch(request) {
    const url = new URL(request.url);
    const text = request.method === "GET" || request.method === "HEAD" ? "" : await request.text();
    const body = text.length ? text : null;
    const headers: Record<string, string> = {};
    for (const name of RECORDED_UPSTREAM_HEADERS) {
      const value = request.headers.get(name);
      if (value !== null) headers[name] = normalize(value);
    }
    if (url.pathname.startsWith("/api-root")) {
      const path = url.pathname.slice("/api-root".length) + url.search;
      upstream.push({ method: request.method, path, headers, body });
      return api(request.method, path, body);
    }
    if (url.pathname.startsWith("/search-root")) {
      upstream.push({ method: request.method, path: url.pathname.slice("/search-root".length) + url.search, headers, body });
      return search(url);
    }
    if (url.pathname.startsWith("/oauth-backend")) {
      const path = url.pathname.slice("/oauth-backend".length);
      upstream.push({ method: request.method, path: path + url.search, headers, body });
      return oauth(request.method, path, request.headers, body);
    }
    return new Response("unexpected", { status: 599 });
  },
});
const mockBase = `http://127.0.0.1:${mock.port}`;

// ---------------------------------------------------------------- profiles

const profiles: Record<string, Record<string, string>> = {
  main: {
    KMERHOSTING_API_URL: `${mockBase}/api-root/`,
    KMERHOSTING_DOMAIN_SEARCH_URL: `${mockBase}/search-root//`,
    KMERHOSTING_OAUTH_BACKEND_URL: `${mockBase}/oauth-backend/`,
    MCP_PUBLIC_URL: "https://mcp.example.test/",
  },
  defaults: {},
  refused: {
    KMERHOSTING_API_URL: "http://127.0.0.1:9",
    KMERHOSTING_DOMAIN_SEARCH_URL: "http://127.0.0.1:9",
  },
  badurl: {
    KMERHOSTING_API_URL: "not a url",
    KMERHOSTING_DOMAIN_SEARCH_URL: "",
  },
  host: {
    MCP_HTTP_HOST: "127.0.0.1",
    MCP_PUBLIC_URL: "http://localhost:8791",
    KMERHOSTING_OAUTH_BACKEND_URL: `${mockBase}/oauth-backend`,
  },
};

function profileEnv(name: string, extra: Record<string, string> = {}): Record<string, string> {
  return { PATH: process.env.PATH ?? "/usr/bin:/bin", HOME: process.env.HOME ?? "/tmp", ...profiles[name], ...extra };
}

// The recorded fixture refers to the mock as {{MOCK}} so that the Rust test can substitute its own port.
const symbolic = (text: string) => normalize(text.split(mockBase).join("{{MOCK}}"));

async function freePort(): Promise<number> {
  const probe = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: () => new Response() });
  const port = probe.port;
  probe.stop(true);
  return port;
}

async function startHttp(profile: string) {
  const port = await freePort();
  const child = Bun.spawn(["bun", entry], {
    env: profileEnv(profile, { MCP_HTTP_PORT: String(port) }),
    stdin: "ignore", stdout: "pipe", stderr: "pipe",
  });
  const reader = child.stderr.getReader();
  let stderr = "";
  const decoder = new TextDecoder();
  while (!stderr.includes("listening on")) {
    const { value, done } = await reader.read();
    if (done) throw new Error(`TypeScript server exited: ${stderr}`);
    stderr += decoder.decode(value);
  }
  const banner = stderr.trim().split("\n").find((line) => line.includes("listening on"))!;
  return { port, child, banner: banner.split(String(port)).join("{{PORT}}") };
}

// ---------------------------------------------------------------- HTTP cases

type HttpCase = {
  name: string;
  profile: string;
  method: string;
  path: string;
  headers: Record<string, string>;
  body: string | null;
  divergent?: string;
};

const MCP_HEADERS = { Accept: "application/json, text/event-stream", "Content-Type": "application/json", Authorization: "Bearer kh_live_golden" };
const cases: HttpCase[] = [];
const add = (c: Omit<HttpCase, "profile"> & { profile?: string }) => cases.push({ profile: "main", ...c });
const rpc = (name: string, message: unknown, headers: Record<string, string> = {}, extra: Partial<HttpCase> = {}) =>
  add({ name, method: "POST", path: "/mcp", headers: { ...MCP_HEADERS, ...headers }, body: typeof message === "string" ? message : JSON.stringify(message), ...extra });
const call = (name: string, tool: string, args: unknown, headers: Record<string, string> = {}, id: unknown = 1) =>
  rpc(name, { jsonrpc: "2.0", id, method: "tools/call", params: args === undefined ? { name: tool } : { name: tool, arguments: args } }, headers);

// Discovery, health, CORS and routing.
for (const profile of ["main", "defaults", "host"]) {
  add({ profile, name: `${profile}: health`, method: "GET", path: "/health", headers: {}, body: null });
  add({ profile, name: `${profile}: protected resource`, method: "GET", path: "/.well-known/oauth-protected-resource", headers: {}, body: null });
  add({ profile, name: `${profile}: protected resource for /mcp`, method: "GET", path: "/.well-known/oauth-protected-resource/mcp", headers: {}, body: null });
  add({ profile, name: `${profile}: authorization server`, method: "GET", path: "/.well-known/oauth-authorization-server", headers: {}, body: null });
  add({ profile, name: `${profile}: unauthenticated mcp`, method: "POST", path: "/mcp", headers: { "Content-Type": "application/json" }, body: "{}" });
  add({ profile, name: `${profile}: oauth token proxy`, method: "POST", path: "/oauth/token", headers: { "Content-Type": "application/x-www-form-urlencoded" }, body: "grant_type=authorization_code&code=abc" });
  add({ profile, name: `${profile}: oauth bearer`, method: "POST", path: "/mcp", headers: { ...MCP_HEADERS, Authorization: "Bearer kh_oauth_active_1" }, body: '{"jsonrpc":"2.0","id":1,"method":"ping"}' });
}
add({ name: "health with query", method: "GET", path: "/health?probe=1", headers: {}, body: null });
add({ name: "health via POST", method: "POST", path: "/health", headers: {}, body: "x" });
add({ name: "options /mcp", method: "OPTIONS", path: "/mcp", headers: { Origin: "https://claude.ai", "Access-Control-Request-Method": "POST" }, body: null });
add({ name: "options anywhere", method: "OPTIONS", path: "/does/not/exist", headers: {}, body: null });
add({ name: "not found", method: "GET", path: "/nope", headers: {}, body: null });
add({ name: "root not found", method: "GET", path: "/", headers: {}, body: null });
add({ name: "mcp trailing slash", method: "POST", path: "/mcp/", headers: MCP_HEADERS, body: "{}" });
add({ name: "well-known with trailing slash", method: "GET", path: "/.well-known/oauth-authorization-server/", headers: {}, body: null });

// OAuth proxy.
add({ name: "oauth register", method: "POST", path: "/oauth/register", headers: { "Content-Type": "application/json" }, body: '{"client_name":"Claude","redirect_uris":["https://claude.ai/cb"]}' });
add({ name: "oauth revoke", method: "POST", path: "/oauth/revoke", headers: {}, body: "token=kh_oauth_x" });
add({ name: "oauth token gzip", method: "POST", path: "/oauth/token", headers: { "Content-Type": "application/x-www-form-urlencoded" }, body: "grant_type=refresh_token&hint=gzip" });
add({ name: "oauth token GET", method: "GET", path: "/oauth/token?x=1", headers: {}, body: null });
add({ name: "oauth token PUT", method: "PUT", path: "/oauth/token", headers: { "Content-Type": "text/plain" }, body: "put body" });
add({ name: "oauth unknown path", method: "POST", path: "/oauth/authorize", headers: {}, body: "x" });
add({ name: "oauth token with query", method: "POST", path: "/oauth/token?redirect=1", headers: { "Content-Type": "application/json" }, body: "{}" });

// Bearer handling.
const bearer = (name: string, value: string | null) => {
  const headers: Record<string, string> = { Accept: MCP_HEADERS.Accept, "Content-Type": "application/json" };
  if (value !== null) headers.Authorization = value;
  add({ name, method: "POST", path: "/mcp", headers, body: '{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"kmerhosting_account_get","arguments":{}}}' });
};
bearer("bearer missing", null);
bearer("bearer basic scheme", "Basic a2hfbGl2ZV94");
bearer("bearer unknown prefix", "Bearer abc");
bearer("bearer lowercase scheme", "bearer kh_live_lower");
bearer("bearer uppercase token", "BEARER KH_LIVE_UPPER");
bearer("bearer double space", "Bearer  kh_live_space");
bearer("bearer tab", "Bearer\tkh_live_tab");
bearer("bearer trailing junk", "Bearer kh_live_x extra");
bearer("bearer invalid char", "Bearer kh_live_a.b");
bearer("bearer empty token", "Bearer kh_live_");
bearer("bearer oauth active", "Bearer kh_oauth_active_42");
bearer("bearer oauth inactive", "Bearer kh_oauth_gone");
bearer("bearer oauth backend 500", "Bearer kh_oauth_500");
bearer("bearer oauth backend text", "Bearer kh_oauth_text");
bearer("bearer oauth truthy", "Bearer kh_oauth_truthy");
bearer("bearer oauth uppercase prefix", "Bearer KH_OAUTH_gone");
add({ profile: "defaults", name: "defaults: oauth bearer without backend", method: "POST", path: "/mcp", headers: { ...MCP_HEADERS, Authorization: "Bearer kh_oauth_active_9" }, body: '{"jsonrpc":"2.0","id":1,"method":"ping"}' });

// Streamable HTTP transport rules (legacy stateless serving).
add({ name: "GET /mcp", method: "GET", path: "/mcp", headers: { Authorization: MCP_HEADERS.Authorization, Accept: "text/event-stream" }, body: null });
add({ name: "DELETE /mcp", method: "DELETE", path: "/mcp", headers: { Authorization: MCP_HEADERS.Authorization }, body: null });
add({ name: "PUT /mcp", method: "PUT", path: "/mcp", headers: { ...MCP_HEADERS }, body: "{}" });
add({ name: "PATCH /mcp", method: "PATCH", path: "/mcp", headers: { ...MCP_HEADERS }, body: "{}" });
rpc("content-type missing", '{"jsonrpc":"2.0","id":1,"method":"ping"}', { "Content-Type": "" });
rpc("content-type text", '{"jsonrpc":"2.0","id":1,"method":"ping"}', { "Content-Type": "text/plain" });
rpc("content-type charset", '{"jsonrpc":"2.0","id":1,"method":"ping"}', { "Content-Type": "application/json; charset=utf-8" });
rpc("content-type uppercase", '{"jsonrpc":"2.0","id":1,"method":"ping"}', { "Content-Type": "Application/JSON" });
rpc("content-type json-ish", '{"jsonrpc":"2.0","id":1,"method":"ping"}', { "Content-Type": "application/json-patch+json" });
rpc("accept json only", '{"jsonrpc":"2.0","id":1,"method":"ping"}', { Accept: "application/json" });
rpc("accept sse only", '{"jsonrpc":"2.0","id":1,"method":"ping"}', { Accept: "text/event-stream" });
rpc("accept wildcard", '{"jsonrpc":"2.0","id":1,"method":"ping"}', { Accept: "*/*" });
rpc("accept missing with bad json", "{nope", { Accept: "application/json" });
rpc("parse error", "{nope");
rpc("empty body", "");
rpc("whitespace body", "   \n");
rpc("json null", "null");
rpc("json number", "42");
rpc("json string", '"ping"');
rpc("empty batch", "[]");
rpc("batch with invalid element", '[{"jsonrpc":"2.0","id":1,"method":"ping"},1]');
rpc("batch of two", [{ jsonrpc: "2.0", id: 1, method: "ping" }, { jsonrpc: "2.0", id: "b", method: "tools/list" }]);
rpc("batch with notification", [{ jsonrpc: "2.0", method: "notifications/initialized" }, { jsonrpc: "2.0", id: 2, method: "ping" }]);
rpc("batch of notifications", [{ jsonrpc: "2.0", method: "notifications/initialized" }, { jsonrpc: "2.0", method: "notifications/cancelled", params: { requestId: 1 } }]);
rpc("batch with initialize", [{ jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "x", version: "1" } } }, { jsonrpc: "2.0", id: 2, method: "ping" }]);
rpc("batch over limit", Array.from({ length: 101 }, (_, i) => ({ jsonrpc: "2.0", id: i, method: "ping" })));
rpc("batch at limit", Array.from({ length: 100 }, (_, i) => ({ jsonrpc: "2.0", id: i, method: "ping" })));
rpc("batch with response", [{ jsonrpc: "2.0", id: 9, result: {} }, { jsonrpc: "2.0", id: 1, method: "ping" }]);
rpc("batch with tool calls", [
  { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "kmerhosting_service_get", arguments: { id: "svc-a" } } },
  { jsonrpc: "2.0", id: 2, method: "nope" },
]);
rpc("jsonrpc 1.0", { jsonrpc: "1.0", id: 1, method: "ping" });
rpc("no method", { jsonrpc: "2.0", id: 1 });
rpc("plain object", { foo: 1 });
rpc("float id", { jsonrpc: "2.0", id: 1.5, method: "ping" });
rpc("null id", { jsonrpc: "2.0", id: null, method: "ping" });
rpc("extra top-level key", { jsonrpc: "2.0", id: 1, method: "ping", extra: true });
rpc("params array", { jsonrpc: "2.0", id: 1, method: "ping", params: [] });
rpc("posted result", { jsonrpc: "2.0", id: 1, result: {} });
rpc("posted error", { jsonrpc: "2.0", id: 1, error: { code: -1, message: "x" } });
rpc("notification", { jsonrpc: "2.0", method: "notifications/initialized" });
rpc("unknown notification", { jsonrpc: "2.0", method: "notifications/whatever", params: { a: 1 } });
rpc("string id", { jsonrpc: "2.0", id: "req-1", method: "ping" });
rpc("negative id", { jsonrpc: "2.0", id: -5, method: "ping" });
rpc("big id", '{"jsonrpc":"2.0","id":9007199254740993,"method":"ping"}');
rpc("exponent id", '{"jsonrpc":"2.0","id":1e3,"method":"ping"}');
rpc("duplicate keys", '{"jsonrpc":"2.0","id":1,"id":2,"method":"ping"}');
rpc("unicode method", { jsonrpc: "2.0", id: 1, method: "pïng" });
rpc("bom body", "﻿{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}");

// Protocol version header.
rpc("protocol header supported", { jsonrpc: "2.0", id: 1, method: "ping" }, { "MCP-Protocol-Version": "2025-06-18" });
rpc("protocol header oldest", { jsonrpc: "2.0", id: 1, method: "ping" }, { "MCP-Protocol-Version": "2024-10-07" });
rpc("protocol header unsupported", { jsonrpc: "2.0", id: 1, method: "ping" }, { "MCP-Protocol-Version": "1999-01-01" });
rpc("protocol header garbage", { jsonrpc: "2.0", id: 1, method: "ping" }, { "MCP-Protocol-Version": "latest" });
rpc("protocol header modern without envelope", { jsonrpc: "2.0", id: 4, method: "tools/list", params: {} }, { "MCP-Protocol-Version": "2026-07-28" });
rpc("protocol header modern, params without meta", { jsonrpc: "2.0", id: 4, method: "ping" }, { "MCP-Protocol-Version": "2026-07-28" });
rpc("protocol header modern, meta without claim", { jsonrpc: "2.0", id: 4, method: "ping", params: { _meta: {} } }, { "MCP-Protocol-Version": "2026-07-28" });
rpc("protocol header future", { jsonrpc: "2.0", id: 4, method: "ping" }, { "MCP-Protocol-Version": "2027-01-01" });
rpc("modern header notification", { jsonrpc: "2.0", method: "notifications/initialized" }, { "MCP-Protocol-Version": "2026-07-28" }, { divergent: "modern notification" });
rpc("initialize with modern header", { jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "x", version: "1" } } }, { "MCP-Protocol-Version": "2026-07-28" });
rpc("initialize with unsupported header", { jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "x", version: "1" } } }, { "MCP-Protocol-Version": "1999-01-01" });
rpc("notification with unsupported header", { jsonrpc: "2.0", method: "notifications/initialized" }, { "MCP-Protocol-Version": "1999-01-01" });
rpc("batch with modern element", [{ jsonrpc: "2.0", id: 1, method: "ping", params: { _meta: { "io.modelcontextprotocol/protocolVersion": "2026-07-28" } } }]);
rpc("envelope claim unsupported", { jsonrpc: "2.0", id: 3, method: "tools/list", params: { _meta: { "io.modelcontextprotocol/protocolVersion": "2025-06-18" } } }, {}, { divergent: "modern era" });
rpc("envelope claim modern", { jsonrpc: "2.0", id: 3, method: "server/discover", params: { _meta: { "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": { name: "x", version: "1" }, "io.modelcontextprotocol/clientCapabilities": {} } } }, { "MCP-Protocol-Version": "2026-07-28" }, { divergent: "modern era" });
rpc("envelope claim modern tools/list", { jsonrpc: "2.0", id: 5, method: "tools/list", params: { _meta: { "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": { name: "x", version: "1" }, "io.modelcontextprotocol/clientCapabilities": {} } } }, { "MCP-Protocol-Version": "2026-07-28" }, { divergent: "modern era" });
rpc("envelope claim invalid", { jsonrpc: "2.0", id: 6, method: "tools/list", params: { _meta: { "io.modelcontextprotocol/protocolVersion": 5 } } }, {}, { divergent: "modern era" });

// Lifecycle methods.
const init = (protocolVersion: unknown, extra: Record<string, unknown> = {}) =>
  ({ jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion, capabilities: {}, clientInfo: { name: "golden", version: "1.0.0" }, ...extra } });
for (const version of ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05", "2024-10-07", "2023-01-01", "2026-07-28", "garbage"]) {
  rpc(`initialize ${version}`, init(version));
}
rpc("initialize with rich capabilities", init("2025-06-18", { capabilities: { roots: { listChanged: true }, sampling: {}, elicitation: {}, experimental: { x: { y: 1 } } } }));
rpc("initialize with extra keys", init("2025-06-18", { clientInfo: { name: "golden", version: "1", title: "T", websiteUrl: "https://x" }, extra: 1 }));
rpc("initialize without params", { jsonrpc: "2.0", id: 1, method: "initialize" });
rpc("initialize with empty params", { jsonrpc: "2.0", id: 1, method: "initialize", params: {} });
rpc("initialize with numeric version", init(20250618));
rpc("initialize with bad clientInfo", init("2025-06-18", { clientInfo: { name: 1 } }));
rpc("initialize with bad capabilities", init("2025-06-18", { capabilities: { roots: { listChanged: "yes" }, elicitation: "x" } }));
rpc("initialize with array capabilities", init("2025-06-18", { capabilities: [] }));
rpc("initialize with bad meta", init("2025-06-18", { _meta: { progressToken: 1.5 } }));
rpc("ping", { jsonrpc: "2.0", id: 1, method: "ping" });
rpc("ping with empty params", { jsonrpc: "2.0", id: 1, method: "ping", params: {} });
rpc("ping with meta", { jsonrpc: "2.0", id: 1, method: "ping", params: { _meta: { progressToken: "t" }, x: 1 } });
rpc("ping with bad meta", { jsonrpc: "2.0", id: 1, method: "ping", params: { _meta: { progressToken: true } } });
rpc("ping with bad related task", { jsonrpc: "2.0", id: 1, method: "ping", params: { _meta: { "io.modelcontextprotocol/related-task": { taskId: 1 } } } });
rpc("ping with string params", { jsonrpc: "2.0", id: 1, method: "ping", params: "x" });
rpc("ping with null params", { jsonrpc: "2.0", id: 1, method: "ping", params: null });
rpc("tools/list", { jsonrpc: "2.0", id: 2, method: "tools/list" });
rpc("tools/list with cursor", { jsonrpc: "2.0", id: 2, method: "tools/list", params: { cursor: "abc" } });
rpc("tools/list with bad cursor", { jsonrpc: "2.0", id: 2, method: "tools/list", params: { cursor: 5 } });
for (const method of ["server/discover", "logging/setLevel", "resources/list", "prompts/list", "completion/complete", "tasks/list", "subscriptions/listen", "notifications/initialized", "toString", "constructor", ""]) {
  rpc(`method ${method || "(empty)"}`, { jsonrpc: "2.0", id: 1, method, params: {} });
}

// tools/call request shape.
call("call without arguments", "kmerhosting_account_get", undefined);
call("call with null arguments", "kmerhosting_account_get", null);
call("call with array arguments", "kmerhosting_account_get", [1]);
call("call with string arguments", "kmerhosting_account_get", "x");
rpc("call without name", { jsonrpc: "2.0", id: 1, method: "tools/call", params: { arguments: {} } });
rpc("call with numeric name", { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: 5 } });
rpc("call without params", { jsonrpc: "2.0", id: 1, method: "tools/call" });
rpc("call with bad task", { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "kmerhosting_account_get", task: { ttl: "x" } } });
rpc("call with bad meta", { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "kmerhosting_account_get", _meta: [] } });
rpc("call with progress token", { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "kmerhosting_account_get", arguments: {}, _meta: { progressToken: 7 } } });
call("unknown tool", "nope", {});
call("tool name prototype", "toString", {});
call("extra arguments ignored", "kmerhosting_account_get", { unexpected: true });

// Every tool, valid arguments.
const toolArguments: Record<string, Record<string, unknown>> = {
  kmerhosting_account_get: {},
  kmerhosting_account_api_usage: {},
  kmerhosting_services_list: {},
  kmerhosting_service_get: { id: "service 1/é?" },
  kmerhosting_domains_list: {},
  kmerhosting_domain_get: { id: "domain-1" },
  kmerhosting_domains_search: { domains: ["example.com", " spaced.cm ", "ab c+&.cm"] },
  kmerhosting_domain_dns_list: { domainId: "domain-1" },
  kmerhosting_domain_dns_create: { domainId: "domain-1", record: { type: "A", "2": "two", ttl: 3600.0, nested: { b: [1.5, null, true], a: "x" }, "1": 1 } },
  kmerhosting_domain_dns_update: { domainId: "domain-1", recordId: "record-1", record: { content: "192.0.2.1" }, idempotencyKey: "golden-key-123" },
  kmerhosting_domain_dns_delete: { domainId: "domain-1", recordId: "record-1", confirm: true },
  kmerhosting_domain_auto_renew: { domainId: "domain-1", enabled: false },
  kmerhosting_domain_nameservers: { domainId: "domain-1", nameservers: ["ns1.example.test", "ns2.example.test"] },
  kmerhosting_email_services_list: {},
  kmerhosting_email_provision: { serviceId: "email-1" },
  kmerhosting_email_dns_sync: { serviceId: "email-1", idempotencyKey: "12345678" },
  kmerhosting_hosting_services_list: {},
  kmerhosting_hosting_stats: { serviceId: "hosting-1" },
  kmerhosting_hosting_panel_access: { serviceId: "hosting-1" },
  kmerhosting_lxc_list: {},
  kmerhosting_lxc_get: { id: "lxc-1" },
  kmerhosting_lxc_metrics: { id: "lxc-1" },
  kmerhosting_lxc_action: { id: "lxc-1", action: "restart" },
  kmerhosting_lxc_snapshots: { id: "lxc-1", action: "list" },
  kmerhosting_lxc_password: { id: "lxc-1", password: "StrongPass123!", confirm: true },
  kmerhosting_lxc_reinstall: { id: "lxc-1", distribution: "ubuntu-24.04", confirm: true },
  kmerhosting_lxc_terminal_ticket: { id: "lxc-1", confirm: true },
  kmerhosting_lxc_auto_renew: { id: "lxc-1", enabled: true },
  kmerhosting_lxc_billing_period: { id: "lxc-1", billingMonths: 3, confirm: true },
  kmerhosting_kvm_list: {},
  kmerhosting_kvm_get: { id: "vps-1" },
  kmerhosting_kvm_action: { serviceId: "vps-1", action: "restart" },
  kmerhosting_kvm_auto_renew: { serviceId: "vps-1", enabled: true },
  kmerhosting_kvm_password: { serviceId: "vps-1", password: "StrongPass123!", confirm: true },
  kmerhosting_kvm_renew: { serviceId: "vps-1", billingMonths: 12 },
  kmerhosting_kvm_cancel: { serviceId: "vps-1", confirm: true },
  kmerhosting_kvm_keep_service: { serviceId: "vps-1" },
  kmerhosting_kvm_snapshots_list: { serviceId: "vps-1" },
  kmerhosting_kvm_snapshot_create: { serviceId: "vps-1", name: "nightly", description: "before upgrade" },
  kmerhosting_kvm_snapshot_update: { serviceId: "vps-1", snapshotId: "snapshot-1", name: "renamed" },
  kmerhosting_kvm_snapshot_delete: { serviceId: "vps-1", snapshotId: "snapshot-1", confirm: true },
  kmerhosting_kvm_snapshot_rollback: { serviceId: "vps-1", snapshotId: "snapshot-1", confirm: true },
};
for (const [tool, args] of Object.entries(toolArguments)) call(`tool ${tool}`, tool, args);

// Handler-side branches and argument variants.
call("panel access filemanager", "kmerhosting_hosting_panel_access", { serviceId: "h", target: "filemanager" });
call("lxc stop without confirm", "kmerhosting_lxc_action", { id: "lxc-1", action: "stop" });
call("lxc freeze without confirm", "kmerhosting_lxc_action", { id: "lxc-1", action: "freeze" });
call("lxc stop confirmed", "kmerhosting_lxc_action", { id: "lxc-1", action: "stop", confirm: true });
call("lxc start", "kmerhosting_lxc_action", { id: "lxc-1", action: "start", idempotencyKey: "start-key-1" });
call("lxc snapshot create without name", "kmerhosting_lxc_snapshots", { id: "lxc-1", action: "create" });
call("lxc snapshot create", "kmerhosting_lxc_snapshots", { id: "lxc-1", action: "create", name: "snap" });
call("lxc snapshot delete without confirm", "kmerhosting_lxc_snapshots", { id: "lxc-1", action: "delete", name: "snap" });
call("lxc snapshot restore confirmed", "kmerhosting_lxc_snapshots", { id: "lxc-1", action: "restore", name: "snap", confirm: true });
call("lxc snapshot list ignores name", "kmerhosting_lxc_snapshots", { id: "lxc-1", action: "list", name: "x".repeat(48) });
call("lxc auto-renew disable without confirm", "kmerhosting_lxc_auto_renew", { id: "lxc-1", enabled: false });
call("lxc auto-renew disable confirmed", "kmerhosting_lxc_auto_renew", { id: "lxc-1", enabled: false, confirm: true });
call("kvm stop without confirm", "kmerhosting_kvm_action", { serviceId: "vps-1", action: "stop" });
call("kvm shutdown confirm false", "kmerhosting_kvm_action", { serviceId: "vps-1", action: "shutdown", confirm: false });
call("kvm shutdown confirmed", "kmerhosting_kvm_action", { serviceId: "vps-1", action: "shutdown", confirm: true });
call("kvm start with confirm false", "kmerhosting_kvm_action", { serviceId: "vps-1", action: "start", confirm: false });
call("kvm renew without months", "kmerhosting_kvm_renew", { serviceId: "vps-1" });
call("kvm renew float months", "kmerhosting_kvm_renew", { serviceId: "vps-1", billingMonths: 6.0 });
call("kvm snapshot update empty", "kmerhosting_kvm_snapshot_update", { serviceId: "vps-1", snapshotId: "s" });
call("kvm snapshot update description", "kmerhosting_kvm_snapshot_update", { serviceId: "vps-1", snapshotId: "s", description: "" });
call("kvm snapshot create minimal", "kmerhosting_kvm_snapshot_create", { serviceId: "vps-1", name: "n" });
call("dns create empty record", "kmerhosting_domain_dns_create", { domainId: "d", record: {} });
call("dns create unicode record", "kmerhosting_domain_dns_create", { domainId: "d", record: { value: "é 😀\u0000", big: 1e21, small: 0.000001, tiny: 1e-7, neg: -0 } });
call("string id tool call", "kmerhosting_account_get", {}, {}, "abc");

// Validation errors.
call("missing required string", "kmerhosting_service_get", {});
call("empty required string", "kmerhosting_service_get", { id: "" });
call("number for string", "kmerhosting_service_get", { id: 5 });
call("null for string", "kmerhosting_service_get", { id: null });
call("array for string", "kmerhosting_service_get", { id: [] });
call("non-empty array for string", "kmerhosting_service_get", { id: ["a"] });
call("object with length for string", "kmerhosting_service_get", { id: { length: 0 } });
call("object with string length", "kmerhosting_service_get", { id: { length: "0" } });
call("object with null length", "kmerhosting_service_get", { id: { length: null } });
call("boolean for string", "kmerhosting_service_get", { id: true });
call("multiple issues", "kmerhosting_lxc_password", { id: 5, password: "short", confirm: false, extra: 1 });
call("password too long", "kmerhosting_lxc_password", { id: "x", password: "p".repeat(129), confirm: true });
call("password astral length", "kmerhosting_lxc_password", { id: "x", password: "😀😀😀😀😀", confirm: true });
call("password astral long", "kmerhosting_lxc_password", { id: "x", password: "😀".repeat(100), confirm: true });
call("enum invalid", "kmerhosting_lxc_action", { id: "x", action: "explode" });
call("enum number", "kmerhosting_lxc_action", { id: "x", action: 1 });
call("enum missing", "kmerhosting_kvm_action", { serviceId: "x" });
call("literal union invalid", "kmerhosting_lxc_billing_period", { id: "x", billingMonths: 2, confirm: true });
call("literal union string", "kmerhosting_lxc_billing_period", { id: "x", billingMonths: "3", confirm: true });
call("literal union missing", "kmerhosting_lxc_billing_period", { id: "x", confirm: true });
call("confirm missing", "kmerhosting_lxc_terminal_ticket", { id: "x" });
call("confirm false", "kmerhosting_domain_dns_delete", { domainId: "d", recordId: "r", confirm: false });
call("confirm string", "kmerhosting_kvm_cancel", { serviceId: "s", confirm: "true" });
call("optional confirm false", "kmerhosting_lxc_action", { id: "x", action: "stop", confirm: false });
call("optional confirm null", "kmerhosting_lxc_snapshots", { id: "x", action: "list", confirm: null });
call("boolean invalid", "kmerhosting_domain_auto_renew", { domainId: "d", enabled: "yes" });
call("boolean missing", "kmerhosting_kvm_auto_renew", { serviceId: "s" });
call("optional boolean invalid", "kmerhosting_kvm_action", { serviceId: "s", action: "start", confirm: 1 });
call("array empty", "kmerhosting_domains_search", { domains: [] });
call("array too long", "kmerhosting_domains_search", { domains: Array.from({ length: 21 }, (_, i) => `d${i}.cm`) });
call("array elements invalid", "kmerhosting_domains_search", { domains: ["ab", "x".repeat(254), 5, null] });
call("array not array", "kmerhosting_domains_search", { domains: "example.com" });
call("array missing", "kmerhosting_domains_search", {});
call("array long and invalid", "kmerhosting_domains_search", { domains: [...Array.from({ length: 21 }, () => "a")] });
call("nameservers empty", "kmerhosting_domain_nameservers", { domainId: "d", nameservers: [] });
call("nameservers empty string", "kmerhosting_domain_nameservers", { domainId: "d", nameservers: [""] });
call("record array", "kmerhosting_domain_dns_create", { domainId: "d", record: [1] });
call("record null", "kmerhosting_domain_dns_create", { domainId: "d", record: null });
call("record string", "kmerhosting_domain_dns_update", { domainId: "d", recordId: "r", record: "x" });
call("record missing", "kmerhosting_domain_dns_create", { domainId: "d" });
call("idempotency key short", "kmerhosting_email_provision", { serviceId: "s", idempotencyKey: "short" });
call("idempotency key long", "kmerhosting_email_provision", { serviceId: "s", idempotencyKey: "k".repeat(129) });
call("idempotency key number", "kmerhosting_email_provision", { serviceId: "s", idempotencyKey: 12345678 });
call("idempotency key null", "kmerhosting_email_provision", { serviceId: "s", idempotencyKey: null });
call("panel target invalid", "kmerhosting_hosting_panel_access", { serviceId: "h", target: "ssh" });
call("panel target null", "kmerhosting_hosting_panel_access", { serviceId: "h", target: null });
call("snapshot name too long", "kmerhosting_lxc_snapshots", { id: "x", action: "create", name: "n".repeat(49) });
call("snapshot name empty", "kmerhosting_lxc_snapshots", { id: "x", action: "create", name: "" });
call("kvm snapshot name too long", "kmerhosting_kvm_snapshot_create", { serviceId: "s", name: "n".repeat(161) });
call("kvm description too long", "kmerhosting_kvm_snapshot_update", { serviceId: "s", snapshotId: "i", description: "d".repeat(1001) });
call("kvm password short", "kmerhosting_kvm_password", { serviceId: "s", password: "1234567", confirm: true });
call("distribution too long", "kmerhosting_lxc_reinstall", { id: "x", distribution: "d".repeat(81), confirm: true });
call("domain too short", "kmerhosting_domains_search", { domains: ["a"] });
call("arguments for empty schema", "kmerhosting_kvm_list", { anything: [1, 2] });

// API error mapping.
call("api 404", "kmerhosting_service_get", { id: "err-404" });
call("api 500 text", "kmerhosting_service_get", { id: "err-500" });
call("api 409 header request id", "kmerhosting_lxc_get", { id: "err-hdr" });
call("api 502 empty", "kmerhosting_kvm_get", { id: "err-empty" });
call("api 422 odd fields", "kmerhosting_domain_get", { id: "err-odd" });
call("api 400 array message", "kmerhosting_domain_get", { id: "err-array-msg" });
call("api 200 empty", "kmerhosting_service_get", { id: "ok-empty" });
call("api 204", "kmerhosting_service_get", { id: "ok-204" });
call("api 200 text", "kmerhosting_service_get", { id: "ok-text" });
call("api 200 array", "kmerhosting_service_get", { id: "ok-array" });
call("api 200 null", "kmerhosting_service_get", { id: "ok-null" });
call("api 200 string", "kmerhosting_service_get", { id: "ok-string" });
call("api 200 bom", "kmerhosting_service_get", { id: "ok-bom" });
call("mutation api error", "kmerhosting_kvm_cancel", { serviceId: "err-404", confirm: true });
call("search rate limited", "kmerhosting_domains_search", { domains: ["rate.cm"] });
call("search 429 without body", "kmerhosting_domains_search", { domains: ["limit.cm"] });
call("search 400 text", "kmerhosting_domains_search", { domains: ["bad.cm"] });
call("search 503 odd body", "kmerhosting_domains_search", { domains: ["down.cm"] });
call("search 500 null body", "kmerhosting_domains_search", { domains: ["nullbody.cm"] });
call("search 200 null", "kmerhosting_domains_search", { domains: ["nullok.cm"] });
call("search 200 empty", "kmerhosting_domains_search", { domains: ["empty.cm"] });
call("search 200 text", "kmerhosting_domains_search", { domains: ["text.cm"] });
call("search blank entries", "kmerhosting_domains_search", { domains: ["   ", "ok.cm"] });

// Network failures.
for (const profile of ["refused", "badurl"]) {
  add({ profile, name: `${profile}: api call`, method: "POST", path: "/mcp", headers: MCP_HEADERS, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "kmerhosting_account_get", arguments: {} } }) });
  add({ profile, name: `${profile}: search call`, method: "POST", path: "/mcp", headers: MCP_HEADERS, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "kmerhosting_domains_search", arguments: { domains: ["example.com"] } } }) });
}

// Large body.
rpc("body over 4 MiB", JSON.stringify({ jsonrpc: "2.0", id: 1, method: "ping", params: { pad: "x".repeat(4 * 1024 * 1024) } }));

// ---------------------------------------------------------------- run HTTP cases

const RESPONSE_HEADERS_IGNORED = new Set(["date", "content-length", "transfer-encoding", "connection", "keep-alive"]);

async function runHttp() {
  const out: unknown[] = [];
  const servers: Record<string, Awaited<ReturnType<typeof startHttp>>> = {};
  const banners: Record<string, string> = {};
  for (const c of cases) {
    if (!servers[c.profile]) {
      servers[c.profile] = await startHttp(c.profile);
      banners[c.profile] = servers[c.profile].banner;
    }
    const server = servers[c.profile];
    upstream = [];
    const headers = new Headers();
    for (const [k, v] of Object.entries(c.headers)) if (v !== "") headers.set(k, v);
    const response = await fetch(`http://127.0.0.1:${server.port}${c.path}`, {
      method: c.method,
      headers,
      body: c.body === null ? undefined : c.body,
      decompress: false,
    } as RequestInit);
    const responseHeaders: Record<string, string> = {};
    response.headers.forEach((value, key) => {
      if (!RESPONSE_HEADERS_IGNORED.has(key)) responseHeaders[key] = symbolic(value);
    });
    const body = symbolic(await response.text());
    await Bun.sleep(5);
    out.push({
      name: c.name,
      profile: c.profile,
      request: { method: c.method, path: c.path, headers: c.headers, body: c.body !== null && c.body.length > 100_000 ? { repeat_pad: c.body.length } : c.body },
      ...(c.divergent ? { divergent: c.divergent } : {}),
      response: { status: response.status, headers: responseHeaders, body },
      upstream: upstream.map((u) => ({ ...u, path: symbolic(u.path), body: u.body === null ? null : symbolic(u.body) })),
    });
  }
  for (const server of Object.values(servers)) server.child.kill();
  return { banners, cases: out };
}

// ---------------------------------------------------------------- stdio sessions

type Step = { send: string; wait_for: number };
type Session = { name: string; profile: string; env?: Record<string, string>; steps: Step[]; divergent?: string };

const line = (message: unknown) => (typeof message === "string" ? message : JSON.stringify(message));
const sessions: Session[] = [
  {
    name: "stdio lifecycle",
    profile: "main",
    env: { KMERHOSTING_API_KEY: "kh_live_stdio" },
    steps: [
      { send: line({ jsonrpc: "2.0", id: 0, method: "tools/list" }), wait_for: 1 },
      { send: line(init("2025-06-18")), wait_for: 1 },
      { send: line({ jsonrpc: "2.0", method: "notifications/initialized" }), wait_for: 0 },
      { send: line({ jsonrpc: "2.0", id: 2, method: "ping" }), wait_for: 1 },
      { send: line({ jsonrpc: "2.0", id: "s", method: "tools/call", params: { name: "kmerhosting_service_get", arguments: { id: "svc-9" } } }), wait_for: 1 },
      { send: line({ jsonrpc: "2.0", id: 4, method: "tools/call", params: { name: "kmerhosting_lxc_action", arguments: { id: "x", action: "stop" } } }), wait_for: 1 },
      { send: line({ jsonrpc: "2.0", id: 5, method: "tools/call", params: { name: "kmerhosting_service_get", arguments: {} } }), wait_for: 1 },
      { send: line({ jsonrpc: "2.0", id: 6, method: "tools/call", params: { name: "kmerhosting_service_get", arguments: { id: "err-404" } } }), wait_for: 1 },
      { send: line({ jsonrpc: "2.0", id: 7, method: "nope" }), wait_for: 1 },
      { send: line({ jsonrpc: "2.0", id: 8, method: "tools/call", params: { name: "missing", arguments: {} } }), wait_for: 1 },
      { send: line(init("1999-01-01")), wait_for: 1 },
      { send: "{nope", wait_for: 0 },
      { send: "", wait_for: 0 },
      { send: '"just a string"', wait_for: 0 },
      { send: line({ jsonrpc: "2.0", id: 9 }), wait_for: 0 },
      { send: line([{ jsonrpc: "2.0", id: 10, method: "ping" }]), wait_for: 0 },
      { send: line({ jsonrpc: "2.0", id: 11, result: {} }), wait_for: 0 },
      { send: line({ jsonrpc: "2.0", id: 12, method: "ping", params: "x" }), wait_for: 1 },
      { send: line({ jsonrpc: "2.0", id: 13, method: "ping" }) + "\r", wait_for: 1 },
      { send: line({ jsonrpc: "2.0", id: 14, method: "tools/call", params: { name: "kmerhosting_account_get", arguments: null } }), wait_for: 1 },
      { send: line({ jsonrpc: "2.0", id: 15, method: "initialize" }), wait_for: 1 },
    ],
  },
  {
    name: "stdio opens with a notification",
    profile: "main",
    env: { KMERHOSTING_API_KEY: "kh_live_stdio" },
    steps: [
      { send: line({ jsonrpc: "2.0", method: "notifications/initialized" }), wait_for: 0 },
      { send: line({ jsonrpc: "2.0", id: 1, method: "ping" }), wait_for: 1 },
    ],
  },
  {
    name: "stdio opens with a response",
    profile: "main",
    env: { KMERHOSTING_API_KEY: "kh_live_stdio" },
    steps: [
      { send: line({ jsonrpc: "2.0", id: 1, result: {} }), wait_for: 0 },
      { send: line({ jsonrpc: "2.0", id: 2, method: "ping" }), wait_for: 1 },
    ],
  },
  {
    name: "stdio without API key",
    profile: "main",
    steps: [
      { send: line({ jsonrpc: "2.0", id: 1, method: "ping" }), wait_for: 1 },
      { send: line({ jsonrpc: "2.0", method: "notifications/initialized" }), wait_for: 0 },
      { send: line({ jsonrpc: "2.0", id: 2, method: "tools/list" }), wait_for: 1 },
    ],
  },
  {
    name: "stdio with empty API key",
    profile: "main",
    env: { KMERHOSTING_API_KEY: "" },
    steps: [{ send: line({ jsonrpc: "2.0", id: 1, method: "ping" }), wait_for: 1 }],
  },
  {
    name: "stdio http port zero",
    profile: "main",
    env: { KMERHOSTING_API_KEY: "kh_live_stdio", MCP_HTTP_PORT: "0" },
    steps: [{ send: line({ jsonrpc: "2.0", id: 1, method: "ping" }), wait_for: 1 }],
  },
  {
    name: "stdio http port not a number",
    profile: "main",
    env: { KMERHOSTING_API_KEY: "kh_live_stdio", MCP_HTTP_PORT: "abc" },
    steps: [{ send: line({ jsonrpc: "2.0", id: 1, method: "ping" }), wait_for: 1 }],
  },
  {
    name: "stdio modern envelope",
    profile: "main",
    env: { KMERHOSTING_API_KEY: "kh_live_stdio" },
    divergent: "modern era",
    steps: [
      { send: line({ jsonrpc: "2.0", id: 1, method: "server/discover", params: { _meta: { "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": { name: "x", version: "1" }, "io.modelcontextprotocol/clientCapabilities": {} } } }), wait_for: 1 },
    ],
  },
  {
    name: "stdio unsupported envelope",
    profile: "main",
    env: { KMERHOSTING_API_KEY: "kh_live_stdio" },
    steps: [
      { send: line({ jsonrpc: "2.0", id: 1, method: "ping", params: { _meta: { "io.modelcontextprotocol/protocolVersion": "2025-06-18" } } }), wait_for: 1 },
      { send: line({ jsonrpc: "2.0", id: 2, method: "ping" }), wait_for: 1 },
    ],
  },
];

async function runStdio() {
  const out: unknown[] = [];
  for (const session of sessions) {
    upstream = [];
    const child = Bun.spawn(["bun", entry], {
      env: profileEnv(session.profile, session.env ?? {}),
      stdin: "pipe", stdout: "pipe", stderr: "pipe",
    });
    const stdoutLines: string[] = [];
    let buffer = "";
    (async () => {
      const decoder = new TextDecoder();
      for await (const chunk of child.stdout) {
        buffer += decoder.decode(chunk);
        let index;
        while ((index = buffer.indexOf("\n")) >= 0) {
          stdoutLines.push(buffer.slice(0, index));
          buffer = buffer.slice(index + 1);
        }
      }
    })();
    await Bun.sleep(300);
    const steps: unknown[] = [];
    for (const step of session.steps) {
      const before = stdoutLines.length;
      child.stdin.write(step.send + "\n");
      child.stdin.flush();
      // wait_for is a hint: the recording keeps whatever the server actually wrote.
      const deadline = Date.now() + (step.wait_for > 0 ? 1500 : 0);
      while (stdoutLines.length - before < step.wait_for && Date.now() < deadline) await Bun.sleep(10);
      await Bun.sleep(step.wait_for === 0 ? 300 : 100);
      const received = stdoutLines.slice(before).map(symbolic);
      steps.push({ send: step.send, receive: received });
    }
    child.stdin.end();
    await child.exited;
    const stderr = symbolic(await new Response(child.stderr).text());
    out.push({ name: session.name, profile: session.profile, env: session.env ?? {}, ...(session.divergent ? { divergent: session.divergent } : {}), steps, stderr, upstream });
  }
  return out;
}

const http = await runHttp();
const stdio = await runStdio();
mock.stop(true);
const toolsCase = http.cases.find((c: any) => c.name === "tools/list") as any;
const tools = JSON.parse(toolsCase.response.body.split("\n").find((l: string) => l.startsWith("data: ")).slice(6)).result.tools;
console.log(JSON.stringify({
  generated_by: "scripts/typescript-golden.ts",
  source: { package: "@kmerhosting/mcp", version: "0.4.0", runtime: `bun ${Bun.version}` },
  http_banners: http.banners,
  tools,
  http: http.cases,
  stdio,
}, null, 2));
