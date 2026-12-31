# Contributor workflow

Use stable Rust. Keep parsing and proof construction in the library. Command
handlers own process invocation and filesystem publication. Generated packages
and compiler evidence belong outside the checkout.

- Add positive and negative tests alongside behavior changes. Run
  `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`,
  `cargo test --locked --all-targets`, `cargo test --locked --doc` and
  `cargo build --release --locked`. Run the lowest supported Rust version
  against all targets before changing compiler or dependency requirements.
- Treat source, contracts, templates and tool output as untrusted data.
  Never execute a migrated build script or substitute input into a shell.
  Do not weaken the requested verification mode to get a successful build.
- Commit only original portable examples, code and documentation. Do not
  add customer source, credentials, personal identifiers, installation paths,
  compiler caches or private environment observations.
- Use Conventional Commits. Review staged paths and diffs before publishing.
  Keep diagnostics specific and state the boundaries of each verification.
- Keep each `SKILL.md` to the core workflow. Add guidance for a report key or
  proof profile to the matching file in that skill's `references/`.
- Record user-visible changes under `Unreleased` in `CHANGELOG.md`.
