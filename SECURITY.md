# Security policy

## Supported versions

Only the latest release gets security fixes. Please update before reporting.

| Version | Supported |
|---|---|
| Latest release | Yes |
| Older releases | No |

## Reporting a vulnerability

Please do not open a public issue for a security problem.

Report it privately through GitHub instead: on the repository's **Security** tab, click **Report a vulnerability** ([direct link](https://github.com/wonkyungup/spotty/security/advisories/new)). Only the maintainers can see the report.

Please include:

- the Spotty version and your OS (Windows or macOS, and its version)
- what an attacker can do, and what they need to have first (for example, a local account or a crafted file name)
- steps to reproduce it

You should get a reply within a week. Once a fix is released, the advisory is published with credit to you, unless you would rather stay anonymous.

## Scope

Spotty runs with administrator rights on Windows (to read the MFT and the change journal) and with Full Disk Access on macOS, so anything that lets another program or user take advantage of those rights is in scope, for example through the scheduled task, the saved index or settings files, or the context menu.
