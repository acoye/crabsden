# Selection, resolution and error types

Read the entries that match a key or operation in your report.

For `error_parameter.json_from_slice`, check the pre-parse validation and the mapped error variant. The `adapters/serde_json_parser` companion restores the owned parser interface under `original`. Review the yanked Serde 1.0.229 pin before using its lockfile. For `json_operations` containing `serialize_argument`, keep the serializer in the original caller and pass `&CrabsdenJsonArgument(data)`. This route uses a trait in place of the owned value tree.

For block-local enum imports, check every qualified constructor and pattern throughout the block, including statements before the import. Check for collisions with prelude names. Test compact and pretty output for `value_debug`.

For pointer equality, verify both pointees are sized and check address semantics on the target. For a floating-point method reached through an optional record, trace the field type and compare the target's rounding and exceptional inputs.

When checking a fallible iterator, verify both the error chosen inside the callback and the enclosing conversion. Test successful collection, the first failure and short-circuiting. For a filesystem match, verify that the success arm returns its binding unchanged and every error arm exits.

For literal `thread_local!` declarations use standard-library safety mode. Module selection follows referenced keys individually. Check each retained initializer, const mode, dependency, borrow and destructor registration order. Confirm that any `super::*` or local glob resolves to a unique accessible declaration. Review inherited private fields in struct updates. Confirm the Rattle result separately. A Rust round trip alone cannot establish the source proof.

For selected helpers using grouped standard imports, check which branches and extension traits remain. A path-only helper can be isolated from unrelated filesystem operations. Verify that every original test and proof context still resolves. Check for private types in exported signatures. Use a separate Cargo target directory for each independently generated batch to avoid reusing identical unit names.

Inspect `resolution.serde_omissions` before accepting a function slice. Verify the source and item hashes, attribute ranges, retained derives, original dependency and method dispatch. An `implementation` entry covers a whole handwritten impl. Report omitted APIs explicitly. Restore the original impls, imports and derive metadata before checking serialization. Do not transfer an Anneal claim through a Serde omission.

When selection depends on unused imports, inspect the lockfile digest in `resolution.sources`, dependency edges, registry checksums and Cargo overrides. Verify that constructor calls and prelude `Result` still resolve correctly. Review eager argument evaluation in `get_or_insert`, UTF-8 boundaries in `split_at_checked`, zero divisors in `is_multiple_of` and the formatter receiver for `write_str`.

For `resolution.error_parameter`, check the first argument and ordered `additional` entries against the lockfile. Specialize each listed function, the enum and optional wrapper with those error types. Append `wrapper_payloads` only to the wrapper and `wrapper_functions`. Check each residual in its own return context. Test display, source and downcasting. Report each `omitted_from` variant and use explicit construction where needed.

For `resolution.renamed`, check the generated name against the original qualified declaration. Compare aliases, patterns and function values on both sides. For `resolution.cargo_context`, supply a static `CrabsdenCargo` with the original build strings, using the reported fields and affected functions. Never capture the migration environment or commit those strings. Review executable paths before use.

For error classifiers, follow `resolution.error_parameter.related` in declaration order. Preserve one type for a shared cause, check each omitted conversion and test the original source chain. For Unix metadata and permission methods, verify the receiver and extension import. Check both layers of directory read errors and the target of any symbolic link.

For Rust integration targets, distinguish the test's `crate` from its package library in `resolution.modules`. Check the explicit Cargo edition, public re-exports, inactive test-only library code and transitive method references. For modeled `thiserror` 2 structs and enums, check the manifest digest, actual dependency and overrides. Compare named fields, debug formatting, transparent source chains and conversions. Review atomic ordering differences and platform I/O errors before relying on a Rattle verdict.

For a selected Rust test, check `test_harness.function`, compiler and Rust source digest. A successful link does not run the test. Require the additional `test_harness.theorem_sha256` when reporting Rattle verification. Preserve ignore and panic expectations. Report test selections separately from production code.

For module selections compare `resolution.selected`, `resolution.modules` and every path and digest in `resolution.sources` with the intended crate. Review rewritten aliases, visibility, method dispatch and import scope. Reject unexpected source drift. Count unique input file and function pairs when reporting coverage. Separate single-file gains from actual multi-file selections.
