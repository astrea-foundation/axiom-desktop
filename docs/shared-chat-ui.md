# Shared chat presentation and behavior

`packages/chat-ui` owns the actual Desktop composer, welcome/chat views,
sidebar and context/account menus, transcript/reasoning/tool cards, queue,
attachment cards, privacy proof, Web consent, rename/delete dialogs, usage and
settings presentation. Desktop consumes these components through preserved
renderer re-exports. Hosted applications consume the same committed artifact.
A free generation limit has one actionable notice above the chat input or
in media Composer. The transcript retains the reason after dismissal. A queued
message retains its delivery warning without repeating the same limit. Closing a
notice clears that rejection, so a denied retry shows its own notice. For the
image and video totals, **See plans** opens Billing and **Top up** opens Billing
with **Add credit** first. A concurrency limit still suggests waiting.
The feedback form asks for the problem and warns against including private data.
It leaves out internal routing details.

Image tool cards show a reason when the host identifies a gateway or verification
failure. Older generic gateway failures retain a neutral completion message.
Failed local command cards show the exit code or a recorded timeout. Expanding
a card reveals the bounded diagnostic and captured standard error and output.
Saved background task rows recover their failure reason from the recorded state.
The transcript opens the **Thinking** panel during live reasoning and collapses
it when the reply moves on to text or a tool call, or the turn ends. Hosts can
supply `ClientTimelineItem.reasoningDurationMs` for the collapsed
**Thought for N seconds** label. Desktop measures the span of streamed reasoning
chunks and retains it across transcript reloads.

`packages/chat-core` owns structural runtime views, host capabilities/ports,
attachment validation and original-file reading, the existing durable message
queue, thread ordering/loading, reasoning reconciliation, payload interfaces and the canonical chat prompt assets.
Astrea CLI embeds the shared base and Web-off rules with its native capability
profile. Browser hosts consume the same packaged Markdown and add current model,
provider, thinking, fixed conversation start time and web-only tool context.
Prompts are built by the owning client before attested E2EE; the backend does
not construct or inject model messages.
ACP remains a native adapter: no Node transport or Electron implementation is
included in either package. `ChatHostProvider` injects native attachment reads,
usage, interaction resolution and window chrome; the browser supplies its own
ports. Agent/MCP presentation is enabled only when a host supplies that control.
Per-conversation MCP selection lives inside the Agent dialog and remains usable
with Agent mode off; the composer has no separate Tools control. Connection
management stays in Settings.
The Agent dialog uses one three-level choice: Off, Ask for permission, or Full
access. Access, folder and MCP changes save on an intentional close, including
Escape and the backdrop; save failures retain the draft for retry or explicit
discard. Unchanged closes do not write, and context replacement does not save
the previous dialog's draft.

`WelcomeView` replaces the greeting and composer with `ChatPreparationScreen`
while native account preparation is active. The host supplies observed phases;
the screen never simulates stages. Its `LoadProgressBar` shows the observed
step position (“Step N of 4”) and never advances on a timer. The native
decryption stage is distinct from key retrieval. `LoadProgressBar` is the shared
accessible bar: determinate only for a supplied observed value, otherwise
indeterminate. Storage failures keep recovery in that same
surface, and the host retains drafts and focus outside it until ready.

Above the greeting, `WelcomeView` shows a time-of-day line without the
account's name. Three starters (Create an image, Animate a photo, Edit a photo)
put their prompt (for example “Create an image of ”) at the start of the draft.
The composer and sent user messages show a draft or message that starts with a
starter prompt, in any supported language, as an attachment-style pill followed
by the rest of the text (`starterActions.ts`). The pill is only a view: the host
stores and sends the plain text, so the model receives the prompt as written.
The pill's × or Backspace at the start of the field removes the prompt, and a
pill alone cannot be sent without text or an attachment. If the selected model does
not accept images, a starter switches to the first one that does, because the
image and video tools are only offered to those models; with none available the
starters are disabled. Animate and Edit open the file picker in the same tap.
On wide screens the starters sit under the composer and the encryption note
rests on the bottom edge of the view. At most 760px wide, the
home becomes a phone layout: the greeting, starters and, when the host passes
`recentThreads` and `onOpenThread`, the latest threads scroll above a composer
docked at the bottom (`onShowAllThreads` adds a See all action). The composer's
lock icon and the encryption footer are hidden there because the host header
carries the privacy cue. `ChatComposer.controlRef` lets a host focus the field
with the caret at the end of the draft.

`VaultScreen` supplies callback-driven first-use password confirmation, recovery
code download/copy and saved-code acknowledgment, password unlock, recovery with
a new password/code, and destructive reset confirmation. Native local storage
has no new password requirement. Encryption and reset authorization belong to
the browser vault adapter and Platform backend, never these forms.

Web hosts can put a temporary-chat notice and action below the composer with
`composerFooter` in either chat view. The action and setup heading both use
`vault.setupTitle` (**Set up history**) before and after the first message.
The optional `setupFor` prop on `VaultScreen` tells the recovery step whether
the current chat will sync. Closing the overlay cancels pending setup. Setup offers a
single **I saved my code** confirmation after copy, download or reveal.
A download alone cannot confirm a backup. Recovery and key rotation keep
their separate acknowledgment. Unlock places destructive reset under
**Can’t access your chats?**. Hosts can supply `onContinueTemporary` to offer
**Continue with temporary chat** on the password unlock step. The action
receives no credentials. The form keeps its recovery and unlock options
available after a failed connection. For an existing vault, the composer
offers **Unlock history** and the active conversation stays temporary.

Setup explains that the vault password protects the key for saved web chats independently of
account sign-in, shows a live checklist for the twelve-character minimum and matching passwords and identifies
the password/recovery-code steps. Show-password controls, password-manager field
sections, matching feedback and Caps Lock hints help users avoid typos. Failed
attempts preserve transient input for correction; successful steps, cancellation
and navigation clear secrets. Inputs and navigation cannot change during a pending
attempt. Code copying/downloads show feedback, with selectable code as a clipboard
fallback. Recovery explains replacement of the password/code while keeping chats.
Reset shows a five-second reading countdown entirely in the client before enabling
its confirmed delete action. It does not request a server challenge or require
another sign-in. Hosts supply `onSignIn` only for an actually expired account session.
Password changes and recovery use the existing active account session.
The card scrolls from the top when it exceeds the available viewport height.

The package ships TypeScript/TSX for React/Vite. Import its `styles.css` with
Tailwind 4 and include both packages in the consumer's source scan. Theme,
keyboard/focus, Markdown/code/math, provider logos and privacy states retain
Desktop behavior. The provider proof dialog distinguishes gateway evidence from
upstream verification when a gateway adapter supplies that scope.

The light theme uses the Daylight palette: warm paper surfaces, ink text and
Astrea coral for primary actions; tertiary text stays at least 4.5:1 on paper and
white. Sent messages are ink bubbles in light mode, and their Markdown, code and
syntax colours switch to dark-surface values inside the bubble. Dark mode keeps
its existing palette.

`SettingsRow` is the shared Settings row: a title, optional help and its control,
side by side or, with `stacked`, the control below in plain block flow so tall
controls size the row in every engine. `ThemePicker` is the Light, Dark and System
radio group, drawn as small previews of the chat; arrow keys, Home and End move
the choice. Desktop and browser Settings both use them for Theme.

Only the new chat screen offers the hat and glasses to the right of the privacy
indicator. It starts a temporary chat and leaves the regular draft where it was.
Saved conversations have no switch. While a temporary chat is active, the
icon gains the **Temporary** label. The header control and sidebar row icon open the
lifetime explanation with **Keep chatting** and **Clear chat**. Switching threads
keeps the chat alive. Web keeps it in this tab until reload, close or vault
teardown. Desktop uses a RAM-only journal and assets until the native runtime
ends, the account changes or the chat is cleared. Agent and MCP connections are
unavailable in temporary Desktop chats. User exports and external Web searches
still have their usual effects.

Hosts create temporary threads before accepting input. The shared queue uses
the thread ID's UUIDv8 namespace to exclude their messages and attachments from
payload writes, queue snapshots and dispatch commits. Saved threads use UUIDv4.
The lifetime applies to chat history. Inference still uses the usual verified
transport and account usage accounting.

Sidebar hosts may supply `aboveAccount` content immediately above the account
menu. Its rendering, media and dismissal lifecycle belong to the host; the
shared sidebar provides only the optional layout slot.

Desktop's Electron main build must bundle both `@axiom/axiom-acp-client` and
its transitive `@axiom/chat-core` imports into JavaScript. These packages export
TypeScript source for bundlers; packaged Node cannot load their `.ts` exports
from `node_modules`. The Desktop unit suite builds the production main entry
and checks that shared attachment validation is included without runtime
workspace-package or TypeScript imports.

The settings screen and category navigation are shared too. Hosts supply the
available categories and account/storage actions. Web hides Agent, MCP, Proxy,
native updates and local API-key controls. Unsupported uploads are disabled with
model-specific hover text. Composer relocation animates on immediate
thread creation and respects reduced motion.
The composer disables model selection during preparation and streaming, dismisses
an open model picker when either starts, and restores selection when the turn
ends. Hosts must keep `isStreaming` true through tool calls and cancellation
cleanup and reject model changes against an active run in their settings handler.

The composer lays out its controls by its own width (a `composer` container
query), not the viewport. At 40rem and wider the input sits above the model,
Thinking, attach, Web and Agent controls, followed by the TEE badge, context
usage and Send/Stop. Below
40rem, Send/Stop moves beside the input and the controls stay on a single row:
the model name truncates, and the TEE badge shows only its shield, which still
opens the privacy proof with its Refresh action. Below 30rem Thinking and Web are
icon-only, and below 19rem the model chip shows only the provider mark. Hidden
labels remain accessible names.

Touchscreens (`pointer: coarse`) get phone behavior without changing Desktop:
fields use 16px text so iOS does not zoom on focus; Return in the composer adds a
line (Cmd/Ctrl+Return still sends); menus, sidebar rows, message actions and
composer controls grow to finger-sized targets; and a long draft scrolls inside
the field. The model picker does not focus its search there, so the keyboard
does not cover the list. On phones (`pointer: coarse` and at most 640px wide or
500px tall) the model picker and the thread/folder actions menu open as bottom
sheets on the document body; their scrims close on click so the dismissing tap
cannot reach the row beneath, and the actions sheet ignores the scroll and
resize events iOS fires as its toolbars move. Screens at most 640px wide show
settings as a category list; choosing one shows that panel, titled with its
name, and Back or Escape returns to the list (`AccountScreen.onBack`). Short
touch screens hide the welcome mark and greeting while a draft is open, and
always in landscape.

Stop goes through the shared queue's `stop(threadId)` action. It publishes intent
before contacting the runtime, pauses older queued messages, and keeps that
thread's `isStopRequested` state until cancellation is delivered and both the run
and its prompt settle. Hosts pass this state as `ChatView.isStopping`, which
immediately replaces the Stop button and active generation/tool-drafting labels
with accessible “Stopping…” feedback. The composer remains editable and model
selection stays locked through cleanup. Failure restores Stop for an explicit
retry and reports the error; it does not resume queued messages. Cancellation
state survives navigation and resets on account/runtime changes. Send now retains
its queue indication and leaves Stop available to withdraw the selected send.

Hosts may supply `onEnsureSecurity` for automatic, cache-aware report renewal;
`onVerifySecurity` remains the explicit Refresh action. Without that optional
callback, automatic renewal retains the existing verification callback. An
already valid report stays visible during automatic renewal until its true
hard expiry. With `onEnsureSecurity`, automatic renewal continues during running
image/tool turns without cancelling them or forcing a fresh appraisal. Explicit
Refresh, and automatic renewal without that callback, wait for the reply to
finish. Returning to a running chat renews an expired report in that chat's own
scope. An unchanged cached report is reread by its hard expiry; failed refreshes
retain bounded retry backoff. Renewal never extends the previous report's expiry.

Queue hosts may provide `persistQueue` to require an encrypted durable commit
before dispatch. Native hosts retain their existing synchronous admission timing.
Only an active preparation may bind a thread or become ready for dispatch.
Restoring an outbox after an account/connection change converts preparations to
queued drafts; late callbacks cannot advance them, even if the same account and
runtime return. Reviewing such a draft transfers it to the composer and still
requires an explicit Send.

Run the workspace typecheck, Desktop unit tests and affected browser suites.
Pack committed packages with `pnpm --filter @axiom/chat-core pack` and
`pnpm --filter @axiom/chat-ui pack`, recording source revision, SHA256 and lock
integrity in the consuming repository. Both repositories build independently;
there are no neighboring-checkout source imports or submodules. Package artifact
versions do not bump the Desktop product or publish installers.

The vault form also accepts an explicit `change-password` mode and cancellation
callback for a host that has already unlocked and paused its runtime. Key rotation
remains host-owned and must finish atomic encrypted storage commit before returning
to chat. Native local storage does not adopt the web vault.

Hosts should call `clearConversationImages()` when a vault locks, the account
changes or the document closes. The call retires pending reads as well as
cached images. A Chutes media item can set `providerId: "chutes"` to show
attribution separately from reusable prompt text. Vault callbacks signal
recovery with `code: "session_expired"` or `code: "unsynced_data"` on the
thrown error. The controls and localized explanations use those codes.
