<p align="center">
  <img src="docs/assets/crabsden-gadsden.png" width="540" alt="A muscular crab–rattlesnake flexes its claws on a yellow flag above the words DON'T THREAD ON ME">
</p>

# Crabsden

Crabsden is a kind of Rosetta Stone for Rust and
[Rattle](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle).
It helps you migrate code in both directions while keeping the proofs you
already have. It is a Rust library and CLI that translates a function, a file
or a whole target, then reports what changed, what was erased and what remains
to be proved.

Existing Rattle proofs and [Anneal](docs/anneal.md) evidence can travel with the
translated code and be restored on the way back, as long as that code has not
been edited. For a supported set of functions, Crabsden can also turn a Rattle
contract into a new proof about the generated Rust.

> **Keeping a proof is not the same as checking it.** Stable Rust cannot express
> Rattle contracts, so `to-rust` erases them from the code, including
> preconditions that callers must then respect by hand. Add `--preserve-rattle`
> to keep the originals beside it. In the other direction, `to-rattle` only
> generates a candidate. Only `verify` asks Rattle to check it.

Crabsden is experimental. Coverage is limited, and unsupported code is reported
instead of guessed at.

## Example

[`examples/capped.rt`](examples/capped.rt) is a total Rattle function with a
postcondition.

```text
#[total]
pub fn cap(input: u8) -> u8
    ensures { result ≤ 100 }
{
    if input <= 100 { input } else { 100 }
}
```

`crabsden to-rust examples/capped.rt --name cap --out out-cap` writes a Cargo
package that stable Rust has compiled. Apart from blank lines, it contains

```text
pub fn cap(input: u8) -> u8
{
    if input <= 100 { input } else { 100 }
}
```

The erased `ensures` clause and `#[total]` attribute are listed with their byte
ranges in `out-cap/migration.json`.

## What is supported

| Input | Status |
| --- | --- |
| Free functions, files and [declared modules](docs/modules.md) | Supported within the [forward](docs/forward.md) and [reverse](docs/reverse.md) grammars |
| [Whole library and binary targets](docs/targets.md) | Supported, with stable Rust builds of the target and its test harness |
| [Local path dependencies](docs/targets.md#translate-a-dependency-graph) | Supported in both directions |
| Processes, files, sockets, compression, JSON and PNG | Specific operations only, through reviewed adapters or a host you supply |
| [Anneal contracts](docs/anneal.md) | A restricted profile of Lean specifications and native Rattle functions |
| Other external dependencies, feature-dependent modules, procedural macros | Manual work |
| Unmodeled unsafe code and general Lean theorems | Manual work |

The [coverage summary](docs/validation.md#coverage-summary) has measured results
on upstream projects and the state of each proof check. A proof checked only
against a hand-written model is not a verified translation. See
[what each kind of evidence means](docs/validation.md#what-each-kind-of-evidence-means).

## How it works

Start with a [complete library or binary target](docs/targets.md), a source
file or one function. In `--crate` mode Crabsden follows declared modules,
compares the executable syntax on a forward round trip, and links both the
ordinary Rust target and its test harness. A failure withholds the package.
For [local dependencies](docs/targets.md#translate-a-dependency-graph),
add `--workspace-root DIR`. Crabsden follows each declared import, including
shared libraries used by several packages, in either direction.
For Rattle workspaces, [inspect the selected configuration](docs/targets.md#from-rattle)
and opt into relative source-file links only when you trust their targets.
The [codec and rendering checks](docs/validation.md#upstream-projects-on-2026-12-25)
show where the generated programs agree and where their outputs differ.

## Try it

Use Linux or macOS with Rust 1.88 or later. Run these commands from a trusted
checkout. Choose a fresh output directory for each command.
Explicit file close, Linux process operations, signal waits, diagnostic SIGILL and sockets require the
[locked Unix adapter](docs/targets.md#unix-file-operations).

```sh
cargo install --locked --path .
crabsden to-rattle examples/reading --crate --core-only --total --name reading --out out-reading
crabsden to-rust out-reading --crate --name reading --out out-reading-rs
crabsden inspect examples/level.rs
crabsden to-rattle examples/units/main.rs --function crate::readout::percent --out out-units
crabsden to-rattle examples/level.rs --function level --total --out out-level
crabsden to-rust out-level --out out-rust
cargo +stable build --manifest-path out-rust/Cargo.toml --locked --offline
crabsden to-rust examples/capped.rt --name cap --out out-cap
```

Run `crabsden help COMMAND` for the options of one command.

All conversions return JSON on stdout and save the same report as
`migration.json`. Errors go to stderr with nonzero exit status. Reports include
input and output SHA-256 digests, declarations, proof obligations and erased
byte ranges. Output directories are published by exclusive rename on the same
filesystem. Existing paths are never merged. Keep generated packages and
reports outside public source trees until reviewed. They can contain source,
comments, identifiers, diagnostic fragments and relative paths.

## Decide what to check

| Command | What it establishes |
| --- | --- |
| `inspect PATH` | Inventories source files and screens top-level functions for syntactic eligibility. |
| `batch PATH --out DIR` | Attempts each eligible Rust function separately. Saves generated Rattle and stable-compiled Rust pairs plus a complete inventory. |
| `batch PATH --require-all --out DIR` | Refuses empty, mixed or incomplete free-function batches before publication. |
| `to-rattle`, `verify` or `to-rust` with `--crate` | Resolves one declared module tree and requires stable builds in normal and test configurations. |
| `--crate --workspace-root DIR` | Translates the selected target and reachable local dependencies using Cargo manifests or supported Rattle BUILD rules. |
| `to-rattle INPUT --out DIR` | Generates a Bazel package. Compares its projected Rust AST with the selected executable AST. |
| `verify INPUT --rattle-root ROOT --out DIR` | Runs the proof-enabled build, requires a fresh theorem or binary verdict and checks the input files again. |
| `to-rust INPUT --out DIR` | Projects a library or executable, records erasures and invokes stable rustc. |

For Rust input give a `.rs` file or directory with `src/lib.rs`. For Rattle
give a `.rt` file or directory with `src/lib.rt`. Pass `--function NAME` to
select a top-level function from its file, or `--function crate::module::name`
from the crate root. Crabsden follows supported [module dependencies](docs/modules.md),
including imports, aliases and re-exports. The selected function becomes public.
Whole-file mode preserves the original visibility.
Use `--name NAME` to set the output crate name. For a Rattle executable
importing one library, supply `--library path/to/lib.rt --name imported_crate`.

### Safety and totality

The default for a generated `.rt` root is the x86-64 Linux Rust dialect of Rattle. Its safety
goal permits panic and divergence. Use `--total` to request totality of each
generated top-level free function, or the whole target in `--crate` mode. Recheck arithmetic,
casts, panics, termination, target widths and destruction. The arithmetic
semantics of the dialects and of a Rust release build can differ. The generated
Cargo package enables overflow checks in release builds. The consuming
workspace controls its own profiles.

### Anneal evidence

The CLI searches for `request.json` beside the source, in a sibling `anneal/`
and under the nearest package's `proofs/` to depth three. A matching request
selects a stronger goal, even without `--total`. Select a root explicitly
when the file has several items. An ambiguous request requires `--anneal DIR`.
Use `--require-anneal` to stop if discovery finds no applicable request.

```sh
crabsden to-rattle src/lib.rs --function parse --name parser \
  --anneal proofs/anneal --require-anneal --out candidate
```

The [Anneal bridge](docs/anneal.md) reads a restricted profile of Lean
specifications, translates predicates into AnTT and derives loop evidence
for a supported slice fold. It fingerprints all declared proof inputs. The
original Lean proof is neither replayed nor used as a Rattle axiom. Check
`anneal.colocated_rust_matches` before relying on a bundle. If the declared
Rust file is absent, source identity remains unconfirmed. Verify compilation
identity, MIR, provenance and the original theorem separately with Anneal.

To keep authored evidence through a round trip, add `--preserve-anneal`
when generating the candidate. Keep the output private. Then use
`crabsden to-rust candidate --restore-anneal --out recovered`. This restores
the original inputs and generates a [Lean specification equality check](docs/anneal.md#check-the-full-specification-in-lean).
For a supported Rattle package without the original bundle, `--emit-anneal`
alone produces an unproved Lean specification. To retain Rattle source and its
known proof files without translating the formulas, use `--preserve-rattle`.

For a [machine word with a ghost equality](docs/anneal.md#machine-word-equality),
a guarded Boolean projection or caller, a total byte constant,
identity, predicate transport, bounded addition
or multiplication, two-byte maximum, countdown to zero or doubling loop
in a native Rattle package, use
`crabsden to-rust PACKAGE --crate --function NAME --emit-anneal --out candidate`.
Use a path such as `codec::bytes::next` for a function in a declared native
module. Anneal receives all generated Rust files. The theorem concerns
one selected entry and can use the local helpers reached by that entry.
The [selected-unit generator](docs/anneal.md#prove-a-native-rattle-function)
writes Rust, a ready-to-run Anneal request, a Lean specification and a proof.
Add `--verify-anneal` with a trusted Linux x86-64 toolchain to require
fresh kernel replay before publication. Otherwise run Anneal separately.
To require independent proofs of every free function in a supported package,
replace `--function NAME` with [`--all-functions`](docs/anneal.md#cover-every-native-free-function).
One unsupported function or failed verification stops publication.
See the [upstream examples and negative controls](docs/validation.md#native-rattle-proofs).

### Check the Rattle result

Use a trusted, disposable Linux checkout of the pinned upstream tree with
Bazel in PATH and its bootstrapped compiler in `rattle/build/rattle`.
`ROOT` points to the inner `rattle` directory with `bazel/rules.bzl`.
The checkout and compiler are trusted code. Provision dependencies as
described by [upstream](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/rattle/README.md).
Bazel can fetch external dependencies. For offline use pre-provision the
toolchain and repository cache in an isolated environment.

```sh
crabsden verify examples/level.rs --function level --total \
  --rattle-root "$ROOT" --out checked-level
```

Use `--repository-cache DIR` for a prepared Bazel repository cache. Use
`--use-records` only if you trust the upstream logic and library proof records
in `build/checked`. The new package is outside those records. The verifier
uses a new package and Bazel output root for every check, ignores rc files
and disables remote execution and action caches. It builds with proofs
enabled. Examine `check.status`, `goal`, `compiler_sha256` and
`theorem_sha256` or `verdict_sha256`. Treat a failed build as inconclusive until the relevant
compiler diagnostic identifies the cause.

## Automate migrations

```sh
crabsden batch path/to/project --out candidates
cargo run --locked --example migrate -- \
  examples/level.rs level out-level "$ROOT" verified-level
```

`batch` visits visible Rust sources in sorted order and skips common build,
dependency and hidden directories. Each successful pair is in
`unit_NNNN/{rattle,rust}`. Read `batch.json` for the function-to-directory map.
A successful batch means the inventory completed. Check `inventory.rejected_files`,
`inventory.functions`, `inventory.eligible`, `converted` and `failed`. Excluded
functions have diagnostics. Use `--require-all` to require
`all_functions_converted`. The inventory counts top-level free functions.
Use `--crate` for the whole target including its methods and modules.
For selected Rust tests, check [test harness evidence](docs/forward.md#select-one-rust-test).
The batch links both ordinary projections and test harnesses with stable
rustc. It never runs those programs or launches a proof campaign.

The [Rust migration script](scripts/migrate.rs) takes an original Rust file,
a function, a reviewed preview directory, a trusted Rattle root and a new
destination. For a batch candidate, pass the unit's `rattle` directory.
The script reconstructs the candidate and compares all reported digests,
metadata and generated files to the review. Then it compiles the Rust round
trip and checks the Rattle library. It accepts `--anneal DIR`,
`--repository-cache DIR` and `--use-records`. Regenerate and review after any
drift. The preview is a comparison point, never a build input.

## Agent skills

[Rust to Rattle](skills/rust-to-rattle/SKILL.md) and
[Rattle to Rust](skills/rattle-to-rust/SKILL.md) teach a coding agent to run
these workflows and review the reports. Both use the `crabsden` CLI, so install
it first. No assistant or API credential is required to use Crabsden itself.

This repository is also a Claude Code plugin and marketplace. From a checkout,

```sh
claude plugin marketplace add ./
claude plugin install crabsden@crabsden
```

To install without the plugin, copy both directories into your personal skills
folder, or into `.claude/skills/` for a single project.

```sh
mkdir -p ~/.claude/skills
cp -R skills/rust-to-rattle skills/rattle-to-rust ~/.claude/skills/
```

For other agents, place the skill directories on the agent's skill path. Copy
each whole directory, because `SKILL.md` links to files in `references/`.

## Library

```rust
use crabsden::{checks, to_rattle, to_rust};

let input = "pub fn first(v: u8) -> bool { v == 0 }";
let package = to_rattle(input, "sample", Some("first"), true, None)?;
let rt = package.file("src/lib.rt").unwrap();
let compiled = checks::compile(to_rust(rt, "sample")?)?;
assert!(compiled.file("Cargo.toml").is_some());
# Ok::<(), crabsden::Diagnostic>(())
```

Use `project::convert` for discovery, `checks::verify` for an independent Rattle
check, and `Package::publish` to write a new directory. Pure library generation
does not invoke either compiler. A caller using the library directly must
choose and enforce its own compilation gate. The filesystem APIs
`crate_target::to_rattle` and `crate_target::to_rust` always run stable Rust.
For dependency graphs, use `crate_target::to_rattle_workspace` and
`crate_target::from_workspace`. Both require successful stable builds for
every package, including test harnesses. Use `crate_target::from_workspace_configured`
for explicit Rattle choices and module-link policy.

## Scope and contributing

- [Forward grammar and dependency selection](docs/forward.md)
- [Whole-target compilation, source retention and restoration](docs/targets.md)
- [Reverse grammar, proof erasure and executable adaptation](docs/reverse.md)
- [Anneal profile and evidence boundaries](docs/anneal.md)
- [Design and validation plan](docs/design.md)
- [Reproduction steps and measured coverage](docs/validation.md)
- [Contributing guide](CONTRIBUTING.md) and [contributor checks](AGENTS.md)
- [Security policy](SECURITY.md)

Arbitrary external dependencies, feature-dependent module trees,
procedural expansion, unmodeled unsafe code and general Lean theorem
translation require manual work. Syntax review does not sandbox a compiler.
Run untrusted workloads under resource limits in a disposable environment.
Review before executing any output. Do not commit proprietary fixtures,
toolchain binaries, compiler logs, credentials or generated reports.

The flag artwork in [docs/assets](docs/assets/) was created for Crabsden
with ImageGen. The Gadsden and Gonzales variants build on the generated
original and use historical flag motifs.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. This includes the support code and
adapters that Crabsden copies into generated packages. Your own translated
source keeps its existing license.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
