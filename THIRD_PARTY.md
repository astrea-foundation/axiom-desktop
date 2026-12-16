# Third-party components

AxiomCLI is original code built on third-party Rust crates recorded exactly in
`Cargo.lock`. Run `cargo deny list` and `cargo deny check` for the resolved
inventory and license policy.

Desktop and standalone CLI installers ship the project's [Apache-2.0 license](LICENSE)
and [Astrea Foundation attribution](NOTICE) alongside this file in `licenses/`.
Windows Setup embeds these files and the Rust dependency notices in its offline
**Licenses** view.

Linux developer archives include `THIRD_PARTY-LICENSES.tsv`, mechanically generated
from the locked dependency graph by Cargo Deny. They also include the license,
copying, and notice files shipped at the root of every resolved dependency
package under `third-party/`, with a deterministic `MANIFEST.tsv`. Dependencies
that publish license metadata but no corresponding file are explicitly marked
`(metadata only)` in that manifest. The archive installs these materials alongside
`LICENSE`, `NOTICE` and this file under `share/doc/axiomcli/`.

Notable protocol/runtime libraries include Ratatui/Crossterm, Tokio, Reqwest,
the official Agent Client Protocol Rust SDK, the official Rust MCP SDK,
Rusqlite/SQLite, Serde, and Clap. Their license texts and notices remain those
published by their respective packages. Git inspection uses the `git2` Rust
bindings to libgit2 so read-only repository status/diff/log operations do not
silently spawn a shell or inherit process credentials. Glob matching uses
`globset` over `ignore`'s bounded walker.

The test suite uses the MIT-licensed `portable-pty` crate to exercise terminal
resize, cancellation, panic unwinding, and restoration against an actual
pseudo-terminal rather than a mocked input stream.

Windows setup uses MIT-licensed `native-windows-gui` 1.0.13. Its Cargo archive
omits the repository license. The unchanged upstream license and its provenance
are in `apps/axiom-setup/resources/licenses/`.

Desktop's Tinfoil provider mark is derived from the symbol in the official
`tinfoilsh/tinfoil-webapp` `public/logo-white.svg`, retrieved September 21, 2026.
Only the symbol path is retained, with a cropped viewBox and monochrome fill.
It identifies the upstream provider; Tinfoil retains its trademark rights.
Source: https://github.com/tinfoilsh/tinfoil-webapp/blob/main/public/logo-white.svg
The upstream AGPL-3.0 license, modification notice and modified SVG source ship
in Desktop resources under `licenses/tinfoil-logo/`.

Desktop's Astrea banner reuses owner-provided artwork and field-bumper motion
from the private Astrea Motion kit. These assets retain their original private
asset notices and are excluded from the code's Apache-2.0 license. Provenance
and modifications are recorded in
`apps/desktop/src/renderer/src/assets/astrea/NOTICE.md`.
The banner's bundled JetBrains Mono font is licensed separately under the SIL
Open Font License 1.1, retained alongside the font as `JetBrainsMono-LICENSE.txt`.
