---
name: rattle-to-rust
description: Convert Rattle (.rt) code to stable Rust with the Crabsden CLI. Use when asked to port, translate, project or export a Rattle function, file, program, library or workspace to Rust, strip or review its AnTT contracts, recover Anneal sources, emit or replay Lean proofs from Rattle, or review a Crabsden to-rust migration report.
---

# Migrate Rattle to Rust with Crabsden

Use a trusted `crabsden` CLI, stock stable Rust and a new output directory. Review untrusted sources in isolation. Keep private fixtures, proof artifacts, machine details and credentials out of examples and commits.

## Workflow

1. Locate the real crate root and any companion library. Inspect the source with `crabsden inspect INPUT`. Examine targets, dialect, preconditions, proof blocks, totality, loops and imports. Treat proof payloads as opaque during projection. Use the original Rattle checker for their validity.
2. Run `crabsden to-rust INPUT --name NAME --out NEW_DIR`. For an executable importing a library, supply `--library LIB.rt` and set `NAME` to the imported crate. A zero-argument `main` returning `u8` receives an exit-code adapter. Do not copy a source build script, expand arbitrary macros or reconstruct contracts through string replacement.
3. For a single library directory, choose a formal export option when evidence matters. Use `--restore-anneal` with a preserved bundle, `--emit-anneal` for an unproved specification from supported AnTT, or `--preserve-rattle` to retain the source and known proof files. Stop on drift or unsupported semantics. Never treat a request template as a proof. Keep all formal outputs private.
4. Require `rust_compiled` in `migration.json`. Inspect the original byte spans under `erasures`, including `linked_library.erasures` when present. Review the projected Rust and confirm all dependencies are expected. Callers must still respect erased preconditions. If runtime guards are required, implement and test them explicitly.
5. On restoration, compare `formal.logic` and the proof digest with the forward report. Review `formal/equivalence/` and use trusted Lean and Anneal libraries to check Spec, Recovered and Equivalence in order. Inspect the axioms of `roundtrip`. Report unrun checks and failed goals. Specification equality cannot establish the new compilation's MIR identity.
6. Build the new package with `cargo +stable build --manifest-path NEW_DIR/Cargo.toml --offline --locked`. After reviewing the output, add boundary, negative and equivalence cases and run `cargo +stable test --manifest-path NEW_DIR/Cargo.toml --offline --locked`. Running a test or executable runs its code. Use only trusted or isolated fixtures.
7. Compare results and exit status under matching widths and overflow settings. Report the compiler version, proof assumptions removed, untranslatable features, coverage and unresolved differences. A Rust build alone cannot certify a Rattle theorem.

## Review the report

Each adaptation in `migration.json` has its own checks. Before you report
success, search the references for every adaptation key, erasure kind and proof
profile in the report, and follow the matching entries.

- [Host and runtime adaptations](references/runtime.md): processes, descriptors, pipes, sockets, signals, aborts, foreign C blocks, processor clauses, the Unix and Linux adapters, and host companions for files, PNG and JSON.
- [Type, memory and dispatch adaptations](references/types.md): boxes, dynamic traits, allocators, byte storage, thread-locals, slots, locks, pinning, markers and `Display`.
- [Proof profiles, receipts and replay](references/proofs.md): `--emit-anneal`, `--verify-anneal`, `--all-functions`, `compare-anneal`, `recheck-lean`, `replay-lean`, projected test status and each supported contract shape.

Report a key with no matching entry as unreviewed.

## Whole targets and workspaces

For a complete target use `crabsden to-rust INPUT --crate --name NAME --out NEW_DIR`. Review `crate_target.files`, module erasures and both the ordinary and test compilation gates. Supply separate, independent libraries with repeated `--dependency NAME=PACKAGE` and check `crate_target.dependencies`. This mode generates local path dependencies without running the original build.

For transitive imports use `crabsden to-rust PACKAGE --crate --workspace-root DIR --out NEW_DIR`. Select a conventional root under the trusted workspace boundary. Where library and program coexist, name the source explicitly. Review `workspace` labels and BUILD hashes, every target's direct dependencies and the shared inventory. Check the report for pinning, Drop erasures, thread joins, standard streams and collection changes. Compare exits, exact binary output and failure behavior with trusted inputs. Use `cargo +stable test --workspace --locked --offline --no-run --manifest-path NEW_DIR/Cargo.toml` to compile the harnesses without running them.

Inspect any shared modules and linked dependency libraries before adding `--workspace-links`. Check the recorded paths under `workspace.NAME.source_links`. The output contains regular files. Inspect `workspace.NAME.omitted_fixtures` and supply trusted test data independently. Check each declared choice against the intended build. For an explicit configuration use `--workspace-define FLAG=VALUE` and review `workspace.NAME.selection` for defaults, overrides, resolved aliases, compatibility and source processor. Do not edit the input BUILD files to force a successful conversion.

For private archival of a target without external libraries, use `--crate --preserve-rattle`. This retains local sources and AnTT, excluding build rules. For a preserved whole-library Anneal bundle use `--crate --restore-anneal`. Stop on drift. Review the reconstructed Lean equality proof before relying on any formal claim.
