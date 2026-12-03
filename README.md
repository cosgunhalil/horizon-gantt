# Horizon Gantt

A fast Gantt chart planner for Windows, written in Rust with [egui](https://github.com/emilk/egui).

Horizon Gantt is a desktop project planner for Windows. Build a schedule of tasks, link
them with dependencies, and the app works out the dates, the critical path and the slack
for you. Drag bars to change dates and lengths, and drag rows to reorder them. You can
assign people and save baselines to compare plan against reality. Projects are saved as
single files. You can also open and save Markdown, Microsoft Project XML, Excel or CSV
files, and print the chart or export it as PNG or PDF. It's written in Rust with egui,
runs fully offline, and handles plans of around 10,000 tasks.

## Build and run

Requirements: Rust 1.95+ with the MSVC toolchain (`rustup show` should list `x86_64-pc-windows-msvc`).

```powershell
cargo run                 # debug build, starts the app with a sample project
cargo run --release       # optimized build (no console window)
cargo test --workspace    # core, storage and UI-helper tests
```

`horizon-gantt.exe plan.hgantt` opens a file directly.

### Logo and icons

The logo is `assets/logo.svg`. After changing it, regenerate the icons with

```powershell
cargo run -p gantt-render --example make_icons
```

which writes `assets/icon-256.png` (window/taskbar icon and About box, built into the
app) and `assets/horizon-gantt.ico` (embedded in the .exe by `crates/horizon-gantt/build.rs`;
that needs the Windows SDK's `rc.exe`, which the Visual Studio C++ build tools install —
without it the build still succeeds with a warning and the default .exe icon).

### RustRover

Open the project folder; RustRover detects the Cargo workspace. Use the **Run** gutter icon
next to `fn main` in `crates/horizon-gantt/src/main.rs`, or create a *Cargo* run
configuration with the command `run -p horizon-gantt`. Tests run from the gutter icons
in each `#[cfg(test)]` module.

## Workspace layout

| Crate | Purpose |
|---|---|
| `crates/gantt-core` | Data model, working-day calendar, scheduling engine (forward/backward pass, critical path, slack), reversible edit operations + undo/redo, resource load analysis. No UI or I/O. |
| `crates/gantt-store` | `.hgantt` file format: a SQLite database (schema version in `PRAGMA user_version`), saved atomically. |
| `crates/gantt-io` | Import/export: Markdown, Microsoft Project XML (MSPDI), Excel (.xlsx; import also .xls/.ods) and CSV. |
| `crates/gantt-render` | Chart output: SVG scenes, PNG (resvg), multi-page PDF with selectable text (krilla), Windows printing (GDI). |
| `crates/gantt-drive` | Google Drive: browser sign-in (OAuth with PKCE), list/download/upload project files, sign-in kept in Windows Credential Manager. |
| `crates/horizon-gantt` | The egui desktop app: task grid, timeline, details panel, dialogs. |

## Features (so far)

- Task grid + timeline with synchronized scrolling, resizable splitter, virtualized rows (10,000+ tasks)
- Resizable grid columns: drag a header border, or double-click it to fit the column to its longest text;
  resting the pointer on a cut-off cell for two seconds shows its full text. Column and grid widths are
  remembered between runs; View → Reset column widths puts them back to the defaults
- Outline hierarchy: summary tasks roll up dates and duration-weighted % complete; collapse/expand
- Milestones, deadlines, constraints (SNET, SNLT, FNET, FNLT, MSO, MFO)
- Dependencies FS/SS/FF/SF with lag/lead; create by dragging the bar's link handle, by `Ctrl+F2`, or by typing `3, 5SS+2d` in the Predecessors column
- Auto scheduling with per-task manual mode; dependency-loop detection
- Critical path and total slack
- Working calendar (work week + holidays)
- Resources, assignments with units, over-allocation warnings
- Baselines (11 slots) drawn under the bars, with start/finish variance
- Drag bars to move, drag the left edge to change the start or the right edge to change the finish (duration follows)
- Drag rows in the grid to reorder them; a row dropped above another task takes its outline level
- Zoom from days to years (`Ctrl`+wheel or `Ctrl`+`+`/`-`), today line, shaded non-working days
- Unlimited-size undo/redo, unsaved-changes prompt, light/dark theme
- All UI strings routed through `i18n::tr` for future translations
- **Import/export** (File menu): Markdown, Microsoft Project XML, Excel and CSV.
  Markdown export is a readable document (settings, tasks, resources and baselines tables) that imports back
  without loss; Markdown import also turns nested `- [x]` checklists into an outline. Imports recognise common
  column names from other tools (Task/Begin/End/Progress/Depends on/Assignee…), `,` `;` or tab
  delimiters, several date formats and 0–1 or 0–100 progress values; anything that can't be
  imported exactly is listed in an import report. `horizon-gantt.exe plan.md|xml|xlsx|csv` imports directly.

- **Print / chart export**: File → Print… (`Ctrl+P`) and File → Export → Chart as PDF/PNG/SVG, with a page
  preview, column choice, date range, fit-to-page-width or fixed timescale across pages, paper size and orientation.

- **Autosave & crash recovery**: unsaved work is copied in the background every minute (configurable in
  File → Options…) to `%LOCALAPPDATA%\HorizonGantt\Recovery`; after a crash the next start offers it back
  (also File → Recover unsaved work…). Optionally saves the project file itself automatically.
  Preferences live in `%APPDATA%\HorizonGantt\settings.ini`.
- **Projects in a cloud folder** (Google Drive, OneDrive, Dropbox…): while a project is open, a small
  `.<name>.hgantt.lock` file next to it tells the app on other computers, which warns before opening it
  twice. Saving checks that nobody changed the file in the meantime and offers to save a copy instead of
  overwriting their work. Sync services don't merge edits, so only one person should edit a project at a time.
- **Google Drive** (File → Google Drive): sign in with a Google account, save projects to Drive and open
  them on another computer. The app only gets access to the projects it saves there. Saving checks that nobody
  else saved the file in Drive in the meantime. Builds need a Google OAuth client; see
  [docs/google-drive.md](docs/google-drive.md).
- **Splash screen** with the logo for about two seconds at startup (click or press a key to skip;
  turn it off in File → Options…).

## Keyboard shortcuts

| Keys | Action |
|---|---|
| `Ins` / `Del` | Insert task above selection / delete selection |
| `F2` or `Enter` | Rename selected task |
| `Alt+Shift+→` / `←` | Indent / outdent |
| `Alt+Shift+↑` / `↓` | Move task (with subtasks) up / down |
| `Ctrl+F2` / `Ctrl+Shift+F2` | Link / unlink selected tasks |
| `Ctrl+Z` / `Ctrl+Y` | Undo / redo |
| `Ctrl+N` / `Ctrl+O` / `Ctrl+S` / `Ctrl+Shift+S` | New / open / save / save as |
| `Ctrl+P` | Print |
| `Ctrl+Shift+F5` | Scroll to selected task |
| `Ctrl` + `+`/`-`, `Ctrl` + wheel | Zoom timeline |

## Contributing

Contributions are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md) for how to build, test
and write commit messages, and follow the [code of conduct](CODE_OF_CONDUCT.md). Report security
problems privately as described in [SECURITY.md](SECURITY.md). Notable changes are listed in
[CHANGELOG.md](CHANGELOG.md); [RELEASING.md](RELEASING.md) explains how a release is cut and published.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Unless you explicitly state
otherwise, any contribution intentionally submitted for inclusion in the work
by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
