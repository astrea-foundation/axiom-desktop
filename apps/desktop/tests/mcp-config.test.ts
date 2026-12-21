import assert from "node:assert/strict";
import test from "node:test";
import {
  parseLocalMcpConfig,
  parseMcpConfig,
  validateBearerToken,
  validateClientId,
  validateClientMetadataUrl,
  validateDisplayName,
  validateRemoteUrl,
} from "../src/renderer/src/mcpConfig";
import { desktopMcpRequest } from "../src/main/desktop-mcp-settings";

test("local MCP imports preserve argv and environment while starting disabled", () => {
  const result = parseLocalMcpConfig(JSON.stringify({ mcpServers: { "Local Files": { command: "npx", args: ["-y", "server", "/folder with spaces"], env: { API_KEY: "secret" } } } }));
  assert.deepEqual(result, [{ name: "local_files", displayName: "Local Files", command: "npx", args: ["-y", "server", "/folder with spaces"], env: { API_KEY: "secret" }, enabled: false }]);
});
test("MCP import rejects unsupported transports, ambiguous names and malformed environment", () => {
  for (const server of [{ url: "https://example.invalid/mcp", type: "websocket" }, { command: "server", type: "sse" }, { command: "server", args: "--token secret" }, { command: "server", env: { TOKEN: 12 } }, { command: "server", headers: {} }]) {
    assert.throws(() => parseLocalMcpConfig(JSON.stringify({ mcpServers: { example: server } })));
  }
  assert.throws(() => parseLocalMcpConfig('{"mcpServers":{"a-b":{"command":"server"},"a_b":{"command":"server"}}}'));
});
test("MCP IPC rejects oversized data, invalid revisions and unknown actions", () => {
  for (const request of [null, [], { action: { kind: "connect_remote" } }, { action: { kind: "list" }, expectedRevision: -1 }, { action: { kind: "list" }, threadId: 2 }, { action: { kind: "import", servers: "x".repeat(1024 * 1024) } }]) assert.throws(() => desktopMcpRequest(request));
  for (const valid of [
    { threadId: "t1", expectedRevision: 2, action: { kind: "select_servers", servers: { gh: { mode: "all" } } } },
    { action: { kind: "list_tools", name: "gh", query: "issue", offset: 0, limit: 50 } },
    { action: { kind: "get_prompt", name: "gh", prompt: "summarize", arguments: {} } },
  ]) {
    assert.deepEqual(desktopMcpRequest(valid), valid);
  }
});


test("remote MCP imports isolate credentials, custom secret headers, legacy SSE and start disabled", () => {
  const [server] = parseLocalMcpConfig(JSON.stringify({
    mcpServers: {
      "Project tracker": {
        url: "https://mcp.example.com/mcp",
        headers: { Authorization: "Bearer private-fixture-token", "X-Api-Key": "custom-secret-val" },
      },
    },
  }));
  assert.deepEqual(server, {
    name: "project_tracker",
    displayName: "Project tracker",
    command: "",
    args: [],
    enabled: false,
    remote: { url: "https://mcp.example.com/mcp", auth: "bearer" },
    bearerToken: "private-fixture-token",
    secretHeaders: { "X-Api-Key": "custom-secret-val" },
  });
  const [sseServer] = parseMcpConfig(JSON.stringify({
    mcpServers: {
      "Legacy SSE": {
        url: "https://sse.example.com/sse",
        type: "sse",
        headers: { "X-Tenant": "acme" },
      },
    },
  }));
  assert.deepEqual(sseServer, {
    name: "legacy_sse",
    displayName: "Legacy SSE",
    command: "",
    args: [],
    enabled: false,
    remote: { url: "https://sse.example.com/sse", auth: "none", legacySse: true },
    secretHeaders: { "X-Tenant": "acme" },
  });
  const [publicServer] = parseLocalMcpConfig('{"mcpServers":{"public":{"url":"https://mcp.example.com/mcp"}}}');
  assert.equal(publicServer?.remote?.auth, "none");
  for (const entry of [
    {url:"http://example.com/mcp"}, {url:"https://u:secret@example.com/mcp"}, {url:"https://example.com/mcp?token=secret"},
    {url:"https://example.com/mcp",command:"server"}, {url:"https://example.com/mcp",env:{TOKEN:"secret"}},
    {url:"https://example.com/mcp",headers:{Host:"evil.example.com"}},
    {url:"https://example.com/mcp",headers:{Cookie:"sid=abc"}},
    {url:"https://example.com/mcp",headers:{"Mcp-Session-Id":"injected"}},
    {url:"https://example.com/mcp",headers:{Authorization:"Basic secret"}},
    {url:"https://example.com/mcp",auth:"none",headers:{Authorization:"Bearer secret"}},
  ]) assert.throws(() => parseLocalMcpConfig(JSON.stringify({mcpServers:{bad:entry}})));
});

test("remote MCP validation and imports cover metadata URLs, transports, headers, and whitespace", () => {
  const [streamable] = parseMcpConfig(JSON.stringify({
    mcpServers: {
      "  Trimmed Remote  ": {
        url: " https://mcp.example.com/mcp ",
        type: "streamableHttp",
        headers: {},
        auth: "oauth",
        clientId: " client-123 ",
        clientMetadataUrl: "https://app.example.com/client.json",
      },
    },
  }));
  assert.deepEqual(streamable, {
    name: "trimmed_remote",
    displayName: "Trimmed Remote",
    command: "",
    args: [],
    enabled: false,
    remote: {
      url: "https://mcp.example.com/mcp",
      auth: "oauth",
      clientId: "client-123",
      clientMetadataUrl: "https://app.example.com/client.json",
    },
  });

  for (const bad of [
    { url: "https://mcp.example.com/mcp", auth: "oauth", clientMetadataUrl: "http://127.0.0.1:8080/client.json" },
    { url: "https://mcp.example.com/mcp", auth: "oauth", clientMetadataUrl: "https://app.example.com/" },
    { url: "https://mcp.example.com/mcp", auth: "oauth", clientId: "   " },
    { url: "https://mcp.example.com/mcp", headers: { Authorization: "Bearer    " } },
    { url: "https://mcp.example.com/mcp", headers: { Authorization: "Bearer bad\u0000token" } },
    { url: "https://mcp.example.com/mcp", headers: { "Bad Header": "value" } },
    { url: "https://mcp.example.com/mcp", type: "grpc" },
  ]) {
    assert.throws(() => parseMcpConfig(JSON.stringify({ mcpServers: { bad } })));
  }

  assert.throws(() => validateDisplayName("   "));
  assert.equal(validateRemoteUrl(" http://127.0.0.1:8080/mcp "), "http://127.0.0.1:8080/mcp");
  assert.throws(() => validateClientMetadataUrl("http://localhost:3000/client.json"));
  assert.throws(() => validateClientMetadataUrl("https://app.example.com/"));
  assert.equal(validateClientId(" pub-id "), "pub-id");
  assert.throws(() => validateBearerToken("   "));
  assert.throws(() => validateBearerToken("tok\nen"));
});
