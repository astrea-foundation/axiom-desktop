# MCP connections

Astrea Desktop connects to remote Model Context Protocol services over Streamable
HTTP and local servers over stdio. Connections belong to the signed-in account.
Each conversation chooses its own tools; adding a connection does not select
its tools in every conversation.

## Connect a remote service

Open **Settings → MCP connections → Add connection → Remote service**. Enter a
name such as “Project tracker” and the service’s MCP endpoint URL. Astrea keeps a
stable internal identifier when the displayed name changes. The form shows the
destination before connecting, with this notice:

> **Remote tools share data outside Astrea’s attested environment**
>
> When a remote tool runs, its inputs are sent to the service domain. These
> inputs may include content from your conversation or files. Astrea does not
> attest how this service processes or stores that data.

Choose **Sign in with browser**, **API token**, or **No authentication**.
Browser sign-in discovers OAuth metadata (including RFC 9728 `WWW-Authenticate` `resource_metadata` challenges and scopes), opens the service's OAuth authorization page, and completes in the native client through a loopback callback with PKCE, state, and issuer validation. Discovered OAuth endpoints must satisfy HTTPS and address-safety rules (with loopback HTTP permitted only when connecting to a loopback MCP endpoint). It expires after three minutes and can be cancelled in Settings.
Advanced sign-in settings accept an existing public client ID or an HTTPS
Client ID Metadata Document URL. Otherwise Astrea uses dynamic registration
when the service supports it. A service without compatible client registration
must supply a registered public native client ID.

API tokens and OAuth credentials are stored in the OS credential store. Saved
values are never returned in settings, snapshots or exports. Leave an existing
API token unchanged to preserve it; **Clear saved token** removes it. A missing
or locked credential store fails closed, without a plaintext fallback.
**Disconnect** removes the local saved grant, disables the connection and clears
its selected tools. It does not revoke tokens at the external service; manage
service-side grants through that service's account settings when needed.

URLs must use HTTPS, except that loopback HTTP is allowed for development.
Embedded credentials, query strings and fragments are rejected. The native HTTP
client does not inherit Astrea account headers or follow redirects. Current
`2026-07-28` and older `2025-11-25` Streamable HTTP services are supported as the
primary remote transport. When a server requires the legacy HTTP+SSE transport
(`2024-11-05`), Astrea automatically falls back from Streamable HTTP to a hardened
legacy HTTP+SSE client (or connects directly when **Prefer legacy HTTP+SSE
transport** is enabled). Legacy SSE enforces strict same-origin validation on
server-advertised `endpoint` URIs, disables redirects, and caps each SSE event
at 1 MiB.

**Advanced settings** on remote connections support non-secret **Static HTTP
headers** (such as routing or tenant headers), write-only **Secret HTTP headers**
stored in the OS credential store (such as `X-Api-Key`), **Tool timeout**,
**Startup timeout**, and **Required connection** fault-isolation controls.
Protocol-reserved headers (`Authorization`, `Host`, `Cookie`, `Mcp-Session-Id`,
`Mcp-Protocol-Version`, `Content-Type`, `Content-Length`, `Transfer-Encoding`,
`Connection`, `Accept`, `Origin`, `Proxy-Authorization`) are blocked from custom
overrides, and saved secret header values are redacted from tool output and
diagnostics.

## Connect a local process

Choose **Add connection → Local process** and enter the executable and its
arguments as a JSON array. Astrea launches the executable directly, without a
shell command. The server and its runtime must already be installed; Astrea does
not install Node, Python or other runtimes.

Prefer absolute executable paths when a program is not on the sanitized PATH.
Use absolute paths for file arguments too. By default MCP processes use the
native sidecar's launch directory; **Advanced settings** accepts an explicit
absolute **Working directory** (`cwd`) for local processes. Agent's
working-directory setting remains separate and controls Astrea's builtin
workspace tools. Windows Node `.cmd` launchers use the native launcher. Local
server `stderr` is piped into a bounded ring buffer; failed tests display
redacted **Error diagnostics** without exposing saved secrets.

Add credentials under **Environment variables**. Values are write-only OS
credentials. Leaving the section unchanged preserves saved variables; replacing
variables replaces the whole environment. **Clear stored variables** removes it.
Commands and arguments are ordinary configuration, so put secrets in environment
variables rather than arguments.

Local processes run with the computer's permissions, outside the attested model
environment. They can access files and the network. The selected tools and
Agent working directory do not create an OS sandbox for a local MCP server.

## Import and test connections

**Import configuration** accepts the common `{"mcpServers": {...}}` JSON shape
(up to 128 connections per import). Local entries accept `command`, `args`,
`env`, `cwd`, `toolTimeoutSecs`, `startupTimeoutSecs`, `required`, and
`readOnlyTools`. Remote entries accept `url`, Streamable HTTP or legacy `sse`
transport types, and custom `headers`. A bearer `Authorization` header is
imported into the credential store as bearer auth, and all other custom headers
are imported as write-only `secretHeaders` in the OS credential store (reserved
headers and non-Bearer `Authorization` values are rejected). Remote entries can
explicitly select `auth: "oauth"`; without an authentication setting or header
they start with no authentication. Mixed local/remote fields are rejected.
Imports start disabled. Review the destinations and commands, enable trusted
connections and test them.

**Connect** saves a remote connection, signs in when required and tests it.
**Test connection** establishes MCP and discovers tools, prompts, resource
support, and transport (`stdio`, `streamable_http`, or `legacy_sse`) without
invoking a tool. A successful card shows **Ready** and the total tool count;
this describes readiness, not attestation or an always-open network connection.
Failures appear on the connection card with collapsible redacted local stderr
diagnostics when available, distinguishing authentication issues (`401`/`403`,
missing or revoked sign-in) from unreachable endpoints, disallowed redirects,
HTTP `429`/5xx failures, unsupported transports, and startup timeouts (default
15 seconds, configurable 1–120 seconds) without exposing saved tokens or raw
server bodies. Credential-store waits are bounded to five seconds.

An account supports up to 128 connections, 2,048 tools per server, 8,192
discovered tools total, and 32 MiB of encrypted catalog storage
(`desktop_mcp_catalog`). Snapshots return bounded inline tool previews alongside
paginated server-side `list_tools` search. When enabled connections expose more
tools than fit inline in a single inference request (above 40 tools, 24 KiB of
inline MCP schemas, or the 128-tool provider protocol limit), Astrea CLI
automatically switches to on-demand MCP tool loading: the model receives a
compact server summary and uses the built-in identifier-aware BM25
`search_mcp_tools` tool (supporting camelCase/snake_case matching, exact
un-truncated remote tool names, parameter names, and `offset` pagination) to
load matching MCP tool schemas on demand. Activated tool definitions are
appended monotonically after the fixed core tool prefix so upstream LLM
prompt/KV caches stay intact across steps. Public MCP tool names are
deterministically bounded to 64 ASCII characters so long server and remote tool
names remain valid across all inference providers. New credentials use
immutable references so a failed save cannot replace an existing connection's
credentials. Retired credentials are removed after a successful configuration
change when the credential store is available. Routine OAuth refresh for the
same issuer, client and scopes preserves tool selections; changed grants require
reconnection and review. Concurrent turns and sibling Astrea processes share
cross-process advisory file-lock OAuth refresh coordination.

## Choose connections per conversation

Open **Agent** beside the composer and use **MCP connections**. Connections are
grouped as **Remote services** and **On this device**. Enable or disable any
tested connection to include all of its tools for this conversation, or expand
**Customize tools** inside any connection card to search and select or exclude
individual tools (represented compactly as server-level `all`/`include`/`exclude`
rules). Individual tools and per-tool explicit read-only opt-in checkboxes can
also be inspected under **Settings → MCP connections**. The close button, Escape
and clicking the backdrop save the choices automatically. Failed saves keep the
dialog open for retry or explicit discard. Selections persist with that
conversation. Other and new conversations start without those connections;
connections can also be enabled before a new conversation's first message.

The **Agent** control beside the composer shows the count of enabled MCP
connections (not the total individual tool count) alongside a globe indicator
whenever a remote service is enabled.

Tools work with Agent mode off. Agent's shell/filesystem permissions, MCP tool
selection and Web consent are independent. **Ask for permission** prompts with
**Allow** and **Deny** before running each enabled MCP tool call. **Full
access** and enabled MCP connections with Agent mode off run enabled MCP tools
without routine approval prompts; explicit configured deny/ask rules remain
binding.

There is no separate Tools control. Built-in Web and image generation are
independent of MCP connections.

Remote selections show a globe indicator on **Agent** and a sharing notice in
its MCP connections section. Approvals show the destination and inputs before
dispatch. Tool activity records the connection and destination used at the time of the call,
so editing or removing a connection does not rewrite historical disclosure.
Details distinguish completed calls, attempts with potentially unknown outcomes,
and proposed calls that never started. Request start is not proof that the
service received or completed an action.

Desktop turns hydrate tool schemas from the encrypted local catalog without
spawning MCP servers upfront. Connections open lazily on the first tool or
resource call for a server (rechecking canonical pinned schema hashes
fail-closed before dispatch) and belong to the chat, not to the message that
opened them: they stay warm in a session-scoped connection pool across
consecutive turns. An idle connection closes after about 10 minutes, and at most
32 idle connections are kept across all chats, closing the longest unused first.
A connection that failed is opened again on the next call, and a remote
connection that was idle is checked before it is used again. **Stop** cancels the
running tool call and closes that chat's connection to its server, because a
server may ignore the cancellation notice. A server that did not answer before
the deadline is replaced before the next message. In the CLI, servers from
`config.toml` connect at startup, serve every session and stay open until the
account changes or the CLI exits; after an account change the next call opens
them again. Multi-server startups
run concurrently (up to 8 at once) and isolate failures of optional (`required =
false`) servers unless explicitly marked `required = true`. On MCP configuration
changes, thread deletion, account switch, or shutdown, connections terminate
gracefully (sending HTTP `DELETE` for Streamable HTTP sessions, and `SIGTERM`
with a 150ms window before `SIGKILL` for local process groups). Servers that
advertise MCP resources also expose `list_mcp_resources`,
`list_mcp_resource_templates`, and `read_mcp_resource` (with secret redaction
and vision image extraction); servers that advertise prompts can be invoked
explicitly via `get_prompt` or `astrea mcp prompt`; and MCP form elicitation
requests are routed through Astrea's question handler with server display-name
and host attribution (URL elicitation is rejected). Server `tools/list_changed`
notifications mark the server catalog stale for user review and never silently
mutate pinned tool schemas. A tool call has a single deadline (default five
minutes, configurable per server) covering connection recovery, schema checks
and retries. The HTTP client disables automatic retries. An explicit OAuth
challenge (HTTP 401) can trigger one refresh and one request with a new access
token. A timeout or ambiguous interruption never triggers a replay of a
side-effecting call. An expired session (HTTP 404) is retired. A side-effecting
call reports an unknown outcome and the next call starts a fresh session. A tool
explicitly configured as read-only may reconnect, verify its schema and retry
once. Server annotations do not establish read-only authority.

Changes require idle native work; conversation settings also require an empty
message queue. Queued messages capture an account-wide MCP revision. Changed
settings require review and resend. Executable, endpoint, authentication,
credential, enablement or failed-discovery changes clear affected selections and
evict warm pooled connections; unrelated connections retain theirs. Re-testing
an unchanged enabled connection refreshes its cached tool catalog in place while
preserving existing conversation selections (pruning removed tools from per-tool
rules). Lazy connections verify canonical pinned schema hashes fail-closed
before dispatch. Older Desktop clients cannot select or execute remote
connections without the remote-aware capability negotiation.

## Image results

MCP tools may return `image` content blocks or embedded `image/*` resource
blobs (for example, screenshots or diagrams). Axiom extracts up to 10 supported
images (`PNG`, `JPEG`, `WebP`, `GIF`, up to 20 MiB each within the transport
size limit) per tool call, validates their magic bytes and dimensions, applies
EXIF orientation, strips metadata, and re-encodes them into bounded vision WebP
copies (up to 1 megapixel and 512 KiB).

Raw base64 payloads are omitted from the JSON tool-result text and replaced
with compact metadata so they do not truncate sibling text output. Vision-capable
chat models receive the prepared images as visual observations after the tool
responses. When the selected chat model does not support visual input, visual
observations are omitted and a note is appended to the tool result. Unsupported,
invalid, or over-limit image blocks are omitted safely with a reason while
preserving the rest of the MCP tool result. Remote Streamable HTTP and SSE
responses remain bounded by the 1 MiB remote transport response limit.

## Privacy and verification scope

The shield reports the model inference environment's actual verification state.
Remote connections have a separate **Remote** label and do not change that
verification result. **Privacy proof → External services** lists enabled
services separately from destinations with requests attempted in the loaded
conversation history. Historical entries retain their recorded destinations.
The report also explains that local processes are outside model attestation.

Connected services can receive tool inputs and generate results outside the
model's TEE protection. This is not governed by the built-in Web toggle. MCP
schemas and results remain untrusted. Remote JSON bodies and SSE events are
bounded before parsing, displayed results are bounded, and known credentials
are redacted from tool output. The native client incorporates results locally
and encrypts subsequent inference with the selected provider's attested E2EE
protocol. The hosted backend never receives plaintext MCP arguments, results or
reconstructed model messages.

See [privacy](privacy.md), [process boundaries](threat-model.md#local-tools-and-processes)
and [ACP authority](acp-compatibility.md#desktop-authority-and-revisions).

After a local MCP connection reconnects, its complete discovered tool list is
bound to the new connection generation. Every call checks its original schema
against that generation, including sibling tools that did not initiate the
reconnect. Removed tools or changed schemas are rejected before dispatch;
restart the connection to review the new tool definitions.
