# Selecting a function across Rust modules

The [units example](../examples/units/main.rs) converts a byte to a rounded
percentage. The selected function imports a constant and a helper under an
alias. Try it from a Crabsden checkout with fresh destinations.

```sh
crabsden inspect examples/units
crabsden to-rattle examples/units/main.rs --function crate::readout::percent --name units --out preview
crabsden to-rust preview --name units --out projection
cargo +stable build --locked --offline --manifest-path projection/Cargo.toml
```

The generated function calls `crate::rounded` with `crate::FULL_SCALE`. Look
in `preview/migration.json` for the selected path, all three modules and a
SHA-256 digest for each of the three source files. The original executable's
`main` and tests are outside the selection.

## Choosing an input

- From the root file, use the function's declaration path, such as
  `crate::readout::percent`. This also works for inline modules. A package
  directory selects `src/lib.rs`. Pass custom library and binary roots as files.
- From the defining file, use a bare name such as `percent`. A self-contained
  unit takes the single-file path. When it needs another module, the resolver
  looks for one owning Cargo target or standalone program. Select explicitly
  from the intended root
  if several targets share a file. Without a manifest, start from the root file.
- In library code use `crabsden::project::convert` for file access. The
  string-based `crabsden::to_rattle` has no filesystem context. Whole-file
  conversion still requires a self-contained source unit.
- `inspect` and `batch` count file-level free functions. A function inside
  an inline module can be selected explicitly without increasing that count.
  A second diagnostic on an excluded function describes the module attempt.

## What gets resolved

The loader reads Cargo target declarations with [toml](https://docs.rs/toml/)
and parses source with [syn](https://docs.rs/syn/). The graph stores each
module's path, source file, attributes and item syntax. The resolver follows
`crate`, `self`, `super`, declared submodules, explicit grouped imports,
aliases and re-exports. It tracks local bindings, follows constants and
types, and retains relevant impl blocks. It resolves paths before moving
items into a single library. Ambiguous source imports stop selection.
It accepts inline modules, `name.rs`, `name/mod.rs` and simple literal
`#[path]` overrides. For a named Cargo package, leading parent components
can climb from the declaring file's directory to the package root. The
resolver rejects symlinks, crossing another package manifest, ambiguous
inline locations and attempts to leave the package. Loose files and
standalone scripts retain their own directory boundary.

An unconditional wildcard such as `use super::*` may import ordinary
bindings from a directly named local module. Crabsden tracks the original
declaration and effective visibility along every route. Two routes to
one declaration can agree. A reference with two distinct origins fails.
An explicit declaration can shadow a compatible imported name. External
globs, cyclic routes, uncertain namespaces and possible trait or macro
imports stop selection. A Cargo integration test can use a wildcard on
its own package library when the public declarations resolve unambiguously.
An imported trait that might change method dispatch stops selection.

A block may also contain one local `use Phase::*;` on a resolved enum
with unit and tuple variants, including an alias for an enum in another
module. Crabsden qualifies constructor expressions and patterns throughout
the block, including uses before the import. For example, a variant named
`None` inside the block can coexist with `Option::None` and an unqualified
prelude `None` outside. Conflicting bindings, nested wildcards, conditional
variants and struct variants stop this route. The reviewed
`serde_json::Value::*` import uses the same visibility and scope checks.

The resolver checks field access on a named
struct literal against its own declaration, including inherited fields
in a functional update. It keeps conservative checks for inferred owners.

The graph indexes literal standard `thread_local!` declarations one key
at a time. Only referenced keys and their initializer dependencies survive.
The output uses a separate invocation per key and qualifies direct key
accesses. Review `with` and `try_with` callbacks for reentrant borrowing
and destructor order. Unknown macros, conditional keys and key escapes
are rejected. If an unread module might export an overriding macro,
an unqualified invocation is ambiguous. Explicit `::std::thread_local!`
can still resolve when the standard library name is unshadowed.
A retained key precludes a totality claim.

Outside `src`, `tests`, `examples` and `benches`, the resolver also looks for
standalone tools under the nearest package manifest. It scans ordinary Rust
files in the defining directory and its ancestors up to that manifest.
A tool must have a unique plain `main` and declare the path to the selected
file. Build scripts are excluded. Standalone tools cannot inherit modeled
dependencies from the package. Check the manifest digest and use the exact
tool file as the root of a qualified selector if several tools share code.

An external module with exactly `#[cfg(test)]` can contribute to the
built-in test harness. The gate stays on its retained items. A normal
selection cannot activate the test-only module.

An integration test or a helper in its target can use the same Cargo
package's library through its public name. The resolver reads conventional
test roots and explicit `[[test]]` declarations. It requires an explicit
package edition of 2018, 2021 or 2024 and no target edition overrides.
For example, the default library name for `number-kit` is `number_kit`.
The evidence distinguishes `crate::detail` in the test from
`::number_kit::detail` in the library. Each side resolves `crate` and
`super` against its own root. Private library bindings, test-configured
library declarations, shared target roots and conflicting dependencies
block the cross-target lookup.

When flattening a retained inherent impl, the resolver follows named
methods and constants until no more references appear. It retains
matching names across types, methods containing possible declarations,
and whole trait impls. For example, a call through `write!` can require
an inherent `write_fmt` even though the method name never appears.
Standard derive names are checked in the macro namespace. A type named
`Debug` alone does not shadow the built-in derive.

For a concrete struct, direct `self` field access is checked against the
defining module's visibility. A projection like `self.parts().0` can use
the tuple return type of an exact inherent receiver in the same impl.
Byte strings and literal ranges do not make a private `contains`
method on an unrelated user type reachable. Unknown receivers retain
conservative visibility checks. Constructing
a tuple struct through `Self(...)` must also respect field privacy.

A mutable syntax visitor rewrites paths. [quote](https://docs.rs/quote/)
emits the result, and [prettyplease](https://docs.rs/prettyplease/) formats
it when re-parsing gives the same tree. Ordinary comments and formatting
can be lost on this path. Scope restrictions can change when declarations
move into the output crate. Review every exported type and function.

The resulting Rust goes through the [forward checks](forward.md). Projecting
the Rattle output back to Rust must reproduce that selected syntax. This
comparison begins **after** path rewriting. Compare the original with the
generated program on representative inputs as well. Rust compilation alone
cannot establish that a method still dispatches to the same implementation.

## Serialization outside the selection

For a selected function, Crabsden can omit Serde 1 derives on a concrete
struct or enum in its dependencies. The result lacks the serialization API.
This route requires a direct `serde = { version = "1", features = ["derive"] }`
dependency in a standalone package, explicit 2018 or newer edition,
unambiguous paths and no workspace, patches or target overrides. It
recognizes simple container metadata for transparent wrappers, named
structs denying unknown fields and renamed unit variants. A named field
on an otherwise plain deserializable struct can omit a scalar default and
an optional nonconflicting alias. A named Boolean default must resolve to
a same-module function that returns a literal without arguments. Keep
these functions with the recorded attributes for restoration. Other
custom hooks and ambiguous dispatch stop selection, as does an
applicable Anneal request. An unresolved import in a caller scope can
provide an extension trait. Such calls stop selection unless the resolver
can establish independence, for example on a known integer field with
an inherent saturating operation.

The same dependency checks apply to a separate handwritten
`impl Serialize for T` on a concrete local type. The impl must be
unconditional, with one safe `serialize` method and no nested declarations
or macros. A reference to a serialization method stops selection.
This rule does not cover handwritten deserializers or blanket impls.

For some imports in the caller, the resolver can rule out a change in
method dispatch. It recognizes selected concrete types in `flate2`,
`sha2::Sha256`, `serde_json::Value` and the `json` macro. For
`sha2::Digest`, `serde::Serializer` and `serde::ser::SerializeStruct`,
it checks for conflicting member names, including associated items.
A call to `new` in the presence of `Digest` needs independent constructor
resolution. These rules do not supply implementations of the imported APIs.

That decision requires an unambiguous dependency edge, registry source
and checksum in the package lockfile. The reviewed versions are
`flate2` 1.1.10, `serde_json` 1.0.154, `serde` and `serde_core` 1.0.229,
and `sha2` 0.10.9 through `digest` 0.10.7 and `crypto-common` 0.1.7.
Only the relevant entries are required. Shadowing, renamed dependencies
or an ancestor Cargo configuration can block the selection. Check the
lockfile digest in `resolution.sources` and review any external Cargo
configuration separately.

When flattening modules would bring a local `Result` alias into an
unrelated scope, the selector can qualify that scope's prelude
`::core::result::Result`. It keeps the original local alias in its own scope.

Review `resolution.serde_omissions` before using the pair. Each record names
the type and file and includes the declaration digest, original attributes,
their hashes and any retained derive syntax. Byte ranges are half-open in
the original UTF-8 file. A record with `implementation` set to
`serde::Serialize` spans the whole omitted impl and has no attribute edits.
Check the manifest, declaration and source hashes. To restore
serialization, recover any omitted impls, imports, named defaults and
attributes on the original declarations and fields. Enable the dependency and check behavior
with the original package. A compiled function pair gives no evidence about
the wire format or the full original type's trait implementations.

## Owned JSON values

A selection reading an owned `serde_json::Value` can use
`CrabsdenJsonValue` with sorted object keys, vectors, strings, booleans,
nulls and checked `CrabsdenJsonNumber` values. Check `resolution.json_adapter`,
the manifest and lock digests. The resolver checks the pinned default
dependency, 1.0.154 or 1.0.157 for eligible value-only configurations.
Feature overrides, registry patches and aliases need separate review.
Do not assume other features such as arbitrary precision or insertion order.

The generated Rust library uses the standard library. The forward package
also contains `adapters/serde_json.rs` for callers with the reviewed
dependency. Import `CrabsdenJsonValue` and `CrabsdenJsonNumber` from the
projected library into the module containing that adapter. Use
`from_serde_json(&input)` and handle `None` if a number cannot be
represented, then use `to_serde_json(&tree)` for the reverse conversion.
Limit input depth. Check integer boundaries, floating-point conversions,
JSON pointer escapes, and the difference between a missing key and null.
Byte parsing and pretty printing stay outside the selection.
The [compact encoder and record reader](#converting-owned-json) support
specific conversions. Run `cargo test --locked --test json_value` for
differential tests against the pinned library.

The module graph can also resolve a pinned `serde_json::json!` constructor
or its import alias. Check literal string keys, nested arrays and objects,
nulls, booleans and fixed-width integer ranges. Interpolations require
known types or an inspected expression such as `format!`. Borrowed inputs
stay usable. Values are evaluated in source order, including overwritten
keys. The last duplicate wins. Dynamic keys, custom serializers and
unknown macros stop translation. Run `cargo test --locked --test local_macro_effects`
to check duplicate keys, side effects, aliases and refusals.

Resolved interpolations include borrowed values, UTF-8 paths, selected
collections of paths, byte arrays of lengths zero through 32 and
`Map<String, Value>` under the sorted-key configuration. A path with
invalid UTF-8 fails during construction. String indexing can insert into
an object or promote null to an object. Mutating a different value kind
can panic. Compare these effects before reusing a test or a fixture.

### Converting owned JSON

Inspect `resolution.json_operations` for direct, checked operations.
The generated Rust remains independent of Serde. The resolver checks
the selected dependency edges and registry digests in the original lockfile.

- `to_string` and `to_vec` accept a known JSON value, including a borrowed
  parameter or a resolved constructor result. Compact output sorts keys
  and preserves escaping, integer ranges and the sign of negative zero.
  The checked formatter dependency is `zmij` 1.0.23. Verify the target's
  floating-point formatting for any bytes used as persistent identifiers.
- `from_value` consumes a tree. The destination comes from an explicit
  type argument, a typed local or a function's return type. The resolver
  checks the exact named struct, its `Deserialize` derive and the Serde
  packages at 1.0.229 or 1.0.230. Generated readers accept objects and
  exact-length positional arrays. Supported fields include booleans,
  integers up to 64 bits, strings, paths, values, vectors, optional fields
  and nested records. Missing optional fields become `None`. Extra object
  keys are ignored unless `deny_unknown_fields` applies. Custom destructors,
  field hooks and unrecognized types stop selection.

The call must handle its result immediately without inspecting the
library error. Compare success, failure and panic behavior separately.
Error text can differ. These conversions supply neither the complete
Serde trait implementation nor an Anneal proof. Reproduce the checks with

```sh
cargo +stable test --locked --test json_value --test json_objects \
  --test json_compact --test serde_field_defaults
```

### Preserve a JSON parser or serializer

The owned tree model also recognizes explicitly typed closure parameters.
For a checked block import of `serde_json::Value::*`, the `value_debug`
operation restores the library's number labels and collection formatting.

Three operations keep the external Serde implementation at the call
site. All require safety mode and exclude proof transfer.

- If `resolution.json_operations` contains `from_slice_option`, pass
  `crabsden_parse_json` from `adapters/serde_json.rs` as the final argument.
  Import the projected `CrabsdenJsonValue` and `CrabsdenJsonNumber` into
  the adapter's module. Use the original locked serde_json 1.0.157 with
  default features. The parser runs inside the original control flow,
  including a closure reading command output. Only explicit
  `serde_json::from_slice::<Value>(bytes).ok()` and its resolved aliases
  qualify. A parse error still produces `None`.
  The projected tree supports extracting an array element or string-keyed
  object member with `get_mut` and replacing it with null using `Value::take`.
  This route accepts a single nonrecursive free function. It rejects
  competing traits, unknown imports and additional dependency edges
  that could change parser features.

- If `resolution.error_parameter.json_from_slice` is true, the selected
  function has an owned result, a byte slice and a final
  `Ok(serde_json::from_slice(data)?)`. The projection keeps the validation
  that precedes the call and takes a final parser function. Its error goes
  to the original enum variant. The companion under
  `adapters/serde_json_parser` provides `original::FUNCTION` with the original
  owned result bound and restores the omitted concrete conversions. Check
  the source and lockfile before separately building the companion. This
  compatibility target uses Serde 1.0.230, patched serde_json 1.0.157,
  and ZIP 9.0.5 when the selected conversion needs a ZIP error type.
  Review differences from the older dependencies in the source lockfile.
- If `resolution.json_operations` contains `serialize_argument`, the entry
  accepts a single-use `&impl Serialize` input for
  `serde_json::to_vec(data).expect("…")`. Import `CrabsdenJsonSerialize`
  from the projection into the caller module containing
  `adapters/serde_json.rs`. Pass `&CrabsdenJsonArgument(data)` in place of
  `data`. This adapter invokes the original serializer with the caller's
  dependencies, preserving its error for `expect`. The reported adapter
  digest covers the serialization interface. No value tree is needed.

Run the integration checks with the locked dependencies available.

```sh
cargo +stable fetch --locked --manifest-path runtime/json_parser/Cargo.toml
cargo +stable test --offline --locked --test json_selected --test glob_resolution \
  --test foreign_json_parser -- --include-ignored
```

### Typed JSON records

The `from_slice_owned` operation preserves a direct call to
`serde_json::from_slice` on the original bytes. A parser passed as the last
argument returns the owned record or the original parser error. The generated
code maps failures to the original variant before validation. A supported
selection can call the constructor through a chain of direct helpers. One
borrowed validator on the same type may follow parsing.

Build `adapters/serde_json_owned` with `cargo +stable build --locked --offline`
after reviewing the dependencies. Its `original` module restores the checked
`Deserialize` derives, `deny_unknown_fields` where present and concrete error
conversion. It uses patched serde_json 1.0.157 and Serde 1.0.230, including for
inputs locked to the yanked Serde 1.0.229. Review the patch difference.

Vector inputs containing JSON trees are rebuilt from their values. Spare
capacity and allocation identity can change. If a retained helper or macro
mentions `capacity` or `spare_capacity_mut`, this adapter rejects that vector
input, even if the operation refers to a different collection. Check the
[parser regressions](../tests/json_owned.rs) for malformed input, duplicate
fields, validation and error propagation.

## Distinct names after flattening

Two modules can each define `read` and import it under different aliases.
Resolving both calls to `crate::read` would merge their behavior. The
resolver records the original declaration of each reference, allocates a
fresh name for the second helper, then repeats resolution with that map.
It preserves the selected name and avoids identifiers already present in
the selection, including local bindings and macro arguments.

Review `resolution.renamed` for the map from qualified source names to
generated identifiers. This covers ordinary functions, constants and
type aliases referring to named paths. It also covers constant patterns
and function values. An ambiguous declaration, a collision involving a
static or nominal type, or a format capture that would have to change
still stops conversion. Run `cargo test --locked --test module_renaming`
to compare the original and generated libraries across all byte inputs.

Privacy checks use the declaring type for an associated path such as
`Entry::new()`, including a resolved import alias. A private constructor
on a different type cannot supply that call. A linked library cannot
name fields or inherent methods on types declared only by its consumer.
Checks in the other direction still enforce the library's visibility.
Unknown receivers and aliases without an exact declaration keep the
conservative checks. Run `cargo test --locked --test module_members`.

## Original Cargo build inputs

In Rust, `env!` reads a string when compiling the original target.
Compiling the new crate in a different directory can change that value.
Crabsden accepts literal `CARGO_MANIFEST_DIR` and a verified
`CARGO_BIN_EXE_<name>` in supported free functions. For a binary path
the input must be a conventional Cargo integration test target with an
unambiguous inferred executable. The converter reads the manifest and
target graph. It never looks up an executable or embeds the build values.

Inspect `resolution.cargo_context.fields` for the Cargo variable required
by each field. Provide the original strings once in a static
`CrabsdenCargo`, and pass a reference as the final argument to each
function listed in `resolution.cargo_context.functions`. The
`CrabsdenCargoRef` type alias preserves the lifetime rules for existing
borrowed arguments and results. Check that the supplied strings really
belong to the original build. Treat executable paths as untrusted inputs.

Direct ordinary calls propagate this input. An affected entry point,
function value, escaping capture, unsupported target or requested proof
stops selection. A local immutable closure in a test can pass the input
when every reference is a direct call and its binding cannot escape.

If `resolution.cargo_context.test_scenario` is set, the selected plain
`#[test]` became a callable function. Its assertions remain intact.
The projected library takes arguments and cannot register that function
as a zero-argument test. To run it, add the projected Rust library as a
dev-dependency of the original project and use `adapters/cargo_test.rs`
as a separate integration test there. The adapter obtains the original
values from Cargo and supplies the real command host when needed. Review
command arguments and isolate filesystem effects before running it.

On Unix, the resolver keeps the `OsStringExt` import required by
`OsString::from_vec`, even through a renamed re-export. This preserves
non-UTF-8 bytes. An embedded NUL can be stored in an `OsString` but
cannot be passed as part of a Unix command argument. Review the
operating system boundary before invoking a restored test.

Tests with `ignore`, `should_panic`, conditional attributes or unsupported
signatures fail selection. Unaffected tests retain their existing harness.
Run `cargo test --locked --test cargo_macro_context --test cargo_test_scenarios`
to check input propagation, registration and deliberately failing tests.

## Compression streams

Module selection can follow `flate2` 1.1.10 gzip and zlib writers, a
buffered gzip reader and incremental decompression. The resolver checks
unshadowed imports and the registry dependency against the manifest and
package lock. It accepts literal calls to the `none`, `fast`, `default`
and `best` compression level constructors. Dynamic levels, indirect calls
and unverified dependencies can stop conversion.

Each function listed in `resolution.compression_host.functions` takes
an explicit `CrabsdenCompression` argument. In Rattle, supply a trusted
implementation of that interface. Its associated reader and writer
types preserve ownership, including a borrowed input cursor or output
vector. When converting back to Rust the portable library remains
generic. The generated Rattle package also contains a Cargo companion
under `adapters/flate2` with that library and a concrete `CrabsdenFlate2`
implementation. Pass `crabsden_streams::CrabsdenFlate2` as the codec.

For example, after selecting a supported function into `converted`,
inspect and compile the companion with

```sh
manifest=converted/adapters/flate2/Cargo.toml
cargo +stable fetch --locked --manifest-path "$manifest"
cargo +stable test --locked --offline --no-run --manifest-path "$manifest"
```

The companion uses an independent lockfile and default library features.
Check the source build for transitive changes or feature unification
before relying on byte identity. Review flush behavior, error mapping,
stream termination, resource limits and unread data. A selected plain
test with `resolution.compression_host.test_scenario` is registered by the
companion only. Compilation does not exercise its assertions. No codec
proof or termination guarantee is transferred.

Run the integration tests with the [portable checks](validation.md#reproduce-the-portable-checks).
The synthetic comparisons check compressed bytes, truncation, invalid
input, short output buffers, cursor advancement, flush values and the
propagation of a deliberately failing test.

## ZIP readers

For `resolution.zip_host`, pass a trusted `CrabsdenZip` last, after any
filesystem host. Crabsden recognizes the reviewed ZIP 4.6.1 source
profile. The generated `adapters/zip` crate runs the selected function
with patched ZIP 9.0.5 and can supply the Rustix filesystem interface too.
It restores concrete errors for the companion's ZIP version and keeps
I/O errors. A borrowed reader stays borrowed. Each raw or decoded entry
borrows its archive until released.
Entry metadata methods are translated only on recognized entry bindings.
Original private parameter types can restrict the wrapper to in-crate use.

Only the reviewed deflate configuration with zlib-rs is supported.
Check `zip_flate2_defaults` for additional flate2 defaults and review
the feature graph. The optional JSON error binding uses serde_json
1.0.157 with Serde 1.0.230 even when the original pinned 1.0.229.
Build the companion separately with `cargo +stable build --locked --offline`.
Review raw path bytes, links, compressed and decoded sizes, read limits,
and incomplete or corrupt entries. Compilation cannot establish a safe
extraction policy. See the [ZIP comparisons](../tests/zip_host.rs).

## PNG encoding

In safety mode a selected function can use `png::Encoder::new`, explicit
color and bit depth, `write_header`, one complete image and `finish`.
Inspect `resolution.png_host` for direct callers, operations and hashes.
Pass `CrabsdenPng018` from the generated companion as the final argument
to the listed functions. The caller still owns the choice of sink.
Review size, output permissions, partial writes and flush errors.

The supplied companion uses png 0.18.1. Check `resolution.png_backend`
against the original Cargo feature graph. A dependency on ZIP with
deflate enabled can select zlib-rs even when the PNG dependency has
default features. Unknown compression requesters stop translation.
The [synthetic tests](../tests/png_host.rs) compare bytes and failures
for both supported backends. Decoder and archive-reader calls require
separate support.

```sh
manifest=converted/adapters/png/Cargo.toml
cargo +stable test --lib --no-run --locked --offline --manifest-path "$manifest"
```

Inspect `test_scenario` before executing a generated harness. A compiled
companion gives no Rattle verdict or Anneal proof.

## Native filesystem operations

In safety mode a selected library function can delegate read-only
`rustix::fs::open` and `openat` calls to a `CrabsdenFilesystem` implementation.
For the supported call shape, `Mode::empty()` is explicit and
`?.into()` converts the owned descriptor into a file in a function returning
`std::io::Result<std::fs::File>`. Native flags keep their target-specific
values. Supported flag names are `RDONLY`, `DIRECTORY`, `NONBLOCK`,
`NOFOLLOW` and `CLOEXEC`. Private flag constants can combine them with
`union`. The adapter also obtains native error numbers from selected
`rustix::io::Errno` constants, including `LOOP` and `NOSPC`.

When the operation list contains `rustix::fs::Dir::read_from`, the
companion also implements `CrabsdenDirectory`. The selection must check
the initial iterator result and each entry with `map_err(io::Error::from)?`.
The projection keeps errors at both sites and native order, dot entries,
borrowed filename bytes and directory tests. It never follows a link
to infer the type. The entry itself must remain inside the loop.
Shadowed entries, conflicting trait methods and unchecked errors stop
selection. In a recursive reader, pass the same host through all callers.

If `resolution.error_parameter` is also present, specialize the external
payloads in the listed order. The selector checks named file producers,
metadata reads and verified inherent methods on mutable receivers before
preserving an I/O conversion. A private argument type can still require
an integration wrapper in its declaring module.

Inspect `resolution.filesystem_host` for operations, implementation hashes
and every function requiring the new final argument. Crabsden follows
ordinary direct calls. Indirect calls, delayed closures, opaque uses and
other combinations that cannot transport this argument stop selection.
The host is a trusted dependency. Protect caller-supplied paths and
directory handles and review symlink handling before running a program.
Opening relative to a descriptor alone does not establish confinement.

On Unix use the generated `crabsden_filesystem::CrabsdenRustix` value
from the companion package. It uses rustix 1.1.6 with the `fs` feature.
The selector checks the input manifest, dependency edge, lock entries
and incoming requests for rustix. Check the source target, build flags and
external Cargo configuration too. The generic projection compiles separately.

```sh
manifest=converted/adapters/rustix/Cargo.toml
cargo +stable build --locked --offline --manifest-path "$manifest"
cargo +stable test --locked --test filesystem_host --test foreign_filesystem -- --include-ignored
```

## Command hosts

The pinned Rattle library lacks `std::process::Command`. When a selected
free function uses this builder, Crabsden lifts it to a type parameter,
`CrabsdenHost: crate::CrabsdenCommand`, on that function and its direct
callers, including resolved inherent methods on concrete records.
Resolved aliases refer to the same builder. Inspect
`resolution.process_host` for the affected functions and the SHA-256
digests of both support templates. A Rattle caller must supply a trusted
implementation. Report these as functions with a host dependency.

The interface covers construction, argument and environment lists,
working directory, inspection, file redirection for stdout and stderr,
status and captured output. The Rust projection matches the generated
interface structurally before adding the standard implementation. For a
builder created inside `capture`, call
`capture::<std::process::Command>(program)`. Execution starts only when a
caller asks for status, output or a spawn. Argument and environment getters use
temporary vectors of borrowed values. Exit results retain success and the
optional code. Review platform strings, permissions, environment, streams,
signal exits, blocking and output size. Pipelines and sandboxing are
outside the interface.

The extended interface accepts `Stdio::inherit`, `null`, `piped` and
`from` on a known file for stdin, stdout and stderr. It uses actual Rust
streams on return. A selected diagnostic can require `Debug` on both
output records. Expect the translated status fields and byte arrays in
diagnostics. Original panic text can differ. The host cannot capture an
enclosing type argument inside a nested item or guess a method owner.

For a resolved `Command::new(...).spawn()`, a third interface adds an
owned `CrabsdenChild` with `id`, `try_wait`, `kill`, `wait` and
`wait_with_output`. A top-level local must bind the successful spawn
using `?`, `unwrap`, `expect` or a checked match returning on error.
Only direct calls on that binding are supported. Escapes, captures and
shadowing stop translation. The check requires a wait site. Review
every exit path for reaping and possible blocking, including after a
failed kill or a full pipe. A wait site alone cannot establish progress.

Use an ordinary nongeneric helper or an unambiguous `fn main()` returning
unit or `std::process::ExitCode`. A selected library keeps its host
parameter on Rust return with `to-rust --crate`. Projecting a single
source file as a binary binds the exact hosted entry to
`std::process::Command`. **Running that binary can start real programs.**
Use `cargo test --locked --test process_children` for synthetic child
checks and compile-only coverage of the entry adapter.

A process host cannot satisfy a totality
or Anneal request. Use `cargo test --locked --test process_host` to check a
locally authored child, the two projection modes and rejection of altered
interfaces. Also check [external error arguments](forward.md#returning-an-error-with-an-external-payload)
before calling a generic projection.

## Rust panic recovery

`resolution.unwind_host` records direct
`catch_unwind(AssertUnwindSafe(closure)).unwrap_or(fallback)` uses.
The checked `adapters/unwind.rs` file supplies `CrabsdenRustUnwind`.
It calls the closure once on the current thread. A normal `Err` remains
an error. The fallback runs eagerly after the callback and supplies a
value only on unwind. An abort cannot be recovered. Native Rattle
panics abort, so recovery depends on running the callback in Rust with
unwinding enabled. Preserve panic hooks, payload drops and the original
justification for `AssertUnwindSafe`.

When `resolution.shared_error` is present, supply the recorded original
error type consistently throughout the listed declarations. The generic
translation keeps the `Arc` and matches only outer variants. It cannot
reconstruct the concrete source, display or downcast behavior by itself.
Check debug assertions with the same build settings. For supported
`iter().min_by_key(...)` and filtered chains, retain traversal order,
callback effects and the first minimum on ties.
See the [callback tests](../tests/unwind_host.rs). These host paths cannot
carry totality or Anneal claims.

## SHA-256 byte results

Safety mode can translate a local `Sha256::digest` or a local mutable
`Sha256::new()` with `update` and `finalize` when the caller uses only
bytes. Examples include copying a digest into a slice, writing it to a
stream or calling `.into()` directly in a named `[u8; 32]` field on a
resolved, nongeneric struct literal. A tail `.into()` can also target
a declared `[u8; 32]` return type or a resolved nongeneric alias for it.
An immediate shared borrow of the digest can go to a resolved free
function whose only argument is `&[u8]`. An inferred destination or a
generic consumer cannot establish the same byte representation.
Where a Serde omission allows a neighboring `Serialize` or `Deserialize`
import, the selector also checks the pinned Serde dependency graph.
The state and result representation must remain private to the
operation. Escaping state, unknown extension methods and ambiguous
dependency resolution stop selection.

The module selector requires a standalone package with explicit edition
2018 or newer and a direct `sha2` version string of `0.10`, `0.10.9` or
`=0.10.9`. It checks the registry source and checksum for a unique
[RustCrypto sha2 0.10.9](https://docs.rs/sha2/0.10.9/sha2/) lock entry.
Check the manifest and lockfile hashes in `resolution.sources` and the
template digest in `resolution.sha256_adapter`. Review workspace and
external Cargo configuration and the actual features used by the source.

The generated library includes a portable implementation of
[FIPS 180-4, sections 4.2.2, 5 and 6.2](https://nvlpubs.nist.gov/nistpubs/FIPS/NIST.FIPS.180-4.pdf).
Review the byte encoding, message size below 2⁶⁴ bits, resource limits
and target execution properties. The interoperability tests give no
certification. This translation declines totality and authored Anneal
proofs. It does not preserve the dependency's public API.

## Evidence and limits

Give each generated companion its own Cargo target directory. Two
companions may share a package name and version even when their source
differs. Reusing the same target directory can select stale artifacts.
To isolate the check from a configured shared cache, run this command
once per reviewed companion with its own `manifest` path.

```sh
cargo +stable test --lib --no-run --locked --offline \
  --manifest-path "$manifest" --target-dir "$(mktemp -d)"
```

The report retains the original entry file's `input_sha256`. Resolved units
add `resolution.selected`, `resolution.modules` and `resolution.sources`.
The last field maps relative Rust source paths to digests, including parents
and intermediate re-exports. The batch inventory stores these records under
each file's `resolutions` by function name. Batch checks them again when it
rebuilds each pair. The [review script](../scripts/migrate.rs) compares
the entire regenerated report and artifact set against the preview.
The fingerprints cover the contributing Rust sources. The
[error enum translation](forward.md#standard-bindings-and-error-types)
also fingerprints its manifest. Record the manifest,
features, compiler and target separately for a reproducible build.

Anneal discovery follows the selected function's source file. Contract checks
still require a matching root and signature, and compare any co-located Rust
with the selected executable syntax. A stale input or unsupported proof
stops conversion. Use `--require-anneal` when you expect a proof.

This is source-level resolution for a subset of Rust. It never runs Cargo,
build scripts or procedural macros while discovering dependencies. It cannot
evaluate feature selection, expand macros, resolve external crates or infer
arbitrary receiver types. Except for the test harness above it rejects
conditional module paths, unresolvable wildcards and uncertain bindings.
Unsupported branches can remain
outside the selection. Treat a successful result as a candidate for review.
Use `batch` to require stable compilation of each projection and `verify` to
invoke Rattle.

Run `cargo test --locked --test modules --test module_glob --test module_thread_local --test module_members --test sha256 --test serde_derive` for end-to-end coverage and
`cargo test --locked --lib modules::` for graph and rewriting cases.
