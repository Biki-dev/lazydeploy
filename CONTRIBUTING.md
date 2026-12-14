# Contributing to lazydeploy

Thank you for helping improve lazydeploy. The project values small, reviewable changes that preserve provider safety and keep the application usable without a hosted service.

## Before opening a pull request

1. Create a focused branch from `main`.
2. Keep one user-visible problem or engineering concern per pull request.
3. Add or update tests for behavior changes.
4. Avoid committing credentials, provider responses containing secrets, or generated build output.
5. Update documentation when a command, configuration format, or provider capability changes.

Run the local quality gates:

```bash
cargo fmt --all -- --check
cargo check --all-targets --all-features
cargo test --all-targets --all-features
cargo test --doc --all-features
cargo clippy --all-targets --all-features -- -D warnings
```

## Pull requests

Use the pull-request template and describe the problem, the behavioral change, testing, security impact, and known limitations. Keep unrelated refactors out of feature or bug-fix pull requests. Automated labels classify the change size and affected area; maintainers may adjust them.

Provider integrations should use deterministic fixtures or mocked responses in tests. Tests must not call live provider APIs or require real credentials. Any operation that mutates deployments, environments, or provider state needs explicit safety reasoning and should be reviewed separately from read-only work.

## Commit messages

Use a short imperative subject, for example:

```text
fix: reject stale deployment responses
ci: add dependency audit
```

## Code style

Prefer clear ownership, bounded buffers, explicit error context, redaction before display or export, and reusable provider-neutral domain types. Do not hide provider failures behind generic messages when a safe actionable error can be shown.

## Review process

Maintainers may request changes, split a pull request, or defer a feature until provider behavior is verified. Passing CI is necessary but does not replace review of security, API correctness, terminal cleanup, and user-facing behavior.
