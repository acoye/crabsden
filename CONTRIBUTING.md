# Contributing

Bug reports and focused changes are welcome. For a new language construct or
proof profile, open an issue first so the supported scope can be agreed.

## Reporting a bug

Include the command, the smallest original input that shows the problem, the
JSON report or error, and the output of `crabsden --version` and
`rustc +stable --version`. Remove private source and paths from reports first.
Report vulnerabilities as described in [SECURITY.md](SECURITY.md).

## Making a change

You need stable Rust with rustfmt and Clippy, on Linux or macOS. No proof tool
is required for the ordinary tests.

1. Read [AGENTS.md](AGENTS.md). Its rules apply to people and coding agents.
2. Add a test that accepts the new case and one that rejects a nearby
   unsupported case.
3. Run the checks.

   ```sh
   cargo fmt --all -- --check
   cargo clippy --locked --all-targets -- -D warnings
   cargo test --locked --all-targets
   cargo test --locked --doc
   ```

4. Record user-visible changes under `Unreleased` in
   [CHANGELOG.md](CHANGELOG.md), and use
   [Conventional Commits](https://www.conventionalcommits.org/).

Tests marked `ignored` need cached adapter dependencies or a Lean and Anneal
toolchain. [Validation](docs/validation.md#reproduce-the-portable-checks) lists
their setup. Say in the pull request which of them you ran.

Files under `runtime/` are copied into generated packages and their digests are
pinned by saved proof receipts. Discuss changes to them before starting.

## Proof claims

State exactly what was checked. A proof accepted against a hand-written model,
a replayed archive and a fresh verifier receipt are different evidence. Do not
refresh a pinned digest only to make a check pass.

## License

Contributions are dual licensed under MIT or Apache-2.0, as described in the
[README](README.md#license).
