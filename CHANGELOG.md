# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0](https://github.com/cosgunhalil/horizon-gantt/releases/tag/v0.2.0) - 2026-12-03

### Added

- *(app)* Google Drive: File → Google Drive signs in with your Google account, saves projects to your
  Drive and opens them on another computer. The app only gets access to the projects it saves there,
  and saving checks that nobody else saved the file in Drive in the meantime
- *(app)* projects in Google Drive, OneDrive or Dropbox folders: the app warns before opening a project
  that is already open on another computer, and before saving over changes made elsewhere
- *(chart)* resize grid columns by dragging a header border, or double-click it to fit the longest text
- *(chart)* resting the pointer on a cut-off cell for two seconds shows its full text
- *(app)* column widths are remembered between runs; View → Reset column widths restores the defaults

### Fixed

- *(build)* pass the clippy lint added in Rust 1.100, which failed CI

## [0.1.0](https://github.com/cosgunhalil/horizon-gantt/releases/tag/v0.1.0) - 2026-12-02

### Added

- *(core)* scheduling engine with FS/SS/FF/SF links, lag, constraints, deadlines, critical path and slack
- *(core)* undo and redo for every edit
- *(core)* resources with assignments and over-allocation warnings
- *(core)* baselines to compare the plan with the current schedule
- *(store)* `.hgantt` project files (SQLite), saved atomically
- *(io)* import and export Markdown, Microsoft Project XML, Excel and CSV
- *(render)* print, and export the chart as PDF, PNG or SVG
- *(app)* task grid, timeline and details panel with inline editing
- *(app)* drag bars to move tasks and their ends to change start or finish
- *(app)* drag rows in the grid to reorder tasks
- *(app)* autosave and crash recovery
- *(app)* logo, application icon and splash screen

### Fixed

- *(app)* File → New no longer closes the app

### Other

- *(docs)* add code of conduct, contributing guide, security policy, licenses, issue and PR templates
- *(ci)* CI, CodeQL code scanning, Dependabot and a tag-driven release pipeline
- *(build)* require Rust 1.95, the minimum egui 0.38 needs
