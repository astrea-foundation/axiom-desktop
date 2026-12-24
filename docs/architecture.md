# Native architecture

Astrea CLI owns model-message construction, the selected system prompt, tool
execution, provider verification/encryption/decryption, and durable conversations.
Desktop presents and controls that runtime over local ACP. The proxy is a separate
integration for clients that speak OpenAI-compatible HTTP.

## Components

| Component | Contract |
|---|---|
| `apps/axiomcli` | TUI, one-shot `exec`, ACP server, account authentication, tools and storage |
| `apps/desktop` | Electron main supervises the sidecar; sandboxed renderer uses typed preload methods |
| `apps/axiom-proxy` | Standalone authenticated loopback server and library used by `astrea desktop-proxy` |
| `apps/axiom-launcher` | The CLI commands on Windows: runs the CLI, then the update helper and the updated CLI in the same terminal |
| `crates/axiom-inference` | Transport-independent model, request, tool, usage and event types |
| `crates/axiom-secure-client` | Catalog, registered providers, local attestation and authenticated E2EE |
| `crates/axiom-openai-compat` | Pure OpenAI wire translation |
| `crates/axiom-acp-extension` | Authoritative first-party Rust DTOs and schema |
| `packages/axiom-acp-client` | Node-side process framing, negotiation, state reduction and recovery |
| `packages/brand` | Native fonts/artwork and compiled local login callback page |
| `packages/desktop-releases` | Release-manifest validation shared by native packaging/update code |

The TUI and proxy call the secure client directly. Desktop chat uses ACP; its
optional Proxy screen supervises a separate account-bound loopback process.
The [ACP guide](acp-compatibility.md) owns the control contract.

The agent executes consecutive tool calls with identical names and arguments;
there is no duplicate-call guard. Each call passes the normal validation and
authorization path. Cancellation, configured step/deadline limits and the
provider's execution ownership and response authentication still apply.

## Frontend code organization

[ACP registration](../apps/axiomcli/src/acp/server.rs) creates one typed server
context. Handlers in `apps/axiomcli/src/acp/` own sessions, prompts, account and
billing operations, thread history, collections, model preferences, settings and
security/compaction. Account transition barriers, responder errors and spawned
work retain the same connection ownership.

The [TUI entry point](../apps/axiomcli/src/tui.rs) preserves the public interface.
Its `state` module owns event reduction and selection; `runtime` owns terminal
lifecycle, input and asynchronous work; `screens` and `transcript` render those
states. Attestation export and terminal-safe text helpers have separate modules.

Desktop's [App](../apps/desktop/src/renderer/src/App.tsx) composes layout with
`useDesktopState`, `useNativeAccount`, `useModelCatalog`, `useConversationNavigation`
and `useConversations`. These hooks own the IPC subscription, login lifecycle,
model preferences, selection, and durable submission/queue lifecycle respectively.
Account/runtime generations and stable submission IDs remain the guards against
late work affecting a different account or conversation.

With `imageResources@1`, native timeline queries project image dimensions and
identities without sending PNGs to Desktop. Live image updates also carry
metadata. Main mints opaque window/document handles; viewport requests resolve
one account-owned completed tool and check its original hash before preload
creates a local Blob URL. No image bytes cross `contextBridge`. Preload shares
duplicate reads, limits concurrency to two and retains at most 32 MiB of idle
originals, with active viewers pinned. Logout, account/runtime changes,
disconnection and document unload revoke resources; deleted timeline resources
and delayed replies are discarded. Legacy inline image transport still sends
assets separately from streaming state and supports late bootstrap recovery.
Native conversation storage, image hashes, E2EE verification and resolution
limits are unchanged. Browser inline-image compatibility decoding yields in
bounded chunks outside React rendering.

## Account and credential ownership

Native login starts a short-lived browser authorization bound to PKCE and a
one-use device secret. The browser handles passkey, Google, password or wallet
credentials. Polling completes authorization even if the loopback notification
cannot reach the client.

Astrea CLI holds access tokens in memory and rotating refresh tokens in the OS
credential store. Desktop and CLI share installation identity and native login;
token rotation and account transitions are coordinated. ACP and Electron receive
bounded account metadata and opaque login handles, never native access/refresh
tokens. Desktop removes `AXIOM_API_KEY` from its sidecar environment; standalone
CLI/proxy automation may use that explicit environment override.

On macOS, sign-in credentials and independently random local storage keys share
one protected Keychain item per canonical data profile. Startup inspects item
metadata without decrypting it; the first restore unlocks the native memory
snapshot, which chat-key access then reuses. Entries retain their origin,
account and frontend scopes. CLI/Desktop rotation holds its existing per-origin
lock continuously through server rotation and persistence. A profile-wide lock
also serializes combined-item reads and updates. Data and a nonsecret revision
are updated atomically in place, preserving the item's ACL; another native
process's update invalidates the cached snapshot through metadata alone.
All secret values remain in Keychain. The only new files are an empty lock and
migration marker. Legacy items migrate on access and can require one approval
per old item once; old storage-key items remain available for explicit recovery.
Legacy login tokens are removed only after verifying the combined protected
copy so an old client cannot reuse a stale token and revoke its session family.
Sign-out tombstones its login slot and releases the memory snapshot without
deleting chat keys. A missing migrated item fails closed, including after a
restart. See [local storage](local-storage.md) for explicit recovery behavior.

Each login slot still contains the `axc1_` envelope with its rotating refresh
token and independently random 32-byte recovery attempt. Windows/Linux retain
individual credential-store items. Legacy bare tokens upgrade under the same
process-shared lock before a request is dispatched.
Auth HTTP calls cap their own connect/request timeouts independently of the
longer inference timeout. Transport timeouts, 5xx, malformed responses, and
transient credential-store write errors during rotation retain the same durable
`axc1_` attempt without revoking the server session; slow credential-store writes
wait for the store just like reads, and ACP shutdown drains any in-flight
rotation before exiting. A different CLI/Desktop process reloads the attempt
under the shared lock. The API may recover the exact unused replacement for up
to seven days while all session/token bounds are valid and the original access
token was not revoked (reissuing only a fresh short-lived access token if the
original one expired naturally). Retries never extend refresh/session expiration
or create another family branch. A different attempt, late retry or successor
reuse retains family revocation; HTTP 401 on refresh (or on session validation
after a fresh refresh) clears the matching local credential. Successful rotation
replaces the entry with the successor and a fresh attempt.
Install compatible platform migration/API support before shipping this native
client; an old API rejects the new request field and the native client keeps its
entry for a later compatible retry. This envelope is opaque to older native
versions, so do not downgrade a profile with a saved current session.

A denied read remains unavailable and is not retried by account-status polling.

The hosted account ID is an opaque identifier, independent of email, wallet or
installation identity. Login identities and wallet signatures are never provider
E2EE key material. Implementation: [auth.rs](../apps/axiomcli/src/auth.rs),
[account_store.rs](../apps/axiomcli/src/account_store.rs), and
[Desktop sidecar](../apps/desktop/src/main/agent-sidecar.ts).

## Local state

Each signed-in account has separate CLI and Desktop SQLite databases. The
[configuration guide](configuration.md#paths-and-local-state) owns their paths.
Signed-out operations cannot open a fallback conversation database. Account
changes close the old store and invalidate pending operations.

[SessionStore](../apps/axiomcli/src/session.rs) keeps one account-generation-bound
connection behind a stable public API. Its [storage modules](../apps/axiomcli/src/session)
separate records, initialization, connection routing, event/timeline writes,
request accounting, thread queries, collections, preferences, Agent settings,
recovery, projections and value encoding. Helpers receive the existing connection
or transaction; moving a method does not create an extra commit boundary.
Runtime events become materialized records rather than stored event envelopes.
Startup marks unfinished work interrupted and never replays side effects.
Stop rebuilds model context from the committed local timeline before accepting
the next prompt. For models that support reasoning replay, request preparation
preserves reasoning-only assistant entries with a `<response_incomplete>` body
marking the reasoning as unfinished. Empty assistant entries and reasoning-only
entries for models without replay support are omitted from requests. The local
timeline retains the original thinking trace without the generated marker.
Partial answer text, refusals and tool calls remain eligible for replay under the
selected model's capabilities. This applies independently of the next prompt's
Web setting and does not relax provider message validation.
The inspectable [SQL baseline](../apps/axiomcli/src/session/schema.sql) and
[versioning policy](versioning.md) define compatibility.

Conversation content and drafts stay local. Desktop drafts, pending submissions,
Web preferences and queues use account-scoped local state. Deleting a thread
removes its conversation records but does not delete files in its working directory.
Local conversation databases use SQLCipher with independent OS-protected keys.
Managed image/file bytes are encrypted external assets; authoritative records
and checkpoints keep their references. Drafts and the outbox use native encrypted
persistence with acknowledged forward import from legacy browser storage. See
[encrypted local storage](local-storage.md). Authoritative prompts, assistant
messages, tool results and metadata retain their exact runtime content; only
diagnostics and explicit exports apply credential redaction. MCP adapters still
filter exact secrets supplied in their configured environment before establishing
a tool result; generic diagnostic heuristics never rewrite successful results. If automatic
compaction fails before a turn, original context and media remain recoverable.
The turn fails with an explicit retry/choose-larger-context message; it never
substitutes a local excerpt for the source history.

Provider requests project interruption/recovery notes into quoted application
context at their original position, so only the initial message has the system
role. Recovery warnings and unknown side-effect outcomes remain intact; this
context grants no new user authorization. Canonical local history retains its
original roles and reasoning. Empty assistant messages are omitted from requests;
reasoning-only assistants receive an incomplete-response status body only when
the selected model supports reasoning replay. Refusals and complete tool batches
remain available.

Automatic compaction checks estimated/reported tokens, tool/template overhead,
provider transport bytes and message-count limits before ordinary inference and
between tool steps. Direct transport accounting includes nested JSON escaping,
tool schemas and envelope headroom. Pre-turn compaction keeps the new prompt and its attachments
verbatim while summarizing older history. A prompt that cannot fit on its own
fails recoverably; its original remains visible locally, while a model-history
checkpoint keeps it out of subsequent requests and restored context.

If a provider refuses an ordinary request as too long before generation starts,
through the same authenticated rejection described below, the runtime compacts the
kept history and repeats that one inference, at most once per turn. Finished tool
calls are part of the compacted history and never run again. The refused history
is saved first with the model that refused it, so if compaction fails or is
stopped, the next message on that model compacts before it sends anything. The
provider-reported token count is not changed. A prompt that is still refused with
the earlier conversation shortened is rejected like any other oversized prompt,
and the original conversation is kept.

Compaction first checks whether the native conversation and summary output fit
one request, using provider-reported context counts when available. Local token
estimates alone use a conservative UTF-8 text-byte bound to select raw requests
or fragments; native image/file bytes are excluded from that text bound. This
prevents repeated underestimated raw requests even when a provider cannot prove
that its error preceded generation. Historical system
notes are demoted to untrusted context and reasoning/refusal text is preserved
even when the selected model cannot replay its original fields. Fallback grouping
keeps consecutive serialized fragments and native attachments together until a
token or provider request limit is reached. All passes must succeed before the
successor context replaces the original; partial summaries never commit. An
explicit authenticated pre-generation context-size rejection uses the stable
`CONTEXT_LENGTH_EXCEEDED` code and allows at most four progressively smaller
fragment replans of the rejected pass. Completed passes are preserved. Generic
request errors, unauthenticated rejection bodies, transport interruptions and
failures after generation starts do not authorize this recovery. Currently the
Tinfoil EHBP parser exposes this code for an explicit context rejection after
clean authenticated EOF; protocols without such proof retain the failure.

Summary requests use the least thinking the offering supports, whatever the chat
uses for its replies, because hidden thinking and the visible summary share one
output limit. A complete authenticated reply that stopped at that limit is
discarded and requested again. The first retry raises the limit, to at most 32 Ki
tokens and a quarter of the context capacity. If that is not possible or not
enough, the pass is cut into two consecutive halves. A finished summary that is
too long to keep is shortened in one further request. One compaction recovers from
at most four of these results. Other stop reasons are not retried. Final failures
name a fixed category; feedback uses `summary_output_limit` or `summary_too_large`.

Account databases migrate transactionally to schema 7. Each thread has a
versioned authoritative semantic history independent of presentation rows.
Exact provider-neutral model-message checkpoints preserve raw tool argument
strings, grouped tool calls, tool results, reasoning, images, files and context
boundaries. Live attestation state and evidence remain ephemeral; historical
response verification never restores a live lease. Resume uses this source; timeline edits cannot rewrite inference
context. Display remains a projection of the same semantic events. The latest
exact checkpoint for each turn is retained alongside the full semantic source
history, so earlier message revisions preserve exact model structure. A restored
runtime starts from the latest checkpoint and also reads the small earlier records
whose effect outlives it, including custom instructions, model selection and
generated media. Earlier videos are restored as references: opening, editing or
stopping a chat never reads their files, and a frame inspection reads and verifies
only the requested video. Checkpoints reference deduplicated model messages,
avoiding a new copy of every earlier image or file at every checkpoint.
Legacy threads without canonical records use their existing compatible timeline
projection until the next write adopts it atomically. A partial legacy load
refuses migration with an explicit error and retains the original records. Unsupported canonical
versions or corrupt authoritative records fail explicitly instead of silently
rebuilding a different conversation. Content already lost by older versions
cannot be recovered by migration.

Execution ownership combines a persisted owner ID and an OS lock per active
thread. Opening a database preserves live work owned by another client. A new
claim rejects concurrent execution transactionally; process exit releases the
lock, allowing recovery to mark only abandoned turns interrupted. Recovery also
runs before a new claim so an already-open observer can recover a later crash.
These local lock files are retained to preserve inode identity. Delayed native
output carries its originating turn ID and cannot attach to another turn.
Account switching invalidates old handles and releases their local execution
locks. Interrupted tool operations remain unknown and are never replayed.

## Runtime boundaries

TUI and ACP submit typed commands to the shared runtime and translate semantic
events for their own presentation. Tokio tasks use explicit cancellation tokens;
bounded channels and task ownership prevent abandoned work from outliving its
account or parent operation. Domain errors remain typed; diagnostics are redacted.

Each secure provider owns evidence retrieval, local verification, key/endpoint
binding, encryption and response authentication as one operation. It returns an
opaque verified session rather than allowing callers to assemble trust from
arbitrary public-key bytes. Shared crates receive typed configuration; application
composition roots own environment settings and tool permission profiles.

## Inference and operational metadata

The compiled registry supports NEAR v3 and Tinfoil EHBP v1.
Models and capabilities refresh through [provider discovery](provider-catalogs.md).
The catalog cannot expand that registry or substitute an unauthenticated key.
The native client verifies each protocol's complete trust chain and authenticates
completion before persisting a successful verified outcome. See
[security](threat-model.md#provider-contracts).

`axiom-platform` authenticates, routes ciphertext, accounts for usage and serves
public metadata. It must not receive model-message plaintext or build model
messages. Its authenticated search endpoint is the explicit non-inference
exception: it accepts a bounded search query and returns results. Search queries
and fetched URLs are not provider E2EE; the native client owns tool execution
and encrypts tool results in subsequent model requests.

Request accounting is separate from response verification. A completed billing
record cannot turn cancelled or unauthenticated output into a verified reply.
The shared [title helper](../apps/axiomcli/src/session_title.rs) stores a bounded
local fallback when a thread begins. A background attested E2EE request can
replace only its own reserved fallback; manual renaming prevents replacement.
Title work has separate usage accounting and cannot update another account or
thread. Failure preserves the local fallback.

## Account credit and integrations

The native billing client accepts account-bound status and deposit metadata
from the backend. The Astrea Payments path uses persistent **mainnet ZEC** addresses,
exact integer receipt amounts, and optional backend-reported USD valuation.
The client validates the valuation fields and does not perform a currency swap
or hold payment-provider credentials. Testnet data is rejected in this path.
Ready deposit accounts without confirming receipts use the read-only billing
projection. Non-ready accounts and confirming receipts use an optional refresh
bounded to five seconds; transient deposit transport/service failures preserve
the validated ledger and previous deposit state. Malformed
financial/address data, access rejection, cancellation and account transitions
still reject the operation. The ACP client shares overlapping balance reads only
within the same account generation and never caches a settled result.
Gift redemption uses the same interactive account authority. TUI and Desktop
send codes through the native account client, receive a validated credit receipt,
and never store the code as chat/history. Platform issues the card and owns its
atomic ledger credit. The [ACP contract](acp-compatibility.md#accounts-billing-and-public-evidence)
defines the client boundary.
The native and backend billing contracts must be released together. See [billing.rs](../apps/axiomcli/src/billing.rs)
and the [Desktop guide](desktop.md#account-credit-and-usage).

Hosted website code, payment reconciliation and deployment tooling belong to
axiom-platform. Desktop consumes its public release API, and native packaging
hands installer files/manifests to its publisher. Neither checkout imports
source or fixtures from the other to build or test.

### Local attachment storage

Schema v2 upgrades v1 in a transaction by adding `prompt_attachments`, keyed to
the owning user timeline row with cascading deletion. Timeline metadata retains
only filename/type/size summaries; full inputs are fetched on demand or restored
into native model history. Revision replaces payloads in the same transaction as
the prompt; account guards apply to reads. Missing/corrupt payloads fail closed.
Older binaries reject v2 instead of silently losing attachments.
