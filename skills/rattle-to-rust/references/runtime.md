# Host and runtime adaptations

Read the entries that match a key, clause or profile in your report.

For `linux-process-transfer`, verify the full descriptors and both live pipe identities, including duplicates. Require a read end and a write end on distinct pipes, a literal count, zero flags and absent splice offsets. Check short transfers, unchanged input after `tee`, consumed bytes after `splice`, EOF and blocking with a bounded isolated Linux test. Verify every recorded edit during restoration.

For recovered PNG calls use the reviewed `adapters/png` package and confirm `png_backend`, writer errors and final bytes. A native directory loop needs `CrabsdenDirectory` from the Unix companion. Compare entry bytes, types and both failure sites. For `from_slice_option`, pass the supplied `crabsden_parse_json` at the original call site. A host binding carries no Anneal proof.

When recovering a Crabsden projection, inspect the original `resolution` report for host arguments. Compile the recovered Rust first. Build the separately reviewed `adapters/rustix` or `adapters/serde_json_parser` companion with its lockfile before using the concrete implementation. Check the parser's yanked Serde 1.0.229 pin. For `serialize_argument`, import the projected `CrabsdenJsonSerialize` trait in the caller's adapter and check that serialization errors reach the same `expect` call. Keep these integrations outside any proof claim.

For `linux-process-pipe`, trace the successful creation check and both four-byte descriptor decodes. Check read and write direction, the actual descriptor returned by `F_DUPFD`, every close and EOF after the last writer. Reject stale aliases, unchecked low-byte casts and invented descriptor numbers. Review blocking, short I/O, host limits and signals before running the result. Verify the full adapter archive on restoration.

For generated command hosts, review the exact interface and child methods. Project a library with `--crate` to retain the host parameter. A single-file projection of a hosted `main` binds `std::process::Command`. Running the binary can execute real programs. Compile first and check child reaping, stream ownership, blocking and errors in reviewed synthetic fixtures.

For `workspace.NAME.foreign`, check C source digests, replaced blocks, symbol definitions, arithmetic width and preconditions for divisors, slices and references. Review byte order and owned string lifetimes. Keep the original foreign axioms separate from any Rust proof.

For `signal_adaptations`, review the process-wide effect of subscribing before workers start, inherited signal masks and Linux signal numbers. Test only an isolated child after it reports readiness. Dropping a subscription leaves its signals blocked.

For `linux-process`, check the closed program, private descriptor table, aliases, filesystem mutations, host clocks, and locally checked invalid requests. For `borrowed_tcp_calls`, check stream ownership, target OS and kernel option availability. An unsupported query cannot be replaced with a constant result.

For a `linux-abi` failure with several missing bindings, review the counts by operation. Check opaque macros separately. A supported socket `write` still needs an owned socket descriptor. Never replace unsupported operations with fabricated return values.

For `socket_imports`, check the shared Unix adapter and lockfile, all descriptor origins and close lifetimes, Linux address and length layouts, flags and host option defaults. Test only in isolation with reviewed endpoints. Wildcard binds can expose services. Compare results on the intended operating system. Native Anneal rejects Unix runtime targets with `ANN001` even for a single pure helper.

Review `processor-clause` erasures and compare the retained reference bodies with the intended processor behavior. A machine-code verdict does not transfer. Check `lane_adaptations` for mask width, byte order, rounding and NaNs. Check `environment_adaptations` with synthetic argument bytes and a cleared process environment. Check type witnesses and thread-local destruction order when `keyed_by`, `uses` or Drop metadata is removed.

Keep diagnostic aborts in strict mode by default. For `sigill_aborts` confirm a closed standalone binary, default signal disposition, permission to deliver SIGILL, no pending signal or interfering handlers and the exact diagnostic bytes. Delivery is software-generated. Failed delivery can fall back to SIGABRT. Use `to-rust --crate --portable-abort` only when a changed process signal is acceptable. Keep `portable_aborts` separate from strict coverage.

When `crate_target.unix_runtime` is true on a root or library, review the embedded `deps/crabsden_unix` adapter, lockfile and direct import. An offline build needs the pinned dependencies cached. Provision them only from a trusted Crabsden checkout with `cargo +stable fetch --locked --manifest-path runtime/unix/Cargo.toml`. Test successful and failed opens, same-file copy protection and rename or cleanup failures as applicable. A read-only probe ignores the close result only if the input does. For a standalone package use `--preserve-rattle` and `--restore-rattle` for the return trip.

For `linux_tcp_required`, inspect `crate_target.rust_target` and the Linux adapter. Cache its separate dependencies in a trusted Crabsden checkout with `cargo +stable fetch --locked --manifest-path runtime/unix/tcp/Cargo.toml`. A cross-build needs the stable x86_64-unknown-linux-musl standard library and rust-lld. Use `CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld cargo +stable build --target x86_64-unknown-linux-musl --locked --offline --manifest-path NEW_DIR/Cargo.toml` in step 6. Run tests and the program in an isolated Linux guest. Verify kernel timer support, the socket cookie, established state and availability of inet_diag and tcp_diag. Report any extra permission, timeout or lookup errors.
