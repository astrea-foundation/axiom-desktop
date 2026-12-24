# Vendored DCAP quote verifier provenance

This is the published `dcap-qvl 0.5.2` crate with one manifest change: its
optional `reqwest` dependency no longer turns on the `hickory-dns` feature. No
Rust source, trusted root certificate, verification rule, or license has been
modified.

## Verified upstream input

| Input | Provenance |
| --- | --- |
| Original archive | [dcap-qvl 0.5.2](https://static.crates.io/crates/dcap-qvl/dcap-qvl-0.5.2.crate) |
| Original archive SHA-256 | `92a14fb8954c867d6855e44d98eab18e769816357738406691ebe60d8fdd005d` |
| Upstream commit | [`31a32a44de4cf68cb50c079e5bfd5348e4e6f4d5`](https://github.com/Phala-Network/dcap-qvl/tree/31a32a44de4cf68cb50c079e5bfd5348e4e6f4d5) |

The archive SHA-256 is the checksum that the workspace `Cargo.lock` recorded for
the registry package before this patch.

## Exact patch and packaging

The only upstream file changed is the normalized `Cargo.toml`:

```diff
 [dependencies.reqwest]
 version = "0.13.2"
-features = [
-    "rustls",
-    "hickory-dns",
-]
+features = ["rustls"]
 optional = true
 default-features = false
```

`Cargo.toml.orig` remains the unmodified upstream reference. These unused parts
of the archive are omitted: the standalone `Cargo.lock`, `Makefile`, `.github`,
`.gitignore`, `scripts`, `benchmarks`, `test_suite.sh`, the Go, JavaScript and
Python bindings, and the non-Rust files under `tests`. The Rust tests and their
quote samples are kept. This provenance document is the only added file. The
workspace excludes this dependency from its members and selects it through
`[patch.crates-io]`.

## Reason

Cargo combines the features that all crates request from a shared dependency.
This one request therefore made Hickory the default DNS resolver of every
`reqwest` client in the CLI, proxy and Desktop sidecar. Hickory sends its queries
from UDP sockets bound to every network address. Windows treats that as a program
accepting incoming connections and shows a Windows Defender Firewall warning the
first time a customer signs in. Hickory also bypasses the operating system's own
resolver, including its VPN and per-domain rules.

AstreaAI never uses the HTTP client inside `dcap-qvl`. It downloads collateral
through its own bounded client in
`crates/axiom-secure-client/src/providers/near/attestation.rs`, so this feature
had no benefit. `deny.toml` bans `hickory-resolver`, so another dependency cannot
turn it back on unnoticed.

## Removal condition and maintenance

As verified on December 23, 2026, every published release through 0.7.1 still
requires `reqwest` with `hickory-dns` for the `report` feature. Upstream's main
branch separates `reqwest` from `report`. Remove this patch when a published
release includes that change, then depend on `report` without `reqwest`. The 0.6
and 0.7 releases also change the verification code, so review and qualify that
upgrade as a verifier change.

Run the vendored tests after any change:

```sh
cargo test --target-dir target/dcap-qvl-vendor --manifest-path vendor/dcap-qvl-0.5.2/Cargo.toml
```
