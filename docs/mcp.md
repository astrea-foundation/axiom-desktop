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
`2026-07-28` and older `2025-11-25` Streamable HTTP services are supported. The
separate legacy HTTP+SSE transport is not supported.

## Connect a local process

Choose **Add connection → Local process** and enter the executable and its
arguments as a JSON array. Astrea launches the executable directly, without a
shell command. The server and its runtime must already be installed; Astrea does
not install Node, Python or other runtimes.

Prefer absolute executable paths when a program is not on the sanitized PATH.
Use absolute paths for file arguments too. MCP processes use the native
sidecar's launch directory; Agent's working-directory setting controls Astrea's
builtin workspace tools. Windows Node `.cmd` launchers use the native launcher.

Add credentials under **Environment variables**. Values are write-only OS
credentials. Leaving the section unchanged preserves saved variables; replacing
variables replaces the whole environment. **Clear stored variables** removes it.
Commands and arguments are ordinary configuration, so put secrets in environment
variables rather than arguments.

Local processes run with the computer's permissions, outside the attested model
environment. They can access files and the network. The selected tools and
Agent working directory do not create an OS sandbox for a local MCP server.

## Import and test connections

**Import configuration** accepts the common `{"mcpServers": {...}}` JSON shape.
Local entries accept `command`, `args` and `env`. Remote entries accept `url`
and an optional Streamable HTTP transport type. A bearer `Authorization` header
is imported into the credential store, not retained in public configuration.
Remote entries can explicitly select `auth: "oauth"`; without an authentication
setting or header they start with no authentication. Arbitrary custom headers,
legacy SSE and mixed local/remote fields are rejected. Imports start disabled.
Review the destinations and commands, enable trusted connections and test them.

**Connect** saves a remote connection, signs in when required and tests it.
**Test connection** establishes MCP and discovers tools without invoking a tool.
A successful card shows **Ready** and the tool count; this describes readiness,
not attestation or an always-open network connection. Failures appear on the
connection card and distinguish authentication issues (`401`/`403`, missing or
revoked sign-in) from unreachable endpoints, disallowed redirects, HTTP `429`/5xx
failures, unsupported transports, and 30-second initialization timeouts without
exposing saved tokens or raw server bodies. Testing and turn initialization have a
30-second overall deadline; credential-store waits are bounded to five seconds.

An account supports up to 32 connections, 512 discovered tools and 4 MiB of
configuration; a conversation can enable connections totaling up to 512 tools.
When enabled connections expose more tools than fit inline in a single inference
request (above the 40-tool inline threshold or the 128-tool provider protocol
limit), AxiomCLI automatically switches to on-demand MCP tool loading: the model
receives a compact server summary and uses the built-in `search_mcp_tools`
metadata search tool to load matching MCP tool schemas for subsequent steps.
Public MCP tool names are deterministically bounded to 64 ASCII characters so
long server and remote tool names remain valid across all inference providers.
New credentials use
immutable references so a failed save cannot replace an existing connection's
credentials. Retired credentials are removed after a successful configuration
change when the credential store is available. Routine OAuth refresh for the
same issuer, client and scopes preserves tool selections; changed grants require
reconnection and review. Concurrent turns share token-refresh coordination.

## Choose connections per conversation

Open **Agent** beside the composer and use **MCP connections**. Connections are
grouped as **Remote services** and **On this device**. Enable or disable any
tested connection to include all of its tools for this conversation, then close
the dialog. Individual tools can still be inspected under **Settings → MCP
connections**. The close button, Escape and clicking the backdrop save the
choices automatically. Failed saves keep the dialog open for retry or explicit
discard. Selections persist with that conversation. Other and new conversations
start without those connections; connections can also be enabled before a new
conversation's first message.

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

Connections start for discovery, sign-in or a turn using selected tools. Local
server processes belong to the turn and are closed with their descendants on
completion, errors, Stop or sidecar shutdown. Remote requests are cancelled
through the SDK's protocol-specific lifecycle. A tool call has a single deadline
(default five minutes) covering connection recovery, schema checks and retries.
The HTTP client disables automatic retries. An explicit OAuth challenge (HTTP
401) can trigger one refresh and one request with a new access token. A timeout
or ambiguous interruption never triggers a replay of a side-effecting call.
An expired session (HTTP 404) is retired. A side-effecting call reports an
unknown outcome and the next call starts a fresh session. A tool explicitly
configured as read-only may reconnect, verify its schema and retry once.
Server annotations do not establish read-only authority.

Changes require idle native work; conversation settings also require an empty
message queue. Queued messages capture an account-wide MCP revision. Changed
settings require review and resend. Executable, endpoint, authentication,
credential, enablement or failed-discovery changes clear affected selections.
Unrelated connections retain theirs. Each turn discovers the current live tools
and schemas advertised by the conversation's enabled connections (and re-testing
an unchanged connection refreshes its cached tool list in place without clearing
existing conversation selections).
Older Desktop clients cannot select or execute remote connections without the
remote-aware capability negotiation.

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
