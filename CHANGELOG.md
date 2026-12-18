# Changelog

All notable changes to lazydeploy will be documented in this file.

The project is pre-1.0. Until the first stable release, compatibility and provider behavior may change between versions. Release notes should call out configuration changes, provider limitations, security fixes, and migration steps.

## [0.1.0] - 2026-12-15

The first public release of lazydeploy: a local-first Ratatui cockpit for viewing and operating deployments across multiple PaaS providers.

### Added

- Unified service and deployment views for Vercel, Render, Fly.io, and Railway.
- Live service refresh, deployment history, status transitions, and provider-specific runtime log loading.
- Follow mode for runtime logs with bounded buffering, pause/resume behavior, backfill, deduplication, regex filtering, and inverted/case-sensitive matching.
- Deterministic demo fixtures for trying the UI and exercising provider-independent flows without credentials.
- The headless `lazydeploy doctor` command for validating configuration, provider connectivity, and service diagnostics without opening the TUI.
- Configuration initialization and service management with restrictive private-file permissions.
- Atomic private configuration writes and redaction of credentials and sensitive provider error bodies.
- MIT OR Apache-2.0 licensing, contribution and security policies, issue forms, and a documented CI/release process.

### Reliability and security

- Stale asynchronous responses are rejected so an old deployment or service cannot overwrite the current view.
- Provider failures are isolated and surfaced while other providers remain usable.
- Backoff and retry-after handling covers rate-limited provider requests.
- Log buffers are bounded, and event-ID/hash deduplication prevents repeated entries from consuming the view.
- CI runs formatting, locked compilation, tests, doctests, Clippy, release builds, coverage, Cargo audit, and Cargo Deny checks.
- Tagged releases build Linux, macOS, and Windows archives with provenance attestations.

### Known limitations

- Provider APIs and capabilities differ; some deployment actions and log formats remain provider-specific.
- The initial release targets x86_64 Linux, macOS, and Windows release artifacts. Other architectures can be built from source where the Rust toolchain and provider dependencies are available.
- Credentials are read from the local configuration/environment and are never bundled. Review the permissions and provider scopes of tokens before use.
- The project is pre-1.0; configuration shape, provider behavior, and UI details may change in future releases.

### Upgrade and configuration notes

- Run `lazydeploy doctor` after configuring credentials to identify unavailable providers before opening the TUI.
- Use the documented configuration examples in `README.md`; do not commit local configuration or tokens.

---

## [0.1.1] - 2026-12-18

Performance and release-automation patch. There are no configuration changes and no migration steps.

### Added

- Releases now publish to crates.io automatically when a stable (non-prerelease) `v*` tag is pushed. (#19)

### Changed

- Live log polling now serializes fetches, so a new log request is not started while one is still in flight. (#25)
- Deployment status refreshes for in-progress builds no longer overlap; a new refresh waits for the previous one to finish. (#24)
- The Render adapter caches the default owner lookup during log polling, keyed by account name and a hash of the token, which removes a repeated `/owners` API call on every poll. (#23)

### Fixed

- Pull request labeling now works for public repositories. (#22)
- Restored startup of the PR label workflow. (#21)

### Documentation

- Documented the `cargo uninstall` command. (#20)
- Added terminal UI screenshots to the README, covering the dashboard, deployment history, and logs. (#27)

## Unreleased

- See merged pull requests and the repository roadmap for current development work.
