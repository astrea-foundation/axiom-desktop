# Release acceptance

## Platform release acceptance

Before enabling the first OS-only patch, verify upgrade from 0.2.4 through a
shared distribution, then the intended patch on each supported architecture.
Verify unchanged feeds and Setup on other platforms, compare public hashes,
and test convergence at the next shared release. Measure queue time, compile,
packaging and publication separately. Retain Windows 1252 and UTF-8 profile
upgrade tests in addition to the hosted Unicode path check.

## Bridge acceptance

Before publishing the [Bridge and Astrea updates](updates.md#bridge-upgrades),
record signed Axiom → Bridge → Astrea upgrades on each supported platform.
Include a standard-user macOS install, Windows namespaced legacy uninstaller,
managed and portable AppImages, both login startup orders and the two live
release channels. Keep the measured `worker.axiom.stream:8443` endpoint in
the Direct bundle until ASTAI-8 supplies and verifies its replacement.

The 0.1.21 installed-image proof explicitly selected AstreaAI/Qwen and did not
establish the normal fresh-profile default or NEAR catalog availability. During
production catalog discovery failures, NEAR offerings can disappear and the
runtime's existing preference order selects Tinfoil DeepSeek. Future signed
qualification must require the exact abliterated NEAR offering and Uncensored
tag, verify the actual Desktop/CLI default without a model environment override,
then exercise the Direct image service through a vision-capable chat provider. Until this live gate passes, do not
claim restored NEAR availability from the 0.1.21 image receipts.

Encrypted storage pins `rusqlite =0.42.0` with `libsqlite3-sys 0.40.0` and
`sqlcipher-src =420.0.0+sqlcipher-4.20.0-sqlite-3.54.1-libtomcrypt-1.18.2`.
This supplies SQLCipher 4.20.0 on SQLite 3.54.1 with vendored static OpenSSL 4.0.3
from registry `openssl-src =400.0.2+4.0.3`. The verified `openssl-sys 0.9.118`
package has a manifest-only patch selecting that source; its bindings and build
scripts are unchanged. The upstream vendoring range still selects unsupported
OpenSSL 3.6.3, and no published source crate contains current OpenSSL 3.5.9 LTS.
See the [exact patch and source provenance](../vendor/openssl-sys-0.9.118/AXIOM-PROVENANCE.md).
OpenSSL 4.0 is [supported through May 14, 2027](https://openssl-library.org/source/);
review bundled C security updates independently of Rust advisory results.
The earlier `libsqlite3-sys 0.39.1` normal SQLite bundle was patched, but its
SQLCipher bundle still used vulnerable SQLite 3.53.4; see
[RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459.html).
The native opener rejects linked SQLite versions below 3.54.1 before opening
any database/WAL path. A regression test checks the actual linked SQLite,
SQLCipher and `cipher_provider_version` (`OpenSSL 4.0.3 29 Sep 2026`).
No advisory exception or weaker WAL validation is used for this dependency fix.

The [rusqlite 0.42.0 release](https://github.com/rusqlite/rusqlite/releases/tag/v0.42.0)
and `libsqlite3-sys` crate originate at upstream commit
`812d63147ebea21c9c3de4db9e556f2e4e9f8161`; the SQLCipher source package originates
at [commit 617c0cc9673cadddd1beefda6db47aa732d5a7ab](https://github.com/LucaCappelletti94/sqlcipher-src/tree/617c0cc9673cadddd1beefda6db47aa732d5a7ab).
`Cargo.lock` records the verified registry archive SHA-256 values:

| Crate | Archive SHA-256 |
| --- | --- |
| rusqlite 0.42.0 | `a4edff0039f148731aee2fd80f76dbfeb12d204ab3d1c544838d34e02151049b` |
| libsqlite3-sys 0.40.0 | `b06e69070b7e12262b0cd90832f0a7396f142a2b330181255562decf9f0c6215` |
| sqlcipher-src 420.0.0 | `fd6b5280ed2593d07b2816ec531821c15c306903bcca224716f1fbcc2bbfedfe` |
| openssl-src 400.0.2+4.0.3 | `d2093956673b8dbda85c87fa4fb78e70698ce6c5978a2837d1613f661d3bef76` |

The original `openssl-sys 0.9.118` archive SHA-256 is
`19c413d6ec9ebaf5e1c829d355cb3e9f783778d700f135be0921d52fce3c60ae`;
the workspace resolves the documented local manifest patch instead of the
unmodified registry package.

The packaged `sqlcipher.c` amalgamation SHA-256 is
`8cd2347d18886fee4651153fabeeeffb7cec008700987dab1c00261febc4220f`,
matching its upstream `sqlcipher/SHA256SUMS`. The official
[SQLCipher changelog](https://github.com/sqlcipher/sqlcipher/blob/v4.20.0/CHANGELOG.md)
identifies the SQLite 3.54.1 baseline.

The MCP SDK moves to rmcp 3.9.0, covering RUSTSEC-2026-0457, RUSTSEC-2026-0461
and RUSTSEC-2026-0462. The dependency audit remains required without new advisory
exceptions. Existing conversation storage and MCP behavior must pass native
regression tests with these versions.
The workspace minimum Rust version is 1.89 for the patched database crate;
the pinned CI and release toolchain remains Rust 1.97.1.

The launch dependency audit updates Tokio to 1.53.3, the rustls verifier to
0.103.16, both webpki root lists to 1.0.10, libz-sys to 1.1.31 and
pulldown-cmark to 0.13.6. These retain the existing security audit gate.

The workspace locks `url` to 2.5.9 to pick up the patched origin handling.
[RUSTSEC-2026-0592](https://rustsec.org/advisories/RUSTSEC-2026-0592.html)

The workspace locks the 5.x line of `curve25519-dalek` to 5.1.0 for
[RUSTSEC-2026-0620](https://rustsec.org/advisories/RUSTSEC-2026-0620.html).
The legacy 4.1.3 dependency remains in Ed25519, X25519 and HPKE. Its affected
AVX-512 backend requires a nightly compiler. Astrea's stable CI and release
toolchains use the upstream workaround, and the audit bans the affected 5.x
range. Remove the advisory exception when the legacy dependencies migrate.

The 0.1.24 release audit updates `libz-sys` to 1.1.33, the patched range for
[RUSTSEC-2026-0544](https://github.com/RustSec/advisory-db/blob/main/crates/libz-sys/RUSTSEC-2026-0544.md)
in the bundled Git dependency. The vulnerability remains enforced by the audit.
Chrono 0.4.45 also has an
[informational unmaintained advisory](https://github.com/RustSec/advisory-db/blob/main/crates/chrono/RUSTSEC-2026-0543.md),
following its maintainer's [maintenance announcement](https://github.com/chronotope/chrono/issues/1768).
The current DCAP verifier, MCP/OAuth dependencies, SQL storage and ACP schemas
still require Chrono alongside Astrea's timestamps. A scoped exception records
only that maintenance advisory; timestamp parsing, expiry, fresh attestation and
authenticated completion checks remain required. Remove it when direct and
transitive users migrate to maintained datetime implementations. This exception
does not apply to any vulnerability advisory.

Native pool ES256 proof-key generation/signing uses P-256 0.14 and
crypto-bigint 0.7.10, beyond the fix for
[RUSTSEC-2026-0387](https://rustsec.org/advisories/RUSTSEC-2026-0387.html).
Pool HPKE explicitly enables only X25519. The remaining crypto-bigint 0.5.5
dependency is confined to public signature/certificate verification: NEAR's
P-384 attestation verifier, Tinfoil's P-256 Fulcio/Sigstore verifiers and P-384
SEV verifier. The pinned Tinfoil revision is
`91e8aef8fbc34129b68de8667ece5bd9ef7b7110`; its signing keys occur only in
tests, and its EHBP revision `93cc1fa1ad61e19f9a34fb23cb5b5d5635d3edb0`
selects `X25519HkdfSha256` explicitly. Public signature operands contain no
private scalar whose timing could leak. A scoped audit exception covers only
that residual version. Remove it when these verifiers update their curve
dependencies; any new private-key use requires a fresh review and a patched
implementation. This exception changes no evidence or response verification.

Qualify the exact promoted source revision and signed installer bytes. Record
OS, architecture, browser, source revision, artifact SHA-256, signing identity,
result and limitations in the release's maintainer acceptance record. Unit tests
and browser fixtures do not establish signed native OS acceptance.

macOS native-session regressions cover a single password read per restore,
continuous CLI/Desktop rotation locking, denied reads without repeated attempts,
and in-place writes in an isolated Keychain fixture. Signed macOS acceptance must
still verify that **Always Allow** survives quit/relaunch and shared CLI/Desktop
use. Ad hoc development binaries do not establish approval persistence for the
certificate-signed installer.

Browser payment quote fixtures derive issuance and expiry from one timestamp so
the exact 60-second validity contract remains deterministic at clock boundaries.
The expiry assertion still advances past that interval and requires the display
to stop showing the quote.

## AstreaAI rollout gates

The [generation-9 / permanent-policy-14 qualification](../../axiom-inference/docs/qa/direct-verda-reference-images-2026-11-03.json)
establishes fresh CPU/GPU/workload/key/TLS verification, authenticated text and
vision, five-reference image generation/editing and the 1536-square default in
the operator's macOS development connection. Its fresh QA account and separate
profile do not establish a hosted customer rollout.

The [generation-12 / permanent-policy-18 qualification](../../axiom-inference/docs/qa/direct-verda-capacity-recovery-2026-11-04.json)
adds four independent completed clients, an independent 14-request burst with
eight authenticated completions and six authenticated capacity refusals, active
disconnect isolation, five-reference 1536-square image regression, and a real
VM power-off recovered by the always-on LAN watchdog. A fresh boot with new
worker keys passed full verification and encrypted completion. These results
qualify the private operator path rather than production account enrollment.

The [generation-13 / permanent-policy-19 account qualification](../../axiom-inference/docs/qa/direct-astreaai-account-staging-2026-11-04.json)
adds service-owned issuer keys, real staging account grants and ledger charges,
idempotent receipt settlement, account-scoped usage and an insufficient-credit
refusal before input dispatch. Independently verified chat, vision, tools and
five-reference 1536-square images completed, including two concurrent requests
and a fresh verified boot after watchdog recovery. A named hosted staging
profile also loaded its own Keychain credential after the short read deadline
was removed. That record predates the browser startup repair and production
promotion; it does not itself establish either result.

The [production qualification](../../axiom-inference/docs/qa/direct-astreaai-production-2026-11-05.json)
records generation 13 / permanent policy 20, the production account service and
the independently verified generation-3 browser gateway. Public worker,
controller, issuer and immutable price pins are distributed to clients; the
issuer private key stays on the account-service host. Account-owned grants bind
the session, client proof key, approved worker and request. Native chat now keeps
the same request identity through reservation, encrypted execution and receipt
reconciliation.

Two independent production accounts completed encrypted requests concurrently.
Foreign status and receipt access failed, another account received no usage
records, duplicate settlement added no debit, and an account without credit was
refused before input dispatch. Twelve metadata-only reservations were admitted;
the next returned HTTP 429 with Retry-After. All twelve were cancelled without
dispatch or balance changes. The final API startup guard was deployed after a
fenced zero-request drain and checks worker context/output caps before enrollment.

The production browser completed five-reference 1536-square generation, optional
image viewing, saving and regeneration with the original prompt, dimensions and
reference order. Authenticated image usage included normalized input pixels,
2,359,296 output pixels and the immutable $0.008 request price. Only newly created
synthetic accounts and profiles were used; existing user chats were not read.

The enabled watchdog on `salt@10.0.0.191` now verifies the production origin and
policy 20. Its rental API credential remains outside the GPU VM. Earlier actual
power-off recovery produced a new verified boot and authenticated completion.
The production backend also has a persistent container restart policy. The
single shared GPU was drained out of staging before production enrollment.

Desktop 0.1.17 at `7c41a12b31d42aefe4f21896864a166f0d087b3a` passed exact-source
Rust, UI and all four native CI jobs. Its release gate completed three production
Observe investigations with the frozen verifier and one tool call each. The
recorded times were 34,147, 11,319 and 8,705 ms. The 0.1.16 candidate was never
published; 0.1.17 fixes its workspace-relative verifier path. Assembly-only Mac
recovery preserves the same qualified native source and receipts; see the
[release procedure](releasing.md#completing-unpublished-packaging-from-retained-inputs).
Signed Desktop and CLI 0.1.17 are now published in the public update feed with
all eight installer records verified. Both Mac PKGs passed Developer ID signing,
Apple notarization, stapling and installer assessment. Installed Desktop launch
passed on Intel and Apple Silicon; the retained signed Windows packages passed
x64/ARM64 installation acceptance. The actual signed Mac package completed an
encrypted production Observe request with one `read_file` call in 10,867 ms,
using its bundled verifier and automatically discovered public configuration.
Its isolated test fixture remained unchanged. The publisher verified every
installer on both mirrors before activating the website and channel.

Desktop and CLI 0.1.18 restore additive NEAR AI, Tinfoil and AstreaAI discovery.
The public signed manifest identifies source
`5d520d672b2303f15fbd14ee0862c28ad5af9154`; exact-source Rust, UI and all four
native checks passed. The normal release passed its live evaluation, retained
native-build receipts, Windows ARM64 installer acceptance and Mac signing and
notarization. Installed Mac launch passed on Intel and Apple Silicon. The Mac
signing job alone was retried after a notarization-ticket network failure;
successful native and Windows inputs were retained.

All eight public installer entries and lengths were checked. The actual
downloaded Mac package passed its SHA-256, Developer ID installer signature,
stapled notarization ticket, bundled CLI and verifier signatures, and automatic
installed configuration discovery. Its bundled client found all twelve models
and completed encrypted synthetic replies with NEAR, Tinfoil and AstreaAI in
11,543, 4,645 and 7,422 ms respectively. No external operator configuration or
existing user profile was used. Browser gateway generation six separately passed
fresh independent attestation and authenticated replies from all three providers.
The provider completion-notification fix is included in the gateway's shared
client pin; the immutable 0.1.18 Desktop tag remains unchanged.

The full retained-input Mac reproduction also verified the original native
receipts and reproduced Electron's nested Python-framework plist rewrite. The
final assembly adds complete frozen runtimes after the universal merge, preserving
their exact original inventories and signatures before app signing. Application
and native source remain at the same qualified revision.

Retain these limits and remaining interactive requirements:

- Four short executions share 65,536 reserved tokens, with at most eight waiters
  for 30 seconds and one image execution. Long 32K requests can reduce concurrency
  to two. The bounded account tests do not establish sustained customer throughput.
- A single GPU cannot serve during a full VM recovery. Warm redundant capacity
  and actual failover qualification remain necessary for continuous availability.
- Signed native sign-in, account switching, all image/reference interactions,
  data-preserving upgrades and failure recovery on every supported OS remain
  subject to the interactive acceptance matrix below. CI, packaging and a
  successful CLI completion cover their stated scope only.
- Keep cancellation, recipient/request binding, stream ordering/completion,
  fresh evidence and receipt checks strict during account changes and replacement.
  Permanent workload policy does not waive fresh hardware or response checks.

See [the Direct connection guide](direct-verda.md) and [release procedure](releasing.md).

## Confidential pool qualification

The `axiom-pool` provider admits only installed `tinfoil-gpu-v3` offerings with
an installed verifier. Before enabling production custom pool inference or
claiming exact application/model execution, verify the exact application/model
release and Rust boot-key endorsement against accepted runtime measurements;
implement and qualify native/controller verification and instance routing;
exercise actual two-account concurrent traffic, replacement, cancellation,
stream truncation/reordering and authenticated completion on the admitted GPU.
The local native test-account flow has been exercised; the hosted local auth
frontend and production account flow still need an interactive qualification pass.
Hardware diagnostics and deterministic encrypted fixtures do not satisfy these
requirements. See [the pool guide](inference-pool.md).

## Automated checks

Subscription/credit controls use `billing@7`; new server enrollment and automatic
charges default off. Local fixtures cover ledger allocations, reset boundaries,
native account changes, explicit consent, payment recovery and admin job retries.
Before release, qualify actual sandbox Checkout, saved-card/off-session/SCA,
monthly renewal/refund/webhook flows and the installed client. No live deployment
or signed-installer qualification is implied by these source checks. See
[billing behavior](billing.md).

Run the [development checks](development.md#checks), including Rust formatting,
strict Clippy, functional tests, dependency policy, generated ACP contract checks,
TypeScript checks and Desktop unit/browser tests. Validate installer changes
through the explicit [unsigned candidate workflow](releasing.md#development-previews)
before production tags; retain its source SHA and candidate receipt. Use the
[release procedure](releasing.md#ci-baseline) to reuse successful CI for the exact
candidate instead of repeating unrelated jobs. The live release gate uses the
registered provider's attested E2EE protocol; it does not replace interactive QA.

The Desktop unit suite builds the production Electron main and preload entries.
Imports must resolve to bundled chunks, Electron or Node built-ins. Packaging
checks the finished `app.asar` for source maps and duplicate dependency code
and requires dependency notices. For native installer qualification, launch
the installed app, reach its first window and confirm the sidecar connects.
Check English and Japanese, plus fallback to English with an unsupported
system language and no saved language preference.

## Encrypted local storage qualification

The [encrypted local store](local-storage.md) uses SQLCipher and encrypted
external assets at schema 7. Synthetic native fixtures cover plaintext stores
with committed WAL data, exact message/checkpoint identity, interrupted format
replacement, authenticated assets, ownership/cleanup, missing or incorrect keys,
portable backups and interrupted restore activation. Desktop fixtures cover
account-scoped browser import, acknowledgement before deletion and recovered
preparations that require review. These checks never open real customer stores
or real credential entries.
The sign-in draft regression delays both native reads and adoption writes;
model-picker readiness alone does not establish acknowledged draft hydration.
Migration-progress fixtures cover real legacy database/media conversion with
ordered phases and exact phase counters, no migration indicator for fresh/current
stores, revision fencing against late updates, and a dedicated Desktop screen
during browser completion or signed-in restoration. Chromium holds migration
open, checks indeterminate database work and counted media work, failure/retry,
draft restoration without sending, keyboard focus and a small dark window.
Native activation runs outside the ACP executor; signed installer/OS-keystore
qualification must still verify visible progress during the actual upgrade.

Keep the SQLite security baseline in the SQLCipher-enabled build at 3.54.1 or
newer. The regular `libsqlite3-sys` bundled version alone does not establish
this: its SQLCipher source can select a different SQLite baseline. Retain the
runtime version regression and dependency audit without an exception for
RUSTSEC-2026-0459.
Hickory DNS is not part of the product. `dcap-qvl 0.5.2` has a manifest-only patch
that stops it turning Hickory on for every HTTP client, which made Windows show a
firewall warning at sign-in. `deny.toml` bans `hickory-resolver`; see the
[exact patch and removal condition](../vendor/dcap-qvl-0.5.2/AXIOM-PROVENANCE.md).
The source package's permissive SQLite/LibTomCrypt licenses have a narrow
`sqlcipher-src =420.0.0` allowance; the global license policy is unchanged.

Before release, qualify native Windows and Linux builds with their actual
credential stores, plus signed macOS Keychain approval persistence. Verify a
data-preserving upgrade with existing attachments, generated originals/previews,
drafts and pending/failed queue entries; locked or missing credentials must
preserve the encrypted files. Check normal close/quit and account changes while
draft writes are pending, failure recovery without plaintext fallback, portable
restore into an empty profile and key-only recovery without changing chats.
Keep another older native process open during migration to verify the maintenance
fence. Test interrupted activation and OS restart with the complete database and
asset directory. Local synthetic tests do not establish OS-keystore UX,
power-loss durability or signed installer acceptance on another OS.

## Interactive qualification

Check the 1:1 default and supported ratios on the installed AstreaAI image
service. Confirm that tagged and untagged chats both use the base image model
with the image LoRA disabled. Confirm that **Settings → Chats** has no
Chutes switch and that a staging profile with a saved pilot configuration
still uses direct image admission after restart. Check that older Chutes
images retain the hardware and key disclosure. Native checks cover
reference order, five-reference to text-only transitions, duplicate and foreign
IDs, bounded conditioning copies, output dimensions and optional viewing.
Broader co-resident load, encrypted multi-account qualification and signed
installer acceptance remain release requirements. AstreaAI image
qualification records are in [the Direct connection guide](direct-verda.md).

Check the [negotiated features](acp-compatibility.md#current-feature-versions).
Generation requires a successful preflight and image generation version 3 or
higher. Viewing also requires vision. Regeneration needs version 4. Native regression checks cover generation/edit
dispatch, conversation reference isolation, model switching, unavailable tools
and nonvision upload rejection. Renderer checks cover toggle removal and the
generated-image viewer. Installed app checks, cross-platform release validation
and broader load tests remain release requirements; source-mode qualification
does not replace them.

Generated-image presentation checks cover metadata-only initial timelines,
viewport-triggered reads, explicit retry, stable placeholder geometry, bounded
read concurrency and cache eviction, delayed account/runtime/deletion responses,
and opaque per-window resource handles. Compatibility checks cover binary IPC payloads,
stable Blob URLs through streaming updates, account/runtime resource revocation,
late bootstrap recovery, 1536-pixel viewing while typing, and cancellable inline
decoding that yields to UI tasks. These local transport checks do not change
provider attestation, authenticated completion, original image bytes or size caps.

Chat recovery regressions cover missing attachment payloads, damaged image
metadata, unavailable historical image views, interrupted tool replies,
missing image references, incompatible historical files after a model switch,
and failed automatic summarization before a new prompt. Client completion checks
also delay an older running snapshot across send, edit and image regeneration,
then require a fresh ready snapshot. These checks preserve normal provider
verification and never replay an interrupted image job or local tool action.

Before releasing cross-provider AstreaAI image support, qualify verified
1536-square generation and ordered five-reference editing from tool-capable
Tinfoil and NEAR chats, including generation from models without vision. Check
that only vision-capable chat models can inspect images or upload new images.
Check that image provenance and regeneration retain the originating chat model
while image evidence and settled usage identify AstreaAI.
Hosted browser support also requires a newly measured gateway whose shared
client pin includes the same routing fix; updating the browser alone does not
update the image-provider implementation inside the gateway.
The image worker also needs a newly measured build with the Comfy parameter
restoration fix. Before re-enabling the image LoRA, qualify alternating adapter/base requests in one long-lived
engine, including 1536-square output and five ordered references; a cold-start
image alone does not exercise adapter restoration. The isolated GPU result in
the [local image qualification](../../axiom-inference/docs/qa/cross-provider-images-local-2026-11-05.json)
does not establish production attestation or cross-provider image acceptance.
Exercise both progress-reporting and progress-free native image APIs; completion
must not wait for a progress consumer that the caller never requested.

Image-tool registration must follow the secure provider's loaded local image
configuration, including automatic installed-bundle discovery. Qualify an actual
model-generated `generate` call from the signed installation without
`AXIOM_DIRECT_CLIENT_CONFIG_FILE` set. Include the standalone CLI layout and a
Desktop layout. Catalog discovery and encrypted chat alone do not prove the image
tools are registered. Keep a candidate unpublished if this check fails.
Also initialize the installed ACP runtime without that override and require
its advertised image-generation capability to match the registered tool.
Verify the standalone Mac package after extraction or installation, including
relative Python-framework links, bundled verifier signatures and a fresh worker
proof. Build-directory paths must not survive in installed runtime symlinks.
Exercise the standalone CLI through its installed command symlink as well as
the physical executable; both must discover the same pinned local configuration.

Optional `view_image` inspection has native regression coverage for uploaded,
generated and edited images, generation followed by viewing before the final
answer, tool-batch ordering, persisted restoration, malformed/foreign references,
decode failures, cancellation, model/service gating and successful views after
ten uploads, including retaining more than ten images in a conversation.
Vision-copy checks include transparent images and generated PNGs larger
than the upload byte limit. The October 27 live record predates this viewing
tool; live model selection of the new tool remains a separate qualification.

Synthetic native context checks cover model-specific image allowances after
restore and in the token guard, new views added to the last reported context count,
ten uploads in each of two turns, 110 views across normal token-triggered
compaction, retention beyond 256 images and 64 MiB without expiring older
references, model switches from larger image histories,
retaining encoded media below the token threshold regardless of payload size,
provider report precedence over image estimates including reload, attachment
order and Unicode text across bounded summary stages,
encoded attachment and message bounds including summary overhead, and reasoning
output space before the visible summary. Existing failure/cancellation checks
retain original context until all summary stages succeed. These fixtures do not
establish live-provider or packaged Desktop acceptance of the context-accounting
changes.

Single-request compaction fixtures cover a 1M-token model at its 85% threshold,
fourteen interleaved image messages, historical system notes, and reasoning and
refusal fields on a model without reasoning replay. A fitting history containing
110 images uses one summary request. Fallback fixtures verify splitting a
token-limited interleaved history into two requests, reserving summary output
space, and splitting encoded payloads at the provider request byte ceiling.
Request planning has no aggregate image-count cap. NEAR's shared byte estimator
also triggers automatic compaction before dispatch. Native fixtures cover 100
large historical WebP copies summarized in bounded batches without reducing
their quality, older history compacted before a new upload, adaptive preparation
of ten current uploads, recent unique preview retention with byte/token headroom,
and an image loaded again after its pixels are compacted away. Redundant views
reuse inline uploads or generated previews across persistence and restoration.

Single-copy NEAR fixtures verify negotiation, exact request hash preservation,
one ciphertext copy, bounded metadata/serialization, JSON type and duplicate-key
rejection, authenticated route admission and legacy compatibility. The 32 MiB
exact-provider and 64 MiB outer hard bounds remain; native planning uses 10 MiB
until the deployed provider's larger capacity is established. Before release,
qualify both negotiated and legacy requests against the matching deployed relay,
including a large image history, fresh attestation and authenticated streaming
completion. A browser rollout also requires an updated shared-client pin and a
newly measured gateway build. Offline fixtures do not establish live-provider,
packaged Desktop or gateway deployment acceptance.

Compaction progress checks cover cumulative streamed summary/reasoning estimates,
replacement with provider token counts, pass totals, spinner rendering and cleanup
on completion, failure and cancellation. An unresponsive provider cannot prevent
local cancellation. Store regressions cover repeated observer opens during live
turns and manual compaction, conflicting execution claims, and recovery only after
a subprocess owner dies. Usage-meter checks scramble random request IDs and late
deliveries to verify selection by request timestamps.

Image-progress checks cover authenticated request/sequence binding, rounded
sampling percentages, truncation and forged-update rejection, queue cancellation,
clean transport completion, native propagation and durable tool metadata. Browser
checks cover sampling percentage bars, indeterminate receiving progress (also
with reduced motion), its removal at verified completion, and distinct random
filenames for generated images and repeated Save actions. The matching
worker/backend rollout and actual GPU preview-progress behavior still
require live qualification; local encrypted fixtures do not establish it.

Signed installed-image acceptance gives Desktop and standalone CLI distinct
native sessions, fresh data profiles and temporary User-domain Keychains. Tests
reject duplicate client identities, session IDs, refresh seeds and mismatched
release versions before either product starts. Reopening the same profile never
reseeds its consumed token. Per-product isolation preserves fresh default-model
selection and the profile-scoped credential-vault migration boundary.

| Area | Required evidence |
|---|---|
| Installation | Fresh install and uninstall on Windows x64/ARM64, macOS Intel/Apple Silicon, and each supported Linux package; expected publisher, notarization and architecture |
| Native authentication | System-browser sign-in using each supported method, callback/poll completion, cancellation and expiry, vault storage, restart, refresh/logout and account switching |
| Provider security | Current catalog, fresh local attestation, authenticated encrypted completion, stream cancellation/truncation, proof expiry, and explicit degraded-TEE consent/reset |
| Conversation state | Draft/queue/history retention, attachments, edit/regenerate, compaction, interrupted-turn recovery, restart and account isolation |
| Tools | Approval, denial, cancellation and workspace boundaries on each supported OS; Web consent and search's distinct privacy boundary |
| Account credit | Address provisioning, deposit progress and USD valuation, posted usage, visible Desktop gift-code entry/redemption, masked TUI gift-code entry, trial-capacity retry/paid continuation, six-hour invoice timers, five-active-invoice enforcement, server cancellation and account-switch cleanup; coordinate real settlement/reorg checks with platform maintainers |
| Automatic updates | Signed A-to-B upgrades from idle and busy Desktop/TUI; same-terminal workspace/session restoration, GUI reopen, matching CLI version and preserved drafts/history |
| Update failure paths | Denied OS authorization, cancellation, locked-process waits, interruption/repair, corrupt or wrong-target artifacts, rollback rejection and duplicate updater attempts; staging cleanup, including Windows helpers still in use and abandoned downloads |
| Publication | Matching source tag, signed inventory, complete installer matrix, verified mirrors, feed activation and safe publication retries |
| Branding and notices | Confirm the copyright/publisher line, artwork/font redistribution permissions, third-party notices and packaged icons |

An update must reset runtime-only outdated-TEE consent and preserve account data.
Do not downgrade a database into an incompatible client. Test real OS dialogs,
vaults and signed installers rather than treating mocks as acceptance evidence.

Backend rollback, payment-receiver recovery and secret management are separate
platform operations. Coordinate their acceptance with compatible native releases;
this document does not authorize a production reset or deployment.

## NEAR completion qualification

The NVIDIA signing-key download remains bounded at 1 MiB and requires the same
certificate, signed-policy anchor, ES384 signature, nonce and passing-verdict
checks. Qualify fresh NEAR attestation and authenticated completion against the
compatible platform relay before release, including a reasoning-only response
that ends at the output-token limit. Keep missing receipts, altered ciphertext,
expired evidence and oversized key sets as rejecting cases. A successful
attestation or posted usage charge does not establish authenticated completion.

For `near-tdx-nvidia-gateway-v2`, qualify the matching backend and native client
together. Require successful local verification of all supplied same-key worker
environments and the gateway, visible manifests for each, and an authenticated
encrypted completion. Confirm that a changed same-key environment forces fresh
establishment and that legacy v1 retains its single-worker rule. Keep this release
qualification open until the matching relay is deployed and completion is tested;
read-only attestation checks alone do not close it.

## Headless model canary

The `axiom-secure-client` example `model_canary` sends one short synthetic request
to every discovered chat model. It requires an explicit inference automation
credential in `AXIOM_API_KEY`; it never opens the OS credential store, refreshes a
Desktop sign-in, or opens conversation storage. Real provider usage is charged.

Run `cargo run -p axiom-secure-client --example model_canary` with the credential
already configured. `AXIOM_RELAY_URL` defaults to `https://api.ai.astrea.systems`.
`AXIOM_CANARY_LIST_ONLY=1` lists the catalog without inference;
`AXIOM_CANARY_MODEL` or `AXIOM_CANARY_PROVIDER` selects a subset. Installed
AstreaAI configuration must retain its original public trust pins and frozen
verifier; the explicit development config override is also supported.

The canary verifies fresh provider evidence under the signed production trust
policy, requests up to 512 output tokens without tools, and requires the word
`OK`, exactly one verified-response event and a successful authenticated stream
return. NEAR's provider finish event remains provisional until its later signed
receipt and transport completion. A failed or ambiguous request is recorded and
is not automatically replayed. Results are JSON lines containing public model,
protocol, timing, usage and synthetic response fields, never credentials.

For an isolated matching development relay, compile with `--features test-fixture`
and explicitly set `AXIOM_CANARY_LOCAL_RELAY=1` with an HTTP `127.0.0.1` relay URL
and its separate test account key. Only the account relay uses the loopback
exception; real provider attestation, E2EE and response verification still apply.

Keep the AstreaAI release gate open until the installed production trust bundle
completes account-authorized preparation and an authenticated synthetic reply.
Worker attestation alone does not close this gate while account metadata or
reservation requests are rejected.

Qualify ordinary chat reservations against the existing 36 MiB account API limit
as well as the expanded protocol ceiling. Chat, vision and image requests must
reserve a bounded budget for their actual escaped input and signed envelope;
a larger protocol maximum must not inflate every small reservation. Include
escaped text and real signed/encrypted envelope checks, and reject inputs whose
envelope budget exceeds the protocol ceiling before account preparation.

## Dependency maintenance

The 0.1.15 candidate updates Rustls to 0.23.46, resolving
[RUSTSEC-2026-0346](https://rustsec.org/advisories/RUSTSEC-2026-0346.html),
[RUSTSEC-2026-0347](https://rustsec.org/advisories/RUSTSEC-2026-0347.html),
[RUSTSEC-2026-0348](https://rustsec.org/advisories/RUSTSEC-2026-0348.html) and
[RUSTSEC-2026-0349](https://rustsec.org/advisories/RUSTSEC-2026-0349.html).

The Linux Secret Service credential-store chain still requires zbus 5 and its
standalone zvariant, zbus_names and zvariant_derive crates. Upstream merged those
crates into zbus 6 and issued informational maintenance notices
[RUSTSEC-2026-0370](https://rustsec.org/advisories/RUSTSEC-2026-0370.html),
[RUSTSEC-2026-0371](https://rustsec.org/advisories/RUSTSEC-2026-0371.html) and
[RUSTSEC-2026-0372](https://rustsec.org/advisories/RUSTSEC-2026-0372.html).
The specific exceptions in [deny.toml](../deny.toml) cover those notices while
the published keyring backend requires zbus 5; they do not suppress vulnerability
advisories. Migrate when the credential-store backend supports zbus 6, verify
existing Linux credentials remain readable, and remove all three exceptions.

`eventsource-stream` 0.2.3 has [RUSTSEC-2026-0733](https://rustsec.org/advisories/RUSTSEC-2026-0733)
(a panic when slicing a leading UTF-8 BOM in SSE streams) with no patched
upstream release yet. In this workspace it is pulled in exclusively by
`async-openai` 0.41.3 inside the pinned `tinfoil` 0.2.0 crate (`91e8aef8fbc34129b68de8667ece5bd9ef7b7110`).
Axiom never constructs `tinfoil::Client` or any `async-openai` stream; it only
calls `tinfoil::SecureClient::verify()` for enclave attestation and handles
encrypted inference streaming through `tinfoil-ehbp` and Axiom's own SSE parser.
The scoped exception in [deny.toml](../deny.toml) covers only that unreachable
transitive dependency; remove it once `tinfoil` drops `async-openai` or
`eventsource-stream` ships a patched release.

## Recording results

Keep unresolved requirements visible in the candidate's acceptance record. Record
fresh outcomes rather than carrying forward old test counts or failure claims.
Use synthetic accounts for screenshots and never attach credentials, gift codes,
private keys or real conversation data. Publish a concise qualification summary
with the release; retain raw operational captures privately.

## Windows setup and Store acceptance

Factory reset requires Windows VM qualification before release: start with
synthetic chats in multiple accounts, persisted Desktop/CLI settings, a native
refresh token and an MCP credential. Confirm from signed-out/disconnected
Settings, verify cleanup starts after Desktop exits, inspect both application
folders and Credential Manager, and sign in again to an empty profile. Also
exercise a locked/denied vault, another active CLI, and a file deletion failure;
incomplete resets must reopen with a visible error. Native/controller and browser
tests cover isolated files, mock credentials, exclusion, confirmation and retry;
these do not replace Windows vault and installer qualification.

Interface size requires Windows VM qualification before release: on a fresh
profile confirm the window first appears at 110% with no size jump, that
`Ctrl` with `+`, `-` and `0` change it and Settings → Appearance follows, that
the choice survives a restart, and that the frameless window controls and drag
region still work at 80%, 125% and 150%. Unit, browser and a hidden macOS Electron
window check cover the stored choice, shortcuts and layout; they do not replace
a Windows window.

The Windows portability job builds this revision's Desktop app and opens a
native Electron window with an isolated profile. It records zoom and window
size at startup, sends the Ctrl shortcuts to the native window, checks
Appearance and maximize/restore at 80%, 125% and 150%, and relaunches at the
saved size.

The 0.1.12 offline package and website Setup were published after signed Windows
installation qualification. The live older-to-current first-launch check then
found a separate native updater failure: the canonical job path is rejected
against an ordinary Windows cache path. A local preview then exposed a second
failure: Desktop waited for bridge pipe closure while the detached helper waited
for Desktop to exit. Once Desktop closed, PowerShell's missing-parent lookup
incorrectly reported failure. These corrections must pass locally in the Windows
VM before a subsequent actual release. Do not replace the published 0.1.12
artifacts or bump versions merely to test the corrections. Local MSVC previews
passed 14 native update tests and the full standard-user first-launch handoff
from a private older-version fixture to the real signed 0.1.12 feed, including
installation, restart and unchanged user-data digest. Windows Desktop update
tests, typecheck and compilation passed as well. This is development evidence;
the corrected code has not shipped in a signed public installer. Store submission
remains blocked on that actual release's signed qualification and Partner
Center/reviewer access; the existing website Setup provides manual upgrades.

For the 0.1.12 Windows distribution candidate, record the promoted revision and final signed
bytes before release. Cross-compilation, controller/browser tests and hidden
native-control initialization checks are development evidence, not Windows Store
certification. Outstanding signed-package acceptance includes:

The 0.1.10 build failed before publication because an installer-only NSIS
variable was declared in the separately compiled uninstaller. The corrected
include guards that declaration. Both modes were checked with electron-builder's
NSIS 3.0.4.1 and warnings treated as errors; 0.1.10 remains an unpublished build.

The 0.1.11 VM qualification found that the setup process held its PowerShell
helper open for writing, preventing Windows PowerShell from reading it. Setup
1.0.1 closes that handle while retaining automatic path cleanup. The native
self-check now executes the bundled helper on both Windows architectures without
networking or installation. The final setup inventory also accepts an unset or
empty publisher setting consistently with the setup build. 0.1.11 remains
unpublished; qualification continues with 0.1.12. VM testing also caught NSIS
interpreting the forward slash in the fresh setup destination as an option
delimiter; setup now constructs that path with native Windows separators. The
helper probe runs before UI initialization to keep its synchronous subprocess
independent of the GUI lifecycle.

An additional VM upgrade check found that canonical `\\?\` destinations kept
the app files but prevented NSIS from creating shortcuts. The shared Windows
installer boundary now removes that namespace and passes `/D` as the unquoted
last argument, preserving Unicode and spaces. The Desktop installer also
normalizes paths from older clients before registering the app and creating
shortcuts. Signed native checks include that legacy update argument format.

Terminal updates require a manual check on Windows 11 before release.
`cargo test -p axiom-launcher` runs the real launcher with stand-ins for the CLI
and the update helper on every platform. `verify-windows-install.ps1` replaces an
open launcher with the real installers and runs the commands in Windows PowerShell
under the default execution policy. Neither covers a signed download or another
code page. Use a signed older version A and a signed newer version B. Run the
steps once with A = 0.2.2, whose launchers are PowerShell scripts, and once with a
version A that has the native launcher:

1. Create two standard users, one with an ASCII name such as `Ana` and one with a
   non-ASCII name such as `José 日本`. Install A for each user. In Windows
   PowerShell, record `$PSVersionTable.PSVersion` and
   `[Text.Encoding]::Default.CodePage`. Repeat the steps below with code page 1252
   and with 65001 (Settings → Time & language → Language & region → Administrative
   language settings → Use Unicode UTF-8 for worldwide language support, then
   restart).
2. Open Command Prompt in a project folder whose name has a space and a non-ASCII
   character, for example `C:\Work\Prüf 日本`. Run `astreaai`, send a message, then
   enter `/update`. Expect B to install in the same console and the same
   conversation and folder to reopen. `astreaai --version` must report B.
3. Reinstall A and repeat step 2 from Windows PowerShell with `astrea`, and once
   more with `astreaai update` in place of `/update`.
4. Repeat step 2 with the project opened through its extended path:
   `astreaai tui --cwd "\\?\C:\Work\Prüf 日本"`.
5. With A installed, run `astrea.exe` from the installed `bin` folder instead of
   the launcher and enter `/update`. Expect an error in the app, which must stay
   open and usable.
6. With A installed, run this in a second Windows PowerShell window, then enter
   `/update` in the first:
   `while ($true) { Remove-Item "$env:LOCALAPPDATA\axiom\updates\*\pending-*\update-helper.exe" -ErrorAction SilentlyContinue }`.
   Expect either an error that returns to the prompt or **Nothing was changed**
   followed by A reopening after Enter. In both cases `astreaai --version` must
   still report A, the earlier conversation must open, and `/update` must succeed
   after the second window is closed.

Record the Windows build, architecture, both code pages, both versions and the
result of each step. Repeat on x64 and ARM64.

On each profile, keep the original Desktop and Start menu shortcuts in place
during the upgrade. Check that both still point to the registered Desktop
executable. A code page 1252 profile containing Japanese characters reproduced
an empty shortcut target in WScript.Shell. The ownership check reads the link
through Windows Shell and still rejects a different executable or directory.

VM qualification also exercises a previously persisted canonical installation
path, rather than only passing one to a new installer. Setup normalizes that
registry path before using Windows PowerShell's path provider. Desktop normalizes
the installation location and checks the quoted uninstall command and scope.
Exercise an interactive upgrade at the existing Axiom directory and cancel a
staged extraction. Verify the old app, links and registration survive. Repeat
with the patched uninstaller locked. With both scopes present, exercise each
in-app update and verify the other scope remains unchanged. Signed native checks
also cover Setup inspection and a default-destination upgrade.

- Fresh standard-user silent offline install at the default destination on x64
  and ARM64; shortcuts, Add/Remove Programs, no installer-triggered app launch,
  native CLI/proxy pairing, timestamped publisher and clean uninstall.
- First-launch latest/no-update/offline/error/retry/continue paths, saved-state
  handoff and one restart, including interrupted launches and no restart loop.
- Website setup on both CPUs: signed feed, digest/size/publisher rejection,
  cancelled downloads, equal/newer installed versions, lock waits, existing
  destination/scope preservation, denied UAC and installer repair.
- Defender scan, full EXE qualification and private Partner Center listing,
  funded reviewer credentials, privacy review and certification. The Store
  receives the full offline EXE; the website setup EXE is never submitted there.

The release workflow emits `windows-store-submission` with immutable full-package
references and remaining fields. Private maintainer records live in the platform
repository. Store approval covers its initial installation channel; direct website
downloads and subsequent updates can still receive Windows reputation prompts.


## Crypto funding release qualification

NOWPayments and the Zcash discount have local native, SDK, Desktop and browser
coverage. Before release, qualify the matching backend's merchant configuration
and sandbox payments, then verify Balance/network/memo/status/account switching,
the deposit dialog's keyboard picker, focus restoration, countdown expiry,
automatic renewal with the updated amount/address, safe renewal retries,
cancel-and-restart flow, the saved sent-transfer hint, continued tracking beyond
the quote deadline and small-window layout
on Windows and macOS previews. Keep Desktop and its bundled [billing sidecar](acp-compatibility.md#current-feature-versions)
together. Installer publishing remains separate release work.

Before releasing the schema-6 conversation store, qualify execution ownership on
Windows as well as macOS: keep one client running while another opens the store,
reject concurrent prompt/manual compaction, kill the owner, and recover from the
already-open observer. Run the canonical-history and export-omission regressions
against migrated account data. No release build or version change is required
for these development checks.

Windows command containment requires native VM qualification before release.
Run `cargo test -p axiomcli --lib windows_command_jobs_own_descendants` on the
Windows development checkout and verify leader exit, timeout, cancellation and
dropped-future cleanup while descendants hold output pipes. Confirm the nested
command jobs coexist with the existing process-wide exit-cleanup job. Portable
output-reader and POSIX process-tree tests do not qualify Windows behavior.
If a Windows VM is unavailable, use the manual `ci.yml` portability workflow on
a published non-production feature branch containing the exact reviewed change:
`gh workflow run ci.yml --ref <feature-branch> -f target=windows-x64 -f extended=false`.
Record the run's `headSha` and successful Windows portability job against the
reviewed source revision. This workflow runs checks; release workflows and tags
are not part of command-containment qualification.

The managed development Rust verifier replacement passed 49 signed synthetic
Python/Rust equivalence cases, hostile-input/clock/canonical-binding checks,
strict Clippy, the Python operator adapter/reference suite and an independently
locked standalone build. Its unsigned Darwin ARM64 native sidecar passed clean
environment self-test/rejection, native architecture, inventory and executable
digest checks. Packaging fixtures cover native Windows ARM64 and the retained
x64 fallback. Other platform binaries, measured worker/gateway images and live
hardware/provider acceptance remain release qualification work; no installer,
production deployment or signed trust-policy change was performed by this batch.

The A31 trust-review follow-up adds seven signed timing cases to the 49-case
corpus. NVIDIA claims and certificates are checked at post-I/O time; reusable
evidence expires no later than the earliest certificate in either token chain.
The unchanged Python reference remains the timing-equivalence oracle, with the
stricter certificate-lifetime cap recorded explicitly. VMPL, signer, TCB and
missing alias-complete negatives carry valid synthetic VCEK signatures; signature
corruption and padding remain separate rejection cases. All named valid corpus
cases are required to stay positive.

## Remote MCP release acceptance

Before publishing remote MCP support, qualify the native credential store and
browser OAuth callback on macOS, Windows and Linux with real public and
registered-client OAuth services. Verify refresh, cancellation, account switches,
locked credential stores, sign-out and factory reset. Confirm the Remote
connection form, MCP selection under Agent, destination-aware approvals/activity and
privacy proof disclosures in each supported platform/theme. Local HTTP fixture
and browser harness results do not establish live-service or Windows qualification.


The 2048² development image profile needs fresh attested GPU qualification before
release: new and reference-based 2K generation, five full-resolution references,
peak memory and latency with the chat model resident, adapter switching if re-enabled, and
Desktop/browser save and restoration of PNGs above 10 MiB. Offline checks do not
establish the larger profile fits the production GPU. Coordinate the worker,
account grant/storage migration, gateway and client updates.

## Generation recovery qualification

The development recovery batch adds server-authorized successors for typed relay
transport failures, a two-recovery per-turn client budget, preserved partial
output, one verified output-limit continuation, and shared Desktop/web Retry and
Continue controls. Gateway reattachment uses the original execution and a
bounded enclave-memory replay buffer, with prefix/order/transcript/EOF checks.
Unit checks cover cancellation during backoff, replay-prefix substitution,
completed-tool preservation, concurrent credits, original credit denomination,
CSRF, expiry and retry limits. Backend migration and matching shared artifacts
must ship together; source validation does not qualify a measured deployment.

Still required before a release: live staging interruption/reconnect checks with
the measured gateway and each supported provider, billing reconciliation through
a real provider failure, and Windows VM qualification. The local UTM CLI returned
macOS automation permission error -1743 during this batch, so no Windows run was
performed. Ambiguous direct/pool exchanges and invalid response authentication
remain ineligible for automatic fresh inference; do not enable replay to work
around a provider's missing recovery evidence.

## Bridge migration checks

Run `bash scripts/install-release.test.sh` for equivalent prefixes and removal
failure recovery. A failed removal must retain the manifest for retry.
The Windows ownership suite uses PowerShell for file replacement and rollback.
It cannot qualify Windows shell integration or elevation on another OS.

On clean x64 and ARM64 Windows VMs run `verify-windows-install.ps1` with
`-HistoricalInstaller` pointing to the shipped signed 0.1.38 installer,
first per user and then with `-AllUsers` from a fresh snapshot. Repeat for
both Bridge and Astrea. Confirm the independent AxiomCLI process survives,
a foreign Axiom shortcut is preserved, cancellation leaves registration
intact, and silent and interactive UAC elevation check the machine destinations.
Also test the real patched Bridge to Astrea path, including a locked-file
abort, profile preservation and a clean retry. Keep these native checks open
until verified with signed artifacts.

## NEAR 1214 and 1017 release checks

Use a clean account profile to check 1214 first, then upgrade a profile with
1017 saved as the default and in an existing chat. Check that only new chats
move to 1214. Reply in the existing chat, start a new chat and check 1214
again. Select 1017 on New thread and check that it survives restart and
catalog refresh. Verify both exact labels, the Intelligent tag on 1214 only, independent
AMD worker and Intel gateway evidence, tool and image responses and terminal
receipts. Check withdrawal with a 1017-only catalog and an older client.
Test changed peer sets, expired collateral and a mismatched CPU profile.
Include both packaged native targets and the measured web gateway before
release. Local source tests do not qualify a signed installer.
