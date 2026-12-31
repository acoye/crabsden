# Rust source selection

For a complete target use [`--crate`](targets.md). It retains module scope,
immutable statics, explicit crate imports and supported tests. Inside blocks
it retains constants, functions, types, structs, enums, immutable statics,
traits and implementations. Local items can refer to siblings declared
later. They cannot capture an enclosing local variable or generic parameter.
Crabsden checks the argument of a qualified `core::pin::pin!` or
`std::pin::pin!` as an expression, including nested macro calls.
Whole crates can retain `#![no_std]`. Review prelude differences and select
Rattle dependencies explicitly. `--core-only` leaves out the standard library.
For local Cargo packages use [workspace mode](targets.md#translate-a-dependency-graph).
In safety mode
async functions, blocks, awaits and literal-format printing are available.
Totality of every poll alone cannot establish completion of a future. Crabsden
therefore declines a totality request for async code and for printing.

Whole-target safety mode and [module selection](modules.md) accept literal module-level `thread_local!`
declarations with the standard library from Rust 2018 onward. It checks
types, ordinary and const initializers, visibility, documentation and lint
attributes, retaining the original Rust macro. Conditional declarations,
unsupported attributes, shadowed names, totality and core-only targets
are rejected. Review initializer recursion, destructor dependencies and
panic behavior. Rust compilation alone cannot establish Rattle's cleanup
rules.

For [cross-module selection](modules.md), start at a crate root or at a file
belonging to a Cargo target or a supported standalone tool. Its declarations
can be rewritten and reformatted.
The byte-preservation rules below apply to the single-file path.

The single-file projection reads one Rust source file. Whole-file mode validates the
file and preserves its bytes. Single-function mode starts at a named top-level
free function, follows explicit paths in signatures and bodies, and emits the
referenced declarations in source order. The selected function becomes public.
Local declarations keep their visibility. Structs and enums bring trait impls
and inherent impl blocks with a referenced member. Member references are
followed across retained blocks. Impl blocks and most import groups are
preserved as units. Comments within retained
source, doc comments and standalone comments next to retained declarations are
carried through when they can be separated from an omitted item.

When a selected function fails path resolution or shares an import
group with unrelated filesystem calls, Crabsden can separate
top-level branches of a private, unannotated `use std::{...}` group. A
helper using `std::path::Path` can then be selected independently of a
neighbor using `std::fs`. Nested groups stay together. The retry requires
known standard paths, an unshadowed root and no wildcard. Potential
method dependencies retain the relevant I/O trait. Whole-file selections
still check every import. For `as_chunks` and `as_chunks_mut`, check the
nonzero array width when requesting totality.

Single-function and batch selection also resolve block-local functions,
constants, immutable statics, type aliases, structs and enums. Their names
are in scope throughout the block. A helper cannot capture a local variable
or generic parameter from the enclosing function. Block-local traits and
impls require whole-target mode. An unshadowed outer `#[rustfmt::skip]`
stays attached to its declaration.

## Select one Rust test

Use `crabsden to-rattle INPUT --function NAME --out preview` to select
an ordinary, non-generic, zero-argument `#[test]` returning unit. The CLI
resolves its module first. It preserves the test's visibility and recognized
test attributes, including a bare `#[ignore]` or `#[should_panic]`. A
panic-expected test is incompatible with `--total`. An ordinary Anneal
request cannot supply a test's specification.

Crabsden links the projected library and its test harness with stable Rust.
It never executes the harness. Check `test_harness.function`, `compiler`
and `rust_sha256` in the migration report. A Rattle verification must also
produce the separate test theorem recorded as `test_harness.theorem_sha256`.
The lower-level `forward::lower` API has no harness check and does not
accept this selection. An integration target can import the public library
of its own package under the [module resolution rules](modules.md).

## Standard bindings and error types

The selector recognizes `core::ptr::eq` and `std::ptr::eq` with two
arguments and inferred types, including through namespace aliases.
Review the pointees. Rattle's function requires sized types and compares
addresses. Rust equality on wide pointers also inspects metadata.
An address comparison alone establishes no value or allocation identity.
The namespace does not grant access to raw memory operations.

For `to_radians` and `sin_cos`, the selected receiver must resolve to
a floating-point value. A checked `let Some(record) = input else ...`
can expose the declared fields of an `Option<&Record>` argument. Check
exceptional inputs and target-specific rounding. Run
`cargo test --locked --test forward_identity --test float_adapters`.

The selector recognizes the I/O types `Error`, `ErrorKind` and `Result`,
including through module aliases in a Cargo graph. Supported stream
imports include `Read`, `Write`, `Seek`, `BufRead`, `Cursor`, `SeekFrom`,
`IoSlice` and `IoSliceMut`. The selector also follows standard input,
output and error handles and their lock types. Review the lifetime of
each lock, redirection, short writes, flushing and UTF-8 input errors.
Selection follows trait aliases and local
re-exports, including imports as `_`. A retained stream trait can dispatch
to blocking I/O, so totality requests stop with `totality-io`. Use a
qualified call or an explicit receiver type for ambiguous methods.
Known string slices retain their inherent `bytes`, `lines` and `split`
methods across trimming and checked prefix or suffix removal. Both parts
of a `split_once` or `rsplit_once` pair can carry that information through
`?` or `unwrap_or` with a known string pair. The resolver checks the
initializer before applying the new bindings. Rebinding the name to a
different type clears that information.

The generated BUILD declares `//library/std` for standard imports,
recognized prelude types, macros that require it and selected tests.
Review the report and run the Rattle verifier before assuming library
compatibility. Arbitrary host streams remain outside selection.

For ordinary files and directories, safety mode recognizes selected
`std::fs` reads, writes, metadata, copying, renaming, directory traversal,
creation and removal. `File::open` and `File::create` support metadata
and synchronization. The resolver follows aliases and the two separate
failure points in `for entry in read_dir(path)? { let file = entry?; }`.
It checks the receiver before accepting `file.file_type()?.is_file()`.
The selector follows `File::options()` and `OpenOptions::new()` through
read, write, append, creation and truncation flags. It recognizes
`BufReader` and `BufWriter` on known receivers. Review buffer flushes,
short transfers and any direct access to the underlying stream.
Raw handles and external wildcard imports remain outside this subset.
Filesystem operations can block, so a totality request fails with
`totality-io`. Inspect path conversions, the open preconditions, permission
changes, truncation and effects on failure. Rule out devices and special
files even through symlinks or races. Rattle's filesystem model excludes
such files from its memory safety guarantees.

Selected `std::env` reads include arguments, variables, temporary and
current paths, the executable path and path lists. Rattle reads immutable
startup data. Check Unicode errors, empty path components and the trust
boundary for environment values. The supported `std::process` operations
include `id`, `exit` and `ExitCode`. An explicit exit can skip destructors
across threads. Check buffered writes and the low byte of the exit status.
Mutating the current process environment remains unsupported. A selected
function can use an [explicit command host](modules.md#command-hosts)
to prepare a separate child environment or request execution.
Partial host operations stop a totality request with `totality-io`.

Selected functions may use duration constructors, timestamp differences,
checked arithmetic on supplied time values and a subset of safe `Arc`
operations. Check target ranges, allocation and reference counts. The
selector follows import and type aliases. It uses parameter and local
bindings to recognize time methods and `Waker` dispatch, including iteration
over `impl IntoIterator<Item = Waker>`. Requesting totality on that dispatch
fails with `totality-waker`. Typed `Instant` and `SystemTime` reads via
`now` or `elapsed` require safety mode. Review clock availability,
monotonic saturation and wall-clock adjustments. A direct metadata
lookup can supply the receiver of an `and_then` callback. Raw `Arc`
operations remain outside these paths. Whole-target preflight also
reviews visible clock and standard-stream paths, including qualified
calls. This is a syntactic check. Review cross-file aliases separately.

Selected IPv4 and IPv6 values support construction and address queries.
Check parsing, canonical formatting and range predicates on the target.
A possible IP parser in a total selection stops with `totality-address`.
Accepting an address does not authorize network access.

The Rust dialect supports selected operations on `Mutex`, `RwLock`,
`Condvar`, `Barrier`, `Once` and `OnceLock` with their guard and result types.
Resolution uses known receivers, including record fields and aliases.
Rattle aborts on panic. Review any Rust recovery from poisoned locks,
guard lifetimes, progress, timed waits and spurious wakeups. A totality
request stops with `totality-sync`.

The selector also recognizes integer and
boolean atomics, orderings and fences. Check the target width and ordering
obligation in the report. Rattle reads acquire and writes release even
when the source specifies relaxed ordering. A Rattle proof can therefore
depend on stronger ordering than Rust provides.

For `Option::get_or_insert`, review the eager evaluation and destruction
of the supplied value even when an entry already exists. The selector checks
effects in that argument. It recognizes `is_multiple_of` on unsigned
integers, where zero is a multiple of zero. For `split_at_checked`, a
slice index must be in bounds and a string index must also lie on a UTF-8
boundary. Check the returned `Option` on both failures. The formatter
case for `write_str` requires a known `std::fmt::Formatter` receiver.
Matching a method name alone cannot establish its implementation.

For module selections Crabsden can translate a non-generic struct or enum with
`#[derive(Debug, thiserror::Error)]`. The owning manifest must directly
declare `thiserror = "2"` and an explicit edition of 2018, 2021 or 2024.
Use literal messages with one reference at most per field, such as
`{name}`, `{stage:?}` or `{0}`. Named fields, unit forms and one-field
tuples are supported. Scalar types include integers, booleans, characters,
`String` and `&'static str`. Local data can use Debug or an explicit,
unambiguous implementation of the standard Display trait.
The field named `source`, a bare `#[source]` or a single-field `#[from]`
can refer to `std::io::Error`, another modeled error or a standard
`Arc` of a modeled local error. Ordinary shared sources downcast to the
`Arc` itself. A transparent
wrapper forwards both display and the wrapped error's own source.
Duplicate conversions and uncertain method dispatch stop selection.
Crabsden generates explicit `Display`, `Error` and applicable `From`
implementations and resolves their dependencies. It records the manifest digest
in `resolution.sources`. No dependency code runs. Inspect workspace patches,
the lockfile and any Cargo source overrides separately. They can change the
actual dependency. A [selected function can omit unused Serde implementations](modules.md#serialization-outside-the-selection).
Other custom derives still require manual translation.

### Unix metadata and directory callbacks

For `std::os::unix::fs`, use an explicit `MetadataExt` or
`PermissionsExt` import, including a checked alias. The selector checks
the receiver and preserves the trait needed by
`Permissions::from_mode`. A `mode()` call on metadata and one on
permissions need different traits. Review devices, inode identity,
timestamp units and access bits on the target. For `symlink` check
the interpretation of relative targets and the possibility that a
later lookup traverses a replaced directory. Filesystem operations
retain their safety obligations and reject totality requests.

The iterator from `read_dir` becomes available after handling the outer
result. Its `map` callback still receives a result for each directory
entry. Handle that error before using the entry path. The validator
also tracks known success types through `map_err` on selected time
and filesystem operations. A declared vector of timestamps carries its
element type into `retain`.

After `?`, a direct local function returning `Result<Record, Error>`
can supply the declared field type, such as a `Duration` used for
`as_nanos()`. A single-parameter alias must put that parameter directly
in the success position. Shadowing, a different success type and a
generic function invalidate this inference. Successful `current_dir()`
and `current_exe()` calls supply a path for operations such as `join`.
`std::env::temp_dir()` returns a path directly. A match on a checked
filesystem or location result can preserve the successful payload
when one unguarded `Ok` arm returns the binding unchanged and every
error arm returns from the function. An unconditional error fallback
is mandatory. A shadowing callable or variant invalidates the inference.
Check host effects separately. Run
`cargo test --locked --test forward_unix --test forward_data --test forward_result_receivers --test forward_result_match --test forward_temp_dir`.

### Returning an error with an external payload

Safety-mode selections can generalize `#[from]` tuple variants for
`serde_json::Error`, `zip::result::ZipError` and `png::DecodingError`.
The affected functions,
error enum and any supported local wrapper gain a type parameter per
external payload bounded by `std::error::Error + 'static`.
For a selected `validate` returning `Result<u16, Issue>`, call
`validate::<serde_json::Error>(input)` and use `Issue<serde_json::Error>`
to restore the original payload, conversion and source downcast. The
standalone projection has no JSON dependency. A different type argument
chooses a different error API. Check resolved features and Cargo settings
when integrating the selected function.

Review `resolution.error_parameter` for the first payload and `additional`
for the remaining arguments in order. Specialize every listed function
and the optional `wrapper`. The manifest and lock digests bind thiserror
2.0.21 with its matching derive crate and the relevant pinned dependencies
(serde_json 1.0.154, zip 4.6.1 and png 0.18.1). Crabsden follows direct `Result`
calls, compatible `?` propagation and one local wrapper. It checks which
conversions actually supply errors, including supported file operations.
For [native directory readers](modules.md#native-filesystem-operations),
check both the caller's host argument and the error parameters on each
recursive call. The [filesystem tests](../tests/foreign_filesystem.rs)
cover the first I/O failure, receiver mismatches and evidence that must
remain local to a single branch.

On a known slice, a direct `map` followed by
`collect::<Result<Vec<_>, Issue>>()` keeps callback failures separate
from the enclosing function's `?` conversion. The receiver can use
`iter`, `windows`, `chunks` or `chunks_exact`, including a slice bound
by an earlier `split_at`. An explicit error type and unambiguous method
dispatch are required. Check the first failing element and whether
subsequent elements are evaluated. See
`cargo test --locked --test foreign_error_paths`.

An enclosing enum can introduce a distinct payload of its own. Append
`wrapper_payloads` in order after the inner arguments on the wrapper
and only on the functions named in `wrapper_functions`. For example,
an outer PNG error can wrap an inner JSON and ZIP error. Keep the two
inner arguments on inner helpers and supply all three on the outer
caller. Check each direct `?` in its own return context. An async block
or closure has its own residual type.

Overlapping generic `From` implementations are invalid Rust. Where the
selected calls do not use them, `omitted_from` lists the affected foreign
variants. Use an explicit variant constructor at the integration boundary.
Do not rely on an omitted automatic conversion. Unknown residuals or
dispatch, test harnesses, totality and authored Anneal contracts stop
this transformation.

For a classifier that matches and rewraps an existing family of errors,
inspect `resolution.error_parameter.related`. Each entry gives the
qualified declaration and its ordered arguments. The same foreign cause
retains one identity through different parents. A shared `Arc` can be
cloned without imposing `Clone` on the payload. Check `omitted_from`
on each declaration. Direct `map_err(Outer::Variant)` requires a
matching constructor and known result type. Arbitrary callbacks and
inspection of an opaque payload remain unsupported. The synthetic
tests in `cargo test --locked --test foreign_error_paths` exercise
distinct and repeated causes, source chains and rejected conversions.

### Thread and channel effects

The Rust dialect supports `std::thread::{scope, spawn, sleep, yield_now,
available_parallelism, current, Builder}` for safety selections. Crabsden
tracks a builder, a thread and ordinary and scoped join handles through
resolved calls and bindings. Inspect names, stack sizes, spawn failures,
thread references and join results. Shadowed receivers need fresh type
evidence. A scope callback must
receive the actual scope for a method call to `spawn`. Check capture
lifetimes, `Send`, Rattle's `Unconditional` bound and progress at joins.
A panic aborts in Rattle. Rust can receive a panic payload. Linux CPU
affinity may overestimate a container quota.

For `std::sync::mpsc`, Crabsden tracks sender, bounded sender and receiver
types through declarations and tuple destructuring. Review disconnection,
timeouts, sender clones, zero-capacity rendezvous and destruction order.
The thread and channel checks reject totality requests. For path queries
through records or arrays, check each borrowed field and the success
branch of `canonicalize`. Filesystem checks still have I/O obligations.

## Supported expressions and declarations

The supported subset covers safe free functions, constants, type aliases,
structs, enums, traits, local impls, lexical bindings and ordinary control flow.
It includes explicit imports from supported standard library modules and a small
set of standard macros with inspectable arguments. Explicit standard imports
inside a block apply throughout that block and its children. The source must use the Rust
prelude and have no build-dependent declarations in the retained unit. Whole-file
validation includes every declaration. Function inspection applies the same
selection rules per function, including relevant dependency errors.

Literal format strings in `format!`, `format_args!`, `write!`, `writeln!`, and
supported assertion and panic macros can refer to values in scope. For example,
`format!("{value:width$.digits$}", digits = precision())` follows `value`,
`width` and the call to `precision`. Explicit labels take precedence over implicit
captures. Doubled braces are literal. A missing capture points to the format
literal. The checker visits each argument expression and follows the implied
`write_fmt` call of the writing macros. Unknown macros and computed format
strings remain unsupported. Argument counts and formatting traits are compiler
checks.

The source checker reports unsupported constructs at their input locations.
Examples include unsafe code, foreign ABIs, raw pointers, module declarations,
implicit or unresolved glob imports, external crate dependencies, environment macros and
conditional compilation in retained code. An unrelated conditional sibling can
be omitted when it supplies no selected declaration. Item-position expansions
and implicit macro imports can affect the whole scope and prevent selection.
Whole-target mode permits one narrow raw-pointer signature. A safe free
function of the form `fn empty(data: *mut u8, len: usize) {}` can keep its
parameters when its body is empty. The exception permits no pointer use.
File access, compiler invocations and proof checking belong to the separate
package verification steps.

Method screening uses retained declarations and known standard method names,
including common numeric, string, slice and path operations. The path and OS
string types do not require importing filesystem or environment modules.
The Rust and Rattle compilers resolve types, trait dispatch and complete syntax.
The projection keeps executable expressions intact, including indexing, scalar
arithmetic, loops and explicit panics. Totality mode lists likely proof work
from the AST, such as index bounds, arithmetic preconditions, loop measures and
cycles of direct calls. The list is advisory. The compiler's verdict determines
whether the generated package meets the requested goal.

The selected function may receive a supplied `ensures` proposition. The clause
writer preserves executable source and checks that the proposition stays within
one balanced clause. The Rattle compiler parses the AnTT and judges the proof.

Run `cargo test --locked --test forward` for the selection and rejection cases.
