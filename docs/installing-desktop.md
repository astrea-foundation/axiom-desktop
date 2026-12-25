# Install Astrea Desktop and Astrea CLI

Each Desktop installer includes the matching `astrea` command. Choose the package
for your platform from the signed release catalog. Substitute the published
version for `VERSION` below. These examples describe the Astrea release format
and make no claim about publication. See [supported targets](releasing.md#supported-platforms).

## Windows

Use Astrea Setup for an online install or `Astrea-VERSION-win-universal.exe`
for an offline install. Both support x64 and ARM64. Setup has its own component
version and an immutable filename of `AstreaSetup-<setup-version>-<rev12>.exe`.
An upgrade keeps the registered directory, which may still be named `Axiom`.
Open Astrea from Start and run `astrea --version` in a new terminal. If PATH
has not refreshed, quit the terminal application completely and reopen it.

## macOS

Use `Astrea-VERSION-mac-universal.pkg` on macOS 11 or newer, Intel or Apple
Silicon. Approve the Installer authorization prompt. The package installs
`/Applications/Astrea.app` and links `/usr/local/bin/astrea` and
`/usr/local/bin/axiomcli` to the bundled CLI. The packaging script retires
a previous `/Applications/Axiom.app` only after checking its bundle identifier.
It leaves unrelated bundles and symbolic links in place.

## Linux

Use x86-64 Linux with glibc 2.35 or newer. On Debian or Ubuntu, run
`sudo apt install ./Astrea-VERSION-linux-amd64.deb`. On Arch, run
`sudo pacman -U ./axiom-desktop-VERSION-x64.pkg.tar.xz` using the exact
filename from the catalog. The package name stays `axiom-desktop` so the
package manager upgrades the same installation. The files move from
`/opt/Axiom` to `/opt/Astrea`.

For a managed AppImage, run these commands as your ordinary user.

```sh
chmod +x Astrea-VERSION-linux-x86_64.AppImage
./Astrea-VERSION-linux-x86_64.AppImage --install
```

The installer keeps a copy at `~/.local/share/axiom-desktop/Astrea.AppImage`
and puts launchers in `~/.local/bin`. The 512×512 application icon goes in the
matching hicolor directory. Open a new terminal and run
`astrea --version`. Running the image without `--install` keeps it portable.
Use `--astrea-cli --help` to run the portable CLI. The old `--axiom-cli`
switch still works. See [FUSE setup](https://docs.appimage.org/user-guide/troubleshooting/fuse.html)
if the image cannot mount.

## Standalone CLI and proxy

Use the `AstreaCLI-VERSION` package for Windows (EXE), macOS (PKG) or Linux
(SH) when you only need `astrea` and `astrea-proxy`. The standalone installer
also supplies `axiomcli` and `axiom-proxy` for older scripts. Desktop and
standalone packages share command names. Resolve conflicts before changing
the installation owner. Uninstalling removes the bundled `direct` runtime and
the retired `chutes` runtime. It leaves account data in place.

On Linux, run `sh AstreaCLI-VERSION-linux-x64.sh`. New installations use
`${XDG_DATA_HOME:-~/.local/share}/astrea-cli` with links in
`${XDG_BIN_HOME:-~/.local/bin}`. Automatic updates retain the existing prefix.
For a manual upgrade, pass `--prefix /absolute/path/to/existing/root`, including
when upgrading an older `axiom-cli` directory. Stop both programs before
removing them with `sh INSTALL_ROOT/current/uninstall.sh --yes`.

On macOS, the standalone package links commands in `/usr/local/bin`. Remove
it with `sudo sh /usr/local/lib/astrea-cli/uninstall.sh --yes`. On Windows,
the per-user installer adds launchers to PATH and registers an uninstaller in
Settings under Apps.

## Compatibility with Axiom

The [Bridge upgrade](updates.md#bridge-upgrades) carries signed update history
forward. Existing scripts can keep using `axiomcli`. Keep the original profile
directories and OS credentials in place during the [account migration](configuration.md#production-origin-migration).

## Install a newer version

By default, **Automatic updates** is enabled in **Settings → Updates**. Desktop
checks on startup and every six hours, downloads and verifies a newer signed
installer in the background, and displays a dismissible prompt along with a
top-right **Restart to update** indicator when it is ready.

Choose **Restart now** (or open **Settings → Updates → Restart to update**, or
**Update and restart** when automatic updates are turned off) to wait for running
chats and the local proxy to finish, save local drafts, close, install and
reopen. Cancellation is available before installation starts. Stop other CLI/proxy
sessions when asked; they are never forcibly killed. System packages may display
the OS authorization dialog.

In the TUI use `/update`, or run `astrea update`; use `--check` to check without
installing. A bundled TUI updates the whole Desktop package even when Desktop is
closed. A standalone TUI updates CLI and proxy together. The TUI resumes its
workspace/session; runtime-only attestation consent resets on restart.

Checks run on startup and every six hours. Update metadata has an Ed25519
signature verified by a key compiled into the client, and every download must
match its signed size and SHA-256. There are no account credentials in update
requests. Source builds and unsigned previews do not receive stable updates.

Desktop recognizes the combined macOS and Windows installers on both x64 and
ARM64. Installer downloads and copied helpers are removed after an installation
attempt; the last result and signed feed remain available. Files still in use by
Windows are retried on the next update check. Abandoned downloads are pruned
after seven days on a check or a new download, while active downloads/installers
hold a lock that prevents pruning.

A failed download or verification leaves installed programs untouched. For an
installer failure, retry the same package from the signed release. Programs keep
account data separately from installation files. Keep the same package format;
use the OS uninstaller before switching installation owners to avoid duplicate
launchers. See [troubleshooting](troubleshooting.md#updates).

## Windows commands

Both Windows installers add `astreaai` and `astrea` to PATH. Open a new terminal
after installing. The commands work in PowerShell, Command Prompt and Windows
Terminal without changing the PowerShell execution policy. If PowerShell reports
that running scripts is disabled, see [troubleshooting](troubleshooting.md#windows-commands).

## Windows setup choices

Windows website downloads offer **Setup**, which downloads and verifies the latest
version when run, and a complete **Offline installer**. Both install Desktop and
its bundled CLI together. Setup requires internet; the offline installer does not.

On a fresh Windows installation, the first app launch checks for a newer signed
release and automatically updates before sign-in. If the update fails, choose
**Retry update** or **Use installed version**. Existing users keep their normal
update controls. A completed Store listing uses the full offline installer and
then this same app update flow; Store availability requires separate approval.
