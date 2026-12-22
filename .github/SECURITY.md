# Security policy

## Supported versions

| Version | Supported |
| --- | --- |
| 0.1.x | The latest patch release only |
| older | No |

Fixes go into the next patch release. If you run an older 0.1 patch, upgrade to the latest one
before reporting, and check the [Releases page](https://github.com/javaids33/iceage/releases) for
security notices; v0.1.1 has one, fixed in v0.1.2. v0.1.3 fixes further security issues listed in the CHANGELOG (for example dev-mode DNS rebinding, a plugin gate that failed open, and WASM time and memory limits).

## Reporting a vulnerability

Please report vulnerabilities privately, through GitHub:

1. Open the repository's **Security** tab.
2. Choose **Report a vulnerability**.
3. Describe the problem, the version or commit you tested, and the steps to reproduce it.

That opens a private advisory that only you and the maintainers can see.

**Please do not open a public issue, pull request or discussion for a vulnerability**, and do not
include working exploits in public places, until a fix has been released.

## What to expect

- We aim to acknowledge the report within a few days.
- We confirm the problem, work on a fix privately, and tell you when it is planned to ship.
- We release the fix in a patch release and publish an advisory that describes it.
- If you want credit, we name you in the advisory and the changelog; tell us how you want to be
  named, or that you prefer not to be.

IceAge is a small open-source project with no bug bounty.

## What is in scope

The IceAge server, CLI, web UI, container image and release binaries in this repository.
[docs/SECURITY.md](https://github.com/javaids33/iceage/blob/main/docs/SECURITY.md) describes how
IceAge enforces roles and records audit events. Known limits, such as `dev_header` auth mode
letting any caller act as any user, are documented there and in the README's
[Security Model](https://github.com/javaids33/iceage#security-model). If a documented limit
surprised you because the documentation is unclear, a report is still welcome.
