import type { DesktopMcpServerInput, McpAuthentication } from "@axiom/axiom-acp-client";

const CONTROL_OR_FORMAT = /[\p{Cc}\p{Cf}]/u;

export function validateDisplayName(value: unknown): string {
  if (typeof value !== "string" || CONTROL_OR_FORMAT.test(value)) {
    throw new Error("MCP display names must contain 1–128 visible characters.");
  }
  const trimmed = value.trim();
  if (!trimmed || trimmed.length > 512 || [...trimmed].length > 128) {
    throw new Error("MCP display names must contain 1–128 visible characters.");
  }
  return trimmed;
}

export function validateRemoteUrl(value: unknown): string {
  if (typeof value !== "string") {
    throw new Error("Invalid remote MCP URL.");
  }
  const trimmed = value.trim();
  if (!trimmed || trimmed.length > 4096 || CONTROL_OR_FORMAT.test(trimmed)) {
    throw new Error("Invalid remote MCP URL.");
  }
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    throw new Error("Invalid remote MCP URL.");
  }
  const loopback =
    url.hostname === "localhost" ||
    /^127(?:\.\d{1,3}){3}$/.test(url.hostname) ||
    url.hostname === "[::1]";
  if (
    !(url.protocol === "https:" || (url.protocol === "http:" && loopback)) ||
    url.username ||
    url.password ||
    url.search ||
    url.hash
  ) {
    throw new Error(
      "Use an HTTPS MCP URL without credentials, query strings or fragments. Loopback HTTP is allowed for local development.",
    );
  }
  return url.href;
}

export function validateClientMetadataUrl(value: unknown): string {
  const href = validateRemoteUrl(value);
  const url = new URL(href);
  if (url.protocol !== "https:" || url.pathname === "/") {
    throw new Error("Client metadata document URL must be an HTTPS URL with a document path.");
  }
  return href;
}

export function validateClientId(value: unknown): string {
  if (typeof value !== "string" || CONTROL_OR_FORMAT.test(value)) {
    throw new Error("OAuth client ID must contain 1–2048 non-control characters.");
  }
  const trimmed = value.trim();
  if (!trimmed || trimmed.length > 2048) {
    throw new Error("OAuth client ID must contain 1–2048 non-control characters.");
  }
  return trimmed;
}

export function validateBearerToken(value: unknown): string {
  if (typeof value !== "string" || CONTROL_OR_FORMAT.test(value)) {
    throw new Error(
      "API token must be non-empty, at most 16,384 characters, and contain no control characters.",
    );
  }
  const trimmed = value.trim();
  if (!trimmed || trimmed.length > 16_384) {
    throw new Error(
      "API token must be non-empty, at most 16,384 characters, and contain no control characters.",
    );
  }
  return trimmed;
}

/** Import reviewed stdio and Streamable HTTP connections. Secrets are write-only. */
export function parseMcpConfig(text: string): DesktopMcpServerInput[] {
  if (text.length > 1024 * 1024) throw new Error("MCP configuration is too large.");
  const config: unknown = JSON.parse(text);
  if (!config || typeof config !== "object" || Array.isArray(config)) throw new Error("Expected an mcpServers object.");
  const servers = (config as { mcpServers?: unknown }).mcpServers;
  if (!servers || typeof servers !== "object" || Array.isArray(servers)) throw new Error("Expected an mcpServers object.");
  const entries = Object.entries(servers);
  if (!entries.length || entries.length > 32) throw new Error("Import between 1 and 32 connections.");
  const names = new Set<string>();
  return entries.map(([label, entry]) => {
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) throw new Error(`Invalid configuration for ${label}.`);
    const displayName = validateDisplayName(label);
    const server = entry as Record<string, unknown>;
    const name = displayName.toLowerCase().replace(/[^a-z0-9_]/g, "_").replace(/^_+|_+$/g, "");
    if (!name || name.length > 48 || names.has(name)) throw new Error("Server names must be unique after converting to lowercase letters, numbers and underscores.");
    names.add(name);
    if (server.url !== undefined) {
      if (Object.keys(server).some(key => !["url", "type", "transport", "headers", "auth", "clientId", "clientMetadataUrl", "disabled"].includes(key))) {
        throw new Error(`Unsupported remote fields in ${displayName}. Local commands and environment variables cannot be mixed with a remote URL.`);
      }
      for (const transport of [server.type, server.transport]) {
        if (
          transport !== undefined &&
          (typeof transport !== "string" ||
            !["http", "streamable-http", "streamable_http", "streamablehttp"].includes(transport.toLowerCase()))
        ) {
          throw new Error("Remote connections use Streamable HTTP. Legacy SSE is not supported.");
        }
      }
      let auth: McpAuthentication = "none";
      let bearerToken: string | undefined;
      if (server.headers !== undefined) {
        if (!server.headers || typeof server.headers !== "object" || Array.isArray(server.headers)) {
          throw new Error("Remote headers must be an object.");
        }
        const headers = Object.entries(server.headers);
        if (headers.length > 0) {
          if (headers.length !== 1 || headers[0]![0].toLowerCase() !== "authorization" || typeof headers[0]![1] !== "string") {
            throw new Error("Only a bearer Authorization header can be imported. Other custom headers are not supported.");
          }
          const token = /^Bearer[ \t]+([^\r\n\0]+)$/i.exec(headers[0]![1]);
          if (!token || !token[1]) throw new Error("Authorization must contain a bearer token.");
          auth = "bearer";
          bearerToken = validateBearerToken(token[1]);
        }
      }
      if (server.auth !== undefined) {
        if (!["none", "bearer", "oauth"].includes(server.auth as string) || (bearerToken && server.auth !== "bearer")) {
          throw new Error("Invalid remote authentication settings.");
        }
        auth = server.auth as McpAuthentication;
      }
      if (auth !== "oauth" && (server.clientId !== undefined || server.clientMetadataUrl !== undefined)) {
        throw new Error("Client settings require OAuth authentication.");
      }
      const clientId = server.clientId !== undefined ? validateClientId(server.clientId) : undefined;
      const clientMetadataUrl =
        server.clientMetadataUrl !== undefined ? validateClientMetadataUrl(server.clientMetadataUrl) : undefined;
      return {
        name,
        displayName,
        command: "",
        args: [],
        enabled: false,
        remote: {
          url: validateRemoteUrl(server.url),
          auth,
          ...(clientId ? { clientId } : {}),
          ...(clientMetadataUrl ? { clientMetadataUrl } : {}),
        },
        ...(bearerToken ? { bearerToken } : {}),
      };
    }
    if ((server.type !== undefined && server.type !== "stdio") || (server.transport !== undefined && server.transport !== "stdio")) {
      throw new Error("A remote connection needs a URL; local connections use stdio.");
    }
    if (Object.keys(server).some(key => !["command", "args", "env", "type", "transport", "disabled"].includes(key))) {
      throw new Error(`Unsupported fields in ${displayName}. Use command, args and env for a local server.`);
    }
    if (typeof server.command !== "string" || !server.command.trim()) throw new Error(`Missing command for ${displayName}.`);
    if (server.args !== undefined && (!Array.isArray(server.args) || server.args.some(arg => typeof arg !== "string"))) {
      throw new Error(`Arguments for ${displayName} must be a string array.`);
    }
    if (
      server.env !== undefined &&
      (!server.env || typeof server.env !== "object" || Array.isArray(server.env) || Object.values(server.env).some(value => typeof value !== "string"))
    ) {
      throw new Error(`Environment variables for ${displayName} must be strings.`);
    }
    return {
      name,
      displayName,
      command: server.command,
      args: (server.args as string[]) ?? [],
      env: server.env as Record<string, string> | undefined,
      enabled: false,
    };
  });
}

/** Compatibility for hosts that still use the original import function name. */
export const parseLocalMcpConfig = parseMcpConfig;
