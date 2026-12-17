# Provider discovery and uploads

NEAR and Tinfoil offerings come from the backend's refreshed provider catalogs.
No model list, model-to-worker mapping or alias table is compiled into production.
The native registry still explicitly implements the accepted NEAR v3 and Tinfoil
EHBP security protocols. Discovery cannot authorize unverified keys, arbitrary
origins or a new encryption protocol.

The backend refreshes provider metadata every five minutes by default and stops
using a failed source after 30 minutes. Successful refreshes replace all entries,
including withdrawals. NEAR offerings must be ready (or an operator-approved
preview) and verifiable; the backend routes them through NEAR's attested cloud
gateway (`near-tdx-nvidia-gateway-v1`), and the native client still accepts the
direct-worker contract from backends that advertise it. Aliases cannot redirect
saved conversations. Tinfoil uses its public
API chat catalog and fixed attested router. Prices, limits, reasoning controls and
capabilities refresh together. The [native catalog parser](../crates/axiom-secure-client/src/catalog.rs)
validates the offered contract before use.

Desktop refreshes on startup, every 45 seconds while visible and on window
focus. TUI refreshes when opening its model picker. Native turn planning reuses
a catalog fetched within the last minute for the current client. Dispatch uses
the model resolved for that turn and the backend validates current admission.
A typed worker change refreshes discovery and attestation before retrying.
The native cache allows up to 30 minutes after transient transport errors; auth,
invalid metadata and withdrawals do not authorize fallback. A loaded conversation whose selection
is withdrawn stays unavailable until the user chooses another model. New-session
native preferences resolve against current offerings; Desktop requires an explicit
choice when its remembered model is unavailable. The default configuration uses
`auto` to prefer NEAR's attested, abliterated DeepSeek V4.1 Flash
(`deepseek-ai/DeepSeek-V4.1-Flash-1017-abliterated`) from the validated catalog,
then Tinfoil's DeepSeek V4.1 Flash (`deepseek-v4-1-flash`), then other Tinfoil
offerings, then NEAR. Desktop and TUI show
the same provider preference order. Explicit configuration and remembered model
choices take precedence. This is a default-selection preference, not an
availability list; models are never substituted based on aliases or similar names.

When a provider's backend catalog has been failing past that limit, the backend
keeps listing the provider's last-known models as temporarily unavailable for up
to a day. The native client requests them with `include_unavailable=true`, validates
them like any other entry and keeps them apart from the selectable catalog: they
are never a default, a saved preference or an inference target. Astrea CLI returns
them as `unavailableModels` from `_axiom/models/list`. When another provider
still serves the same model, the picker keeps offering that model through it.
A model with no available provider is shown below the selectable models, greyed
out and labelled "Temporarily unavailable". This also applies when all remote
offerings are down. An outage snapshot replaces the selectable remote list,
and the picker stays readable without changing the saved preference.
Locally configured offerings remain separate. Models return to normal on
the first refresh after the provider recovers. A backend that restarted during
the outage has no last-known models to list, and the TUI picker and browser chat
still list selectable models only.

An account that still needs to accept the current policies receives a catalog
authorization error directing it to the hosted account page. Locally installed
AstreaAI offerings must not hide this error by appearing as the entire catalog.
After the user reviews and accepts the policies, returning focus to Desktop
refreshes discovery. Catalog errors never display backend-supplied text or URLs.

Image and file icons replace capability words in Desktop. The model picker and
composer name the model only; they do not show who serves it. The privacy proof
still names the provider that verified a conversation. `ProviderBrandIcon` keeps
the provider symbols (Tinfoil's official symbol, AstreaAI's blue Astrea symbol
from `astrea.systems` without the wordmark, Astrea's colored symbol) for hosts
that need them; the picker and composer do not use it. Qwen3.8 Uncensored
uses the Qwen family icon; Qwen names with an attached version number resolve
to the same family artwork in the model picker and composer.
The native image tools derive their adapter policy from the actual selected
chat model for each turn: a model carrying the catalog's `uncensored` tag (for
example the abliterated DeepSeek V4.1 Flash or Qwen3.8 Uncensored) requests the
bundled uncensored image LoRA at strength **0.9**, while other models use the
base image model. The native secure client reads the tag from its accepted catalog
(refreshing it when absent or stale); a model missing from the catalog uses the
base model. Locally pinned AstreaAI and staging offerings carry the tag themselves;
the pinned AstreaAI Qwen3.8 offering is tagged Fast and Uncensored.
Both generation and editing follow this rule, including after switching models. Tool arguments
cannot override the policy, adapter path or multiplier. The flag and adapter
metadata are bound to the encrypted image request and authenticated response.
Image-only regeneration retains the original native model identity, so switching
the chat model does not change which model's tag decides the saved image's
adapter; that model's current tag applies, and a withdrawn model uses the base model. Historical
images without that provenance use the current model.
Brand artwork is presentation metadata, not a model availability
list. A previously unseen model uses the generic model icon when no brand matches.

## Model tags and picker filters

Catalog entries may carry `tags` that the backend curates, such
as Cheap, Intelligent or Uncensored, plus an automatic New tag for recently
discovered models. Each tag has an `id`, a `label`, a `tone` from a closed color
set and a sort `position`. The [native catalog parser](../crates/axiom-secure-client/src/catalog.rs)
drops malformed or duplicate tags individually, keeps at most 16 sorted by
position then ID, and never quarantines a model because of its tags. The picker
shows every tag in the same neutral style and ignores `tone`. Older backends
that omit the field show no tag filters.
The `uncensored` tag also selects the uncensored image adapter (see above), so
the backend's tag assignments decide that content policy. Tags never affect
routing, pricing, attestation, contract selection or availability.

The picker lists each model once, however many providers serve it. Offerings are
the same model when their upstream names match after the platform's tag-sharing
normalization (last path segment, lower case, other characters replaced by `-`).
The default model comes first, then the fallback default, then models by name.

A new thread chooses its provider once, when it starts. Among the available
providers of the chosen model that accept the draft's attachments, it prefers
the one accepting more kinds of uploads (images, files), then the lowest average
of input and output price per million tokens, then the lowest provider ID so
ties always resolve the same way. Unpriced offerings rank after priced ones.
An existing thread keeps its provider when prices or capabilities change; picking
its current model again does not move it. Choosing a different model in a thread
switches to that model's preferred provider. Each request still names one exact
offering and keeps that provider's attestation and E2EE checks. The rule lives in
[`modelGroups.ts`](../packages/chat-ui/src/modelGroups.ts) and is shared with the
browser chat.

Uncensored is the first tag filter; the remaining tags follow catalog position
and label. Tag filters combine with AND; the image and file toggles sit beside
them and appear only when some, but not all, models accept that input. Search
matches model names, upstream names and tag labels, never providers. Filters
that would leave no models are disabled, and filters reset each time the picker
opens. Rows initially show up to three tags and the price of the provider the
row would use. Select the `+N` button to reveal additional tags in place while
keeping the picker open. The upstream model name appears in the row tooltip.
The picker measures the window and every ancestor that clips or scrolls, then limits its size
and slides from its anchor above the model control so it is never cut off in
Desktop or a browser host; when very little height is left, the whole picker
scrolls. Opening the picker focuses its search field while preserving the host's
scroll position. The browser chat consumes a vendored `@axiom/chat-ui` package
and shows these changes once it is re-vendored.

## Direct uploads and compatibility

Images and original documents go through the registered provider's E2EE path.
NEAR and Tinfoil prepare bounded lossy WebP vision copies without changing stored
assets or image-generation references (see [image preparation](configuration.md#image-generation-and-editing)).
NEAR encrypts the complete JSON image-content array. Tinfoil encrypts inline image
and file parts inside EHBP; its attested services handle document processing.
The native client does no local document extraction, OCR or format conversion. General
NEAR documents, remote URLs, audio/video and realtime WebSockets are unsupported.
See [Desktop limits](desktop.md#images-and-files), [proxy input](proxy.md) and
[ACP attachments version 2](acp-compatibility.md).

Stored file attachments preserve the original bytes. Desktop and its sidecar
negotiate direct file support together. Compaction preserves attachments as
provider inputs instead of interpolating base64 into text.
