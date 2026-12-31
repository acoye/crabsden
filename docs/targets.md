# Whole-target migration

Use `--crate` when you need one complete library or executable. It preserves
the declared module tree, including private bodies, inline modules, traits,
impls, import aliases, re-exports, and supported test code. A diagnostic stops
publication. A single-function batch answers a different question about how
many top-level functions can stand alone.

## Try a library

```sh
crabsden to-rattle examples/reading --crate --core-only --total \
  --name reading --out preview
crabsden to-rust preview --crate --preserve-rattle \
  --name reading --out recovered
cargo +stable build --locked --offline --manifest-path recovered/Cargo.toml
crabsden to-rattle recovered --crate --restore-rattle --core-only --out rebuilt
```

For a fresh theorem, run the following against a trusted pinned Linux tree.
Choose a new output directory. Review the compiler and cache settings in
[the verification instructions](../README.md#check-the-rattle-result).

```sh
crabsden verify examples/reading --crate --core-only --total \
  --name reading --rattle-root "$ROOT" --out verified
```

A fresh library theorem yields `library_verified`. A linked program needs its
own `.verdict` and yields `program_verified`. Generation alone yields
`generated`, even when `crate_target.round_trip_compiler` records a successful
Rust build. A projected Rust package has `rust_compiled`. Check the proof
goal independently of compiler status.

## What the target includes

1. Choose one package or explicit root. For Rust, manifest data supplies
   the edition, library path, declared binaries and conventional binaries
   under `src/bin`. Choose a member for a workspace or an explicit source
   for multiple targets. Use `--edition YEAR` for inherited or otherwise
   unavailable editions. A standalone file defaults to 2024. An edition
   conflict stops the conversion. No migrated build scripts or source manifests run.
2. Follow ordinary `mod` edges with source reads relative to the package.
   Rust uses `m.rs` or `m/mod.rs`. Rattle also permits `m.rt`. An explicit
   file path in Rust must stay in the module directory and lead to Rust
   sources. By default reject links, cycles, aliases, collisions and conditional file
   routes other than the two test configurations. The source limits are
   8 MiB per file, 32 MiB in total, 4,096 module declarations and depth 64.
3. Validate syntax and retain source bytes for Rust modules. For an eligible
   2024 root, generate a `.rt` file with a target and dialect or totality
   declaration. Roots with older editions, explicit paths or `cfg(not(test))`
   stay in Rattle's Rust dialect as `.rs`. Totality requires a `.rt` root.
   Rust-dialect files use the selected edition and upstream default width
   obligations when no target is declared. `--core-only` omits the standard
   library dependency. It leaves proofs enabled.
4. Reopen the generated tree using the destination module rules. Project its
   executable syntax, compare the Rust AST of each file and require identical
   module membership. Build the ordinary Rust target and link a test harness
   using stable rustc with unsafe code forbidden and overflow checks enabled.
   Neither binary runs. File hashes, output paths, function locations and
   original erasure spans are in `crate_target.files`.
5. Stage all artifacts and the report in a private directory. Publish to a
   fresh destination by exclusive rename only after the requested checks pass.

These checks do not prove source-language equivalence. In particular review
panic behavior, target width, arithmetic, method resolution, visibility,
destructors and the Rattle standard library. See the pinned
[Rust dialect guide](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/tests/dialect/README.md)
and [upstream limits](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/docs/REFERENCE.md#what-is-missing).

## Translate a dependency graph

Start with the [three-package workspace](../examples/graph). The reader and
scale packages both import the same byte conversion library. The dependency
is declared once in the workspace manifest and inherited by each member.

```sh
crabsden to-rattle examples/graph/reader --crate --workspace-root examples/graph \
  --core-only --total --out out-graph
crabsden to-rust out-graph --crate --workspace-root out-graph --out out-graph-rs
cargo +stable test --workspace --locked --offline --no-run \
  --manifest-path out-graph-rs/Cargo.toml
cargo +stable test --locked --test cargo_workspace
```

The final test command also compares all 256 possible input bytes against
saturating increment on the restored library. To check a new proof, repeat
the first command with `verify`, a trusted `--rattle-root` and a fresh output.
Crabsden requests every target in one Bazel build. A successful result
requires the root theorem or binary verdict and a unique nonempty theorem
for every library. Inspect `crate_target.dependencies.NAME.theorem_sha256`.
The generated totality goal alone makes no claim about saturating increment.

### From Cargo

Select one package, its Cargo.toml, or its conventional `src/lib.rs` or
`src/main.rs`. The workspace directory bounds all reads, including sibling
paths beginning with `../`. Each package must expose a single conventional
target. The scanner follows literal path dependencies and supports explicitly
listed members inheriting `workspace.package.edition` and local
`workspace.dependencies`. It matches package names before converting hyphens
to underscores in crate identifiers. Ambiguous names fail.

The graph excludes registry and Git packages, feature or platform selection,
renamed dependencies, build scripts, Cargo configuration overrides, separate
test dependencies and custom build rules. Unknown manifest settings can
also stop conversion. Use the single-target workflow for Anneal evidence.
Neither Cargo nor the original build machinery runs during discovery.

Every library gets a separate `deps/NAME` package. Generated BUILD labels use
the current Bazel package name so the whole tree can move into a Rattle
checkout. The forward check reads that tree back from a temporary location,
compares every executable AST, edition and direct edge and compiles the
reconstructed Rust graph. `manifest_sha256` records the package input.
`workspace_manifest_sha256` identifies the source of inherited settings.
Any new source headers may leave extra blank lines in the projected Rust.

### From Rattle

Give the directory containing the upstream Bazel workspace as the boundary.
For a package with both a program and a library, select the source explicitly.

```sh
crabsden to-rust "$ROOT/tests/programs/separate/c" --crate \
  --workspace-root "$ROOT" --out out-linked
cargo +stable build --offline --locked --manifest-path out-linked/Cargo.toml
```

The reader parses supported declarations without evaluating Starlark. It
recognizes conventional `rattle_library`, `rattle_binary` and `program_test`
targets, absolute local labels, a binary's `:library` and the two portable
label expressions emitted by Crabsden. Unsupported expressions, ambiguous
targets and out-of-tree reads fail closed. Inspect `workspace` for
the original labels, BUILD hashes and system crates supplied by Rust.
Test drivers, proof settings and expected exit statuses are outside the
translated runtime. A literal `genrule` may declare plain test input and
output names for the selected `program_test`. Crabsden neither runs nor
copies the command. Check `workspace.NAME.omitted_fixtures` and supply
independently reviewed test data before comparing behavior.

When several binary declarations differ only by a supported optimization
profile, Crabsden selects the base declaration. The root, edition and
dependencies must agree. The reader also recognizes the paired base and
optimized test declaration, a literal local image alias and a shell-test
data list used only as harness metadata. It never runs those tests.

#### Foreign definitions in a workspace

The workspace reader accepts literal package-local `cc_deps` on a
`rattle_library` when each label identifies a supported `cc_library`
with direct regular C sources. Crabsden parses the definitions and
matches each ABI, argument order, width and link name before generating
safe Rust. No C compiler, build action or linker input from the package
runs. Unknown operations, extra symbols, competing definitions, C source
links and ambiguous imports stop translation.

Supported C bodies cover a single unsigned 32-bit or 64-bit identity,
wrapping addition, subtraction and multiplication, division, remainder,
bitwise AND, OR or XOR, a two-reference swap and last-element access on a
nonempty slice. Review divisor and slice preconditions at every call site.
The standard bindings cover `htons` and a narrowly matched owned
`std::string::String` constructor and destructor pair.

An isolated native library with no dependencies can declare one public
`safe fn` without arguments or a return value in an `unsafe extern "Rattle"`
block. Its public wrappers must each call the function exactly once.
The library may also declare one public opaque type in an inline module.
The generated Rust leaves the callback and type to the caller. Implement
`CrabsdenHost` with that method and associated type. For example, a wrapper
called `submit` and an opaque `handles::Resource` become
`submit::<MyHost>()` and `handles::Resource<MyHost>`. Use the same host
throughout. No callback runs without an implementation. Check the original
callback effects, resource identity, termination and panic behavior.
This translation changes the Rust API and provides no foreign ABI or layout
guarantee. Run `cargo test --locked --test foreign` for the synthetic clients.

Inspect `workspace.NAME.foreign` for hashes of the original and prepared
source, C file digests, replaced ranges and each symbol's operation.
The `foreign-definition` erasure covers the whole replaced block,
including its contracts. The original foreign axioms supply no proof
of these Rust definitions. Other link edges still stop translation.

#### Shared runtimes, source links and configuration

When a selected native package uses [staged thread-local storage](reverse.md#thread-local-storage),
workspace mode checks declared system dependencies. It identifies upstream
`library/access` and `library/os` by pinned BUILD and source hashes.
Inspect `workspace.NAME.selection.files_sha256` for the actual inputs.
Custom implementations follow normal package resolution. A linked graph
adds one generated `crabsden_tls` leaf and an edge from each target,
including worker libraries without key declarations. Its source report
sets `generated_runtime` to `thread-local`. Review the generated dependency
separately from source libraries. A standalone target embeds the registry.

On macOS and Linux, `--workspace-links` allows one relative link at a
declared module file or a dependency library root inside the workspace.
Its destination must be a regular source file of the same extension.
Module lookup uses the logical parent of the link. Links in directory
components, chained links, linked BUILD files, explicit path overrides and
the user-selected root cannot use this exception. The output contains regular files.
Review the logical and destination paths in each `workspace.NAME.source_links`
and check redistribution terms before sharing.

Crabsden recognizes the pinned Rattle choice rule by SHA-256. It reads
literal choices, single-flag settings, same-name library aliases and
supported processor and target compatibility selections. It takes the first
declared value unless you pass `--workspace-define FLAG=VALUE` for that
choice. You can repeat the option for distinct flags. Unknown flags, invalid
values, incompatible targets, ambiguous branches and changed rule bodies
stop the migration. Host Bazel options have no effect.

```sh
crabsden to-rust "$ROOT/examples/zlib/zip" --crate --workspace-root "$ROOT" \
  --workspace-links --workspace-define variant=lean-zip --out zip-rs
crabsden to-rust "$ROOT/examples/ray_tracer/avx512/machine" --crate \
  --workspace-root "$ROOT" --workspace-links --workspace-define kernel=avx512 \
  --out machine-rs
```

Inspect `workspace.NAME.selection` for file digests, defaults, overrides,
resolved aliases and compatibility predicates. A nonempty processor selection
requires an explicit matching choice and one of the two supported x86 profiles.
The report records it as `reference_processor`. The output always uses the
[portable function body](reverse.md). It carries no processor-specific verdict.
Each graph can read up to 64 BUILD and selection files of at most 1 MiB each.

Both directions support up to 32 libraries under one root with a 96 MiB
discovery budget. Projected Rust library sources together must fit in
64 MiB. The root's `crate_target.dependencies` lists the complete inventory.
Each target's `direct_dependencies` lists only the imports it can use.
Shared libraries appear once. Cycles, unreachable dependencies and missing
or shadowed imports stop publication. Review generated Cargo metadata,
source and proof assumptions before distribution. Graph mode does not
export original proof trees, synthesize Lean proofs or accept an overriding
edition. Use a single package for those operations.

## Supply independent libraries

```sh
crabsden to-rust path/to/program --crate --name display \
  --dependency units=path/to/units --dependency metrics=path/to/metrics \
  --out rust-program
cargo +stable build --offline --locked --manifest-path rust-program/Cargo.toml
```

The left side of each binding is the exact crate identifier used by the
program. Choose at most 32 independent Rattle libraries. Their generated
sources live in `deps/NAME` with local Cargo paths and a common lockfile.
They must compile independently and together with the root. Review the
nested `crate_target.dependencies` reports. The CLI never interprets a
dependency's build scripts or fetches a network dependency. Do not combine
these bindings with formal export. Use `--workspace-root` for transitive imports.

## Ghost marker types

Native `core::marker::Brand` projects to a zero-sized, copyable marker in
the generated support module. This keeps executable type identities and
impl targets distinct after ghost members disappear. A marker-only crate
does not require lock support. Crabsden checks for a local `core` and
rejects conflicting external crate aliases across file modules. Verify the
original ghost declarations separately. See [natural bounds](anneal.md#natural-ghost-bounds)
for the subset that carries a Lean proof.

## Per-thread byte allocations

In workspace mode a closed, single-file native binary can select
`bump::PerThread` for `Box<u8>`. Crabsden checks the source and build
file digests of the pinned `//library/bump` target. A matching name alone
cannot select the adapter. Check the selection hashes, the original
allocator declaration and every `thread-byte-pool` entry in `memory_edits`.

The generated Rust uses a private, safe pool for these boxes. Each thread
fills 4,096 slots per slab. A box retains a reference to the slab when it
moves between threads. The last owner releases a retired slab. Allocation
during thread-local teardown can use a separate slab. Tests exercise pool
rotation, cross-thread transfer and allocation from a destructor.

The source global allocator does not govern the Rust host runtime.
Storage layout, reclamation timing, memory limits and allocation failure
can differ. The adapter rejects address observations, unknown payloads,
arbitrary callbacks and unrecognized allocator clients. No allocator
proof transfers. Run `cargo test --locked --lib crate_target::workspace::bump`.

A second, closed pattern records each explicit allocation and deallocation
size in a thread-local integer. The allocator must increment a relaxed
atomic counter and forward both allocation methods to the pinned pool.
Its deallocator can only record the size. Crabsden checks each method,
the staged TLS declarations, a scoped join storing one byte per worker,
and the final sequence of array allocations and optional explicit drops.
Arrays must contain fixed nonzero counts of bytes totaling at most 64 KiB.
The program casts the last recorded size to a byte, optionally taking
the remainder by a positive literal first.

For this pattern, `tracked-byte-owner` edits replace the raw allocator
with private safe owners around Rust boxes. They invoke the source observer
on construction and drop, including worker teardown. They count explicit
allocations only. Host runtime requests, failure modes, storage layout and
reclamation differ. The counter, pointer addresses and allocator internals
must remain unobservable. Arbitrary unsafe bodies still stop translation.

## Unix file operations

When `crate_target.unix_runtime` is true, the target links a fixed
`deps/crabsden_unix` adapter. Each library has its own flag. Only direct
users receive the import. Its Cargo manifest, source and the shared
lockfile are hashed in `artifacts`. The adapter uses `nix` 0.30.1 for
owned descriptors and synchronous signal waits. A standalone diagnostic
binary can also use it to [deliver SIGILL](reverse.md). A graph containing
[socket calls](#socket-operations) also uses `rustix` 1.1.6 with networking.
All participating crates share one adapter. File and signal projections
keep their original lockfile and source bytes. The input cannot supply
an adapter or take the name of a locked dependency.
Check the [operation limits](reverse.md) and review the adapter before use.

The checker uses Cargo offline in a private directory containing only
the embedded adapter and its locked metadata. The pinned dependencies
can run their own build scripts. The checker still passes projected code
only to stable rustc and links both the ordinary target and test harness.
Installing Crabsden with `--locked` normally populates the cache. To
provision a fresh cache, run this from a trusted Crabsden checkout.

```sh
cargo +stable fetch --locked --manifest-path runtime/unix/Cargo.toml
cargo +stable test --locked --test unix_runtime --test stdio --test signals
cargo +stable test --locked --test socket_projection
for adapter in process tcp; do
  cargo +stable fetch --locked --manifest-path runtime/unix/$adapter/Cargo.toml
  cargo +stable test --locked --manifest-path runtime/unix/$adapter/Cargo.toml
done
cargo +stable test --locked --test linux_process --test linux_pipe --test linux_transfer --test borrowed_tcp
```

For a standalone target with this adapter, use `--preserve-rattle`
and `--restore-rattle` to return to the original source. Restoration
checks the adapter bytes as well as the projection. The general
Cargo graph importer excludes registry dependencies.

### Closed Linux programs

The `linux-process` profile accepts a single-file native binary with
known descriptor origins and no workers, callbacks or external clients.
A private table starts with logical descriptors 0, 1 and 2. Open, rename,
readlink, stat, read, write, duplication, close, poll, identity, sleep and
exit calls each have argument and use checks. Inspect the [operation
limits](reverse.md) before executing the result. The adapter links a
separate locked Cargo graph. A private descriptor table provides no
filesystem isolation. Run only reviewed binaries in an isolated
directory with controlled input and output.

For `linux-process-pipe`, the result of `linux::pipe` must establish
success before the program uses either endpoint. Supply a mutable
eight-byte buffer and decode all four little-endian bytes of each
descriptor. The following example retains both descriptor identities.

```rust
let mut ends = [0; 8];
if linux::pipe(&mut ends) != 0 { return 1 }
let reader = u32::from_le_bytes([ends[0], ends[1], ends[2], ends[3]]);
let writer = u32::from_le_bytes([ends[4], ends[5], ends[6], ends[7]]);
if linux::write(writer, b"ab") != 2 { return 2 }
let mut bytes = [0; 2];
if linux::read(reader, &mut bytes) != 2 { return 3 }
```

For `fcntl_dupfd`, use command zero and check the returned descriptor.
The minimum is only a lower bound. After closing an endpoint, a stale
binding cannot acquire ownership of a reused number. Mixed standard
stream closes and `dup2` replacements are excluded. Review short transfers,
descriptor limits, EOF after the last writer closes, blocking and signals.
The [pipe regression tests](../tests/linux_pipe.rs) include checked
duplicates, exact restoration, tamper detection and rejected low-byte casts.

### Transfers between checked pipes

`linux-process-transfer` adds Linux `tee` and `splice` to the checked
pipe profile. The input must be the live read end of one pipe and
the output the live write end of another. Duplicates retain their pipe
identity. Supply a literal byte count and zero flags. Both offsets to
`splice` must be `None`. Check the returned count before using any data.
`tee` leaves the transferred bytes available on the input. `splice`
consumes them. Either call can block, fail or transfer fewer bytes.

The generated companion selects the locked rustix pipe feature only for
this profile. On other hosts follow the Linux cross-build procedure below.
Run programs in isolation with a timeout. Restoration compares the ordered
operation names and source ranges in each reported memory edit against a
fresh translation. Changing or deleting the transfer marker invalidates
the receipt. See the [synthetic program](../tests/linux_transfer.rs).

### Operations on borrowed streams

For a single Rust-dialect binary, Crabsden can replace a checked private
descriptor helper with a borrow of the original `TcpStream`. The handle
must only reach recognized option calls or the signed descriptor range
test. The compiler checks lifetimes. Simple single-arm macros with
identifier and single-token expression arguments are inspected within a
bounded expansion. The emitted code keeps Rust's own macro hygiene.
The adapter supports linger on Linux and macOS. Quick acknowledgements,
user timeouts, retransmission limits and thread names require x86-64 Linux.
Retransmission options can also fail on older kernels. The Linux profile
uses `nix`'s integer option macros with fixed levels, numbers and widths.

For `TCP_INFO` and `TIOCOUTQ`, the adapter queries the kernel's socket
diagnostic interface for one established TCP stream. It binds the lookup
to the endpoint pair and `SO_COOKIE`, checks the kernel sender and
response layout, and copies the binary information or output queue length.
Use a 512-byte information buffer with a four-byte little-endian length
initialized to 512, or a four-byte queue buffer. The lookup can fail for
closed connections, unavailable diagnostic modules, permissions or timeout.
Review these additional error paths before relying on syscall behavior.

When `linux_tcp_required` is true, the compiler checks the adapter,
generated crate and test harnesses for x86-64 Linux. Other hosts need
`rustup target add --toolchain stable x86_64-unknown-linux-musl` and
the stable toolchain's bundled `rust-lld`. Check `crate_target.rust_target`
and the [runtime comparison](validation.md#borrowed-tcp-diagnostics).
Cross-compiling does not execute the program.

### Socket operations

Use `to-rust PACKAGE --crate --preserve-rattle` with a native or Rust-dialect
Rattle target. In workspace mode declare `//library/std`. The selector
looks for a socket creation call and a direct `std::os::linux` path or
private import. It handles aliases and grouped leaves below `linux`.
It edits the namespace at parsed source spans. Wildcards, ambiguous
bindings, external raw handles and opaque descriptor flows can stop the
projection. Borrowed stream descriptors do not confer adapter ownership.
Unsupported raw Linux operations can stop with `linux-abi` before emission.
When several direct calls lack bindings, the diagnostic counts them
by operation in order of first use within the file. It lists up to 32
names. Aliases of the same operation share a count. Calls inside opaque
macros are outside this inventory. A binding for `write` on a socket
does not authorize writes to a pipe or an arbitrary descriptor.
Inspect `socket_imports` and the [operation limits](reverse.md).

Run the adapter tests on a machine that allows IPv4 and IPv6 loopback.
They bind ephemeral ports. Generated applications can bind public addresses
or make outbound connections. Isolate them and review their endpoints first.

```sh
cargo +stable test --locked --manifest-path runtime/unix/Cargo.toml --all-targets
```

The [Linux and macOS results](validation.md#socket-programs) show why
option values must be compared on the intended operating system.

## Keep proof material private

For [an Anneal root](anneal.md#whole-library-translation), use
`--preserve-anneal` on the forward conversion and `--restore-anneal` on
the return. The crate-wide totality request and the function's particular
postcondition have different scopes.

For native Rattle, `--preserve-rattle` copies the module sources and every
local `.antt` file under `specs`, `lemmas` and `proofs` into `formal/rattle`.
The proof scan is bounded to 4,096 entries, depth 32, 8 MiB per file and
32 MiB total. It excludes unrelated files, build instructions and external
dependencies. Never publish the archive without reviewing every file.

Use `--restore-rattle` on that Rust directory to recover an unchanged
conventional `lib` or `main` target. Crabsden reconstructs the projection,
rechecks the complete Cargo sources and lockfile, and compares the recorded
artifact digests. Edited sources, changed proof trees and mismatched names
stop restoration. A fresh Bazel rule is generated. Specify the original
crate name on the first projection and review any settings it cannot infer.
Anyone able to edit both a receipt and its inputs can replace them together.
The receipt establishes internal consistency. It cannot authenticate the
source or confer a prior proof status.

## Remaining boundaries

A target is a single rooted crate. Separate test targets, other binaries,
unrelated members, build-time code generation, procedural macros and arbitrary
feature combinations need separate treatment. The test gate links each
harness without running it. Neither `--crate` nor the batch inventory can
certify arbitrary Rust, Rattle or Lean input. Use the
[measured coverage](validation.md) to estimate the review effort.
