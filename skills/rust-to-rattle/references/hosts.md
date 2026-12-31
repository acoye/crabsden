# Host operations and adapters

Read the entries that match a key or operation in your report.

For `resolution.png_host`, review the setter order, image layout, header, writes and finish error. Confirm `png_backend` against the full feature graph, including ZIP dependencies. Build `adapters/png` separately with `cargo +stable test --lib --locked --offline --no-run` before considering a reviewed harness. Keep effects and test execution separate from proof checks.

For `rustix::fs::Dir::read_from`, preserve both iterator creation and per-entry errors. Review dot entries, filename bytes, symlinks and native file types. Trace the same `CrabsdenDirectory` through recursive callers. Specialize any external error payloads with the types recorded in `error_parameter` and check receiver and method dispatch.

For `from_slice_option`, pass `crabsden_parse_json` from `adapters/serde_json.rs` to the projected function. Check the original parser version and features. Test malformed data, empty arrays and the null left behind by `Value::take`. Keep command execution mocked or confined to an original synthetic fixture.

For `resolution.filesystem_host`, trace every direct caller receiving the last argument. Compare descriptor ownership, raw names, native flags, symlinks and OS errors with the original. Check the reviewed lockfile before separately building `adapters/rustix` on Unix. Directory-relative opens alone cannot guarantee confinement.

When `resolution.cargo_context.test_scenario` is set, restore the generated `adapters/cargo_test.rs` in the original Cargo integration test target with the projected library as a dev-dependency. Review its commands before execution. An unregistered scenario in the library cannot establish that the original test passed.

For `resolution.compression_host`, inspect the functions, operations and hashes. Supply the codec explicitly. Check the original backend against the separate `adapters/flate2/Cargo.lock`, then build that companion with `cargo +stable test --locked --offline --no-run --manifest-path OUT/adapters/flate2/Cargo.toml`. Check cursor ownership, short writes, flush values, truncation, limits and trailing bytes. A compression test scenario is registered in the companion. Review before running it. No proof covers the codec.

Review stream locks and buffering, clock availability and backward wall-clock changes, and address parsing before relying on host calls. Preserve totality failures. For `resolution.sha256_adapter`, check the lockfile identity, destination type and byte equality against the source library. A direct `.into()` needs a witnessed `[u8; 32]` field on a named nongeneric record.

For standalone tools, confirm a unique plain `main`, source ownership and manifest digest. Exclude build scripts. Keep `#[cfg(test)]` modules in the test harness. Check time and task aliases, timestamp ranges, reference counts and wake behavior. Stop on `totality-waker` when totality was requested.

If `resolution.sha256_adapter` is present, compare the support template digest, manifest, lockfile, resolved sha2 0.10.9 dependency and configuration. Check the byte results independently, including chunk boundaries. Report the portable implementation and its limits. Never carry over certification, totality or an authored proof through this adapter.

For host operations, review environment encoding and startup values without logging their contents. Check file creation flags, buffered writes and process exit effects. For synchronization, check guard lifetimes, blocking, poisoning and panic behavior. Stop on `totality-sync` when totality was requested.

For `resolution.process_host`, list affected signatures and compare both template digests. Require an explicit Rattle host. On Rust return, inspect the standard Command binding and validate only with a reviewed synthetic child. Check environment inheritance, byte arguments, stream ownership, resource limits and process errors. Keep totality and proof requests strict.

For child handles, trace every return path to a wait and check pipe blocking and cancellation. A syntactic wait site cannot guarantee reaping. A single-file binary can bind a hosted main to real commands. Keep library projection explicit with `--crate`. Check stdin, stdout and stderr ownership for extended command hosts. Diagnostic formatting can change.

For `resolution.json_adapter`, verify the pinned default features, sorted object keys and finite numbers. Check resolved `json!` aliases, evaluation order, duplicate keys, UTF-8 paths and ownership after interpolation. Use the forward package's `adapters/serde_json.rs` in the original caller. Check conversion failure, missing keys, nulls, pointer escapes and mutation of non-objects.

For `resolution.json_operations`, compare compact output byte for byte with the original on representative values including control characters, negative zero and numeric boundaries. For `from_value`, check the destination derive, nested records, optional fields, rejection of unknown keys and ordered arrays. Error text can change. Restore omitted field aliases, defaults and any named default functions from the recorded original modules before using the full Serde API.

For threads and channels, inspect scope lifetimes, captured values, panic behavior, endpoint clones, capacity, disconnects, timeouts and blocking. Check each declared path and field before relying on filesystem queries. Resolve package-relative overrides within the owning Cargo manifest. Review wildcard trait imports for ambiguous dispatch.

For selected stream functions, inspect the retained I/O traits and aliases, including imports as `_`. Check the generated `//library/std` dependency. Review short reads, seeking, blocking and errors. A stream trait can call unconfined I/O. Stop on `totality-io` and preserve the requested proof strength. For ambiguous methods such as `bytes` or `lines`, identify the receiver and use qualified calls when necessary.

For `std::fs`, keep safety mode and refuse a requested totality claim. Check both errors when iterating over `read_dir`, including failures on individual entries. Use only trusted ordinary files and directories, including all link targets. Review truncation, removal, special files, races and failure effects before any execution.

Review `resolution.unwind_host` and `shared_error` together. Supply the original shared error type and keep panic recovery inside an unwinding Rust callback. Check ordinary errors, eager fallback effects and debug assertion settings. Never claim that a native Rattle abort can unwind.

Build `adapters/zip` and `adapters/serde_json_owned` separately with locked dependencies. Check the ZIP backend, raw names, links, read limits and error types. For `from_slice_owned`, compare parser errors and validation on the original bytes. Review the companion Serde 1.0.230 pin against the input lock and check allocation-sensitive vector callers.
