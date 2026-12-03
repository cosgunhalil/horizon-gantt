# Releasing Horizon Gantt

A release is a version tag. You prepare it with one script and push the tag;
CI builds the Windows exe and publishes it. No bots or tokens are involved;
the only secrets are the optional Google Drive client (see step 4 of the
one-time setup).

| File | Job |
|---|---|
| `scripts/release.ps1` | On your machine: pick the next version, write its `CHANGELOG.md` section, bump `Cargo.toml` and `Cargo.lock`, and (unless `-NoCommit`) commit and tag |
| `.github/workflows/release.yml` | On a pushed `v*` tag: check the tag matches `Cargo.toml`, test, build, attest, and publish the GitHub Release |
| `.github/workflows/ci.yml` | fmt + clippy + tests on every push to `main` and every pull request, and a build on the minimum Rust |
| `.github/workflows/codeql.yml` | Code scanning of the Rust code and the workflows, weekly and on every change |

## Cutting a release

From an up-to-date `main` with a clean working tree, first look at what the
release will contain:

```powershell
./scripts/release.ps1 -DryRun
```

This shows the version and the changelog section without changing anything.
(The first release has no previous tag, so give its version:
`./scripts/release.ps1 -Version 0.1.0 -DryRun`.)

### Option A: you commit and tag

```powershell
./scripts/release.ps1 -NoCommit
```

The script only updates `CHANGELOG.md`, `Cargo.toml` and `Cargo.lock`, then
prints the commands to finish. Review the changelog section (edit it if it
needs a human touch), then commit, tag and push:

```powershell
git add Cargo.toml Cargo.lock CHANGELOG.md
```

```powershell
git commit -m "chore(release): vX.Y.Z"
```

```powershell
git tag -a vX.Y.Z -m "Horizon Gantt vX.Y.Z"
```

```powershell
git push origin main
```

```powershell
git push origin vX.Y.Z
```

### Option B: the script commits and tags

```powershell
./scripts/release.ps1
```

The script commits `chore(release): vX.Y.Z` and tags it, locally; push both
as above, or run it with `-Push` to do that too.

Either way, the release appears on the
[Releases page](https://github.com/cosgunhalil/horizon-gantt/releases) a few
minutes after the tag is pushed, once `release.yml` has finished.

## Versioning

- **SemVer** `MAJOR.MINOR.PATCH`. The tag is `v{version}`, and it must equal the
  `version` in `[workspace.package]` of the root `Cargo.toml` (all five crates
  share it; the app shows it in Help → About). `release.yml` refuses to publish
  when they differ, which is why the version bump and the tag are on the same
  commit.
- **By default every release is the next patch** (`v0.1.0` → `v0.1.1`). For a
  bigger step, say so: `./scripts/release.ps1 -Version 0.2.0`.
- Choose a bigger step when the commits call for it: a `feat:` is worth a minor
  version once people rely on the current one, and anything marked `!` or
  `BREAKING CHANGE:` (project files older versions can't open, a removed
  feature, an incompatible settings format) is worth a major version after
  1.0. `1.0.0` is a deliberate, human decision.
- Never move, reuse or delete a published tag; the script refuses a tag that
  exists. A bad release is fixed by a new patch release.

## The changelog

`CHANGELOG.md` follows [Keep a Changelog](https://keepachangelog.com/en/1.0.0/).
When the script makes a release section:

- **Hand-written entries win.** Anything under `## [Unreleased]` becomes the
  release's section as it is, and `[Unreleased]` is left empty for the next
  release. Use this for releases worth describing in your own words.
- **Otherwise the commits are used.** With `[Unreleased]` empty, the section is
  built from the Conventional Commits since the previous tag: `feat` → Added,
  `fix` → Fixed, `perf` → Performance, the rest → Other; a `!` or
  `BREAKING CHANGE:` is marked as breaking.

## What a release contains

- `horizon-gantt-vX.Y.Z-windows-x64.exe`: the app, ready to run.
- `horizon-gantt-vX.Y.Z-windows-x64.zip`: the app, the README, the changelog
  and both licences.
- Release notes: a short download note, then the version's section of
  `CHANGELOG.md`. For a release worth a longer story, write
  `docs/release-notes/vX.Y.Z.md` and it is used instead.
- Signed build provenance for both files:
  `gh attestation verify <file> --repo cosgunhalil/horizon-gantt`.

## One-time GitHub setup

After creating the repository and pushing `main`:

1. **Settings → Actions → General → Workflow permissions:** keep the default
   (read-only). Each workflow asks for exactly the permissions it needs.
2. **Settings → Code security:** turn on private vulnerability reporting
   (used by `SECURITY.md` and the issue templates), Dependabot alerts, and
   leave CodeQL "default setup" **off** (`codeql.yml` is the advanced setup;
   GitHub runs one or the other).
3. **Settings → Branches:** optionally protect `main` and require the CI
   checks "Test and lint" and "Builds on the minimum Rust (1.95)".
4. **Settings → Secrets and variables → Actions:** for Google Drive support in
   releases, add `HORIZON_GANTT_GOOGLE_CLIENT_ID` and
   `HORIZON_GANTT_GOOGLE_CLIENT_SECRET` (how to get them:
   [docs/google-drive.md](docs/google-drive.md)). Without them releases build
   fine, just without Drive.

## After every release: the antivirus check

Each release is a new, unsigned file, so Windows Defender's machine-learning
checks judge it fresh. Until releases are code-signed, do this after the
release publishes:

1. Download the exe and the zip from the Releases page. If the browser or
   Defender flags one, submit it as a **false positive** at
   <https://www.microsoft.com/en-us/wdsi/filesubmission> ("Incorrectly
   detected as malware", product: Microsoft Defender Antivirus, include the
   repository link).
2. Optionally spot-check locally first:
   `& "$env:ProgramFiles\Windows Defender\MpCmdRun.exe" -Scan -ScanType 3 -File <file> -DisableRemediation`

The release profile keeps the symbol table (`strip = "debuginfo"`, thin LTO)
for the same reason: fully stripped binaries look "packed" to those heuristics.

## Without the script

If you can't run PowerShell, do the same steps by hand: set `version` in
`[workspace.package]`, run `cargo update --workspace`, move the
`## [Unreleased]` entries under a new `## [X.Y.Z](…/releases/tag/vX.Y.Z) - date`
heading in `CHANGELOG.md`, commit as `chore(release): vX.Y.Z`, then tag
**that** commit and push it and the tag. Tagging before the bump is committed
is refused by `release.yml` ("Tag vX.Y.Z does not match Cargo.toml version").
