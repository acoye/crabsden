# Validation

## Coverage summary

The [upstream check](#upstream-projects-on-2026-12-25)
compiled 44 of 44 example roots with explicit configuration and 165 of 166
test program roots. One of these libraries needs a caller-supplied hook.
Both [socket programs](#socket-programs)
matched their expected behavior on Linux. [Anneal replay](#native-rattle-proofs)
rechecked five selected functions against archived compiler captures. Use [`compare-anneal`](anneal.md#compare-a-saved-verification)
to detect changed inputs. For trusted archives, [`recheck-lean`](anneal.md#recheck-a-trusted-lean-proof)
checks the generated proof against the saved capture on Linux or macOS.
[`replay-lean`](anneal.md#replay-a-pinned-proof-export) also runs
the independent kernel on the exact proof stream from the earlier audit.
The [upstream proof regression](#run-the-upstream-proof-regression)
checks fifteen selections across nine packages and supports a separate
live verification run. The [runner check](#rattle-runner-packages)
compiled and restored four of eight packages. A fifth compiled with an
explicit test dependency.
A stable Rust build can still fail the
Rattle type checker or prover. Only `verify` requests a Rattle library theorem
or program verdict. Rust callers must respect the preconditions erased on return.

The [borrowed TCP example](#borrowed-tcp-diagnostics)
requires x86-64 Linux. Its output depended on kernel support for two timers.
Four [natural ghost bounds](anneal.md#natural-ghost-bounds),
one [machine word equality](anneal.md#machine-word-equality),
two [Boolean claims](#guarded-boolean-calls),
two [Unicode claims](anneal.md#unicode-scalars) and
one [even-byte division](anneal.md#even-byte-division) passed
Lean and independent kernel checks against hand-written MIR models. On
2026-12-27 a [live run](#live-verification-on-2026-12-27) also verified all
of them from fresh compiler captures, together with the other native
selections that were still pending.

### What each kind of evidence means

| Evidence | What was checked | Report status |
| --- | --- | --- |
| Compiled | Stable Rust built the output. No proof was checked | `rust_compiled` |
| Hand-written model | Lean accepted the proof for a MIR model written by hand. Nothing ties that model to the compiler's output | `proof_generated_unverified` |
| Archived replay | Lean or the kernel rechecked a saved capture and receipt | `archived_lean_rechecked` for `recheck-lean` |
| Live verification | Anneal captured MIR from the emitted Rust and replayed the proof in the independent kernel | `selected_unit_verified` or `selected_units_verified` |

Only the last row verifies newly emitted Rust. It covers the selected
functions under Anneal's experimental MIR model, never a whole project.
Dated entries below record what was known on that date.

## Reproduce the portable checks

Run in a trusted checkout. The tests use temporary directories, generate
standalone packages, and exercise both success and failure paths. They need a
working stable rustc and Cargo. The published fixtures contain original examples.

```sh
cargo fmt --all -- --check
for manifest in runtime/*/Cargo.toml runtime/unix/*/Cargo.toml; do
  cargo +stable fmt --manifest-path "$manifest" --all -- --check
  cargo +stable clippy --locked --manifest-path "$manifest" --all-features --all-targets -- -D warnings
  cargo +stable test --locked --manifest-path "$manifest" --all-features --all-targets
done
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo test --locked --doc
cargo build --locked --release
cargo +1.88.0 check --locked --all-targets
cargo +stable test --locked --offline --test compression_host \
  --test foreign_json_parser --test foreign_filesystem --test png_host \
  --test json_owned --test zip_host -- --ignored
```

The integration suite projects source, checks artifact selection, runs a Rust
round trip for all byte values, and links an executable with a library. A
nonzero exit code checks the `u8` entry-point adapter. Negative cases include
malformed syntax, unresolved and cyclic imports, executable ghost references,
unsupported proof forms, missing or crossed proof inputs, explicit proof holes,
stale source, changed reviewed files, symlinks, output collisions, type errors
and an unavailable verifier. An installation without the Rattle toolchain can
run these tests. They cannot establish that the real solver accepted anything.

On hosts other than x86-64 Linux, the two extra TCP checks require the
[Linux cross target](targets.md#operations-on-borrowed-streams). Follow the
[TCP instructions](#borrowed-tcp-diagnostics) to include them. Lean model
checks and live Linux verification have separate toolchain requirements.

On 2026-12-27 at development revision 1, `cargo test --locked --all-targets` passed 867
tests on x86-64 Linux with Rust 1.101.0 and 863 on Apple silicon macOS with
the lowest supported compiler, Rust 1.88.0. None failed. Each run skipped 28
ignored tests. The ignored adapter tests, doctests, Clippy and the Rust
1.88.0 check also passed on Linux.

## Native Rattle proofs

On 2026-12-23 and 2026-12-24 five upstream Rattle test packages went through
[native contract translation](anneal.md#prove-a-native-rattle-function).
These examples were selected for their total contracts. They measure
support for four specific shapes. They give no estimate of success
on arbitrary projects.

| Upstream package | Selected Rust function | Rust behavior checked | Kernel declarations replayed | Anneal time |
| --- | --- | --- | ---: | ---: |
| [Separate library A](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/tests/programs/separate/a) | `max` | All 65,536 pairs matched the byte maximum | 2,231 | 14.896 s |
| [Totality claim](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/tests/prover/claims/total) | `__rr_entry` | Process exited with 3 | 1,958 | 7.917 s |
| [Imported scalar proof](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/compiler/proving/proof-terms/tests/examples/scalars/imported) | `double` | All 256 bytes matched twice the widened input | 5,469 | 34.898 s |
| [Diamond dependency](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/tests/prover/diamond/bottom) | `same` | All 256 bytes returned unchanged | 2,116 | 16.140 s |
| [Inherited levels](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/tests/programs/levels/inherits) | `seven` | Returned exactly 7 | 1,958 | 8.437 s |

Each timing is one receipt's `timing_ms.total`, excluding translation,
admission and the runtime checks. These are individual observations.
The declaration counts include proof dependencies. All five schema 3
receipts reported `selected_unit_verified`, exact type, kernel replay by
`con-ron`, no proof holes, no specification warnings and no taints. The four
v1 proofs used `propext`. The v2 loop also used `Quot.sound`. The Rust
digests matched the files Crabsden emitted. The audit bound the same
request, capture, specification and model as the receipt.

As negative controls, change only `<` to `>` in the maximum, the returned
constant from 3 to 4, the loop increment from 2 to 3, the returned parameter
to 0, or the last constant from 7 to 8. With the original
requests and Lean files frozen, all five returned `proof_failed` in
`audit` with diagnostics in `Proof.lean`.

Use the [pinned Rattle tree](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle) as `ROOT`,
stable Rust 1.100.0 and [Anneal](https://github.com/google/anneal/tree/e5fc3ff6c2d07d4e21fbe8ce7ca798e40cb69244) with
`nightly-2026-05-31`, Lean 4.35.0 and Linux x86-64. Set `ANNEAL_CLI`,
`ANNEAL_CAPTURE`, `ANNEAL_SYSROOT` and `ANNEAL_LEAN` to the corresponding
trusted tools and sysroot.

### Live verification on 2026-12-27

At development revision 1 the live command below verified all fifteen pinned selections
on Linux x86-64 with stable Rust 1.101.0 and the Anneal, nightly and Lean
revisions above. Each row passed a fresh compiler capture, an exact theorem
check and `con-ron` replay with a schema 3 receipt.

| Selection | Kernel declarations replayed | Selection | Kernel declarations replayed |
| --- | ---: | --- | ---: |
| `max` | 2,231 | `small` | 2,136 |
| `total` | 1,958 | `latter` | 2,017 |
| `double` | 5,469 | `forward` | 2,022 |
| `bottom` | 2,116 | `keep_count` | 2,118 |
| `inherits` | 1,958 | `from_byte` | 2,128 |
| `keep` | 2,128 | `is_small` | 2,146 |
| `at_most` | 2,133 | `half` | 2,168 |
| `keep_twice` | 2,131 | | |

`to-rust --emit-anneal --verify-anneal` then verified the remaining native
selections described in this document.

| Selection | Requests verified | Kernel declarations replayed |
| --- | ---: | ---: |
| [Whole entry specification](#whole-entry-specification) `main` | 1 | 1,958 |
| [Bounded arithmetic](#bounded-byte-arithmetic) `next` | 1 | 2,188 |
| [Caller-tracked identity](#caller-tracked-byte-identity) `located` | 1 | 2,116 |
| [Property transport](#transporting-an-arbitrary-property) `same` | 1 | 2,122 |
| Inherited levels with `--all-functions` | 3 | 2,131, 2,122 and 1,958 |
| [Labeled countdowns](#countdown-proof-generation) with `--all-functions` | 13 | 2,339 each |

The four `anneal_live` tests passed, including controls that change the Rust
result while the proof stays fixed. All 15 ignored `anneal_lean` model tests
also passed, including their altered guards, operands, paths and results.

These results cover the selected functions under Anneal's experimental MIR
model and its trusted tools. The original Rattle proofs were not rerun.
The counts come from single runs.

### Run the upstream proof regression

From Crabsden, point `ROOT` at the pinned checkout's `rattle` directory.
Use a trusted, read-only snapshot. For the portable check only stable
Rust and the project dependencies are required.

```sh
cargo +stable run --locked --example check-anneal -- "$ROOT"
```

The [reviewed digests](../scripts/check-anneal.json) cover the five
selections above, the four [natural bounds](#natural-ghost-bounds),
one [machine word equality](#machine-word-equality), two
[Boolean selections](#guarded-boolean-calls), two [Unicode scalars](#unicode-scalars)
and one [even-byte division](#rattle-runner-packages).
The command generates each package, checks the Rust compiler result,
matches its entry and MIR profile, and compares the SHA-256 digests of
the source, retained proof files, Rust crate, request and Lean modules.
It does not run the projected programs. Generation leaves the proof status
at `proof_generated_unverified`. A changed digest requires review of the
source, emitted code and formal claim. Do not refresh the pins solely
to make a regression pass.

On 2026-12-26 all fifteen selections matched. Adding one newline to the
ghost package's retained `proofs/Invariants.antt` in a scratch copy
made the command reject the package. A missing verifier and an unknown
flag also stopped the command. None emitted a partial JSON report.

The separate replay regenerated all 133 pinned artifacts across nine
packages. Lean 4.35.0 accepted all fifteen generated proof modules and
`con-ron --verified` accepted each export after its digest check. Five
exports used previously authenticated compiler captures. The remaining
ten used explicit MIR models. Their hashes ensure reproducibility
of those models and cannot authenticate the compiler output. None of
these local checks produced a fresh Anneal receipt.

The `request.json` artifact digest covers the emitted file verbatim.
Anneal's `request_sha256` covers its normalized request with defaults
and declaration order applied. The five historical selections matched
both their original file digests and their respective normalized hashes.

For fresh verification of all fifteen selections, supply the four trusted
tool paths above on Linux x86-64 and request verification explicitly.

```sh
cargo +stable run --locked --example check-anneal -- "$ROOT" --verify-anneal
```

The live command requires a fresh audit for each entry. A failed
selection, a missing tool or a failed verification makes the command fail.
Inspect each JSON row for `selected_unit_verified`, a receipt digest
and a positive replay count. To keep full receipts, follow the
[individual procedure](#retain-individual-verifier-receipts) below.
Local model checks and historical receipts cannot satisfy this option.
All fifteen selections passed the [live run](#live-verification-on-2026-12-27).

### Rattle runner packages

The [upstream runner fixtures](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/tests/runner)
are a separate eight-root sample outside the 210 example and program
roots. From Crabsden, use the same pinned `ROOT` as above.

```sh
cargo +stable run --locked --offline --example check-runner -- "$ROOT"
```

The check inventories source digests and compiles without executing
projected code. It restores the archived sources of each standalone
success in a private directory. For `checked`, a separate retry supplies
the declared `halves` test dependency as a direct library after checking
the reviewed build and source digests. This broadens the dependency to
normal builds too. It is counted separately from standalone restoration.
Use `--require-all` to fail when any root remains unsupported.
Review generated reports before sharing them because compiler diagnostics
can include source excerpts and local paths.

| Package | Result on 2026-12-26 | Reviewed tests run separately |
|---|---|---:|
| `beside_main` | Compiled and restored | 1 |
| `members` | Compiled and restored | 1 |
| `halves` | Compiled and restored | 3 |
| `stack` | Compiled and restored | 4 |
| `checked` | Compiled with the explicit dependency | 1 |
| `endings` | Unsupported global heap declaration in an allocator macro | 0 |
| `exit_level` | Unsupported test-only thread-local declaration | 0 |
| `headers` | Public writer takes a dynamic descriptor outside the checked streams | 0 |

Standalone builds improved from zero at development revision 2 to four at development revision 3.
All ten reviewed tests passed in separate bounded processes using stable
Rust 1.100.0. The checker itself never launches these tests. The
[status regressions](../tests/runner_status.rs) also exercise failure
and ignore behavior. The [scope tests](../tests/termination_tree.rs)
reject competing abort bindings, opaque expansions and test-only
imports used by production functions.

For `halves::half`, the generated [even-byte contract](anneal.md#even-byte-division)
retains the modulo precondition. The pinned Rust nightly's Linux
post-drop MIR showed a division-by-zero assertion before division.
The [explicit model](../tests/anneal_lean/Half.lean) contains that branch.
Lean checked `Proof.verify` against the unit theorem, with only `propext`
reported. The independent kernel accepted 1,542 declarations. Mutations
of the divisor, assertion polarity or parity clause failed. The claim
covers the selected function only. The later [live run](#live-verification-on-2026-12-27)
binds this proof to a fresh capture of the generated Rust.

### Retain individual verifier receipts

To publish the five original selections separately and keep the raw
Anneal artifacts, use a fresh working directory.

```sh
set -eu
crabsden to-rust "$ROOT/tests/programs/separate/a" --name native_max \
  --crate --function max --emit-anneal --out max
crabsden to-rust "$ROOT/tests/prover/claims/total" --name native_total \
  --crate --function main --emit-anneal --out total
crabsden to-rust "$ROOT/compiler/proving/proof-terms/tests/examples/scalars/imported" \
  --name native_double --crate --function double --emit-anneal --out double
crabsden to-rust "$ROOT/tests/prover/diamond/bottom" --name bottom \
  --crate --function same --emit-anneal --out bottom
crabsden to-rust "$ROOT/tests/programs/levels/inherits" --name inherits \
  --crate --function seven --emit-anneal --out inherits
for project in max total double bottom inherits; do
  cargo +stable build --locked --offline --manifest-path "$project/Cargo.toml"
  "$ANNEAL_CLI" verify --capture "$ANNEAL_CAPTURE" --sysroot "$ANNEAL_SYSROOT" \
    --lean "$ANNEAL_LEAN" --request "$PWD/$project/request.json" \
    --receipt-out "$PWD/$project/receipt.json" --artifacts "$PWD/$project/artifacts" \
    --child-timeout-secs 120 --export-lean-lib
done
```

In the Crabsden checkout, export the four variables and run
`cargo +stable test --locked --test anneal_live -- --ignored --nocapture`
on Linux for the end-to-end regression test with original synthetic fixtures.
It checks the source, scope, audit bindings and negative controls. Ordinary
Cargo tests exercise generation and rejection without the Linux verifier.

On 2026-12-24 the integrated `--verify-anneal` path also verified the
identity and doubling functions under MIR profiles 1 and 2. Both produced
the same Rust, Lean modules and request bytes as the standalone runs.
An unavailable verifier prevented publication. These two runs exercised the
command before additional receipt checks for contradictory failure fields
and the selected body index. The final validator accepted all five saved
success receipts and rejected both new negative controls.

Anneal is experimental. Each proof covers one callable body under its MIR
model. The first request leaves seven other bodies and four owners outside
the proof. The second leaves the process adapter outside it. The loop is
the only callable body in its library, still under selected-unit scope.
The original Rattle proofs were not rerun in this exercise.

On a later regeneration, the Rust, request, specification and proof for
all five entries matched the earlier verified packages byte for byte.
Local Lean also rechecked `max`, `__rr_entry` and `double` against saved
`Captured` and `Expected` modules whose SHA-256 digests matched the audit
records.

On 2026-12-25, [archive comparison](anneal.md#compare-a-saved-verification)
at development revision 4 matched all five saved successful receipts and rejected all
five failed controls even when each failed receipt had its own matching
pin. The pins came from the previously retained records. For `same` and
`seven`, we regenerated the missing capture source using the identity
and constant MIR bodies and Anneal's serialized function names.
Both reconstructed files and the shared expected claim matched their
original audit digests exactly. Separately, Lean 4.35.0 recompiled all
five sets of `Captured`, `Spec`, `Expected` and `Proof`. The axiom check
reported `propext` in all five cases and `Quot.sound` only for `double`.
This reused previous capture and audit evidence. No new Anneal verifier
run or kernel replay took place.

At development revision 5, the [local Lean command](anneal.md#recheck-a-trusted-lean-proof)
recompiled the same five selections with warnings treated as
errors. All five returned `archived_lean_rechecked`. The additional check
confirmed the exact theorem type, the application of each unit theorem
to the captured program and specification, and the same axiom sets.
All five archived failures were rejected. In a separate synthetic test,
a matching receipt and capture containing a wrong function identity
passed the byte comparison but failed compilation of `Proof.lean`.
With the three trusted tool paths configured, reproduce the latter check
with `cargo test --locked --lib recheck_elaborates -- --ignored`.

At development revision 6, [local kernel replay](anneal.md#replay-a-pinned-proof-export)
regenerated the exact five proof streams from the pinned receipts and
ran `con-ron --verified` on each. All five succeeded and the five failed
controls were rejected. Initial exports using Lean's default asynchronous
elaboration matched two digests. The maximum contained different generated
matcher names. Using `-DElab.async=false` as in the
[Anneal compiler invocation](https://github.com/google/anneal/blob/e5fc3ff6c2d07d4e21fbe8ce7ca798e40cb69244/trusted/cargo-anneal/src/stage.rs#L558-L600)
restored all five matches without rewriting the streams.
This exercised the local kernel with archived MIR. It did not repeat
the Linux capture or Anneal comparator.

On 2026-12-26 we recovered the five `Captured` and `Expected` pairs
from the pinned Anneal renderer, typed MIR reconstructions and the
expected-claim templates. All ten source digests matched the previous
replay records. For each selection we also checked the pinned `Spec`,
`Proof` and theorem-checking module, recompiled the five modules and
required the exact archived export digest before running
`con-ron --verified --jobs=1`. All five streams matched and passed.
This local check used historical digests and reconstructed inputs.
It did not authenticate a new Rust capture or issue new Anneal receipts.

The first `same` export differed with default elaboration of the libraries.
We stopped before kernel replay, then rebuilt `Trusted` and the required
`Anneal.MirWp` dependencies with
`-j1 -t0 -DElab.async=false -Ddebug.skipKernelTC=false`. The unmodified
stream then matched. Preserve the original digests when investigating
an export difference.

Before development revision 7 the stricter `--all-functions` command accepted two of those five packages.
The totality claim and imported scalar example each have one source
function. Both sets of generated Rust and Lean files matched the original
selections. Lean 4.35.0 rechecked the indexed proofs against the same
digest-matched captures and expected claims. The indexed proof directory
changes the normalized request, so the prior receipt cannot certify the
new request. [Inherited levels](#transporting-an-arbitrary-property) now emits all
three units, bringing full inventories to three of these five packages.
Separate library A and the diamond dependency have unsupported declarations.
The installed CLI reproduced this result on 2026-12-26. The three
successful inventories produced five indexed requests. The two
additional inherited entries passed Lean and independent kernel checks
on hand-written MIR models. As with the individual selections, model
checks do not supply a fresh indexed receipt.

### Guarded Boolean calls

On 2026-12-26 the pinned
[calls package](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/compiler/proving/proof-terms/tests/examples/calls)
generated the same Rust library for both selections. The compiler
warned that `first` was unused in the executable body. The argument
appears in the [original precondition](anneal.md#guarded-boolean-calls).

```sh
package="$ROOT/compiler/proving/proof-terms/tests/examples/calls"
for f in latter forward; do
  crabsden to-rust "$package" --crate --function "$f" --emit-anneal \
    --name bools --out "bools-$f"
done
cargo +stable test --locked --test anneal_lean boolean -- --include-ignored
```

Set the three Lean variables described [below](#natural-ghost-bounds)
before running the last command. Both guarded calls and both caller
inputs returned the expected Boolean. Two additional executions with
a false guard were outside the source precondition. Lean 4.35.0 accepted
the generated theorems with only `propext` on explicit MIR models.
Independent kernel checks accepted 1,392 declarations for `latter`
and 1,397 for `forward`. Changing the guard argument to false,
redirecting the call or copying the wrong parameter failed the checks.
The later [live run](#live-verification-on-2026-12-27) verified both. A full inventory
was refused because the package contains unsupported functions.

### Unicode scalars

The [upstream characters package](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/compiler/proving/proof-terms/tests/examples/chars)
has seven functions. The two [scalar profiles](anneal.md#unicode-scalars)
produced identical Rust libraries with different selected claims. On
2026-12-26 `from_byte` agreed with Rust's `char::from` on all 256 bytes.
`is_small` returned true on all 1,112,064 valid Unicode scalar values.
The checks used Rust's `char::from_u32` to skip surrogate code points.

Lean 4.35.0 reported only `propext` on explicit models of the cast and
comparison. Independent kernel checks accepted 1,501 declarations for
`from_byte` and 1,521 for `is_small`. The later
[live run](#live-verification-on-2026-12-27) verified both. An all-functions request and a live request
without tools both stopped before publishing a package. A reference to
the field of a borrowed record in `code` is outside these profiles.

With the Lean variables in [the model procedure](#natural-ghost-bounds),
generate each package and run the synthetic mutation tests with

```sh
package="$ROOT/compiler/proving/proof-terms/tests/examples/chars"
for f in from_byte is_small; do
  crabsden to-rust "$package" --crate --function "$f" --emit-anneal \
    --name chars --out "chars-$f"
done
cargo +stable test --locked --test anneal_lean character -- --include-ignored
```

### Machine word equality

The private `keep_count` function in the pinned ghosts package produced
the [word equality contract](anneal.md#machine-word-equality) on 2026-12-26.
The first command generates this package. The second runs the synthetic
word equality regression with the Lean variables listed below. The
separate model and independent kernel check for `keep_count` are described
after the commands.

```sh
crabsden to-rust "$ROOT/compiler/proving/proof-terms/tests/examples/ghosts" \
  --crate --function keep_count --name ghosts --emit-anneal --out word
cargo +stable test --locked --test anneal_lean word_equality -- --include-ignored
```

The emitted Rust kept the helper private. Its public caller returned
the correct length for six byte slices and three zero-sized element
slices, including `usize::MAX` on a 64-bit host. The helper's compiler
MIR showed a copy of argument one to the return slot. On the explicit
MIR model, Lean 4.35.0 reported only `propext` and independent kernel
verification accepted 1,491 declarations. Changing the width tag,
copy, guard or required result broke the checks. The caller has no
proof here. Generation alone still reports `proof_generated_unverified`.
The later [live run](#live-verification-on-2026-12-27) verified this selection.

### Natural ghost bounds

At development revision 8, four individual selections from the pinned
[ghosts project](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/compiler/proving/proof-terms/tests/examples/ghosts)
compiled to identical Rust libraries. To reproduce the projections, use
the [pinned Rattle tree](#native-rattle-proofs) and fresh output paths.

```sh
package="$ROOT/compiler/proving/proof-terms/tests/examples/ghosts"
for f in keep at_most keep_twice small; do
  crabsden to-rust "$package" --crate --function "$f" --emit-anneal \
    --name ghosts --out "ghosts-$f"
done
cargo test --locked --test anneal_natural
```

Set `CRABSDEN_LEAN` to the Lean executable, `CRABSDEN_LEAN_LIB` to the
library root containing the compiled `Trusted` modules and `CRABSDEN_MIR_WP`
to the root containing the compiled `Anneal/MirWp` modules. To run the
four proof checks and their negative controls, use

```sh
cargo +stable test --locked --test anneal_lean lean_checks_ghost_ -- --ignored
```

The generated `keep`, `at_most` and `keep_twice` returned the input for
all 256 bytes. `small()` returned 3. Lean 4.35.0 accepted each
`Proof.verify : Expected.claim` with only `propext` against hand-written
MIR models. At development revision 9, the four independent `lean_checks_ghost_`
tests in `anneal_lean` also rejected weakened guards and omitted bodies.
At development revision 10 the theorem additionally fixes the returned byte for every
terminal outcome. All four tests rejected an off-by-one result. The four
upstream model proofs recompiled and passed independent `con-ron` checks.
The models supply the assumed program for these checks. They do not
bind the theorem to a compiler capture.
The nightly compiler emitted identical Linux MIR for every selection.
Generation alone still reports `proof_generated_unverified`. The later
[live run](#live-verification-on-2026-12-27) verified all four from fresh captures. They are separate from the five archived
replays. This mixed package also contains generic code, a closure and trait
implementations. It fails the stricter `--all-functions` request.

### Caller-tracked byte identity

The [paths package](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/compiler/proving/proof-terms/tests/examples/closures/paths)
also contains a private byte identity with `#[track_caller]`.

```sh
crabsden to-rust "$ROOT/compiler/proving/proof-terms/tests/examples/closures/paths" \
  --crate --function located --name native_located --emit-anneal --out located
cargo test --locked --test anneal_lean caller_tracked -- --include-ignored
```

The test command needs the [local Lean libraries](anneal.md#recheck-a-trusted-lean-proof).
At development revision 11 the generated Rust retained the marker and returned the
input for all 256 bytes in a same-module harness. A synthetic pair of
identities with and without the marker produced identical MIR bodies
on stable macOS and nightly 2026-05-31 targeting x86-64 Linux. Lean
4.35.0 accepted the generated `Proof.verify` as `Expected.claim` against
a hand-built identity model for `located`. It listed only `propext`.
A different function path in the model failed. This checks the template
and path binding. The later [live run](#live-verification-on-2026-12-27) verified `located`
from a fresh capture.

### Transporting an arbitrary property

At development revision 12, the inherited-levels package also yielded a request for
`same`. The generated Rust returned the original value for all 256 byte
inputs. Its [Lean contract](anneal.md#prove-a-native-rattle-function)
requires a witness that transfers every small type family from the input
to the returned byte. Lean 4.35.0 accepted this proof on a hand-built
identity MIR and listed only `propext`. In a separate synthetic test,
changing the selected module path caused Lean to reject the proof.
At development revision 7, `keep` also carries the ghost precondition through a call
to `same`. The indexed preview compiled and generated a request for
each of `keep`, `same` and `seven`. All 513 Rust assertions passed,
covering both identities on every byte and the constant. Lean 4.35.0
checked all three generated specifications and proofs against separate
hand-constructed MIR models with `Proof.verify : Expected.claim` and
only `propext`. Tests reject changes to the helper's path, instructions
and call target. The models do not authenticate the compiler output.
The later [live run](#live-verification-on-2026-12-27) verified the single `same` request and
all three indexed requests. The previous single-unit receipt applies only
to its own request for `seven`. The
diamond library has a separate receipt for a different `same`.

```sh
crabsden to-rust "$ROOT/tests/programs/levels/inherits" --name chosen \
  --crate --function same --emit-anneal --out transport
crabsden to-rust "$ROOT/tests/programs/levels/inherits" --name inherited \
  --crate --all-functions --emit-anneal --out inherited
```

### Functions in native file modules

At development revision 13, a three-file fixture selected `a::b::code` independently
of a same-named function in the crate root. A four-file fixture checked
the normalized request digest, source ordering and rejection of changed
or omitted siblings. The private runner rejected a modified leaf and a
replaced parent directory. Lean 4.35.0 accepted the generated identity proof
for a hand-built byte MIR and rejected the same instructions under the
wrong function path. This is a local elaboration test. The `anneal_live`
suite in the later [live run](#live-verification-on-2026-12-27) covers nested selection.

Run the local check with `CRABSDEN_LEAN` pointing at Lean and
`CRABSDEN_LEAN_LIB` at the directory containing the compiled Anneal
`Trusted` modules. Set `CRABSDEN_MIR_WP` if the compiled `Anneal/MirWp`
modules are in a different directory.

```sh
cargo +stable test --locked --test anneal_lean -- --ignored
```

The Linux-only `anneal_live` suite also contains a fresh nested proof
and a wrong-result control with frozen Lean files.

### Countdown proof generation

At development revision 14 the [labeled countdown package](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/compiler/proving/proof-terms/tests/examples/unasked/part_labels)
produced 13 separate requests, one for each total function. All 13
functions returned zero on each of the 256 byte inputs. Lean 4.35.0
checked the generated `down_steps` proof against a local reconstruction
of nightly MIR, reported only `propext` and rejected a substitution of
addition for subtraction. That local check left `proof_generated_unverified`.

At development revision 15 a single [all-functions selection](anneal.md#cover-every-native-free-function)
reproduced all 13 requests from the same package. Every Rust and Lean
file matched the individual runs byte for byte. Only the indexed proof
root changed in each request. The command generated 45 artifacts including
the source archive and build inputs. The local tests cover crossed
receipts, changed proof roots, incomplete selections and isolated staging.
The later [live run](#live-verification-on-2026-12-27) verified all 13 indexed requests.

```sh
crabsden to-rust "$ROOT/compiler/proving/proof-terms/tests/examples/unasked/part_labels" \
  --crate --function down_steps --name countdown --emit-anneal --out countdown
crabsden to-rust "$ROOT/compiler/proving/proof-terms/tests/examples/unasked/part_labels" \
  --crate --all-functions --name countdown --emit-anneal --out countdown-all
```

### Whole entry specification

At development revision 16, the [standalone program with a complete specification](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/tests/prover/claims/total_spec)
compiled and returned 3 with no output. Its request and both Lean files
matched those of the previously verified totality claim with the same
package name. Its Rust source differed by a blank line and had a different
digest. Lean 4.35.0 accepted this proof with the earlier authenticated
capture and expected claim, with `propext` as its sole axiom. Against
the saved wrong-result capture the same proof failed at the return
equality. This checks the Lean derivation. The later
[live run](#live-verification-on-2026-12-27) verified the new Rust source.

```sh
crabsden to-rust "$ROOT/tests/prover/claims/total_spec" --crate \
  --function main --name native_total --emit-anneal --out entry
cargo +stable test --locked --test anneal_native
```

### Bounded byte arithmetic

The [upstream named callbacks package](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/compiler/proving/proof-terms/tests/examples/closures/paths)
exercises a prelude proof bound and a callback with both level and runtime
arguments. At development revision 17, the full Rust library compiled with stable 1.100.0.
With overflow checks enabled, `next` returned the expected successor for all
255 inputs allowed by its precondition. The harness also exercised calls by
name, a mutable borrow and a leveled callback. One unused-parameter warning
remained. This package is outside the 210-root corpus below.

The emitted request selects only `next`. Nightly 2026-05-31 targeting
`x86_64-unknown-linux-gnu` emitted a single MIR block with a live temporary,
copy, addition by one, dead temporary and return. Lean 4.35.0 accepted
the emitted modules against an independently constructed model of those
instructions and Anneal's expected claim. The proof depended only on
`propext`. In separate addition and multiplication tests, changing the
captured operand or widening the source interval by one broke the proof.
The later [live run](#live-verification-on-2026-12-27) verified `next` from a fresh capture.

```sh
crabsden to-rust "$ROOT/compiler/proving/proof-terms/tests/examples/closures/paths" \
  --crate --function next --name native_next --emit-anneal --out successor
cargo +stable test --locked --test anneal_arithmetic --test level_calls --test drop_bounds
# With CRABSDEN_LEAN, CRABSDEN_LEAN_LIB and CRABSDEN_MIR_WP configured
cargo +stable test --locked --test anneal_lean -- --include-ignored
```

## Upstream projects on 2026-12-25

The same 210 regular `lib.rt` and `main.rt` paths from the
[pinned source tree](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle)
went through stable Rust 1.100.0. The changes through development revision 18 matched
all 312 source digests and all 210 root paths from the previous check.
They retained all 200 previous successes, including the configured one.
No root needed a stronger configuration. Syntax inspection accepted
118 of 118 example files and 152 of 194 program files. File-level syntax
inspection skips some adaptations that require target context, so a root
can compile even when its standalone syntax check fails. The previous
builds column counts default builds at development revision 19. The current columns
include the 2026-12-26 recheck at development revision 20. On other hosts install the
[Linux target](targets.md#operations-on-borrowed-streams) for the TCP root.

Run the [Rust corpus checker](../scripts/check-rattle.rs) from Crabsden
with `ROOT` pointing to the upstream `rattle` directory. Only enable links
after reviewing the checkout. Use a fresh results file.

```sh
cargo +stable run --quiet --locked --example check-rattle -- "$ROOT" \
  --workspace-links \
  --retry examples/ray_tracer/avx512/machine/src/lib.rt kernel=avx512 \
  > results.json
```

The checker calls the library equivalents of `to-rust FILE --crate` and
retries failures in workspace mode. An explicit configuration applies
only after both attempts fail. Each root counts at most once. The JSON
records digest, syntax outcome and each compiler result or diagnostic
code by relative path. Use `--require-all` to return an error after reporting
any failed roots. The checker links test harnesses without running them,
publishing packages or starting a proof run.

For a regression check, add `--baseline previous.json` before the redirection.
Keep the upstream revision, link policy, retry settings and Rust compiler
fixed. The checker compares inventoried paths and SHA-256 digests, validates
the recorded attempts and compares compiler identities on successful builds.
It does not fingerprint BUILD files or dependencies outside the inventory.
The `comparison` object lists gains, losses and changes in the first
successful build mode. The command writes the report and exits unsuccessfully
if syntax or build coverage is lost on any path or a path now needs workspace
resolution or explicit configuration. New successes cannot mask a regression.

| Roots | Previous builds | Standalone | Added by workspace | Default builds | With explicit configuration |
| --- | ---: | ---: | ---: | ---: | ---: |
| Examples | 43 | 16 | 27 | 43 / 44 | 44 / 44 |
| Test programs | 161 | 125 | 40 | 165 / 166 | 165 / 166 |
| Combined | 204 | 141 | 67 | 208 / 210 | **209 / 210** |

The callback changes first lost `allowing/listed` because a statement
macro in a sibling function prevented marker resolution. At development revision 17,
the resolver keeps that ambiguity inside the block. The repeated check
matched all 312 file digests and kept the same 197 successes, with no
change in required configuration or syntax coverage.

The last column includes one additional root. The AVX-512 machine library
is incompatible with the default kernel. Crabsden also checked
the [explicit selection](targets.md#from-rattle) `--workspace-define kernel=avx512`.
This selected the wide machine, claim and demo and excluded the AVX2 machine.
All processor functions use the supplied reference bodies in Rust.
The configured total rose from 95 to 110 at development revision 21. Those 15 gains cover
arithmetic and quadratic roots (4), proof-level parameters (3), abort and
empty-container destruction (4), linked set data structures (1) and
dynamic trait dispatch (3). The next nine gains cover stream sessions
(`ended`, `head`, `printers`), locks (`allowing/leveled`, `allowing/library`,
`forks`), slots (`allowing/reading`, `by_hand/slots`) and level-indexed
callable fields (`levels/code`). For all nine, passing the generated Rust
back through `to-rattle --crate` and then `to-rust --crate` reproduced the
same compilable Rust sources ignoring blank lines. This checks stability
after projection. It does not reconstruct the original Rattle proofs.

The 22 gains at development revision 22 cover 19 destructor targets, `endless`, `keyed/oneshot`
and `steps`. For `destructors/diamond/top`, `destructors/chain`,
`destructors/initial` and `steps`, repeating the Rust-dialect round trip
reproduced the same set of compilable Rust files including all dependencies,
ignoring blank lines.

The 15 gains at development revision 23 cover the async, synchronization, trait
and text cases below. The next 13 at development revision 24 cover checked memory
access (6), named order policies (4), logged files (2) and boxed lending
traits (1). Another ten at development revision 25 cover explicit cleanup, ownership
models, empty pointer contracts, byte keys and owned buffers.
The next nine at development revision 26 cover allocator traits (3), recoverable
allocation (1), synchronized counters and flags (2) and borrowed task
queues (3). At development revision 27, the owner library, its client and the cell
program added three more. At development revision 28 and development revision 29, four file operations
programs, an allocation example and a Linux probe added six more.
At development revision 30 the local C library and application under `assuming` compiled
in workspace mode. At development revision 31 the standalone signal example compiled.
At development revision 18 two more standalone programs compiled using the socket adapter.
At development revision 32 the diagnostic example compiled in standalone mode.
The pinned allocator adapter added two workspace clients at development revision 33.
All 312 input digests matched. The comparison found no lost root,
stricter configuration or syntax regression. After tightening byte
inference we regenerated, built and ran both allocator clients again.
The gains through development revision 34 are one standalone program and two workspace
roots. All 312 digests matched again. The comparison found no lost root,
harder configuration or syntax regression. After the scan we rechecked
the affected roots with the tightened allocator rules and TCP diagnostics.
At development revision 20, the checker matched all 312 digests again and gained
`linux/tcp` without losing a root, a syntax check or a build mode.
It now compares the recorded target on previously successful builds.
The 2026-12-26 recheck at development revision 35 matched all 312 input file digests
and all 210 package roots. The same 44 examples and 165 test programs
compiled, including the configured and cross-compiled cases.
The 2026-12-26 recheck after development revision 36 again matched all 312 digests,
210 root paths, successful targets and build modes. The remaining
failure is `linux/others`, starting at `linux::pipe`.
Its raw calls also include file handles, mount queries and message queues.
The [socket diagnostic](targets.md#socket-operations) now reports 19 direct
calls to 17 unsupported operations in the file. Its remaining `write`
call needs a pipe descriptor. The socket adapter cannot establish ownership
of that descriptor. A targeted conversion stopped before emitting a package.
The corpus includes negative fixtures. Keep them visible in the denominator.
No Rattle compiler verdict or whole-project Anneal proof is implied.

### Owned pipe descriptors

The [closed process adapter](targets.md#closed-linux-programs) accepts
checked pipe creation, complete little-endian descriptor extraction and
guarded duplication. Two synthetic programs built with stable Rust, exited
with their expected statuses of 63 and 64, and restored the exact original
Rattle source. The first transferred bytes using two separate duplicates
and observed EOF after closing both writers. The second used the direct
descriptor expressions. Additional tests checked logical slots 256 and
258, failure with only one free slot, alias revocation, tampered archives
and the original process adapter's unchanged source digest.

The upstream `linux/others` example ignores pipe creation failures, uses
only the low byte of each descriptor, assumes the requested minimum is
the result of duplication and calls additional kernel APIs. Neither
standalone nor workspace conversion could establish those requirements.

```sh
cargo +stable test --locked --test linux_pipe --test linux_process --test linux_transfer -- --include-ignored
cargo +stable test --locked --manifest-path runtime/unix/process/Cargo.toml
```

### Checked Linux transfers

On 2026-12-26 the [synthetic transfer program](../tests/linux_transfer.rs)
cross-compiled for x86-64 Linux. In an isolated Linux 7.3.8 guest it
copied three bytes with `tee`, consumed two with `splice` and read the
remaining byte through a checked duplicate. It exited successfully.
The tests also rejected a changed operation in a restoration receipt.

The upstream rerun matched all 312 file digests and 210 package roots.
All 44 examples and 165 of 166 test programs compiled, with no change in
build mode. The upstream `linux/others` program still fails the descriptor
checks above. Its remaining raw operations also include unsupported kernel
interfaces. The program was excluded before publication.

### Borrowed TCP diagnostics

The [TCP program](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/tests/programs/linux/tcp)
keeps its original Rust macros. The structural check counted 16 borrowed
operations. A stable Rust build for `x86_64-unknown-linux-musl` produced
one executable for both isolated, loopback-only Linux guests. Both loaded
`inet_diag` and `tcp_diag` and passed all seven TCP adapter tests.

| Linux kernel | Lines matching the upstream fixture | Timer options 44 and 45 |
| --- | ---: | --- |
| 6.12.117 | 9 / 11 | Both returned `-92` (`ENOPROTOOPT`) |
| 7.3.8 | 11 / 11 | Both accepted the requested timer values |

Both executions exited successfully. The state, received byte count,
output queue, abrupt and normal closes, and thread name agreed on both.
This tests the observed results for these connections. The diagnostic
interface can return [additional errors](targets.md#operations-on-borrowed-streams).

From a trusted Crabsden checkout, cache the separately locked TCP
dependencies before translation. On hosts other than x86-64 Linux,
install the [Linux target](targets.md#operations-on-borrowed-streams) first.

```sh
cargo +stable fetch --locked --manifest-path runtime/unix/tcp/Cargo.toml
crabsden to-rust "$ROOT/tests/programs/linux/tcp" --crate \
  --preserve-rattle --name tcp --out tcp
cargo +stable test --locked --manifest-path runtime/unix/tcp/Cargo.toml
cargo +stable test --locked --lib linux_tcp -- --include-ignored
cargo +stable test --locked --test borrowed_tcp -- --include-ignored
CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
  cargo +stable build --target x86_64-unknown-linux-musl --locked --offline \
  --manifest-path tcp/Cargo.toml
```

The last command builds the static guest binary and requires the musl
target even on Linux. Review the generated code and run it only in an
isolated Linux guest with loopback networking.

### Closed process, size observer and foreign callback

```sh
crabsden to-rust "$ROOT/tests/programs/linux/unclaimed" --crate \
  --preserve-rattle --name unclaimed --out out-unclaimed
crabsden to-rust "$ROOT/tests/programs/noting/src/main.rt" --crate \
  --workspace-root "$ROOT" --workspace-links --name noting --out out-noting
crabsden to-rust "$ROOT/tests/programs/noting/hooks/src/lib.rt" --crate \
  --workspace-root "$ROOT" --workspace-links --name hooks --out out-hooks
```

All three Rust packages compiled. We ran the two programs in an isolated
unprivileged Linux guest without external networking or host mounts.
All eight Rust build input hashes matched before and after the check.
With an empty working directory, EOF on stdin and piped stdout,
`unclaimed` printed `hi` and a newline and exited 42. The directory
stayed empty. The [private descriptor adapter](targets.md#closed-linux-programs)
checks invalid null requests locally. Four runtime tests and an independent
generated fixture exercised file aliases, rename and process operations.

The size observer `noting` exited 7 with no output. Both programs
had empty stderr. These observations cover explicit byte owners and
their cleanup. Rust's global allocator can behave differently.
The `hooks` library compiled with a required host argument. A synthetic
client supplied two distinct implementations, checked the callback count
and checked sized and unsized associated types. The original host and ABI
were unavailable. Both workspace roots also returned through the Rust
dialect and compiled again with only blank-line changes to the Rust.

Four separate [borrowed-stream](targets.md#operations-on-borrowed-streams)
runtime tests and a synthetic projection passed on isolated Linux loopback.
Both retransmission timer options returned `ENOPROTOOPT` on Linux 6.12.115.
Successful kernel implementations of those options remain untested.

### Byte pools and diagnostic termination

Use the pinned workspace for both allocator clients. Each command
below writes a new package and checks its generated Rust.

```sh
for target in bare chosen; do
  crabsden to-rust "$ROOT/tests/programs/$target/src/main.rt" --crate \
    --workspace-root "$ROOT" --workspace-links --name "project_$target" --out "$target"
done
crabsden to-rust "$ROOT/tests/programs/reports" --crate --name project_reports --out reports
cargo test --locked --lib crate_target::workspace::bump
cargo test --locked --test portable_abort
```

All three generated packages built with stable Rust, locked and offline.
With empty environments, `bare` returned 5 and `chosen` returned 42 with
empty output streams. The second program transfers ownership across a
worker boundary and allocates from a destructor. Synthetic tests checked
pool rotation, allocation during TLS teardown, missing and substituted
dependencies, and integer inference. Review [the adapter limits](targets.md#per-thread-byte-allocations).

We cross-linked the generated `reports` for x86-64 Linux with musl and
ran it unprivileged in an isolated guest with core files disabled.
It terminated with SIGILL (4), no stdout and exactly the expected
28 bytes on stderr, including the final newline. The Rust runtime
raises a signal in software. It requires the [delivery conditions](reverse.md)
and does not reproduce a hardware fault.

The workspace importer cannot be combined with native proof generation.
Neither allocator client resolves its dependencies as a standalone
package. The signal runtime stops native proof generation with `ANN001`.
None of these three executions carries an Anneal proof.

### Socket programs

Both `tests/programs/linux/sockets` and `tests/programs/linux/options`
compiled as locked offline packages. Preserving and restoring the
original Rattle recovered the exact source bytes. We cross-linked both
unmodified Rust projections for `x86_64-unknown-linux-musl` and ran them
in a temporary Linux 6.12.115 guest with only loopback, no network card
and no host mounts. The TCP and UDP program returned 42 with empty streams.
The options program returned 0 with empty stderr. All 252 bytes of stdout
matched the upstream fixture after stripping serial-console carriage returns.
All ten [runtime tests](targets.md#socket-operations) passed there and on macOS.

On macOS the first program also returned 42 with empty streams. For the
second we changed the two wildcard binds to loopback in a diagnostic copy.
Ten of thirteen lines matched. The default probe count, IPv6 unicast hop
limit and minimum buffer values differed. The program displays only the
low 16 bits of those values. Do not infer cross-platform equality.

To reproduce the builds, set `ROOT` as above and use fresh output directories.
Run the binaries only in isolation. The original options program binds
UDP port 4000 on wildcard addresses.

```sh
for project in sockets options; do
  crabsden to-rust "$ROOT/tests/programs/linux/$project" --crate \
    --name "$project" --preserve-rattle --out "$project"
  cargo +stable build --locked --offline --manifest-path "$project/Cargo.toml"
  crabsden to-rattle "$project" --crate --restore-rattle --out "$project-back"
  cmp "$ROOT/tests/programs/linux/$project/src/main.rt" "$project-back/src/main.rt"
done
```

Both `--emit-anneal --all-functions` requests stopped with `ANN001`
and left no output directory. The native proof profile cannot model the
Unix runtime. The [five selected proofs](#native-rattle-proofs) use
different packages.

### Behavior checks

- The translated `assuming` library and application built offline with
  their lockfiles. The application returned 42 with no output. The Rust
  projection uses the checked local definitions, byte-order conversion
  and empty string constructor. Review the [foreign contract boundary](targets.md#foreign-definitions-in-a-workspace).
  The translated `linux/signals` child printed `ready`, received TERM,
  returned status 15 and left stderr empty. The synthetic signal test
  also checked mask inheritance, late subscriptions and the Linux USR1
  number. Run `cargo test --locked --test foreign --test signals`.
- For the six programs at development revision 28 and development revision 29, `--preserve-rattle` followed by
  `--restore-rattle` recovered all 35 source and AnTT files byte for byte.
  We checked artifact hashes and built each package offline under its
  own target directory. All 12 cases matched the expected status and
  file contents with empty stdout and stderr. The copy programs handled
  missing input, missing arguments and an 8,507-byte binary payload.
  The fixed-path copy also refused an output hard link to its input
  without damaging the bytes. The replacement programs wrote one byte
  or 4,096 zero bytes. An existing staging file stopped the durable
  replacement and preserved both files. The allocator program returned
  7. The probe returned 1 for a missing file and 0 for an existing file.
  These checks do not simulate power loss or a kernel close error.
  On each of the six packages, `--emit-anneal --all-functions` returned
  `ANN001` before publication. The parser rejects the file programs'
  I/O or panic clauses and the raw operations in the other two programs.
  The archive preserves those obligations for review.
- At development revision 27, `owner/pointer`, `owner/app` and `cells` each recovered
  their generated Rust sources through a Rust to Rattle to Rust cycle,
  ignoring blank lines. After hash checks and offline builds, the owner
  client and cell program exited with 42 and no output. The former checks
  borrowed dispatch and one observable drop. The latter exercises aliased
  cells, reference counts, worker transfers and a mutex.
- Before the SIGILL adapter, `reports` compiled and round-tripped only with
  `--portable-abort`. The table counts only the later strict result.
  A synthetic probe substituted a controlled exit after the diagnostic
  write. It checked the stream, location bytes and truncation inside a
  UTF-8 character. This does not establish signal equivalence.
- At development revision 26 all nine additions reproduced the same set of compilable
  Rust files after a Rust to Rattle to Rust cycle, ignoring blank lines.
  The three libraries were `allocator/allocator`, `queue/tasks` and
  `queue/tree`. After artifact checks and offline builds, the six programs
  ran with empty input and produced no output. Both allocator clients
  exited with 1, `allowing/fallible` with 42, `counter` with 200, `dekker`
  with 0 and `queue/app` with 15. Those statuses matched the individual
  program expectations. The runs do not establish all thread interleavings
  or exact allocation failure thresholds.
- At development revision 25, all ten new packages reproduced their Rust files,
  including dependency sources, after a Rust to Rattle to Rust cycle
  ignoring blank lines. The five libraries were `by_hand/atomic`,
  `by_hand/clauses`, `by_hand/held`, `levels/leveled` and `keyed/pairs`.
  After verifying artifact hashes and building offline, `linear` and
  `keyed/app` each exited with 7, `levels/instances` with 19 and
  `vec/app` with 33. `writers` exited with 0 and wrote exactly
  `hi\nhi\n`. The tests cover the generated Rust. Check the original
  ownership proofs and [memory edits](reverse.md) separately.
- For the 13 gains at development revision 24, all generated Rust packages passed a
  Rust to Rattle to Rust cycle with identical Rust files ignoring blank
  lines, including dependency sources. After checking artifact hashes
  and building offline, `orders/app`, `lending/reader` and `operations`
  exited with 19, 21 and 7 respectively. `orders/scalars` passed its
  assertions. `save` preserved all 8,198 bytes of a binary stream.
  `reopen` left the first file empty, wrote one byte to the second
  and printed a newline. These runs check specific behavior. They do
  not verify the original I/O traces or all possible thread schedules.
- For the 15 gains at development revision 23, each Rust to Rattle to Rust cycle kept the
  same set of compilable Rust files, ignoring blank lines. The two
  libraries were `later/delays` and `keyed/channel`. The 13 reviewed
  programs produced the following results with no standard input.

  | Program | Exit | Observation |
  | --- | ---: | --- |
  | `allowing/jumping` | 0 | Both iterator assertions passed |
  | `allowing/listed` | 42 | Callable, iterator and sorting checks completed |
  | `orders/rivals` | 121 | Default and named dispatch chose distinct implementations |
  | `blocks`, `migrating`, `later/app` | 42 | Repeated polls, worker transfer and an imported future completed |
  | `cancel` | 0 | Both the pending and ready paths preserved the ticket invariant |
  | `keyed/bank` | 8 | Mutation preserved both balances in aggregate |
  | `keyed/in_order`, `keyed/counting` | 12 | Both receivers observed 0, 1, 2 in order |
  | `local` | 42 | The worker saw an independent first visit |
  | `text` | 42 | The text and conversion checks completed |
  | `showing` | 0 | Standard output was exactly `#7>#12` without a newline |

- The translated destructor diamond and chain both exited zero, including
  their 64 orderings. An earlier build of the chain exited 4 because a
  scoped worker skipped destruction. The regression now checks cleanup at
  scope exit. The initializer exited zero. The detached worker signaled
  through the destructor and the program exited 100. Scheduling can change
  that outcome. The endless worker example exited 7 and `steps` exited 3.
  The checks used bounded, offline Rust builds of reviewed inputs.

- Both zlib graphs compiled, including the default codec and the
  `variant=lean-zip` choice. For each, the host zlib 1.2.12 decoded 385
  generated streams across levels 0 through 10. Each Rust library decoded
  350 independently produced streams. All payloads, lengths and 35 direct
  Adler-32 checks matched. The 35 inputs included nine larger than 32 KiB,
  up to 131,073 bytes. Both implementations read all 385 of the other's
  streams. The two encodings differed in 49 cases. Per graph, 1,400 damaged
  streams, 1,750 truncations and 350 streams with trailing bytes returned
  `Invalid`. All 670 undersized output checks returned `TooSmall`.
- Both zlib libraries and the raw inflater were converted back through
  `to-rattle --crate --workspace-root` and projected into Rust again.
  Their Rust sources matched ignoring blank lines, their declared dependency
  edges matched, and Cargo built the test harnesses offline.
- The expression compiler's interpreter matched 4,920 exact expected results
  from direct trees and parsed postfix expressions. Twenty invalid inputs
  failed as expected. Four pipe cases checked the emitted object bytes in
  memory. The generated machine code was never executed.
- The ray tracer's 14-package demo compiled. All four synthetic scenes
  passed the input checks. The fast and plain implementations produced
  identical RGB values on 104 of 157 pixels. On 140 pixels every channel
  differed by at most one. The largest channel difference was five.
  These implementations differ in precision, tolerances and summation order.
  This comparison cannot establish equivalence to the original processor code.

### Repeat the codec smoke test

Run from the Crabsden checkout in a disposable environment. Use the same
Rattle `ROOT` described above. Inspect the generated source and manifests
before running the second block. Repeat in a fresh directory with
`--workspace-define variant=lean-zip` to try the other codec.

```sh
work=$(mktemp -d)
crabsden to-rust "$ROOT/examples/zlib/zip" --crate --workspace-root "$ROOT" \
  --workspace-links --out "$work/zlib_zip"
```

```sh
mkdir -p "$work/check/src"
cp scripts/check-zlib.rs "$work/check/src/main.rs"
cat > "$work/check/Cargo.toml" <<'TOML'
[package]
name = "zip_check"
version = "0.1.0"
edition = "2024"
[workspace]
[dependencies]
zip = { path = "../zlib_zip" }
[profile.release]
overflow-checks = true
TOML
cargo +stable generate-lockfile --offline --manifest-path "$work/check/Cargo.toml"
cargo +stable run --release --locked --offline --manifest-path "$work/check/Cargo.toml"
```

The [smoke test](../scripts/check-zlib.rs) supplied 11 independent stored
streams and checked 121 round trips per codec, including checksum damage,
truncation and short buffers. It exercises the generated Rust libraries.
The broader host-zlib and rendering comparisons above used separate harnesses.

## Local dependency graphs on 2026-12-23

Crabsden at development revision 37 processed the same [upstream sources](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle)
as the earlier whole-target check. Stable rustc 1.100.0 linked the ordinary
target and its test harness. The table counts a root once even if another
project uses it as a dependency.

| Root set | Earlier standalone | Current standalone | Additional workspace successes | Total built |
| --- | ---: | ---: | ---: | ---: |
| Examples | 11 | 12 | 6 | 18 / 44 |
| Programs | 18 | 31 | 7 | 38 / 166 |
| Combined | 29 | 43 | 13 | **56 / 210** |

Use the same explicit roots as below. Run `to-rust FILE --crate` with a
fresh output for each. Retry every failure with `--workspace-root "$ROOT"`
where `ROOT` contains the pinned checkout's `library`, `examples` and
`tests` directories. Use a second fresh directory. All 29 earlier builds
still passed. Of 167 standalone failures, 80 reached rustc. Even with the
workspace fallback, 154 roots remained unsupported. Examples include
unsafe runtime code, named implementations, custom standard library APIs
and processor constraints. The syntax-only count was 215 / 312 individual
files (113 examples, 102 programs).

For all 13 additional builds, the generated Cargo projects went through
[forward workspace translation](targets.md#translate-a-dependency-graph)
and back into fresh Rust directories. All executable ASTs and direct edges
matched. Cargo built each one offline with its lockfile and linked the test
harnesses. Source comparisons ignoring blank lines matched. Cargo warned
about some unused dependencies and variables after proof erasure.

The restored `chunks/tests` program passed its internal row checks and
exited with 0. The feeding application exited with 7 and separate C with
42. The two directly projected `cat` programs copied binary streams of
length 0, 1, 4,095, 4,096, 4,097, 8,191, 8,192, 8,193 and 65,537 exactly.
These checks covered only those programs and inputs.

Bazel 9.3.1 resolved generated labels at the repository root and below a
nested package in a small test using a filegroup rule. The portable example
also passed the exhaustive byte test. The graph's Rattle compiler and prover
have yet to run. No workspace-wide Lean proof was generated. See the
[separate selected-unit results](#native-rattle-proofs) for actual Anneal
kernel replay.

## Whole targets on 2026-12-23

[Whole-target translation](targets.md) checks one declared module tree
including the Rust test configuration. The following counts have different
denominators and must stay separate.

| Check | Result | What was checked |
| --- | ---: | --- |
| Rattle syntax | 214 / 312 | 101 of 194 regular program files and 113 of 118 example files. The preceding translator accepted 129 in total. |
| Rattle roots without companion libraries | 29 / 210 | 18 of 166 program roots and 11 of 44 example roots built with stable Rust, including the test harness. |

The Rattle inputs are the regular `.rt` files under `tests/programs` and
`examples` at revision `3237c1496bb7566637d2bacf51c67d8c984d4e56`.
Use `inspect` on each directory for syntax counts. For the compilation
denominator use each regular file named `lib.rt` or `main.rt` as an explicit
root with `to-rust --crate` and a fresh destination. The input set includes
negative tests, specialized runtimes and multi-package programs. It does
not measure only valid standalone programs. Three old syntax successes are
now rejected because macro annotations control destructor order.

Of the 181 unsuccessful roots, 94 reached rustc and 87 stopped during
discovery or projection. Missing dependencies, Rattle-specific standard
library APIs, named implementations, processor clauses and unsafe code
account for many of them. A separate check linked an explicit library
with the upstream feeding program. Both compiled, and Cargo built the
result with the lockfile offline. The standalone count above is unchanged.

```sh
crabsden to-rust "$ROOT/tests/programs/feeding/app" --crate --name app \
  --dependency "sinks=$ROOT/tests/programs/feeding/sinks" --out feeding-rust
cargo +stable build --offline --locked --manifest-path feeding-rust/Cargo.toml
```

The [two-file reading example](../examples/reading/src/lib.rs) passed
`verify --crate --core-only --total --name reading` on the pinned Linux
compiler using previously checked library records. The four input artifacts
matched the preview. The fresh theorem SHA-256 was
`1818936b307193290e31af0c34cc293f0b3a35ede907c83ad53e1aaf31c4d9e7`.
This covered that library's totality. No linked Rattle program verdict
or independent check of the trusted records was performed.

## Anneal comparisons on synthetic inputs

To run the positive and changed-result checks on the synthetic fixtures,
set absolute paths to the pinned Lean binary and the library containing
`Trusted/MirSemantics.olean`.

```sh
CRABSDEN_LEAN="$LEAN" CRABSDEN_LEAN_LIB="$TRUSTED" \
  cargo test --locked --test anneal -- --include-ignored
```

See the [generated comparison procedure](anneal.md#check-the-full-specification-in-lean)
for an individual bundle. These tests check equality inside Lean. They do
not replay an original proof over MIR or rerun the Rattle verifier.
