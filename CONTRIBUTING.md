# Contributing to Horizon Gantt

Thanks for your interest! This covers how to build the project, what every
change has to pass, and the few rules that keep the scheduling engine and
project files trustworthy.

## Getting started

- Rust **1.89+** (edition 2024) on Windows with the MSVC toolchain
  (`rustup show` should list `x86_64-pc-windows-msvc`). The minimum comes from
  egui/eframe 0.38 and the standard-library file locks used by crash recovery.
- `cargo run` builds and starts the app with a sample project;
  `cargo run --release` gives an optimized build without the console window.
- `cargo build --release` puts `horizon-gantt.exe` in `target/release`.
  `horizon-gantt.exe plan.hgantt` opens a file; a `.md`, `.xml`, `.xlsx` or
  `.csv` path is imported.
- The `.exe` icon is embedded by `crates/horizon-gantt/build.rs`, which needs
  the Windows SDK's `rc.exe` (installed with the Visual Studio C++ build
  tools). Without it the build still succeeds, with a warning.
- Your settings live in `%APPDATA%\HorizonGantt\settings.ini` and crash
  recovery copies in `%LOCALAPPDATA%\HorizonGantt\Recovery`, not in the
  repository.
- In RustRover, open the folder and use the **Run** gutter icon next to
  `fn main` in `crates/horizon-gantt/src/main.rs`.

## Before every commit

All three must pass:

```bash
cargo fmt --all -- --check
```

```bash
cargo clippy --workspace --all-targets -- -D warnings
```

```bash
cargo test --workspace
```

A clippy warning is a build failure. Don't disable lints globally; a narrowly
scoped, justified `#[allow]` is the only accepted suppression. `unsafe` code
belongs only in `crates/gantt-render/src/print.rs`, which calls the Windows
printing API, and every `unsafe` block there explains why it is sound.

## Never commit real project plans

Real plans contain client names, people's names, budgets and dates that are
not ours to publish. Test data is made up (see `crates/horizon-gantt/src/sample.rs`
and the inline Markdown in the tests). Keep your own files out of the
repository; `*.hgantt` files you save inside it are your responsibility to
leave unstaged. The same goes for issues and pull requests: when a file
imports wrongly, attach a small made-up file that shows the problem, not the
real plan.

## Commit messages: Conventional Commits (required)

Commits MUST follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/)
(`feat:`, `fix:`, `perf:`, `docs:`, `chore:`, `test:`, `ci:`, `refactor:`, …
with an optional scope, e.g. `feat(chart): …`, `fix(io): …`).

This is not just style: the release changelog in [CHANGELOG.md](CHANGELOG.md)
is written from the commit messages (`feat` → Added, `fix` → Fixed, `perf` →
Performance, the rest → Other), and a `!` or `BREAKING CHANGE:` footer marks a
breaking change, such as a project file older versions can't open.

## How the code is laid out

| Crate | What belongs there |
|---|---|
| `crates/gantt-core` | The project model, working-day calendar, scheduling engine (forward/backward pass, critical path, slack), reversible edit operations with undo/redo, and resource loads. No UI and no file I/O. |
| `crates/gantt-store` | The `.hgantt` file format (a SQLite database) and crash-recovery snapshots. |
| `crates/gantt-io` | Import and export: Markdown, Microsoft Project XML, Excel and CSV. |
| `crates/gantt-render` | Chart output: SVG scenes, PNG, multi-page PDF and Windows printing. |
| `crates/horizon-gantt` | The egui desktop app: task grid, timeline, details panel and dialogs. |

Dependencies point one way: `horizon-gantt → gantt-store / gantt-io /
gantt-render → gantt-core`. A few rules keep it that way:

- **Every edit is an undoable command.** Change a project only through
  `Document` methods in `gantt-core`, which apply a reversible `Op` and record
  its inverse. Never mutate the project directly from the UI.
- **The UI pushes actions.** Widgets push an `Action`; the app applies them
  after drawing, in one place that handles undo, errors and cache refresh.
- **Scheduling stays in `gantt-core`.** Dates, slack and the critical path
  are computed there, never in the UI or an importer.
- **The file format is versioned.** A change to the `.hgantt` schema bumps
  `user_version` in `gantt-store` and can still open older files.
- **Text is translatable.** User-visible strings go through `tr(...)`.

## Tests

- **Scheduling and editing changes come with a test** in `gantt-core` that
  builds a small project and checks the computed dates, slack or outline, and
  that undo restores the previous state.
- **Import/export changes** extend the round-trip tests in
  `crates/gantt-io/tests/roundtrip.rs`: export, import again, and compare.
  A bug about a file that imported wrongly gets a regression test with a
  small made-up file.
- **Chart output** is tested in `crates/gantt-render/tests/output.rs`.
  `HG_RENDER_OUT=<folder> cargo test -p gantt-render` writes sample PNG, SVG
  and PDF files there to look at.
- **UI behaviour** is tested headlessly with egui: the tests in
  `crates/horizon-gantt/src/chart.rs` draw the chart and drive real mouse
  drags. Check visible changes by running the app as well.
- **The logo** is `assets/logo.svg`; after editing it, regenerate the icons
  with `cargo run -p gantt-render --example make_icons`.

## Pull requests

- Keep pull requests small and focused: one logical change each.
- Formatting, clippy and tests must pass.
- Fill in the pull request template and update `README.md` when behaviour
  changes. The changelog comes from your commit messages.

## Reporting bugs and security problems

Open an issue with the matching template. For security problems, such as a
project file that makes the app run something or write outside the folder you
chose, use private reporting instead, as described in [SECURITY.md](SECURITY.md).
Please follow the [code of conduct](CODE_OF_CONDUCT.md) in all project spaces.

By contributing you agree that your contributions are dual licensed under
MIT or Apache-2.0, as described in the README.
