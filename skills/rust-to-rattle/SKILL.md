---
name: rust-to-rattle
description: Convert Rust code to Rattle (.rt) with the Crabsden CLI. Use when asked to port, translate or migrate a Rust function, file, crate or Cargo workspace to Rattle, check which functions can be converted, request Rattle verification or totality, carry over Anneal Lean contracts, or review a Crabsden to-rattle, batch or verify report.
---

# Migrate Rust to Rattle with Crabsden

Use the installed `crabsden` CLI or build it with `cargo build --locked --release` in a trusted checkout. Inspect the input as data. Use a fresh output directory outside the source tree. Never run build scripts from a migration input. Keep generated source and reports private until reviewed for redistribution.

## Workflow

1. Run `crabsden inspect INPUT`. Identify a free function, its dependencies and any rejection with its source location. For an inventory of actual round trips, run `crabsden batch INPUT --out NEW_DIR` on a bounded tree. Inspect `inventory`, `converted`, `failed` and individual errors. A completed batch can have zero eligible units. Add `--require-all` to withhold incomplete free-function batches.
2. Select a bare name from its file or use `--function crate::module::name` from its declaring crate root. Use the qualified form for inline modules and files shared by multiple targets. Check for Anneal requests next to the selected source and in package proofs. Use `--require-anneal` when evidence is expected. Supply `--anneal DIR` for an external or ambiguous bundle. Stop for missing evidence or unsupported contracts. Never discard an applicable proof to get a green result.
3. Run `crabsden to-rattle INPUT --function FUNC --name NAME --out PREVIEW` with the selected options. Use `--total` for termination and panic freedom. Imported postconditions request totality automatically. Review `migration.json`, executable syntax, visibility, integer operations, loop measures and emitted AnTT against the Rust and Lean inputs. Resolve unsupported constructs with explicit source changes and tests.
4. For a proof, use a trusted Linux toolchain. Run `crabsden verify INPUT --function FUNC --name NAME --rattle-root ROOT --out VERIFIED` with the same options. The repository's `migrate` example can enforce exact agreement with a reviewed preview. Use `--use-records` only with a deliberate trust decision about the upstream records. Never disable proofs or reuse modified proof outputs.
5. Check the report for `library_verified`, goal and digests. Compare original and round-tripped behavior, including failing inputs and boundaries. For a functional contract change a meaningful branch in a separate fixture with an unchanged specification. Distinguish a failed return obligation from compiler or setup errors.

Report what compiled and what was checked, target and arithmetic assumptions, remaining obligations and unsupported portions. Rattle checks its own contract. Replaying a Lean proof and checking its relation to Rust compilation requires Anneal separately.

## Review the report

Each entry under `resolution` and each host operation has its own checks. Before
you report success, search the references for every key in the report and follow
the matching entries.

- [Host operations and adapters](references/hosts.md): processes, files, threads, streams, clocks, environment, JSON, PNG, ZIP, compression, panic recovery, SHA-256 and Cargo test scenarios.
- [Selection, resolution and error types](references/selection.md): modules, imports, renames, thread-locals, Serde omissions, error parameters, integration targets and selected tests.

Report a key with no matching entry as unreviewed.

## Whole targets and workspaces

For a complete target use `crabsden to-rattle INPUT --crate --name NAME --out PREVIEW`. Select a single Cargo root. Check `crate_target.files`, edition, target kind and `round_trip_compiler`. The normal build and test harness must link. Use `--core-only` only for a crate that needs no Rattle std dependency. Repeat these options with `verify` to require `library_verified` or `program_verified`. For exact recovery of retained Rattle material use `--crate --restore-rattle` on the unchanged Cargo package. Recheck the new build settings and proofs.

For local path dependencies use `crabsden to-rattle PACKAGE --crate --workspace-root DIR --out PREVIEW`. Select one conventional package inside the permitted source tree. Check every direct dependency, edition, package and inherited manifest digest, and round-trip compiler. Review shared libraries once under `crate_target.dependencies`. Reopen the preview with `to-rust PREVIEW --crate --workspace-root PREVIEW` in a fresh output. For proof evidence use `verify` with the same input, flags and a trusted Rattle root. Require the root theorem or verdict and a theorem digest for each library. A successful Cargo check alone establishes no Rattle proof.

## Anneal contracts

For existing Anneal evidence use the single-target workflow. One supported Anneal root in a 2024 library can use `--crate --require-anneal --preserve-anneal`. Review crate-wide totality separately from the root postcondition. Keep the output private.

For an Anneal contract inspect `anneal.logic` for the domain, entry, caller memory, both result predicates and remaining verifier obligations. Preserve the complete query, non-divergence condition and allowed return witness. Never change a guard to force a successful translation. If the task calls for recovering original material, add `--preserve-anneal` and keep the package private. It contains the lowering input and the original declared sources. Check `anneal.colocated_rust_matches` separately. Use the same preservation flag on a fresh verification.
