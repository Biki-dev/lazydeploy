# Security policy

## Supported versions

Security fixes target the latest `main` branch and the latest published release. Older versions may not receive fixes.

## Reporting a vulnerability

Please do not open a public issue for a suspected vulnerability. Use GitHub's private vulnerability reporting feature for this repository, or contact the maintainers through the private security contact configured on the repository.

Include:

- A concise description and impact.
- The affected version or commit.
- Reproduction steps or a minimal proof of concept.
- Any provider, operating system, or configuration details needed to reproduce it.
- A suggested mitigation, if known.

Please allow maintainers reasonable time to investigate and release a fix before public disclosure. Do not include real API tokens or production data in reports.

## Credential safety

lazdeploy communicates with providers from the local machine. Treat configuration files, logs, screenshots, crash reports, and exported log files as potentially sensitive. Revoke any credential that may have been exposed and report the exposure privately.
