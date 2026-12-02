## What does this change?

Describe the change and why it is needed. Link the related issue if one exists.

## Checklist

- [ ] Commit messages follow Conventional Commits. They become the release
      changelog, see CONTRIBUTING.md.
- [ ] `cargo fmt --all -- --check` passes
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes
- [ ] `cargo test --workspace` passes
- [ ] Scheduling, editing or import/export changes come with tests, and any
      test files are made up (no real plans, names or clients)
- [ ] Edits to a project go through undoable `Document` commands
- [ ] User-visible text goes through `tr(...)`
- [ ] `README.md` is updated where behaviour changed
