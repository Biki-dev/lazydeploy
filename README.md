# lazydeploy

`lazydeploy` is a local-first deployment operations cockpit for [Vercel](https://vercel.com), [Render](https://render.com), [Fly.io](https://fly.io), and [Railway](https://railway.app). It is written in Rust and uses [Ratatui](https://ratatui.rs) for the terminal UI.

The project brings service status, deployment history, build/runtime logs, filtering, and provider diagnostics into one keyboard-driven interface. It is designed to remain free to build and use: provider API access is performed from your machine and no hosted control plane is required.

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

## Manage environment variables

Environment variables are managed explicitly from the CLI. Reads, comparisons,
and exports never print raw values; even values that do not match a known token
pattern are shown as `[REDACTED]`.

```bash
# Read a service environment (redacted JSON)
lazydeploy env list --provider render --account production --service srv-123 \
  --environment production

# Compare staging with production (redacted JSON diff)
lazydeploy env compare --provider render --account production --service srv-123 \
  --from staging --to production

# Export a redacted snapshot; JSON is the default, dotenv is also supported
lazydeploy env export --provider render --account production --service srv-123 \
  --environment production --format dotenv --output ./production.env

# Mutations require an interactive `yes` confirmation. Use --yes only in a
# reviewed, non-interactive automation context.
lazydeploy env set --provider render --account production --service srv-123 \
  --environment production --key API_MODE --value live
lazydeploy env delete --provider render --account production --service srv-123 \
  --environment production --key API_MODE
```

Successful mutations append a JSON-lines audit record to the private
`$XDG_DATA_HOME/lazydeploy/audit.log` (or the platform data directory). Audit
records contain the provider, account, service, environment, key, action, and
redacted value; raw secret values are never written by lazydeploy.

Render supports remote list, add/update, and delete operations. The adapter
contract is also present for Vercel, Fly.io, and Railway, but those providers
currently return a clear unsupported-operation error rather than issuing an
unverified mutation against a provider API. Demo mode supports redacted reads
and comparisons for local testing:

```bash
lazydeploy --demo env list --provider render --account acme-prod \
  --service api --environment staging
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
