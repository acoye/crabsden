# Translating Anneal contracts in both directions

Crabsden can recover the original proof sources, synthesize a fresh Lean
specification or generate a proof for a supported native function. Choose according to the
evidence you have. All outputs need fresh destinations.

| Goal | Command option | Evidence produced |
| --- | --- | --- |
| Translate an existing Anneal contract | `to-rattle --require-anneal` | Totality, AnTT return predicates, source digests and a typed relation |
| Keep private source material for later recovery | `to-rattle --preserve-anneal` or `verify --preserve-anneal` | All of the above plus the exact inputs used for translation |
| Recover the original bundle | `to-rust --restore-anneal` | Original sources, Rattle evidence and a Lean equality proof candidate |
| Reconstruct a contract without an authored bundle | `to-rust --emit-anneal` | A new `Spec.lean`, projected Rust and an incomplete request template |
| Prove one native Rattle function | `to-rust --crate --emit-anneal --function NAME` | Projected Rust, a complete selected-unit request, specification and proof for fresh verification |
| Require every native free function | `to-rust --crate --emit-anneal --all-functions` | One Rust tree and an indexed request, specification and proof for each function |
| Require fresh proofs before publishing | Add `--verify-anneal` to either native command on Linux x86-64 | A verified selection and audit summary per function, or no output directory |
| Detect changes since a selected-unit verification | `compare-anneal` with a pinned receipt | A comparison of the regenerated inputs and saved Lean modules |
| Recompile one trusted proof on Linux or macOS | [`recheck-lean`](#recheck-a-trusted-lean-proof) with the same pin and archive | Local Lean theorem and axiom checks against the archived capture |
| Replay one archived proof with an independent kernel | [`replay-lean`](#replay-a-pinned-proof-export) with the same pin and archive | Local theorem and axiom checks, exact proof stream digest and verified-mode kernel acceptance |
| Keep Rattle formulas outside the supported grammar | `to-rust --preserve-rattle` | Rattle source and known AnTT files alongside the executable projection |

## Cover every native free function

Use this mode when a single selection might miss a private helper. It
requires a self-contained native package made of free functions and file
modules. Each function must meet the [contract requirements](#prove-a-native-rattle-function).
An empty inventory, a method, a missing contract or an unsupported body
rejects the entire request. Do not retry with a narrower selection when
you need complete function coverage.

Both selection modes stop with `ANN001` if the target uses the
[Unix runtime](targets.md#unix-file-operations), even when the selected
function is pure. The generated Rust links an external adapter that the
native request cannot represent. Keep the executable checks and the original
Rattle contracts separate. A successful socket test establishes no Lean claim.

```sh
crabsden to-rust "$PACKAGE" --crate --emit-anneal --all-functions --out preview
jq '.formal.selected_units[] | [.rattle_function,.rust_function,.request,.proof_root]' preview/migration.json
```

Crabsden compiles one Rust tree and compares the declarations in every
module with the archived sources. It orders the functions by qualified
Rattle path. The first request, `request_0001.json`, refers to that shared
Rust tree and to `anneal_0001/Spec.lean` and `anneal_0001/Proof.lean`.
Each request has its own proof directory and digest. The generated proof
inputs share a 32 MiB limit. The report remains `proof_generated_unverified`.

For fresh verification, set the four trusted tool paths described below.

```sh
crabsden to-rust "$PACKAGE" --crate --emit-anneal --all-functions \
  --verify-anneal --out verified
```

The verifier processes the requests sequentially in separate private
directories within the same 15-minute budget. Crabsden checks each
receipt against its selected function, request, specification, proof
and complete Rust inventory. It records `selected_units_verified` only
after **every** audit passes. Inspect each `formal.selected_units[].audit`.
A failure leaves no destination directory. The library entry points are
`anneal::emit_native_all` and `anneal::verify_native_all`.

The claims are independent. They do not prove composition, linking,
runtime startup or the generated process exit adapter. For binary targets
the source entry is `main` and its selected Rust body is `__rr_entry`.

## Prove a native Rattle function

For a repeatable comparison across nine upstream packages, run the
[upstream regression](validation.md#run-the-upstream-proof-regression).
It separates stable Rust builds and digest matches from live verification.

Start with one self-contained edition 2024 Rattle crate. Select a free
function by its root name or by a path such as `codec::bytes::next` from
the crate root. Use no leading `crate::`. Choose a function marked
`#[total]` or covered by an unconditional
`#![total]` crate attribute. It must have exactly one `ensures` clause and
only the preconditions of the selected profile. Duplicate totality
declarations are rejected.

A direct total byte identity may carry one plain `#[track_caller]`.
The generated Rust must retain the identical marked function after
removing the Rattle totality marker. Its body can only return its byte
parameter directly, so it cannot observe or forward the caller location.
Calls, extra statements, marker arguments and duplicate markers fail
selection. This case uses the ordinary `identity_u8` proof and MIR
Profile 1. Generation still reports `proof_generated_unverified` until
the selected unit passes Anneal.

A standalone private entry can instead carry a complete specification
in place of those attributes and clauses. The accepted grammar fixes
termination, excludes panic, assumes only truth and requires the same
canonical decimal byte as the executable body.

```text
fn main() -> u8
    spec { λ run. total (λ _. panics_only_if ⊥) (λ _. ⊤) run (λ _ result. result ≡ 29) }
{ 29 }
```

This form must be the sole item in a binary root. Keep the specification
on one line, with the displayed names and punctuation. Additional marks,
partiality, I/O clauses and separate specification definitions are rejected.
Select `main` to generate the constant proof for `__rr_entry`.

This route needs no existing Anneal bundle. Keep the output private. It
includes the original source and local AnTT evidence under `formal/rattle/`.
Use an explicit package directory to define that archive boundary.

For example, `src/lib.rt` can declare `pub mod codec;` and `src/codec.rt`
can declare `pub mod bytes;`. To select an identity function in
`src/codec/bytes.rt`, use the following command.

```sh
crabsden to-rust "$PACKAGE" --crate --function codec::bytes::next \
  --emit-anneal --name sample --out projected
```

Crabsden checks each module declaration in the archived Rattle and generated
Rust trees. It binds the qualified path in both the request and Lean
specification. `compilation.source_files` lists the generated Rust modules,
including siblings outside the claim. A selected entry may need several
local bodies for its proof. This gives no independent guarantee about
calling those helpers with other arguments. Crabsden compares the parsed
function against the archived source after erasing proof syntax and
renaming the binary entry. It rejects a changed signature, visibility,
attribute or body even if the same proof template would still apply.
A single production selection can coexist with an inline module gated
by exactly `#[cfg(test)]`. Crabsden compares it to a fresh projection
including byte-status wrappers, then excludes it from the proof scope.
It remains in the archived source and Rust tests. Selecting functions
inside it or using `--all-functions` still fails. Other inline modules,
conditional declarations, path overrides, macros in the proof scope,
mixed-dialect files and external dependencies fall outside this profile.

On Linux x86-64, export `ANNEAL_CLI`, `ANNEAL_CAPTURE`, `ANNEAL_SYSROOT`
and `ANNEAL_LEAN` as absolute paths to a trusted [pinned toolchain](validation.md#native-rattle-proofs).
Keep a stable Rust compiler and trusted system tools on `PATH`.

```sh
crabsden to-rust "$PACKAGE" --crate --function "$FUNCTION" --name sample \
  --emit-anneal --verify-anneal --out verified
```

Crabsden stages only the generated request, Rust source tree and two Lean modules
in a private temporary directory. It requires the verifier to exit successfully
within 15 minutes, with a 120-second limit for each child. It rereads all
inputs before checking a fresh schema 3 receipt. Checks include the normalized
request, selected Rust path, ordered source inventory and every file digest,
target settings, specification and
proof source hashes, audit bindings, exact theorem, allowed axioms, kernel
replay, warnings, taints and proof holes. The tool paths are a trust boundary.
Crabsden compares the capture and model digests against the verifier's own
audit bindings. It cannot independently reconstruct that capture or
authenticate an arbitrary verifier. Both profiles assume faithful compiler
capture and a trusted kernel and environment. Review Anneal's assumptions
before relying on its experimental MIR semantics.

On success, `check.status` remains `rust_compiled`. The independent
`formal.status` becomes `selected_unit_verified`. The summary under
`formal.selected_unit.audit` includes the receipt digest, kernel, declaration
count and experimental model flag. This flag comes from Anneal. The report
omits private verifier paths. The raw receipt is temporary. To retain it
or verify on a different host, use the separate generation and replay steps
below with fresh paths.

```sh
crabsden to-rust "$PACKAGE" --crate --function "$FUNCTION" --name sample --emit-anneal --out projected
cargo +stable build --locked --offline --manifest-path projected/Cargo.toml
"$ANNEAL_CLI" verify --capture "$ANNEAL_CAPTURE" --sysroot "$ANNEAL_SYSROOT" \
  --lean "$ANNEAL_LEAN" --request "$PWD/projected/request.json" \
  --receipt-out "$PWD/receipt.json" --artifacts "$PWD/artifacts" --child-timeout-secs 120
```

Use fresh paths and a trusted Linux Anneal toolchain as in the
[validation run](validation.md#native-rattle-proofs). The request points
directly at the generated Rust crate. Crabsden checks Rust with stable rustc
and emits `anneal/Spec.lean` and `anneal/Proof.lean`. Anneal uses its own
pinned compiler to capture MIR, construct `Expected.claim` and check
`Proof.verify`. Generation without `--verify-anneal` reports `rust_compiled` and
`proof_generated_unverified`. Check the separate receipt before claiming a proof.

| Recognized postcondition | Executable shape | Claim in Lean |
| --- | --- | --- |
| No inputs, `result ≡ N` | Return the same decimal byte | Return exactly N and preserve empty caller memory |
| Two Booleans with `requires { a ≡ true }` and `ensures { result ≡ b }` | Return the second parameter | Under the guard, return the second parameter and preserve empty caller memory |
| One Boolean with `ensures { result ≡ x }` | Call the guarded projection with `true` and `x` | Check the callee and its guard, return the input and preserve empty caller memory |
| One byte, `result ≡ x` | Return that parameter unchanged | Return the input byte and preserve empty caller memory for all 256 inputs |
| One byte, bounded by `requires`, with `result ≡ x + N` or `result ≡ x * N` | Apply that operator and byte literal | Prove byte safety on every input and the exact natural result inside the original bounds |
| One byte with `requires { x % 2 ≡ 0 }` and `ensures { result + result ≡ x }` | Return `x / 2` | Prove defined execution on every byte and doubling of the actual returned byte for even inputs |
| One byte, a ghost family `P`, `requires { P x }` and `ensures { P result }` | Call the local byte transport helper with `x` | Given a witness for `P x`, return the input and exhibit a witness for `P result` |
| [Natural bound](#natural-ghost-bounds) on a byte or literal | Identity, one call, two successive calls or a literal passed to that pair | Preserve the byte, prove the strict upper bound and discharge the local call guards |
| [Machine word equality](#machine-word-equality) with a ghost natural | Return the unsigned `usize` argument directly | Exhibit a satisfying logical input and preserve its exact mathematical value |
| [Byte to character](#unicode-scalars) with `result ≡ byte` | Cast one `u8` directly to `char` | Return the Unicode scalar whose numeric value equals the byte |
| [Unicode scalar bound](#unicode-scalars) with `result ≡ true` | Compare one `char` with the inclusive scalar maximum | Return true for every valid scalar |
| One byte, `specs.F x result` with a checked family of types | Return that parameter unchanged | Return the input byte and transfer any value of `P x` to `P result` for every `P : Nat → Type 0` |
| One mutable byte, `result ≡ 0` | While the parameter is positive, decrement it by one, then return it | Return zero and preserve empty caller memory for all 256 inputs |
| Two bytes, `result ≡ specs.F x y` | Compare x and y with `<` and take the greater operand | Return one input that bounds both, for every byte pair |
| One byte, `result ≡ 2 * x` | Initialize a pair of mutable locals to x and zero, count down by one and add two | Return the doubled value as `u16` and preserve every valid caller memory |

For bounded byte arithmetic, select a total function without a separate
`specs/Lib.antt`. Both its original and generated bodies must contain the
same expression as the right side of the equality. For example,

```text
#[total]
pub fn scale(width: u8) -> u8
    requires { 2 < width × width ≤ 51 }
    ensures { result ≡ width * 5 }
{ width * 5 }
```

The parser accepts one braced precondition with space-separated comparisons
using `<` or `≤` between the parameter and a decimal natural up to 256.
`×` joins comparisons. The report stores their intersection as a half-open
`byte_interval`, here `{"start":3,"end":52}`. Empty intervals and intervals
permitting overflow fail selection. The generated Lean theorem checks the
interval is nonempty and proves the largest allowed input fits by monotonicity.
It relates the actual return value to arithmetic on natural numbers and
requires termination and preserved empty caller memory on those inputs.
Safe MIR execution is established for **all** bytes in the overflow-checks-off
profile. Rust callers must enforce the original bounds. Checked arithmetic
can panic outside them. See the [positive and negative checks](validation.md#bounded-byte-arithmetic).

For `predicate_transport_u8`, the function declares a single proof level
with a lower bound of 1 and uses that same level in its `logic` clause.
The complete AnTT module must import natural numbers and define a single
public abbreviation of the following form.

```text
from Prim.Native.Nat use ℕ
abbrev pub Transfer : (a b : ℕ) → Type 1
Transfer a b = (P : ℕ → Type 0) → P a → P b
```

The v1 Lean specification binds the actual outcome to a byte equal to
the input and requires an inhabitant of the dependent function type.
The proof supplies a witness that returns its argument. A reversed
definition, extra axiom, precondition or changed body rejects selection.
See the [checked example](validation.md#transporting-an-arbitrary-property).

The `predicate_call_u8` proof extends this case to a direct, unqualified
call to that helper in the same module. The caller must be total, declare
the corresponding level and logic, and take a single ghost family
`P : ℕ → Type 0`. Crabsden checks both signatures, both executable bodies,
the caller's exact precondition and postcondition and the helper's
AnTT definition. Changing the argument, binding, level or either contract
prevents emission. The Lean contract binds both qualified Rust identities
and the entry index. Its proof checks the caller's temporary, the call,
the helper's return and resumption of the caller. It establishes safety
for both bodies and termination and the result witness under the stated
precondition. Ghost values remain logical inputs. Rust callers cannot
obtain a proof from the erased signature.

For the maximum, Crabsden checks the entire supported `specs/Lib.antt`
module, including its imports, natural-number signature, conditional and
branch order. It never trusts a helper name alone. For the doubling loop the proof
maintains `accumulator + 2 × remaining = 2 × input` and uses the decreasing
counter to establish termination. The countdown proof uses induction on the
remaining byte and checks the test, subtraction and return in the MIR.
A label on the loop is optional. Different guards, decrements, extra
statements or other contracts on the function cause refusal. Countdown
and the scalar proofs target MIR Profile v1.
The tuple loop uses v2. Each proof requires safety, a successful return, the
postcondition for every outcome and absence of divergence.

The source contract and executable body must both match. A constant or
identity claim can coexist with level parameters, ghost parameters and
preconditions on neighboring functions. The selected body cannot depend
on those declarations. Unrelated local AnTT files are archived without
introducing Lean assumptions. Other selected clauses,
dependencies and different algorithm shapes need manual
translation. The imported AnTT proofs are archived as evidence. The generated
Lean proof establishes an independent claim about the selected Rust MIR.
This does not recheck Rattle, prove the translator correct or certify the
whole crate. For a byte-valued program select `main`. The request captures
`__rr_entry` as a library function, leaving the process exit adapter outside
the proof. The emitted request uses a different profile from the
`Option<usize>` importer below.

### Even byte division

The `even_half_u8` profile accepts the exact guard and postcondition in
the table, with a consistent input name, no separate specification module
and a direct division by the unsuffixed literal `2`. Parity cannot be
encoded as one interval, so `byte_interval` stays absent. Callers must
check parity before relying on the doubling property.

The generated Lean proof checks the MIR zero-divisor assertion and its
success edge, unsigned division, the return value and the absence of
divergence. It uses natural addition to avoid wraparound in the
postcondition. See the [runner experiment](validation.md#rattle-runner-packages)
for the distinction between an explicit model and a compiler capture.

### Guarded Boolean calls

The `guarded_second_bool` profile retains the original precondition
on the first argument. The generated Rust signature cannot enforce it.
The `guarded_call_bool` profile requires the same total helper in the
same module, a literal `true` and the caller's sole parameter in order.
The Lean specification checks the call instruction as well as both
identities and the result. Swapping the literal to `false` could produce
the same return value while violating the source contract.

An unconfined free function can coexist with a selection if it is
explicitly marked partial. Neither the selected function nor its
required helper can be partial or unconfined. See the [upstream
call example](validation.md#guarded-boolean-calls).

### Unicode scalars

The `byte_to_char` profile accepts a direct byte cast. It compares the
numeric value of the returned scalar with the input natural. Casting a
byte does not decode a UTF-8 string. The `unicode_scalar_bound` profile
uses Lean's `Char` domain, which excludes surrogate code points. Its
comparison must include the last valid value.

```text
#[total]
pub fn widen(b: u8) -> char
    ensures { result ≡ b }
{ b as char }

#[total]
pub fn bounded(c: char) -> bool
    ensures { result ≡ true }
{ c <= '\u{10ffff}' }
```

Both require the specified return on every terminal outcome, unchanged
initial empty caller memory, existence of that return and absence of
divergence. Selection permits unchanged passive literal arrays and
record initializers elsewhere in the source. It rejects executable or
mutable initializers. The proof does not read or establish properties of
neighboring data. See the [upstream checks](validation.md#unicode-scalars).

### Machine word equality

`ghost_equality_usize` recognizes a total, single-argument identity with
one logical natural. For example, a length can be tied to a specification
parameter that has no runtime representation.

```text
#[total]
fn preserve(length: usize) -> usize
    ghost expected: { ℕ }
    requires { length ≡ expected }
    ensures { result ≡ expected }
{
    length
}
```

The proof uses the unsigned pointer-sized MIR integer and requires a
64-bit pointer width. A fixed-width `u64` has a different MIR type.
For every word the specification exhibits a satisfying natural, then
quantifies over every natural satisfying the equality. It requires the
return with the initial empty caller memory unchanged, the equality for every terminal
outcome, and absence of divergence. Rust callers cannot observe the
ghost parameter. Check the [word validation](validation.md#machine-word-equality)
before using this profile with a newly captured program.

### Natural ghost bounds

The `ghost_bound_u8` profile accepts one ghost natural, a single strict
guard and the same bound on the result. For example,

```text
#[total]
pub fn pass(x: u8) -> u8
    ghost ceiling: { ℕ }
    requires { x < ceiling }
    ensures { result < ceiling }
{ x }
```

Lean quantifies over every natural ceiling, including values above 255.
The ghost has no Rust representation. Under the guard, the theorem
rules out divergence and exhibits a return of the original byte.
Every terminal outcome must return that byte, preserve empty caller
memory and satisfy the strict upper bound. The equality follows from
the checked executable body and strengthens the source postcondition.
Callers of the projected Rust must enforce the source assumptions.

Three profiles check additional local functions in the same file.

| Report value | Body | Required bound |
| --- | --- | --- |
| `ghost_call_u8` | Apply the guarded identity to the argument | `result < x + k` |
| `ghost_relay_u8` | Bind the first call to a local, then call the same identity on that local | `result < ceiling + k` with the original guard |
| `ghost_literal_u8` | Apply that relay to a decimal byte literal `b` | `result < N` where `N = b + 1 + k` |

Use canonical positive decimal values fitting `u16` for `k` and `N`.
The generated claim binds each reachable Rust identity and checks the
helper contracts. Changing a call, guard, literal or argument can invalidate
the selection. Auxiliary proof files stay in the archive and supply no
assumptions. See the [upstream checks](validation.md#natural-ghost-bounds)
for the difference between model tests and compiler evidence.

## Compare a saved verification

Use this check on Linux or macOS when you have already verified one
function and want to detect a change after editing or upgrading Crabsden.
Keep the SHA-256 digest of the **original receipt bytes** in a trusted
record at verification time. A digest taken from an untrusted archive
at comparison time cannot establish the origin of its contents.

After the separate verifier run above, keep a private copy of the
receipt and two generated modules. Choose a fresh directory under
a trusted parent. Each file must be a nonempty regular file with one
link and at most 8 MiB. Other directory entries are ignored.

```sh
mkdir -m 700 archive
cp receipt.json artifacts/capture/Captured.lean artifacts/generated/Expected.lean archive/
crabsden compare-anneal "$PACKAGE" --name sample --function "$FUNCTION" \
  --archive archive --receipt-sha256 "$TRUSTED_RECEIPT_SHA256"
```

Use the original crate name and Rattle function path, including `main`
for a program. The library API is `anneal::compare_native`. Crabsden
compiles the projection and regenerates its single-unit request,
specification and proof in memory. It applies the same receipt consistency
checks as the live path, including the normalized request and all projected
Rust source digests. It also checks the bytes of `Captured.lean` and
`Expected.lean` against the audit. The JSON result `archived_inputs_match`
reports hashes without exposing receipt paths or issuing a verification
status. It detects changes to the proof inputs. It cannot detect every
change in erased clauses or in tools outside that inventory.

This command never executes the archive, runs Lean, captures MIR,
replays a kernel or publishes a package. Use `--verify-anneal` to obtain
fresh evidence. For an inventory generated with `--all-functions`, use
the [full verification command](#cover-every-native-free-function).

## Recheck a trusted Lean proof

Use this command only with **trusted Lean sources and trusted tools**.
Elaboration can execute code on your machine outside Anneal's sandbox.
Keep the original receipt digest separate from the archive and authenticate
the toolchain and its libraries independently. Use `compare-anneal` alone
if you cannot trust the source. Never obtain a new pin from the supplied
files to get past a mismatch.

Use the [same archive](#compare-a-saved-verification) and set three
absolute paths. `CRABSDEN_LEAN` locates the Lean executable,
`CRABSDEN_LEAN_LIB` the root containing the compiled `Trusted` modules,
and `CRABSDEN_MIR_WP` the root containing the compiled `Anneal/MirWp`
modules. Use compatible versions of all three. We tested Lean 4.35.0.

```sh
crabsden recheck-lean "$PACKAGE" --name sample --function "$FUNCTION" \
  --archive archive --receipt-sha256 "$TRUSTED_RECEIPT_SHA256"
```

Crabsden runs the same comparison first. It keeps the checked bytes in
memory and stages four sources plus its own check module in a fresh
private directory. Lean compiles `Captured`, `Spec`, `Expected`, `Proof`
and `Check` in order with warnings treated as errors. Each step has a
120-second limit. Each staged file must be at most 64 MiB. The archive
read limits still apply. The private directory comes first on the Lean
search path, followed by the two supplied library roots. A changed input,
stale object, failed compilation or unexpected axiom stops the command.

The final module requires an actual theorem `Proof.verify` with the
literal type `Expected.claim`. It also checks the profile's unit theorem
applied to `Captured.program` and `Spec.specs`. The transitive axiom set
must match the approved receipt profile exactly. Profile 1 uses
`propext`. Profile 2 also uses `Quot.sound`.

The library API is `anneal::recheck_native` with a `LeanToolchain`.
On success the JSON status is `archived_lean_rechecked`. Review
`inputs`, `axioms` and `check_sha256`. Both `fresh_mir_capture` and
`kernel_replay` remain false. The command publishes no package and
leaves the original verification status unchanged. To bind new Rust,
compiler or model inputs to a fresh audit, use `--verify-anneal`.

## Replay a pinned proof export

Use `replay-lean` when you have a trusted archive and want to run the
independent kernel again. The [Lean recheck requirements](#recheck-a-trusted-lean-proof)
apply. Also authenticate `leanexport` and `con-ron` in the same trusted
directory as the executable named `lean`. Crabsden does not authenticate
these local binaries or run them in Anneal's sandbox.

```sh
crabsden replay-lean "$PACKAGE" --name sample --function "$FUNCTION" \
  --archive archive --receipt-sha256 "$TRUSTED_RECEIPT_SHA256"
```

The command regenerates Rust and proof inputs, checks the receipt and
recompiles the same five Lean modules. It uses synchronous elaboration
to reproduce generated declaration names. It keeps kernel type checking
enabled and disables automatic implicit parameters in the specification.
It then runs `leanexport Expected Proof -- Expected.claim Proof.verify`
and compares the SHA-256 of the entire declaration stream with
`audit.proofNdjsonSha256`. Any difference stops the command before
kernel replay. Keep the original pin and check compiler versions,
library builds and elaboration settings if this happens.

Build the trusted dependencies with the same synchronous settings as
the proof. In the [reproduction run](validation.md#native-rattle-proofs),
default elaboration for a dependency changed a stream even though the
generated modules themselves matched and compiled synchronously. A
successful elaboration alone cannot justify replacing the archived pin.

Only a matching export goes to `con-ron --verified --jobs=1`. Crabsden
requires a successful exit and explicit acceptance of a positive number
of declarations. It checks the staged inputs and export again afterwards.
The same 120-second per-process and 64 MiB per-file checks apply.

The library API is `anneal::replay_native`. Require
`status: "archived_kernel_replayed"`, `kernel: "con-ron"` and
`kernel_replay: true`. Inspect the receipt pin under `inputs` and the
returned `proof_ndjson_sha256`. The command reuses archived MIR and
reports `fresh_mir_capture: false`. It does not rerun Anneal's comparator,
issue a new verifier receipt or establish an audit of the local toolchain.
Use [fresh verification](#prove-a-native-rattle-function) for those
compiler and model inputs.

## Whole-library translation

For one supported Anneal root in a 2024 library, keep the complete target.

```sh
crabsden to-rattle path/to/crate --crate --name parser \
  --require-anneal --preserve-anneal --out candidate
crabsden to-rust candidate --crate --restore-anneal --out recovered
cargo +stable build --manifest-path recovered/Cargo.toml --locked --offline
```

Crabsden indexes free functions across declared files and inline modules
before binding the request. The proved function must be unambiguous,
unconditional, selectable on its own and declared directly in `src/lib.rs`.
Use `--anneal DIR` to supply a bundle outside the discovery locations.
Conflicting requests or a matching nested root stop the migration.

The typed relation supplies the root's `ensures` clause. The whole crate
receives `#![total]`, so each retained function has separate obligations.
The source archive is opt-in. Restoration recompiles the executable
projection, regenerates the forward translation, checks the modules, Lean,
AnTT and BUILD inputs and emits the same Lean equality candidate as the
selected-function path. A changed sibling module also invalidates the
receipt. Review every source before sharing the output.

For multiple unrelated contracts, use separate function selections and
keep their reports separate. The whole-library bridge currently accepts one
contract. Synthesis with `--emit-anneal` uses the single-file path below.

## Round trip with original evidence

```sh
crabsden to-rattle src/lib.rs --function parse --name parser \
  --anneal proofs/anneal --preserve-anneal --out candidate
crabsden to-rust candidate --name parser --restore-anneal --out recovered
cargo +stable build --manifest-path recovered/Cargo.toml --locked --offline
```

**Treat these directories as private.** Preservation copies the input to
the lowerer as `formal/input.rs`. That can be the entire source file or the
flattened selection of a multi-file function. It also copies `request.json`,
every listed Lean source and the declared Rust file if supplied into
`formal/anneal/`. Files are captured during translation. Unlisted neighbors
are excluded. Without the flag, Crabsden writes the projected contract and
its metadata without bundling the authored files.

Restoration regenerates the forward package from those inputs. The artifact
map, generated sources, proof files and typed contract must agree with the
recorded conversion before publication. A mismatch fails the command.
Digests detect drift relative to the supplied package. They cannot establish
the authenticity of a package whose contents and report were replaced together.

The restored Rust package has the original request and authored sources in
`src/anneal/`, the executable projection in `src/lib.rs`, and the input to
the forward lowerer in `formal/input.rs`. Missing original Rust remains
missing. Check `formal.original_colocated_rust_matches` before associating the
proof with an implementation. Even a match only establishes agreement of
the selected syntax. Capture and check the new compilation with Anneal.

## Check the full specification in Lean

Restoration also generates a comparison in `formal/equivalence/`. One side
is the original `Spec.lean`. The other is built by **parsing the emitted
AnTT** and rendering its typed relation into `Recovered.lean`. The third file
tries to prove equality of the postconditions for every input and terminal
outcome and then equality of the complete `SpecsV2` records. It never imports
the user's `Proof.lean`.

Review the sources before running Lean. In a trusted isolated environment,
set `LEAN` to the pinned compiler and `TRUSTED` to the absolute library
directory containing the corresponding `Trusted/MirSemantics.olean`. Start
with a fresh comparison directory so stale compiled modules cannot be used.

```sh
cd recovered/formal/equivalence
export LEAN_PATH="$PWD:$TRUSTED"
"$LEAN" -DwarningAsError=true -o Spec.olean Spec.lean
"$LEAN" -DwarningAsError=true -o Recovered.olean Recovered.lean
"$LEAN" -DwarningAsError=true -o Equivalence.olean Equivalence.lean
```

Require all three commands to succeed and inspect `#print axioms roundtrip`.
The tactic may leave a goal open. A failed tactic does not prove inequality.
Generation alone carries no equality verdict. Even successful equality
compares Lean specifications. Rust compilation identity, correctness of the
AnTT interpretation and the two independent proof runs remain separate checks.

## Synthesize or retain

```sh
crabsden to-rust candidate --emit-anneal --out fresh
crabsden to-rust candidate --preserve-rattle --out evidence
```

These single-library export modes are mutually exclusive. They take a Rattle library
directory. Each preserves `src/lib.rt` and the available `specs/Lib.antt`,
`proofs/Lib.antt` and `proofs/Invariants.antt` under `formal/rattle/`.
Other files stay in the original project. Plain `to-rust` still performs
[proof erasure](reverse.md) and reports the erased spans.

Synthesis requires a single x86-64 Linux target, total free functions and
one top-level `ensures { specs.post ARGUMENTS result }` with arguments in
signature order. The slice argument uses `.now`. The inverse parser checks
the canonical imports, signature, binders and two equations in
`specs/Lib.antt`. It rejects extra clauses, changed argument order, wrong
types, unknown operators, extra declarations and unsupported proof syntax.
It parses the new Lean source again and requires structural equality of the
two return predicates. This mode does not need `migration.json` or proof inputs.

The result in `src/anneal/` includes `Spec.lean`, a copy of the projected
`lib.rs` and `request.template.json`. The status is `specification_only`.
Review the entry, target and memory assumptions. Supply a real `Proof.lean`,
complete the template as `request.json` and run the pinned verifier. Crabsden
does not invent a theorem, a receipt or a proof hole. Retention alone has
status `retained_only`. Restored sources have status `original_sources_restored`.

## Supported formal language

A schema 1 request identifies a single Rust root and crate file, edition 2021
or 2024, on `x86_64-unknown-linux-gnu`. Its listed Lean modules include
`Spec.specs` and a public `Proof.verify : Expected.claim`. The specification
digest covers the original bytes. The stable v1 proof fingerprint covers the
request and each listed Lean path and body in order with length framing.
The Rust input and output artifacts have separate digests. Source checks
reject explicit proof holes, unsupported quotations, ambiguous declarations,
linked inputs and unsafe paths. Limits are 64 Lean sources, 8 MiB per file
and 32 MiB for all captured bundle inputs.

For the existing Anneal importer the supported result is `Option<usize>`.
The report records both allowed
return predicates under `anneal.logic.relation` or `formal.logic.relation`.
A predicate describes which results are allowed. The translator does not
choose one witness or turn nondeterministic alternatives into a priority rule.

| Source obligation | Treatment |
| --- | --- |
| Named `u8` arguments | Quantify all 8-bit tuples with empty caller allocations |
| One shared `&[u8]` | Require valid entry arguments, a slice query and unchanged caller memory |
| Profile v2 at body zero, trivial safety predicate | Require the complete shape and reconstruct it in Lean |
| `SatisfiesPostV2`, no divergence, existence of a permitted behavior | Require all three clauses, project totality and the normal-return relation, reconstruct all three in Lean |
| Original memory model, allocation identity, MIR and proof terms | Keep as Anneal evidence and recheck with Anneal |
| Recognized slice fold | Generate prefix invariants and a decreasing measure for independent Rattle checking |

The parser accepts nested conditionals, scoped natural-number `let` bindings,
or the normalized disjunction of guarded `None` and witnessed `Some` returns.
It supports natural literals, addition, truncated subtraction, multiplication
by a literal, division or remainder by positive literals, equality, inequality,
order, conjunction, disjunction, negation and implication. The result witness
must occur in the `Some` predicate. Expression expansion and depth are bounded.

A slice may read constant offsets 0 through 15. For every shorter length than
the largest referenced offset requires, the translator must establish
`None` and rule out `Some` using length and literal comparisons alone.
This prevents allocation bytes beyond the slice from affecting the list
projection. The analysis is conservative and may reject a logically safe guard.

A supported positional fold uses 1 through 16 iterations, a literal radix
from 1 through 65536, forward or reverse indexing, and a unit increment.
Every worst-case prefix must fit 64-bit `usize`. Rattle must discharge
initialization, preservation, indexing, overflow and termination obligations.
See [validation results and commands](validation.md) for what was checked.
