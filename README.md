# Astrea AI (internal codename: Axiom)

Astrea AI's native clients: the **Astrea** Electron desktop app, the `astrea` CLI (`axiomcli` crate, with compatibility symlink/alias `axiomcli`) with terminal UI and headless/ACP modes, and `astrea-proxy` (an authenticated loopback OpenAI-compatible server). The `astrea` runtime owns Desktop's agent engine and account-local conversations. Every remote inference request uses a registered provider-E2EE protocol with locally verified TEE evidence.

- Website & account portal: [ai.astrea.systems](https://ai.astrea.systems)
- Support email: [ai@astrea.systems](mailto:ai@astrea.systems)
- X: [@Astrea_AI](https://x.com/Astrea_AI)

**Start with the [documentation index](docs/README.md).** It covers product behavior, development, security and release acceptance.
For packaged applications, use the [installation guide](docs/installing-desktop.md).

## Develop from source

Use the Rust toolchain pinned in [rust-toolchain.toml](rust-toolchain.toml), Node 22 and pnpm 10 as used by CI. On Linux, local process tools require Bubblewrap.

```sh
pnpm install --frozen-lockfile
pnpm desktop
```

`pnpm desktop` builds the native `axiomcli` sidecar and starts Astrea Desktop in Electron. Terminal-only development:

```sh
cargo run --locked -p axiomcli -- tui
cargo run --locked -p axiomcli -- exec "inspect this repository"
cargo run --locked -p axiomcli -- acp
```

For end-user installed CLI usage, run `astrea` (with `axiomcli` preserved as a compatibility alias during the transition). See [development and checks](docs/development.md), [configuration](docs/configuration.md), and [troubleshooting](docs/troubleshooting.md). Native sign-in uses the system browser and OS credential store. Automation keys are a separate CLI/proxy option; Desktop uses the native account session.

## Repository ownership

Internal Rust crates, `@axiom/*` workspace packages, repository paths, and storage schemas preserve the `axiom` codename for upgrade and protocol compatibility.

| Path | Responsibility |
|---|---|
| `apps/desktop/` | Astrea Electron presentation, native integration and sidecar supervision |
| `apps/axiomcli/` | `astrea` (`axiomcli`) TUI, headless CLI, ACP, tools, account sessions and local storage |
| `apps/axiom-proxy/` | `astrea-proxy` (`axiom-proxy`) authenticated loopback OpenAI-compatible server |
| `apps/axiom-launcher/` | Installed `astreaai`, `astrea` and `axiomcli` commands on Windows, which keep the terminal open during an update |
| `apps/axiom-setup/` | `astrea-setup` (`axiom-setup`) Windows GUI/CLI installer bootstrapper |
| `crates/` | Shared inference, attestation/E2EE, wire translation and ACP contracts |
| `packages/` | Typed ACP client, native branding and release-manifest validation |
| `docs/` | Product, architecture, security, development and release guides |

The companion [axiom-platform repository](https://github.com/astrea-foundation/axiom-platform) owns the hosted API, account website, marketing/download website, public release API and CDN publishing. Both repositories build independently. See [architecture](docs/architecture.md) for the boundaries.

Ongoing work goes to `dev`. Releases are promoted to `main` through the
[contribution workflow](CONTRIBUTING.md); installer production and publication
follow the [release procedure](docs/releasing.md).

## License

Copyright 2026 Astrea Foundation

The code is licensed under [Apache-2.0](LICENSE). See the [project attribution](NOTICE)
and [third-party notices](THIRD_PARTY.md) for credits and separate asset licenses.
