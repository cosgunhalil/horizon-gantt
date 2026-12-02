# Security Policy

Horizon Gantt is a local desktop application. It makes no network
connections: it opens and saves project files on your own machine, imports
and exports files only where you choose, and prints only when you ask. Its
attack surface is small, but we still take any report seriously.

## What counts as a security problem

- **A crafted file that harms the app or your machine.** A `.hgantt` project
  file or an imported Markdown, Microsoft Project XML, Excel or CSV file that
  makes the app crash, hang, use unbounded memory, or write outside the place
  you chose.
- **Anything that runs a program or opens a file you did not ask for.**
- **Leaking your work.** Unsaved work is copied to
  `%LOCALAPPDATA%\HorizonGantt\Recovery` for crash recovery. A way for those
  copies to end up somewhere else, or to survive after you discard them, is a
  security problem.

## Supported versions

Only the latest release receives security fixes. Please update to the newest
version from the [Releases](https://github.com/cosgunhalil/horizon-gantt/releases)
page before reporting.

## Reporting a vulnerability

Please do not open a public issue for security problems.

1. Preferred: use GitHub's private vulnerability reporting. Open the
   [Security tab](https://github.com/cosgunhalil/horizon-gantt/security)
   of this repository and choose "Report a vulnerability". The report stays
   private between you and the maintainer until a fix is released.
2. Fallback: e-mail cosgun.halil@gmail.com with the details.

Include what you found, steps to reproduce it, and the version you tested.
Attach a small made-up file that shows the problem, never a real project plan.

## What to expect

You will get a first response within a few days. If the report is confirmed,
a fix ships in the next release and you will be credited in the release notes
unless you prefer otherwise.
