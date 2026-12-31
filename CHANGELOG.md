# Changelog

Notable changes to Crabsden. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

## [0.1.0]

### Security

- Generated JSON and ZIP companions use serde_json 1.0.157. Crabsden
  continues to recognize reviewed legacy inputs that declare 1.0.154.
- Generated ZIP and JSON-parser companions use ZIP 9.0.5. The JSON-parser
  companion uses Serde 1.0.230. Legacy source profiles remain supported.

### Added

- Translation between Rust and Rattle for functions, files, whole targets and
  local dependency graphs, with a JSON report for each conversion.
- `verify` for Rattle proofs, and Anneal import, export, comparison and replay.
- Dual licensing under MIT or Apache-2.0.
- `crabsden help COMMAND` and `crabsden COMMAND --help`.
- A Claude Code plugin and marketplace manifest for both agent skills.
- Fresh Anneal receipts for every native proof selection in the validation
  record, and a table separating model checks from live verification.
- A security policy and a contributing guide.

### Changed

- `crabsden --help` is a short overview. Details moved to each command.
- Errors for missing command-line paths name the argument and path. Reserved
  output names are identified.
- Skills begin with the workflow. Special cases moved to `references/`.

### Fixed

- Deeply nested Rust input returns a `nesting-limit` diagnostic. It previously
  overflowed the stack and aborted a whole batch. Delimiters and prefix
  operators are limited to 96 levels, the existing limit for Rattle input. The
  CLI also uses a larger stack for long method chains and nested types.
