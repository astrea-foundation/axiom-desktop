# Native update architecture

## Installation ownership

Desktop **Settings → Updates** automatically downloads and verifies newer signed
releases in the background when **Automatic updates** is enabled (the default),
staging the installer and notifying you to restart. Users can dismiss the
restart notification and click **Restart to update** in the header (or **Settings
→ Updates → Restart to update**) when ready, or turn automatic downloads off
and use **Update and restart** manually. TUI `/update` and `astrea update` use
the same native Rust updater. `astrea update --check` only checks. Desktop
presents progress, cancellation, and background-staged readiness; on restart it
waits for running chats and its proxy to finish, commits drafts, starts an
independently verified helper, closes its sidecar, and exits. The helper runs
the owning installer, checks the installed CLI version, and relaunches the
requested frontend.

The TUI closes its terminal UI before downloading. On Unix it replaces itself
with the copied helper and then the updated TUI. On Windows, the installed
[launcher](../apps/axiom-launcher/src/main.rs) keeps the terminal open while the
old binary exits; it runs the helper and resumes the same session/workspace. The
installers move the launcher's own open file aside before replacing it. Before the old binary exits, it checks
that the launcher is present and that the job and helper have an ordinary path,
without the verbatim `\\?\` prefix, that names the same checked files. The
launcher reads the job as UTF-8 and checks it before starting the helper. If
that check fails, nothing has been replaced and the launcher reopens the
installed version. Update failures are recorded locally and shown on the next
check while the failed target is newer than the installed version. Restart
resets all runtime-only attestation consent.

Installation identity comes from `axiom-install.json`. Desktop and its bundled
CLI always update the complete Desktop package. Standalone CLI and proxy update
as a pair. Update jobs must resolve inside their installation's private cache;
both the job and cache directory are canonicalized before checking containment.
Helper selection, readiness, artifact verification and installation all use
that resolved job location. Downloads stream to a temporary sibling. The
destination appears only after sync and final size and digest checks.
This accounts for Windows' verbatim path namespace without accepting a job in
a sibling directory or outside the cache. Installed CLI/ACP/proxy processes share
an installation lock. The helper waits up to three minutes for them to close and
never kills them. A bundled TUI can update with Desktop closed; if Desktop is
open, close it when the helper asks for other processes to stop. Simultaneous
helpers recheck the installed version under the lock and do not reinstall an
already-applied target. On Windows, an already-exited Desktop parent counts as
ready; the bounded wait runs without opening a console window and still rejects
a parent that stays open.

Desktop stores the **Automatic updates** preference per profile in
`update-settings.json` (`autoUpdate`, defaulting to `true`). When enabled,
startup and periodic six-hour checks automatically download and verify matching
updates into `ready` state while keeping the running session open. Re-checks
reuse an already verified staged job for the same release without redownloading,
and an offline re-check keeps the prepared update ready to install.

Desktop proceeds with restart only after the native helper acknowledges its
verified job and the handoff CLI exits successfully. It releases the bridge's
pipe handles at that point: on Windows the detached helper can retain inherited
handles while waiting for Desktop to close. Other native update operations still
wait for complete output and reject incomplete responses.

One native engine is used instead of adding `electron-updater`: a bundled TUI
must also update and restart when Electron is not running. The same finished
installer bytes serve initial downloads and updates. macOS uses PKG, without a
second ZIP update channel. Linux DEB/Pacman invoke their package managers through
Polkit; AppImage replaces its installed image. Standalone Linux activates a
versioned CLI/proxy directory through one symlink. Windows uses signed NSIS;
macOS uses signed, notarized PKG installers and the OS authorization dialog.

## Windows setup and first launch

For the historical 0.1.12 Windows handoff failure, use the full signed
installer or website Setup. A corrected job-path check, release of inherited
pipe handles and handling of an exited parent are required for automatic
handoff. Keep Store submission gated on signed Windows acceptance.

Closing the native setup window requests cancellation once while the download
is active. After installer handoff the window stays visible until installation
finishes. A pending close exits the dispatcher after cleanup.

The website's small native `AstreaSetup` executable fetches the latest stable
inventory from the same public release API as the updater. It uses the shared
`axiom-update-client` verifier: compiled Ed25519 trust keys, bounded responses,
exact target, size and SHA-256, and remembered signed sequence/version. It also
requires a valid timestamped Authenticode signature from its compiled expected
publisher, immediately before executing the full NSIS installer.

Setup installs Desktop and its matching CLI together. The setup binary is x64;
it runs through Windows 11's x64 emulation on ARM64 PCs, while the combined
NSIS installer chooses native application payloads. Setup preserves a registered
installation's destination and scope, never downgrades a newer installed version,
and waits for Desktop and CLI/proxy sessions without killing them. Concurrent
setup processes share a per-user lock. Downloads are staged privately and removed
on failure or cancellation. Installation cannot be cancelled after handoff to
NSIS; installer repair semantics still apply. Fresh setup installs per user into
`%LOCALAPPDATA%\Programs\Astrea`; unregistered nonempty destinations require repair
with the offline installer. macOS and Linux retain their existing packages.

A fresh Windows offline installation writes `resources/axiom-first-launch.json`.
Only stable packaged Windows builds claim this marker. Before networking, the
app creates a durable per-user, case-insensitive installation-path attempt in
`first-launch-updates/` inside its user data. This survives upgrades and prevents
restart loops; changing versions alone does not reset it. Existing installations
are not marked fresh. An interrupted or failed first attempt falls back to the
normal update controls on later launches.

The renderer registers its state-flush handler, then signals readiness. The
fresh launch checks for the latest signed release and automatically downloads,
verifies and applies a newer version through the existing native updater. The
startup screen shows progress, retry and **Use installed version**; no account is
needed to update. A current build proceeds directly. Offline or verification
failure leaves the complete installed app usable. Existing chat/proxy guards and
durable-state flush still run before restart; no active work is forced closed.

The website setup is a separate signed artifact with its own component version
and revision-qualified immutable URL. It is not an application update target;
the shared app inventory contains eight installers. Microsoft Store submission
uses the complete offline Desktop EXE, never the downloader. The EXE/MSI Store
route leaves subsequent app updates under Astrea's existing native updater.

## Trust and publication

A client checks the signed inventory at `/api/releases/latest/win`, `/mac`
or `/linux` for its platform as well as the shared and legacy feeds. Explicit
API overrides remain single endpoints. The shared feed always offers a full
release to earlier clients. A targeted patch carries a signed `platform` and
the complete set of packages for that system. A mismatch fails before recording
the update sequence. Versions skipped on an OS require no placeholder downloads.
The next shared release must advance both version and sequence across every OS.
The client orders all verified responses by sequence and checks every adjacent
pair before selecting the newest. Conflicting older responses fail the check
even when the newest platform response is valid.

The schema-3 inventory records product, platform, architecture, format, byte
length, SHA-256, immutable CDN/GitHub URLs, native revision, version, and a
monotonic sequence. An Ed25519 signature covers the canonical inventory. Public
keys are compiled into the native client with `AXIOM_UPDATE_PUBLIC_KEYS`; the
private signer exists only in the protected release environment. Clients reject
unsigned inventories, unknown keys, metadata changes at an accepted version,
rollback, wrong targets, redirects and incorrect/truncated bytes. The helper
repeats verification immediately before installation.

The inventory is durable release metadata and has no wall-clock expiry. The
client remembers the highest verified sequence/version; this prevents rollback
after observing a newer release, but cannot detect a stale first response or
an unavailable feed. No clock-based freshness guarantee is claimed.

The native repository produces signed installers and a manifest for the platform
publisher. Repository access and signing setup are described in
[repository setup](repository-setup.md). The signed inventory identifies the
exact promoted native source revision.

Native release jobs build the selected platforms, sign their final-byte inventory,
and upload a draft release. The platform publisher validates the native tag's
`main` ancestry and signatures, stages immutable CDN objects, verifies both
mirrors, publishes the GitHub release, then deploys the download page and native
feed together. CDN `latest.json` follows. A checkpoint artifact records progress;
retries compare immutable bytes and never replace a published version.

These services have no distributed transaction. A failure before feed activation
keeps the old feed. A failure after website activation may leave the CDN alias
behind, but the native feed only references installers already available on both
mirrors. Production publication is restricted to promoted `main` revisions.

## Qualification

Record signed installer and restart acceptance for every supported package and
architecture using [release acceptance](validation.md). Local unit and integration
checks do not establish OS authorization, vault, GUI or same-terminal behavior.

## Recovery boundaries

Failed checks/downloads/authentication leave installed files untouched. The Linux
standalone installer keeps previous version directories and activates CLI/proxy
together. NSIS, PKG, DEB and Pacman use their installer recovery semantics;
AppImage replacement is atomic at the file level. There is no universal automatic
rollback or cross-version database migration across incompatible storage versions.
If application fails, retry the same verified installer; account data is stored
outside the installation. Never start an older binary against incompatible data.

See [release publication](releasing.md), [installation](installing-desktop.md)
and [CLI/TUI updates](cli.md#updates).

## Bridge upgrades

Existing Axiom installations obtain the Bridge from
`https://axiom.stream/api/releases/latest`. The Bridge checks the signed feed
at `https://ai.astrea.systems/api/releases/latest` and the legacy feed.
Setup and the updater select the higher signed version and sequence in either
order. Conflicting heads fail closed. Connection failures and non-200 statuses
permit fallback. A 200 response with an oversized, incomplete, malformed or
incorrectly signed inventory stops the check. Each published step must advance the application version and sequence.
The two development snapshots at 0.1.38 cannot update one another.

Setup and the native updater use the operating system resolver for feed and
installer requests, and so does every other client in the CLI, proxy and Desktop.
If every feed fails to connect or returns a non-200 status, the updater reports
each host and its failure in request order. The Desktop JSON stream emits
`unavailable` with a `message` and a `dns` flag indicating whether any lookup
failed. The command exits unsuccessfully. Desktop shows localized retry guidance and keeps
per-host diagnostics under **Technical details**. A failed recheck preserves
an already verified, staged update. See [update troubleshooting](troubleshooting.md#updates).

Before signing Astrea, qualify the signed Axiom Bridge by testing an upgrade
from the shipped 0.1.38 and subsequent discovery of the Astrea channel.
Record the SHA-256 of the complete signed inventory encoded with
`canonicalJson` as the release variable `AXIOM_QUALIFIED_BRIDGE_SHA256`.
Use the same approved digest for the platform cutover. Derive it from the
tested inventory independently of the live feed. The Bridge must exceed
0.1.38 and sequence 1797215051 and have a new native revision.

The Windows installer checks the final installation scope before replacing
program files. If both scopes exist, silent updaters select the registered
installation by its exact destination before elevation. Interactive upgrades
retain the registered directory across a rename. Every upgrade stages the
new payload without running the old uninstaller, checks any recorded
uninstaller hash, and verifies every staged file against the sizes and SHA-256
digests embedded for the selected architecture. It checks the copied files
again before removing the old program or discarding rollback copies. Machine
upgrades leave separate user installs alone. Move a conflicting shortcut or
use the registered install directory if the installer reports a conflict.

A signed release has five Desktop installers and three standalone CLI installers.
The pacman files use `.pkg.tar.xz` or `.pkg.tar.zst`. Windows Setup is separate.
For an offline archive replay, set `AXIOM_RELEASE_ARCHIVE` to a directory of
versioned JSON inventories before running the release parser tests in Rust
and Node. The normal tests use the native repository's own release fixtures.

The updater checks the destination selected by the installer. Managed AppImages
move to `Astrea.AppImage` only when the launchers and desktop entry match the
installation. Portable images keep their filename. On macOS a rename goes
through Installer with administrator authorization. Updates retain signed
`accepted.json` history across renamed roots and record `last-update.json` in
both locations. NSIS and shell prefix installs update in place and never
consult a sibling installation's cache. Unreadable history or conflicting version and sequence floors stop the update. If migration of the cache
fails after installation, the helper still restarts the verified destination.
