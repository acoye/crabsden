# Rattle to Rust projection

The reverse library parses executable Rust syntax and tracks proof-only Rattle
forms at their grammar positions. It returns Rust text and the kind and UTF-8
byte range of each erasure in the original file. Pin lowering and the runtime
changes below can also insert code. Line endings inside erased spans are kept so source
line numbers remain useful.

Supported erasures include contract clauses after a Rust-compatible function,
method, or closure signature, standalone `prove!` statements, `ghost { … };`
imports, and recognized Rattle attributes in their supported positions. AnTT
payloads are scanned as opaque text with their own lexical rules. Their theorem
syntax, meaning, and proofs are outside the executable projection. Ordinary
loop syntax carries through directly.

Additional proof positions include async blocks, named ghost fields,
trait declarations and defaults, impl definitions, and up to eight bound
levels on functions, named-field structs, traits or impls. Local level-only
trait bounds can shed the declared proof arguments after checks on arity,
scope and logic position. A supported standard `Model` implementation
must consist entirely of ghost definitions. Shadowing can make a similarly
named trait executable. Crabsden retains such local implementations.
The built-in `Drop` derive requests ordinary destruction, which Rust already
provides. The exact `derive_where(Drop)` form also uses field cleanup
without adding a generic bound. An explicit destructor remains executable.
On structs and enums, `uses` records type dependencies for review and
`keyed_by` requires matching, unconditional trait paths on type parameters.
Rust keeps the bounds and uses its default dispatch. Check the original
witnesses and thread-local destruction order. For `named-marker`, Crabsden
keeps the original type's default implementation and emits a separate
private witness for static dispatch. Only a local unit type, an empty
marker and argument-free calls to a checked literal-returning blanket
implementation qualify. Review the chosen body and original witness.
The separate `named-writer` case retains a private unused `fmt::Write`
implementation on an isolated wrapper. It requires an inert `write_str`
and rejects any other use of the subject or witness.

For `named-scalar`, explicit policies dispatch comparisons on borrowed
scalar slices. The first unequal or unordered pair determines the result.
Only equal prefixes fall back to comparing lengths. Review side effects,
NaNs and signed zero. For `named-key`, Crabsden follows the declared
dependencies of a two-field keyed container. Named implementations use
transparent wrappers. A checked client wraps the values at construction
and unwraps them on field access. Only explicit, nonescaping policies
on supported copyable records qualify. A provider can also define both
the default and a named byte key. In that case the client must call a
checked forwarding function that constructs the pair directly and keeps
the wrapper private. Check both policies and verify that each argument
is evaluated once. Implicit overrides, arbitrary `dyn_form` declarations
and unrecognized destructor macros require manual translation.
One owning box protocol can use the checked adaptation described below.
The [thread-local adapter](#thread-local-storage) handles specific
declarations before erasing proof metadata.

Crabsden uses declared proof-level parameters to distinguish explicit level
arguments from Rust type and const arguments. It handles supported callable
bounds and direct calls to unambiguous free functions in the same file.
For local structs, it also handles callable fields and declared level
positions in type arguments, including a scoped two-argument `max`.
The `unconditional-import` and `unconditional-bound` ranges identify a
private standard marker import and its uses on level-indexed callable
objects. Rust retains the executable function and its type arguments.
For a graph, it also resolves explicit imports and aliases of public functions
from the roots of direct dependencies. It cannot infer levels through globs
or re-exports. Review `level`, `logic` and `level-argument` ranges against
the original proof. Rust cannot check the erased universe constraints.

For a supported free `asm fn`, Crabsden retains the declared portable
body and records the `asm-qualifier` and `processor-clause` erasures.
It recognizes one clause for `x86-64-v3` or `x86-64-v4+vbmi2+vnni+vpopcntdq`
with a structural instruction list or a supported named term. There must
be a separate executable body. Methods, nested declarations and macro
placeholders fail. The translator neither assembles the instructions nor
proves that the body has the same behavior. Review each removed clause.

Rattle's ordinary `Drop` capability includes types that have no explicit Rust
destructor. Crabsden removes a plain unshadowed capability from supported
type bounds and records `drop-bound` ranges. It keeps explicit destructor
bodies and removes field-only declarations. Rust-dialect modules inherit
their setting from enclosing `.rt` modules. A `.rs` file's own dialect ends
at its file boundary. Review custom traits, projected bounds and cleanup order.
For a bound like `I::IntoIter: Drop` with a separate trait constraint on
`I`, the projection retains the associated type and colon so rustc still
checks the name. On an unambiguous `Fn`, `FnMut` or `FnOnce` type parameter,
the prelude marker `Unconditional` and its qualified form
`core::marker::Unconditional` can follow the signature, with an optional
`Drop` bound in either order. The report records the two omissions separately.
Review the original preconditions. For a known level-polymorphic function,
a callback reference or stored function item follows the same scope and
arity checks as a direct call. Ordinary const arguments stay in the Rust.
Plain `macro_rules!` declarations alone introduce no competing trait.
An item macro invocation can introduce one and still blocks erasure.

For a supported `&pin mut local`, the projection pins the initializer once
and reborrows the pinned value at the use. It refuses ambiguous uses and
captures that could change the lifetime or move the value. A final mutable
by-value parameter can occupy a single pinned frame across repeated polls.
Pinning happens on entry, preserving its position in drop order.
Pinned argument types use Rust's `Pin<&mut T>`. Check `future-finish`
when translating a concrete standard Future. Only an empty finish may
disappear, and the generated constant assertion requires a type without
drop glue. Exercise both cancellation and readiness before relying on
the result.

For a [whole target](targets.md), examine `crate_target.files` for per-file
erasure ranges. The CLI links both normal and test code, even when projecting
an individual file. Crabsden does not execute either output.

### Runtime changes in whole targets

- `test_status_adaptations` counts direct, synchronous, parameterless
  `#[test]` functions returning the primitive `u8`. Crabsden keeps the
  body in a typed closure so early returns work, then converts its byte
  to a Rust `ExitCode`. Only zero passes. An ignored test stays ignored.
  Panic expectations, shadowed byte types and ambiguous signatures stop
  the conversion. The Rust harness can run multiple tests in one process.
  For Rattle-style isolation, review the output and run one exact test
  per process with a timeout. Restoration checks this count again.
- In a closed native module tree, direct `abort()` calls can resolve
  through `use super::*` when every module has been checked for competing
  names. Foreign globs and opaque macros block this fallback. A root
  `#[cfg(test)] use std::thread;` can supply `thread::join` inside a
  test function. Production functions cannot use that test-only binding.

- `slot_adaptations` covers explicit standard slot paths. Tagged storage
  checks occupancy at runtime and preserves the difference between clearing
  a slot, taking its value and deliberately leaving it undropped. Overwriting
  and vacating storage can leak resources. For a private fixed-length array
  with direct prefix views, Crabsden keeps sorted indices and a dense vector
  of initialized values. This can move elements and allocate on the heap.
  Review allocation failures, addresses, layout and slot fullness. Arbitrary
  views over slot slices and storage growth remain unsupported.
- `sync_adaptations` covers direct standard mutex and reader-writer lock
  paths. The crate-local Rust types distinguish leveled locks, release
  guards on drop and recover poisoned guards after unwinding. Check
  invariants before reuse. Recursive acquisition, reader limits and
  fairness depend on the host. Lock-order and deadlock proofs need
  separate review. A library's wrapper type is specific to its crate.
  `KeyedMutex::with` serializes mutation. The zero-sized `Brand` and
  `Half` witnesses preserve copy and move behavior. Their ghost state,
  `HasKey` and `Model` invariants need independent review. A condition
  listener snapshots a wrapping 32-bit notice count before checking
  the predicate. Recheck the predicate after every wake. The listener
  adapter does not implement waiting on a mutex guard.
- `dyn_trait_adaptations` records supported borrow operations on local
  traits whose owned results prevent ordinary Rust dynamic dispatch.
  A generated object-safe supertrait dispatches the whole operation on
  the concrete receiver. It keeps clones, temporary values and drops in
  that operation. Consumers taking multiple hidden arguments or omitting
  an associated result type require concrete borrows. Generic users may
  need explicit `Clone` bounds. Check downstream signatures and trait
  implementations. This rule also applies in Rust-dialect `.rt` files.
  A separate native adapter keeps a boxed lending trait object behind a
  private bridge. The blanket implementation requires the requested
  associated type equality at every borrow lifetime. The consumer must
  call a single borrowing method directly and return a scalar. Check
  dispatch, exclusive borrowing and cleanup across implementors.
- `memory_edits` gives the original byte ranges and operation names for
  checked native slice reads, mutable single and paired borrows, integer
  writes through a reference and local integer load/store sequences.
  The translated operations use safe Rust. Out-of-bounds indices and
  overlapping mutable borrows panic. Check each original precondition
  before using any function whose unsafe qualifier was removed. These
  patterns do not cover general raw pointers or shared mutable storage.

  Review these additional operations in the same report.

  | Operation | What to check |
  | --- | --- |
  | `owns-impl` | The imported `Owns` implementation must describe a local type using only recognized proof members. Revisit the original invariants and level constraints. Erasure establishes no Rust marker trait. |
  | `checked-auto-trait` | A compile-time assertion checks a recognized empty `Send` or `Sync` implementation against the generated layout. Check extra traits Rust may infer. Borrowed owners keep their Rust lifetime independently of the model's proof level. |
  | `unused-pointer-slot` | A private, unconstructed byte pointer beside a vector uses `Cell<AtomicPtr<u8>>`. A compile-time check retains the conditional `Send` bound. Sharing remains forbidden. Revisit layout and unwind traits before constructing the type. |
  | `dyn-box-storage`, `dyn-box-model`, `dyn-box-transfer`, `dyn-box-borrow`, `dyn-box-release` | Check the complete ownership, conversion, shared borrow, destructor and deallocation protocol. The sized wrapper stays intact. The dynamic type gains a private boxed field, a public constructor and shared `Deref`. Check layout, automatic traits, lifetimes and panic cleanup. |
  | `invariant-send-brand` | A private phantom field uses an invariant function type inside `Cell`. Verify that the owner can cross threads and cannot be shared. The field stores no pointer. |
  | `shared-byte-storage` | A closed two-party flag protocol uses relaxed atomic byte loads and stores. The opposite sequentially consistent flag checks guard the increment. Verify the original exclusion proof and the join before reading the result. |
  | `block-storage` | A byte allocation becomes a noncopyable block borrowed from its provider. Returning the wrong size aborts. The heap aborts on allocation failure and custom providers can still refuse. Keep the original allocator identity and release each block once. Dropping it without release leaks. |
  | `linux-process` | [Closed Linux programs](targets.md#closed-linux-programs) use private numbers. Close of a standard stream revokes the logical handle. Duplication needs spare host capacity. Review error mapping, platform clocks, polling, filesystem mutations, descriptor reuse and buffered I/O. Invalid null requests are checked locally. A rejected scheduling request only preserves its failure test. |
  | `linux-process-pipe` | [Owned pipe endpoints](targets.md#closed-linux-programs) use two full-width little-endian numbers in the private table. Read and write require the right direction. Closing a descriptor revokes its aliases. An independently duplicated writer keeps the pipe open. Review resource limits, blocking, EOF and broken-pipe signals. |
  | `tracked-byte-owner` | The [size observer](targets.md#per-thread-byte-allocations) runs when explicit source boxes are created and dropped. Host runtime allocation, layout, failure and reclamation can differ. |
  | `thread-byte-pool` | A [pinned per-thread allocator](targets.md#per-thread-byte-allocations) supplies byte boxes. Each box holds its slab across thread exits. Check lifetime, memory use, allocation failure and destructor order. |
  | `allocator-slot`, `slot-allocate`, `slot-resize`, `slot-store`, `slot-load` | A single typed value uses the same owner and layout through allocation, optional resizes, store, load and release. The global allocator reserves new storage before retiring the old block. That can change peak memory and the point of failure. A failed resize leaves the previous reservation unreleased. The arena charges aligned storage, keeps the value inline and reclaims space on reset or drop. Check stack size and destructor order. |
  | `linux-open-probe`, `linux-open-check`, `linux-close` | A read-only probe accepts a constant NUL-terminated byte path, Linux O_NOCTTY and mode zero. The only descriptor uses must be a negative-result check and one ignored close. The [Unix adapter](targets.md#unix-file-operations) translates the flag to the host value. Check filesystem semantics separately from the original syscall log. |
  | `owned-allocation` | A manually released box holds a single integer. The owner can move across threads. Sharing is forbidden and failure to consume it leaks the allocation. |
  | `linear-empty-vector` | Consuming the owner extracts the vector and suppresses the shell destructor. A nonempty vector aborts. Ordinary destruction still runs the original destructor. |
  | `inert-byte-span` | An empty function keeps its byte pointer and length parameters. Rust permits safe calls. Check the original caller obligations and any function pointer uses. |
  | `buffer-storage` | The whole owner, allocation, growth, access, cloning and destruction routines must agree on one layout. Rust uses checked indexing, explicit per-element cloning and front-to-back destruction. Element addresses can change during destruction. A panic can leak a partial allocation or the remaining values. Check capacity limits, allocation failures and thread bounds. |

- `maybe_nan_adaptations` records standard `MaybeNan` paths projected to
  a public, crate-local wrapper for `f32` and `f64`. Each crate defines
  a distinct type. A consumer must use the provider's wrapper across
  a library boundary. NaN bit observations are canonical. Check rounding,
  subnormals, signed zero, fused operations and any foreign interfaces.
- `termination_adaptations` records supported explicit abort calls, macro
  guards and consuming `destroy_empty` statements on freshly constructed
  standard linked lists and hash maps. Violated emptiness conditions abort.
  Check signal handling and cleanup. An abort does not unwind.
- `sigill_aborts` counts direct diagnostic aborts in a closed standalone
  Linux or macOS binary. The generated runtime attempts a single write
  of at most 1,024 stderr bytes, unblocks SIGILL on the current thread
  and raises it. Require the default signal disposition, no pending
  signal, no interfering handlers and permission to deliver the signal.
  Delivery is software-generated and carries no hardware fault address.
  If it fails or returns, the runtime calls `std::process::abort` and
  may deliver SIGABRT. The selector excludes libraries, imports,
  indirect calls, user signal hooks, worker dependencies and TLS.
- `portable_aborts` requires `to-rust --crate --portable-abort` on a
  standalone native root. For direct calls to `core::panicking::abort`
  and `abort_at`, the projection attempts a single stderr write of up to
  1,024 bytes and calls `std::process::abort`. Rust can deliver SIGABRT
  where the source expects SIGILL. The default refuses this change.
  Keep the default for programs that depend on the precise signal.
- `dyn_box_adaptations` counts typed local constructions using a direct
  import from a checked provider. The client must use non-generic root
  functions with no local declarations or macros that could shadow the
  type. Review dynamic dispatch and exactly-once destruction.
- For `dyn_trait_adaptations`, a method's repeated `Self: Sync` can stay
  on the trait alone. A methodless self-indexed supertrait can use a
  private helper that checks its associated type equality on concrete
  implementations. Generic consumers may need to repeat the original bound.

- `thread_joins` counts standard worker path and import changes, including
  handles, scope, spawn, detached and endless workers and stack variants.
  Pair joins run the first closure on a child and the second on the caller.
  A scoped handle can return a result before cleanup. Leaving the scope
  waits for cleanup. A spawn failure aborts. Joined panics can unwind and
  detached panics abort. Check stack sizing, scheduling, re-exports and
  worker ownership. Generated handle types are local to the emitting crate.
- `box_adaptations` records recognized standard `Box::into_inner` calls.
  A typed helper consumes the original box even for a copyable payload.
  Custom allocators and fallible allocation require separate review.
- `display_adaptations` counts pairs of `Display` methods collapsed to
  Rust's `fmt`. The generic method must write a literal with plain
  `{}` placeholders and direct fields, and the other method must do
  nothing beyond forwarding the formatter. Review partial writes and
  failures as well as the text on success.
- `stdio_adaptations` identifies changes for unbuffered scalar or vectored
  I/O, `write_all` and `Errno`. The Unix adapter supports reads from 0
  and writes to 1 or 2 through literals or recognized module constants.
  Private helpers can forward a descriptor when every direct caller in
  the inspected source tree supplies a known stream of the required kind.
  It duplicates descriptors, which can fail under descriptor exhaustion,
  and uses a shared error type per crate. It retains representable host
  error numbers and uses 5 for an unmappable error. Vectored operations
  use at most the first 1,024 slices. Review partial writes and host signals.
  Input and output sessions consume their handle at `end` and leave the
  descriptor open. The logged `Scanner` and `Printer` adapters implement
  Rust's `Read` and `Write`. Check buffering, retry behavior and interleaving.
  For `std::fs::logged::Logged`, Unix files support reading, writing,
  positional transfers, seeking, metadata, truncation and synchronization.
  Review append semantics, short transfers and durability. For recognized
  owned `File` bindings, an explicit `close` transfers ownership once to
  the [Unix adapter](targets.md#unix-file-operations). It returns zero on
  success or the operating system error. It never retries. Unproven owners
  receive no extension method. `File::rename` and `File::remove` use the
  host filesystem and require no extra dependency by themselves.
  The original proof log and ordering constraints remain separate.
- `borrowed_tcp_calls` counts supported [borrowed option calls](targets.md#operations-on-borrowed-streams).
  The caller keeps ownership of the stream. Check `linux_tcp_required`,
  the target triple in `crate_target.rust_target`, kernel availability
  and syscall errors. Linger alone can use the native macOS adapter.
- `socket_imports` counts rewritten Linux namespace imports and direct
  paths. The [adapter](targets.md#socket-operations) supports IPv4 and
  IPv6 TCP and UDP sockets on Linux and macOS. Review bind, connect,
  listen, accept, address-free accept4, local addresses, socket type,
  send and receive flags, write and close. Supply Linux x86-64 address
  bytes, including network-order ports. Address and option outputs expect
  128 bytes and a separate little-endian four-byte length initialized to
  128. A shorter result leaves the suffix untouched.
  Only use descriptors created by this adapter. Generic `write` and
  `close` require a traceable immutable origin. Review integer arguments
  to socket-specific calls separately. The registry rejects unknown
  numbers with `-9`. Closing removes the entry immediately. In-flight
  operations can retain the underlying descriptor until they return.
  A later socket can reuse the number.
  On Linux x86-64 and macOS, option wrappers cover buffer sizes, port
  reuse, TCP keepalive timers and count, IPv6 hops and IPv6-only mode.
  Linger permits disabled or abortive close. Check blocking, flag support,
  signal behavior, host limits and error numbers. Darwin sets descriptor
  flags after creation, suppresses SIGPIPE on the socket and maps unknown
  errors to `-5`. These operations preserve no syscall trace or proof.
- `signal_adaptations` records imports of `Signal` and `Signals` in
  standalone, single-file native binaries. Subscribe with a nonempty
  array before starting any worker. The Unix adapter adds to the
  calling thread's mask permanently. Later workers inherit that mask,
  even after the set is dropped. After the first launch attempt, new
  subscriptions return an error. Synchronous waits use `sigwait` and
  report Linux x86-64 numbers for HUP, INT, QUIT, USR1, USR2, TERM and
  WINCH. Check inherited dispositions, pending signals and coalescing.
  The adapter has no signalfd allocation or Linux proof log.
- `collection_adaptations` covers recognized fallible vector and string
  operations and explicit out-of-memory termination. Growth uses
  `try_reserve` before mutation. Byte-vector resize, element copy or clone,
  owned push and insertion have separate checks. Custom or shadowed types
  require review. The Rust allocator can choose different capacities, and
  abort can raise a different signal. Primitive zero initialization,
  extension by count and checked empty-vector destruction also produce
  entries. Only specific private generic helpers and fresh field
  initializers qualify. A competing extension method can block the graph.
  For private ordered maps and sets with supported operations, a sorted
  vector reserves space before inserting a new key. Replacement preserves
  the stored key. A failed reservation returns the unconsumed inputs.
  A fallible box immediately consumed by a match can use a one-element
  vector. Allocation sizes, refusal thresholds and insertion costs can
  differ. Public representations and escaping boxes remain unsupported.
- `environment_adaptations` covers direct Unix byte argument readers,
  fallible UTF-8 argument collection and literal byte environment keys.
  The generated program reads its own inputs. Argument bytes and literal
  lookup results are retained on first use. Check allocation, process
  environment changes and malformed entries. Dynamic byte keys require review.
- `lane_adaptations` covers mutable slice chunks and supported integer,
  mask and floating-point SIMD imports. The Rust implementation uses
  scalar lanes. Eight-lane float and word operations can share one type
  across modules. Check bounds, layout, byte order, mask width, fused
  rounding, signed zero, subnormal handling and NaN payloads. There is no
  promise of SIMD performance or bit-identical floating-point arithmetic.

Except for trait dispatch, these adapters run on native Rattle in whole-target
mode and skip files with explicit dialect boundaries or inherited Rust mode. Check the source
and obligations for each [workspace library](targets.md#from-rattle).

For library directories the [formal export modes](anneal.md) preserve
the original Rattle source and known proof files, including loop invariants
and termination measures. Use `--preserve-rattle` for source retention,
`--restore-anneal` for a checked source archive or `--emit-anneal` for
specification synthesis. The last two options have distinct evidence
requirements. None of these modes installs a runtime contract in Rust.

For a package directory, `--crate --emit-anneal --function NAME` also
supports [selected native proofs](anneal.md#prove-a-native-rattle-function).
This checks the structure of the original contract and projected Rust body
before generating the Lean proof. Certification requires a fresh Anneal run.

Outside the checked memory and [thread-local adapters](#thread-local-storage), the
converter rejects unsafe bodies and declarations, foreign declarations
outside the [workspace bindings](targets.md#foreign-definitions-in-a-workspace),
processor-specific clauses without a supported body, unsupported attributes and custom derives, and
proof syntax inside macro token trees. File, environment and assembly macros
fall outside the self-contained projection, including references in macro token
trees. It also rejects mentions of an erased
ghost parameter in its executable syntax, including ambiguous reuse of the
same name. A Rattle-only construct such as a named impl with custom
dispatch or a pin outside the recognized patterns needs manual translation.

The library checks Rust syntax. The CLI compiles the result with stable Rust to
check types and the selected crate's entry point. For an executable returning
`u8` from `main`, the emitter renames the entry function and wraps its return
in `std::process::ExitCode`. It rejects conflicting symbols and references to
the old entry point. Supply `--library path/to/lib.rt --name imported_name`
when a program imports one self-contained library. The report keeps its input
hash and erased spans separate. The CLI links both artifacts without running
the program. Review executable output before running it yourself.

The projection refuses references to file, environment and assembly macros
even in a nested token tree. Use an isolated environment for untrusted inputs.
No static screen is a sandbox.

The selected Rust profile and target control behavior such as arithmetic
overflow, unwinding and layout. Proof erasure carries no Rattle verification
claim into Rust.

## Thread-local storage

Native whole-target translation recognizes literal module-level
`access::thread_local!` declarations and the canonical `ThreadLocal<T>`
static with its exact replacement operation. It checks slot, value,
destructor, type and stage together before replacing the raw operation
with safe Rust. Other unsafe bodies still go through normal rejection.
Ordinary native `std::thread_local!` borrowing needs a separate adapter.
Rust-dialect macros retain their Rust behavior.

A separate case covers one private uninitialized `#[thread_local]`
scalar or flat record of zeroable primitives and imported atomic types.
Crabsden constructs the zeros explicitly and accepts only a direct
shared borrow passed to a checked helper returning a scalar. The generated
Rust local uses a scoped borrow. A constant assertion rejects any type
requiring destruction. This case needs no cleanup registry.

Review `thread_local_edits` as byte ranges into the original file and check
`thread_local_origins` for the expected libraries. Use
[workspace mode](targets.md#from-rattle) for library identity checks.
Standalone and explicitly supplied library paths assume standard semantics.

Each access key has a distinct zero-sized type. It installs the new value
before evaluating a lazy initializer. The registry follows declared
`uses` dependencies across imports, type declarations and library edges.
The standard allocator marker denotes a linked stage. It cannot provide
an allocator value. Rust name resolution and constant evaluation check
the stage references and reject cycles.

Translated workers drain pending destructors from the highest stage down,
reversing first registration within a stage. Destruction marks the slot
unavailable before running user code. A newly registered higher stage is
skipped. The initial thread and threads created outside the adapter skip
this drain. Review raw host workers, panic behavior, allocations, dynamic
dispatch, aliases and shutdown. An ambiguous worker path can stop
translation. The registry supplies no proof of termination or liveness.

Run the portable regression cases with
`cargo test --locked --test tls_registry --test tls_translation --test tls_forward --test threads --test boxed`.
