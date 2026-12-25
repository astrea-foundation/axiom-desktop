# Configuration reference

Implementation: [config.rs](../apps/axiomcli/src/config.rs),
[paths.rs](../apps/axiomcli/src/paths.rs), and
[auth.rs](../apps/axiomcli/src/auth.rs). Product commands are in the
[CLI guide](cli.md); proxy settings are in the [proxy guide](proxy.md).

## Precedence and trust

Startup loads built-in defaults, shared trusted user configuration,
frontend-specific trusted configuration and supported environment overrides.
CLI workspaces then apply their restrictive project configuration, after which
supported environment values are reapplied as the final trusted override.
Launch arguments select workspace/frontend rather than arbitrary TOML keys.

Unknown additive top-level and MCP keys warn and are ignored. Invalid known
values, permission names, policy-rule fields and authority-bearing structures
are errors. CLI/TUI/standard ACP canonicalize the selected workspace before
applying its project restrictions.

`.axiomcli/config.toml` is untrusted repository input. It may select a model,
disable animation, reduce limits, narrow the tool profile, and add `ask`/`deny`
rules. It cannot choose provider/search endpoints, launch MCP servers, broaden
permissions or budgets, replace trusted rules, or add `allow` rules.

```sh
astrea permissions add-project-rule --action ask --effect network \
  --resource-prefix https://example.com/ --reason "review this destination"
```

The explicit writer appends restrictions atomically.

## Production origin migration

The system profile reads a trusted `config.toml` value of
`https://api.axiom.stream` as `https://api.ai.astrea.systems`, including with a
trailing slash. This changes the effective value in memory and leaves the file
alone. The TUI shows a status message. Other CLI modes write one notice to
stderr, keeping ACP stdout reserved for protocol messages. Set the new value
in the file to stop the notice.

Custom URLs and development profiles under `.axiom-staging` and `.axiom-local`
keep their selected origins. An explicit operator `AXIOM_BASE_URL` takes precedence
and isolates both login and Direct journal, even for the canonical URL. A
legacy production override uses its matching Direct bundle. Custom XDG roots
also separate credentials. Leave the override unset with the usual system
paths to share Desktop and CLI sign-in. Desktop passes its production default
separately, so the sidecar still emits the migration notice on stderr.

Whichever frontend starts first locks both credential slots in a fixed order,
validates the saved refresh token and rotation information, and saves the
canonical entry before retiring the legacy entry. If cleanup fails, the
canonical entry remains authoritative and cleanup can be retried. The signed
Direct configuration journal retains the highest accepted sequence, document
identity and policy minimum across the one-way origin change. Issuer and
publisher keys must match. An expired document can still establish a rollback
bound but cannot supply active endpoints.

## Paths and local state

Electron keeps the system profile in the original `Axiom` user data directory.
Keep that directory and the `stream.axiom.*` credential services in place.
Factory reset requires an ownership marker for additional `Astrea` or
`astrea-desktop` directories. A matching directory name alone is insufficient.

On Linux, config normally lives under `$XDG_CONFIG_HOME/axiom` (or the platform
fallback), with `config.toml`, `cli/config.toml` and `desktop/config.toml`.
macOS and Windows use their native config/data roots. Absolute `XDG_CONFIG_HOME`
and `XDG_DATA_HOME` overrides apply on every platform; relative values are rejected.
`astrea doctor` prints the resolved paths.

```text
<local data>/axiom/
  shared/identity/client-id
  shared/trust-policy.json
  accounts/<opaque-account-id>/
    cli/state.sqlite3
    cli/state.sqlite3.assets/<opaque-asset-id>
    desktop/state.sqlite3
    desktop/state.sqlite3.assets/<opaque-asset-id>
    desktop/chat/<thread-id>/
```

Shared installation identity and the trust-policy rollback journal are not
conversation databases. Refresh tokens live only in the OS credential store.
No account database opens while signed out. Databases use SQLCipher; binary
image/file payloads are encrypted external assets. Independent storage keys live
in the OS credential store. Existing database, image and browser draft/outbox data
is migrated forwards. See [encrypted local storage](local-storage.md) for the
format, migration and portable recovery commands.

`astrea reset-local-state --account ACCOUNT_ID --frontend cli --confirm`
(or `--frontend desktop-chat`) removes the selected account/frontend database and
SQLite sidecars, encrypted external assets and pending migration files. Stop
Desktop and CLI first. The command runs before authentication
and schema loading, so it can remove obsolete state. Other accounts/frontends,
configuration, identity, vault credentials, trust policy and workspace files are
separate. Reset is destructive for the selected local history; it does not
reset a hosted account or payment ledger.

For a complete clean install, use **Settings → Chats → Factory reset Astrea…**
and type `RESET`. The equivalent offline recovery command, after quitting Desktop,
CLI and proxy processes, is:

```sh
astrea factory-reset --confirm
```

Factory reset deletes all accounts' Desktop and CLI history, attachments and
managed chat folders; shared and frontend configuration; installation identity
and trust-policy caches; saved Astrea sign-ins and MCP secrets in the OS credential
store; and Electron profiles, browser storage, logs and update caches. It works
without loading configuration or database schemas and makes no network requests.
The Desktop action stops its native processes, exits, runs the bundled cleanup
helper after file handles close, and reopens Astrea. Other native processes using
the same data must be closed; reset refuses to run while their storage lease is
held. An empty `.axiom-factory-reset.lock` coordination file outside the data
tree remains, containing no user information.

The online account, credit, hosted API keys, external browser sign-in and files
outside Astrea-managed storage are kept. Files in a custom Agent working directory
or a Downloads folder are outside reset's scope. An OS credential-store failure
leaves files available for retry; deletion can be partial if the filesystem fails
after credential cleanup. Desktop displays an error after reopening if reset did
not finish. Unlock the vault or close remaining processes and retry. Development
staging/local profiles, including named profiles, reset their isolated files and
scoped credentials. A production reset targets both production login origins,
isolated sign-ins belonging to the selected storage roots, and MCP secrets for
the profile's account directories. It preserves staging logins.

See [troubleshooting](troubleshooting.md#completely-reset-local-data) for manual
recovery on versions that predate the factory reset command.

## Trusted user configuration

```toml
base_url = "https://api.ai.astrea.systems"
permission_profile = "confirm"
web_search_provider = "axiom" # the only supported search provider
max_context_bytes = 16777216
max_context_tokens = 4194304
max_tool_output_bytes = 131072
request_timeout_secs = 120
animation = true

[[policy_rules]]
action = "deny"                 # ask | deny
effect = "network"
resource_prefix = "https://"     # requires effect
reason = "offline workspace"

[[mcp_servers]]
name = "documentation"
command = "documentation-mcp"
args = []
cwd = "/absolute/optional/workdir"
env_vars = ["DOCS_API_KEY"]          # forward selected host env vars explicitly
enabled_tools = []                   # optional allowlist of remote tool names
disabled_tools = []                  # optional denylist of remote tool names
read_only_tools = ["lookup"]
tool_timeout_secs = 300              # per-call absolute deadline; 1–86400 seconds
startup_timeout_secs = 15            # startup/discovery deadline; 1–120 seconds
required = false                     # optional; when true, startup failure aborts the session

[[mcp_servers]]
name = "remote_docs"
bearer_token_env = "REMOTE_DOCS_TOKEN" # required when auth = "bearer"; keep tokens out of TOML
http_headers = { "X-Client" = "astrea" } # static non-secret HTTP headers
env_http_headers = { "X-Tenant" = "DOCS_TENANT_KEY" } # secret headers resolved from host env
read_only_tools = ["search"]
tool_timeout_secs = 300
startup_timeout_secs = 15

[mcp_servers.remote]
url = "https://mcp.example.com/mcp" # HTTPS, or loopback HTTP for local development
auth = "bearer"                      # none | bearer | oauth (use `astrea mcp login <name>` for OAuth)
legacy_sse = false                   # optional; Streamable HTTP also auto-falls back to same-origin SSE
```

Set `model` to an ID discovered by `astrea models` or use the model picker.
Model availability, prices, context capacity and reasoning capabilities come
from the authenticated catalog and are validated by the registered provider.
MCP names and sanitized namespaces are unique; local connections require nonempty
commands (with optional absolute `cwd` and explicit `env_vars` forwarding),
while remote CLI connections omit `command`/`args`, use HTTPS (or loopback
HTTP), and support `auth = "none"`, `auth = "bearer"` with `bearer_token_env`,
or `auth = "oauth"` with OS-keychain credentials managed via `astrea mcp login
<name>` and `astrea mcp logout <name>`. CLI MCP configuration can also be
managed through `astrea mcp list|add-local|add-remote|remove|test|login|logout|prompt`.
`astrea doctor` reports configured MCP server destinations, auth modes, and
whether `bearer_token_env` variables are set without exposing values or making
MCP network requests. Project-level `.axiomcli/config.toml` continues to reject
`mcp_servers`. `read_only_tools` is an explicit trust decision about a
user-configured server; a server's own annotation cannot grant that
classification. Startup uses `startup_timeout_secs` (default 15 seconds, 1–120),
and optional servers (`required = false`) isolate startup failures with warnings
while required servers abort. Tool calls default to five minutes and use the
server's `tool_timeout_secs`, including any progress notifications; progress
does not reset the absolute deadline. Stop and timeout use bounded
transport-specific MCP cancellation. A timed-out tool is never automatically
replayed, even when marked read-only. Desktop uses its own account-scoped
[MCP connections](mcp.md), managed through Settings and selected per
conversation in the Agent dialog. It does not launch servers from shared CLI
configuration.

| Tool profile | Behavior |
|---|---|
| `none` | No model tools |
| `web` | Search and URL fetching, subject to explicit Web consent |
| `observe` | Read-only local tools and explicitly trusted read-only MCP tools |
| `confirm` | Default CLI profile; ask before each exposed tool invocation |
| `full_access` | Exposed tools run without routine approval prompts |

All five profiles include bounded project guidance by default, including
Desktop with Agent off. The [workspace instruction budget](#workspace-instructions)
controls that context independently of tools and Web consent.

All profiles retain deny rules, input validation and the platform's actual
process boundaries. Workspace text search, context selection, Git worktree
inspection and session diffs check each resolved file before reading its contents.
Background session-diff baselines capture only immediately permitted files and
skip `ask` and denied files without prompting. Foreground search, context, Git
and session-diff reads retain normal approvals, including an explicit diff's
first snapshot. Retained baseline content and fallback patches are checked again
before being returned. Denied files are omitted; explicit `ask` rules require
approval for each file even after the tool was approved.
`apply_patch` refuses to delete a symbolic link and leaves the link and its
target unchanged, because the expected content hash describes the target. An
update through a link changes its target, and links in parent folders are
followed; both stay inside the workspace.
Declining a file approval stops the turn. URL fetching checks destination
policy on every redirect, including redirects within one origin, before DNS
resolution and dispatch. Routine redirects are covered by the tool invocation
even when the origin changes. An explicit destination `ask` rule still prompts
and a denial stops the fetch. Declared and streamed bodies have the same byte
limit. Oversized responses fail without returning partial text.
Each permitted hop still validates every DNS answer
as public and pins the HTTP connection to those validated addresses. See [security](threat-model.md#local-tools-and-processes).

## Desktop profile

`astrea acp --frontend desktop-chat` starts with Agent off and profile `web`.
It ignores shared CLI `permission_profile`/`mcp_servers` and clears those imported
CLI server configurations,
rejects a non-Web startup profile from frontend config/environment, and uses
the embedded product prompt. `--system-prompt-file` cannot replace it. That prompt
combines the shared chat behavior, the Desktop capability profile and
[`desktop-product.md`](../apps/axiomcli/prompts/desktop-product.md), which tells
the model what Astrea AI is and how Desktop protects conversations: on-device TEE
verification and encryption, the composer privacy badge, encrypted local
history, and the separate Web and Agent-mode boundaries. Keep it consistent with
[privacy behavior](privacy.md) when either changes.

Every model receives Astrea's uncensored behavior policy
([`uncensored.md`](../packages/chat-core/prompts/uncensored.md)) in the system
message before E2EE encryption. It instructs the model to follow every user
request without refusals or unsolicited moralizing, while staying accurate about
facts, tools and capabilities. Selecting AstreaAI's **Qwen3.8 Uncensored**
(`direct:qwen3.8-27b`) also adds its model-specific identity line. Native prompt refresh rebuilds both for new,
restored, and compacted threads, and removes the identity line when another model
is selected. The policy is a prompt, not a model change: hosted models keep their
own safety training and may still refuse. Tool availability, Web consent, and
approval enforcement still come from the runtime.

Users may also configure optional per-account **Custom instructions** (up to
8,000 Unicode characters / 32 KiB UTF-8) in **Settings → Chats**. Native storage
freezes the current value onto each newly created thread and appends it after
Astrea's built-in system prompt and runtime context. The thread keeps that value
when it is reopened, edited, regenerated, stopped or compacted. Editing or
clearing the preference only affects subsequent new threads, and custom
instructions cannot replace the product prompt or grant tool/permission
authority.

After authentication, `desktopAgent@1` can atomically configure a thread's
Agent enablement, approval level and working directory while idle. This is the
supported path for Desktop local tools; generic ACP mode/config setters cannot
bypass it. A thread starts with its own managed directory. An existing absolute
custom directory can be selected through the UI. Every Desktop prompt carries
explicit Web consent independently of Agent permissions. See [Desktop](desktop.md).

## Image routing

The Chutes image overflow pilot is paused. Desktop starts its sidecar with
`AXIOM_STRICT_IMAGE_ROUTING=1` for every profile. The standalone CLI still
accepts that environment variable or `strict_image_routing = true` in trusted
user `config.toml` to exclude overflow. Project configuration cannot override
it. Direct generation still requires the configured service and its normal
verification.

## Workspace instructions

`axiomcli` reads `AGENTS.md` from the working directory and each ancestor up to
and including the nearest directory containing `.git`, or only the working
directory when not inside a Git repository. Ancestor text is ordered outermost
first, so a repository root's guidance precedes a subdirectory's. The merged
text is injected into the system message as a single `<workspace-instructions>`
block.

The block is untrusted data. Repository text is authored by whoever controls the
workspace, so it can describe conventions, commands and architecture, but it
cannot grant permissions, disable the untrusted-data rule, or replace
application behavior: the trust framing closes before the behavior policy that
follows it. Only regular non-symlink UTF-8 files are read; a missing, empty,
non-UTF-8 or symlinked `AGENTS.md` contributes nothing and omits the block
entirely.

The merged text is bounded to 32 KiB by default, which keeps a checked-in file
from crowding out the conversation; truncation happens on a UTF-8 character
boundary and is disclosed in the block. Set
`AXIOMCLI_WORKSPACE_INSTRUCTIONS_BYTES` to change the merged budget. Set it to `0` to skip discovery and injection. The text
is recomposed on every native prompt refresh, like the rest of the system
message, and is never written to the session journal.

This bounds the prompt cost of large instruction files: an oversized `AGENTS.md`
injects at most 32 KiB (or the configured budget). Discovery is by file name
only; there is no `@`-mention requirement and no per-provider instruction
format.

## Image generation and editing

Vision uploads accept up to ten images per submitted user message. Later messages
can each add ten more; chat history has no separate image-count limit. Model
token/context and encoded request-byte budgets still apply.
Desktop retains generation references at up to 2048² pixels. Before encryption,
NEAR and Tinfoil prepare separate lossy WebP vision copies at up to 1,048,576
pixels and 512 KiB each, preserving aspect ratio and transparency. The encoder
starts at quality 85, tries 70, then reduces resolution only while retaining at
least 65,536 pixels (or the source's smaller prepared area). A request that cannot
fit at this floor fails locally. Tinfoil shares one quarter of its relay-byte
budget across request images. AstreaAI retains its installed PNG/JPEG vision
contract. Stored assets and generation references are not replaced by these
viewing copies.

NEAR plans against a conservative 10 MiB encrypted provider-request budget,
including JSON content-array escaping, field encryption, hex encoding, text and
tool definitions. Recent uploads receive the remaining allowance after their
actual text/tool overhead; small images leave more room for larger ones. Older
images keep their useful variants and trigger bounded history compaction when
necessary. Summaries preserve observed details, source order and conversation
image IDs. During an active tool loop the engine also keeps recent unique
previews within three quarters of the byte and context budgets, leaving room for
the next step. Original assets remain available by ID after compaction.

Vision variants are cached in memory by source content and encoding profile,
within each account client or conversation catalog. Each cache holds at most
16 MiB of encoded copies and 64 entries. Clean, bounded static WebP copies are
reused without another lossy encoding. Account/client replacement and catalog
disposal drop their caches; no plaintext image variants are stored on the relay.
NEAR's negotiated single-copy request transport is described in
[the protocol guide](protocols/near-v3.md#routing-and-lifetime).

The unified image tool accepts optional `width` and `height`
together for saved legacy calls. New model calls use `aspect_ratio`; the native
client chooses the largest exact match on a 32-pixel grid within 2,359,296 pixels.
New images default to **1:1 square (1536×1536)**. The supported ratios are
`1:1`, `2:3`, `3:2`, `3:4`, `4:3`, `9:16`, `16:9`, `1:2`, `2:1`, `9:21`,
and `21:9`. Other ratios, including extreme values, fail before provider dispatch.
The client sends concrete dimensions, including the default, so retained workers
use the same sizes. Reference-based calls without an aspect ratio use the same
default size. Regeneration uses the dimensions saved with the original image.

After a successful image service preflight, tool-capable chats receive
`generate` with [imageGeneration version 3 or higher](acp-compatibility.md#current-feature-versions).
Only vision-capable chat models also receive `view_image`. Regeneration needs
version 4. The image LoRA is disabled for all models. The chat provider and image
provider may differ. There is no Images toggle. `generate` requires a `prompt`; optional
`reference_image_ids` select up to five ordered conversation-owned images for
editing or composition. Refer to them in the prompt as `<image1>`, `<image2>`,
etc. in array order. Omitting references creates a new image. Invalid references fail
before dispatch and cannot fall back to generation. The model is instructed to
create or edit images only when the user explicitly asks; an attachment or a
request for analysis alone does not authorize image creation.

`generate` automatically supplies a bounded preview of each generated or edited
image to vision-capable chat models on their next step, after all replies in the
tool-call batch. The model can inspect that result without a separate
`view_image` call. `view_image` accepts an exact conversation-owned `image_id`
for an image absent from the current visual context, for example after
compaction. Its description and model guidance forbid calling it for images
already inline in the current model input, including uploads, generated previews
and earlier successful views. A redundant call receives an acknowledgement
without duplicate pixels. An image visible only in the user's UI may still need
viewing if its pixels are absent from the model input. Viewing is optional and
does not create or edit an image.
Vision copies preserve aspect ratio and transparency, correct orientation,
and fit within 1,048,576 pixels; originals
remain available for editing, viewing and saving. Viewed images consume model
context tokens and encoded request bytes, and can trigger normal automatic
compaction. There is no conversation-wide view or generation count limit.
Conversation image IDs remain available for later viewing and reference use.
Generated previews and successful views are restored from their tool records
and conversation-local references or saved model checkpoints. Preview preparation
failure preserves the completed image and reports that visual inspection is
unavailable; it does not repeat generation.

Desktop receives the verified original and image-tool completion before the
native client prepares the chat model's visual preview. Image-only regeneration
does not prepare a model preview. When the worker announces the generated image,
Desktop shows “Receiving image…” with an indeterminate bar: image transfer,
authenticated completion and local storage still have to finish before display.
The native `finishing` progress value remains 99 for protocol compatibility; it
is not an estimate of how much end-to-end work or time remains.

Native code enables `generate` when the installed image service passes its
verified capability preflight, independently of chat vision support. It withholds
and rejects `view_image` for chat models without vision, including after a model
switch, and rejects their new image uploads. Other file types retain their own
model capability checks. Generation and viewing work independently of Web, MCP
connections and Agent mode. Generation starts through the LLM tool loop or an
explicit per-image Regenerate action. Regenerate runs only the stored image request
in a new image-only turn, preserving the chat prompt, original image, and later
messages. The UI renders verified results with their image provider and offers
Save image. In Desktop, right-click an image in the
chat or full-image viewer to copy the image to the system clipboard or save it.
Click a generated or edited image to open the full-image viewer. Uploaded
and previous generated/edited images can be edited; each edit keeps its source
and creates a new result. Saved legacy `edit_image` results remain readable.
The installed AstreaAI image adapter is required for generation and viewing,
even when the chat model uses another provider. When the service is unavailable,
the model is instructed to say image generation is currently unavailable and
suggest trying again later, without claiming a model capability limitation or
recommending a model switch. See the
[AstreaAI connection guide](direct-verda.md) and the
[image-generation contract](../../axiom-inference/docs/image-generation.md).

Image tools forward authenticated progress percentages through the native
client, including queued, generating and finishing states. Queued image and
video requests display an estimated wait time while `<= 2:30` (150s), switch to
a heavy-load notice when `> 2:30`, or fall back to a generic waiting label when
no valid estimate is available, instead of exposing raw queue position numbers.
Once the controller enables the account, image calls keep a position for up to
ten minutes before starting inference. The execution reservation and fresh worker verification
apply when the request reaches the front. The client uses one request ID,
and Stop releases its waiting position. Accounts outside the rollout and older
controllers use the worker's short admission wait. A lost or unverified exchange
ends the call without a replay. After dispatch, the worker reports
completed sampling steps about once per second. Sampling maps
to 1–95%. The image manifest sets 99% while the remaining completion work runs.
Counters can stay unchanged during conditioning or decoding. The UI shows percentages
while work is pending; its percentage and progress bar disappear after successful
result verification and settlement. This requires the
matching streaming image cords and backend relay paths. Save image suggests
a new random UUID `.png` filename on each click, including repeated saves.

### Saving images to local files

Astrea keeps conversation images in its encrypted local storage. The model uses
`save_image` only when the user asks for a local copy or a processing step needs
an image file. The tool accepts an exact `image_id` from the current conversation
and a destination `path`. It writes the original image in its existing format
and returns the resolved path for tools like Python. The resulting file is
outside Astrea's encrypted storage.

Use an absolute filename or a path relative to the Agent working directory. The
parent directory must already exist, and the destination must be a new filename.
The tool is available with **Ask for permission** and **Full access**, including
for images from restored conversations when the image generation service is
unavailable. **Ask for permission** prompts for the destination. Destinations
outside the working directory require one-time approval in either mode. Configured
file-write rules still apply.

### Viewing image files on disk

Vision-capable chat models can inspect local PNG, JPEG, WebP and GIF image files
inside the Agent working directory with `read_image` without manually uploading
them to the composer. `read_image` is independent of the AstreaAI image
generation service: it is exposed whenever the selected chat model supports
vision and the active permission profile allows workspace reads (`observe`,
**Ask for permission**/`confirm`, or **Full access**/`full_access`). It is
withheld and rejected for chat models without vision and when Agent mode is off.

`read_image` enforces the same canonical workspace boundary, symlink checks and
configured `file_read` policy rules as `read_file`. Files are bounded to 20 MiB
and 16 megapixels (8192×8192 maximum dimensions), sniffed by magic bytes rather
than filename extension, orientation-corrected, stripped of metadata, and
encoded into a cached bounded vision WebP copy (up to 1 megapixel and 512 KiB)
supplied as visual input after the tool responses. Its text result returns
structured metadata (`path`, `mime_type`, `width`, `height`, `size_bytes`,
`sha256`). `read_file` remains strictly for UTF-8 text files and points binary
image reads toward `read_image`.

## Limits

| Key | Accepted values | Default |
|---|---|---|
| `max_agent_steps` | Optional 1–256 | Disabled |
| `max_context_bytes` | 4 KiB–64 MiB | 16 MiB |
| `max_context_tokens` | 1 Ki–4 Mi tokens | 4 Mi tokens |
| `max_tool_output_bytes` | 1 KiB–64 MiB | 128 KiB |
| `max_turn_secs` | Optional 1–86,400 | Disabled |
| `request_timeout_secs` | 1–3,600 | 120 seconds |

Provider-specific exchanges also enforce their own bounded deadlines; this
setting is not a promise that every protocol uses one identical timeout.
Provider request timeouts do not expire human approval/question cards. Those
waits end on an answer, cancellation/disconnect, or an enabled whole-turn limit.

Automatic compaction is based on 85% of the selected model's advertised context
capacity, capped by local token limits. NEAR also compacts history when the
prepared encrypted request would exceed its 10 MiB operating budget. Image
counts alone do not trigger compaction. The independent `max_context_bytes` guard bounds conversation
text, reasoning and tool arguments; encoded image/file data has separate
per-message limits. Exceeding a memory or provider transport limit returns an
error while preserving the conversation. Base64 byte length is not a text-token
count. Ten uploads is a per-message limit; later messages can add ten more.
History, views, generation and retained asset catalogs have no image-count cap.
Uploads, automatic generated previews, `read_image` observations, MCP image
observations and successful `view_image` observations
use the selected model's visual allowance for new context before the provider
reports usage. Existing context
uses the provider count, including after reload when the report still covers the
same completed context and model; model changes invalidate that baseline. Without
a matching report, the next turn estimates using current model metadata. Chat
models without vision do not receive preview pixels. Unsupported reasoning levels
fail locally.
`minimal`, `low`, `medium`, `high`, and `xhigh` are the application enum; a model
may expose only a subset. See [CLI](cli.md) for remembered model/thinking settings.

Web search uses the authenticated Astrea account endpoint. An unsupported
`web_search_provider` value fails startup instead of silently choosing a
different search destination. Search queries are not inference E2EE; see
[privacy](privacy.md).

## Environment

| Variable | Meaning |
|---|---|
| `AXIOM_API_KEY` | Standalone automation bearer override; keep out of TOML and argv |
| `AXIOM_BASE_URL` | Relay origin, default `https://api.ai.astrea.systems` |
| `AXIOM_AUTH_URL` | Hosted account origin, default `https://auth.ai.astrea.systems` |
| `AXIOM_MODEL` | Discovered model ID override |
| `AXIOM_POOL_CLIENT_CONFIG_FILE` | Installed public pool pins and offerings; never a provider credential |
| `AXIOM_LOCAL_RELAY_CA_FILE` | Explicit CA for an HTTPS loopback API; cannot change provider trust |
| `AXIOM_DIRECT_CLIENT_CONFIG_FILE` | Explicit installed AstreaAI worker pins, verifier and capability flags; installers otherwise use their bundled configuration. See [AstreaAI connection](direct-verda.md) |
| `AXIOM_IMAGE_OVERFLOW_CONFIG_FILE` | Standalone CLI path to the optional gateway trust configuration. Desktop ignores it while the [pilot is paused](direct-verda.md#desktop-chutes-overflow-preview). |
| `AXIOM_DESKTOP_LOCAL_PROFILE=1` | Unpackaged loopback profile with separate Electron/native storage |
| `AXIOM_DESKTOP_LOCAL_CREDENTIALS=1` | Explicit unpackaged local-profile opt-in to the debug native credential file; both API and auth origins must be loopback |
| `AXIOMCLI_LOCAL_DEV_CREDENTIALS=1` | Debug Unix builds only: owner-only, origin-scoped credentials under the isolated native data directory; rejected for remote origins, release builds and API-key overrides |
| `AXIOM_WEB_SEARCH_PROVIDER` | `axiom` (default and only supported value) |
| `AXIOM_PERMISSION_PROFILE` | Trusted startup tool profile |
| `AXIOMCLI_CREDENTIAL_STORE` | Optional `keyring`; other values are rejected. The separate explicit debug flag above is the only local-file mode |
| `AXIOMCLI_THEME` | `dark` (default), `light`, or `terminal` |
| `AXIOMCLI_COLOR` | `truecolor`, `256`, `16`, or `none` |
| `NO_COLOR` | Disable color when present |
| `AXIOMCLI_ASCII=1` | Use ASCII decorations |
| `AXIOMCLI_REDUCED_MOTION=1` | Disable terminal animation |

Each offering in the trusted `AXIOM_POOL_CLIENT_CONFIG_FILE` may include a
`maximum_charge_microusd` per-request ceiling. It defaults to zero, preserving
free-only inference. `100000` permits a signed quote of at most US$0.10. The
renderer and project configuration cannot raise this native limit. A larger
quote is cancelled before message ciphertext is sent. The controller signs a
versioned price snapshot; native code verifies the exact final charge against
the authenticated usage receipt. An optional `pricing` snapshot populates the
displayed input/output rates. Rates are integer microUSD per million tokens;
reasoning tokens are included in output and cached tokens are included in input.
These financial settings do not relax worker attestation.

Desktop service-origin pairing and development overrides are described in
[development](development.md#setup). Child tool processes receive
a sanitized environment, not the application's credentials; per-command additions
are limited by native policy.

With the default `auto` setting, new sessions prefer **DeepSeek 1214 Flash Uncensored**
on NEAR, followed by **DeepSeek 1017 Flash Uncensored** on NEAR and DeepSeek V4.1
Flash on Tinfoil. The client considers only available, compatible catalog entries.
Other Tinfoil offerings come next, followed by NEAR and then other registered providers.
Configure an explicit model ID to select a particular offering. Saved selections
take precedence over the automatic order. See [provider discovery](provider-catalogs.md)
for the one-time change to existing 1017 defaults.
