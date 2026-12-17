# lazydeploy
`lazydeploy` is a local-first deployment operations cockpit for [Vercel](https://vercel.com), [Render](https://render.com), [Fly.io](https://fly.io), and [Railway](https://railway.app). It is written in Rust and uses [Ratatui](https://ratatui.rs) for the terminal UI.

The project brings service status, deployment history, build/runtime logs, filtering, and provider diagnostics into one keyboard-driven interface. It is designed to remain free to build and use: provider API access is performed from your machine and no hosted control plane is required.

<table>
  <tr>
    <td width="50%">
      <img width="1722" height="955" alt="Screenshot From 2026-12-09 20-14-00" src="https://github.com/user-attachments/assets/d5b6710a-91a6-44e8-97ba-f0102f54ac37" />
      <br />
      <sub><b>Overview &amp; Service Status</b> — Terminal UI dashboard view</sub>
    </td>
    <td width="50%">
      <img width="1722" height="955" alt="Screenshot From 2026-12-09 20-14-09" src="https://github.com/user-attachments/assets/93d4fc98-ddc9-46da-a5c6-381c94122849" />
      <br />
      <sub><b>Deployments &amp; Filtering</b> — Deployment history and views</sub>
    </td>
  </tr>
  <tr>
    <td colspan="2">
      <img width="1722" height="955" alt="Screenshot From 2026-12-09 20-14-19" src="https://github.com/user-attachments/assets/5896d512-0cab-4a78-b734-636ebb5418e2" />
      <br />
      <sub><b>Logs &amp; Provider Diagnostics</b> — Build/runtime output and health checks</sub>
    </td>
  </tr>
</table>

## Status

The project is under active Stage 1 development. Provider behavior and capabilities vary by API. Review the provider limitations in the source before using the tool for production operations.

## Install and run

For a released version, install from crates.io with Cargo:

```bash
cargo install lazydeploy
lazydeploy --help
```

To install a prebuilt release binary when [cargo-binstall](https://github.com/cargo-bins/cargo-binstall) is available:

```bash
cargo binstall lazydeploy
lazydeploy --help
```

To remove a Cargo-installed or cargo-binstall-installed copy:

```bash
cargo uninstall lazydeploy
```

`cargo-binstall` installs prebuilt binaries; `cargo uninstall` is the command used to remove the Cargo-installed executable.

For local development, a Rust toolchain with Cargo is required:

```bash
cargo install --path .
lazydeploy --help
```

For local development:

```bash
cargo run -- --demo
```

The demo mode uses deterministic fixtures and does not contact provider APIs.

## Configure provider accounts

Initialize a private configuration file:

```bash
lazydeploy init
```

Add an account with the provider-specific command shown by:

```bash
lazydeploy provider add --help
```

The configuration path can be overridden for testing or isolated environments:

```bash
lazydeploy --config ./config.toml doctor
```

Run a provider diagnostic without starting the TUI:

```bash
lazydeploy doctor
lazydeploy doctor --json
```

Keep credentials out of source control and process arguments. Prefer environment-backed or OS-managed secret storage as those options become available for your provider setup.

## Development

```bash
cargo fmt --all -- --check
cargo check --all-targets --all-features
cargo test --all-targets --all-features
cargo test --doc --all-features
cargo clippy --all-targets --all-features -- -D warnings
```

GitHub Actions also runs quality, security, coverage, and release checks. See [CONTRIBUTING.md](CONTRIBUTING.md) for the pull-request workflow.

## Security

Please do not report security vulnerabilities in public issues. Read [SECURITY.md](SECURITY.md) for the responsible disclosure process.

## License

This project is dual-licensed under either the [MIT License](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE-2.0), at your option.
