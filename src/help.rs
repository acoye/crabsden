//! Command-line help. The overview stays short and each command owns its details.

pub const OVERVIEW: &str = "\
crabsden — translate Rust and Rattle libraries, programs and contracts

Usage
  crabsden inspect PATH                    list functions and their eligibility
  crabsden batch PATH --out DIR            try every eligible Rust function
  crabsden to-rattle INPUT --out DIR       translate Rust to Rattle
  crabsden to-rust INPUT --out DIR         project Rattle to stable Rust
  crabsden verify INPUT --out DIR --rattle-root ROOT
                                           translate Rust and run the Rattle prover
  crabsden compare-anneal INPUT ...        match inputs against a saved receipt
  crabsden recheck-lean INPUT ...          recompile a trusted saved Lean proof
  crabsden replay-lean INPUT ...           also replay its pinned kernel export

Run crabsden help COMMAND for the options of one command.

INPUT is a .rs or .rt file in the corresponding language, or a library package.
Only verify runs Rattle. Returning to Rust erases proofs and preconditions.
Results are JSON. Outputs require a new directory with an existing parent.";

const INSPECT: &str = "\
crabsden inspect PATH

Reports the syntactic eligibility of each top-level function. It writes nothing
and runs neither compiler.";

const BATCH: &str = "\
crabsden batch PATH --out NEW_DIR [--total] [--require-all]

Attempts each eligible function, compiles the Rust round trip, and reports all
skips and failures. Check batch.json.
  --total        request totality for each function
  --require-all  withhold the batch unless every inventoried free function compiles";

const FORWARD: &str = "
Selection
  --name NAME          output crate name. The default is migrated
  --function PATH      a bare name from its source file, or crate::module::name
                       from its crate root
  --crate              one complete library or binary target with its modules
  --edition YEAR       edition of a --crate target
  --core-only          with --crate, omit the Rattle std dependency
  --workspace-root DIR with --crate, follow Cargo path dependencies and emit one
                       Rattle target per package
  --restore-rattle     with --crate, rebuild the package retained by
                       to-rust --preserve-rattle from an unchanged projection

Goals and evidence
  --total              request totality in addition to safety
  --anneal DIR         use this Anneal request. Matching requests are otherwise
                       discovered automatically and require totality
  --require-anneal     stop if no request applies
  --preserve-anneal    include the original private sources in the output";

const TO_RATTLE: &str = "\
crabsden to-rattle INPUT --out NEW_DIR [options]

Generates a Rattle package. It does not run Rattle. Use verify to check proofs.";

const VERIFY: &str = "\
crabsden verify INPUT --out NEW_DIR --rattle-root ROOT [options]

Translates like to-rattle, then requires a fresh Rattle theorem or verdict.
  --rattle-root ROOT      a trusted Rattle source tree
  --repository-cache DIR  a prepared Bazel repository cache
  --use-records           trust the upstream records in build/checked";

const TO_RUST: &str = "\
crabsden to-rust INPUT --out NEW_DIR [options]

Projects Rattle to Rust and always runs stable rustc. Proofs and preconditions
are erased. Callers must respect every erased precondition.

Selection
  --name NAME                    output crate name. The default is migrated
  --library FILE                 a Rattle library imported by a single-file program
  --crate                        one complete library or binary target
  --edition YEAR                 edition of a --crate target
  --dependency NAME=PACKAGE      with --crate, an independent Rattle library. Repeatable
  --workspace-root DIR           with --crate, follow literal BUILD.bazel dependencies
                                 and emit a locked offline Cargo tree
  --workspace-links              allow relative links for modules and library roots
  --workspace-define FLAG=VALUE  select a declared workspace choice. Repeatable
  --portable-abort               for a standalone native root, permit diagnostic aborts
                                 that can deliver SIGABRT instead of SIGILL

Formal evidence. Choose one mode. All include private source files.
  --restore-anneal               recover the preserved Anneal sources
  --emit-anneal                  emit an unproved Lean specification
  --preserve-rattle              retain Rattle sources and proofs without translation

Proofs for a supported native total byte contract
  --crate --emit-anneal --function PATH   generate one selected-unit proof.
                                          PATH is IDENT or module::IDENT
  --crate --emit-anneal --all-functions   require every native free function
  --verify-anneal                         require fresh Linux x86-64 kernel replay
                                          before publication
Set ANNEAL_CLI, ANNEAL_CAPTURE, ANNEAL_SYSROOT and ANNEAL_LEAN to trusted
absolute paths for --verify-anneal.";

const ARCHIVE: &str = " INPUT --function PATH --archive DIR --receipt-sha256 HEX
                       [--name NAME]

PATH is IDENT or module::IDENT. The default name is migrated.
";

const COMPARE: &str = "
Matches the selected unit's inputs against an archive using a trusted receipt
digest. It does not verify proofs, execute saved evidence or publish a package.";

const RECHECK: &str = "
recheck-lean executes Lean source code. Use only independently trusted
sources pinned by the receipt digest. Set CRABSDEN_LEAN, CRABSDEN_LEAN_LIB
and CRABSDEN_MIR_WP to trusted absolute paths.
It does not recapture MIR, replay con-ron or publish a package.";

const REPLAY: &str = "
replay-lean executes the same Lean sources as recheck-lean locally against
archived MIR. Set CRABSDEN_LEAN, CRABSDEN_LEAN_LIB and CRABSDEN_MIR_WP to
trusted absolute paths. Also trust the
leanexport and con-ron executables beside CRABSDEN_LEAN. The exported
proof stream hash must match the receipt exactly before con-ron --verified
can run. Local replay does not perform fresh Anneal verification.";

/// Detailed help for a command, or None for an unknown name.
pub fn command(name: &str) -> Option<String> {
    let archive = |details| format!("crabsden {name}{ARCHIVE}{details}");
    Some(match name {
        "inspect" => INSPECT.into(),
        "batch" => BATCH.into(),
        "to-rattle" => format!("{TO_RATTLE}\n{FORWARD}"),
        "verify" => format!("{VERIFY}\n{FORWARD}"),
        "to-rust" => TO_RUST.into(),
        "compare-anneal" => archive(COMPARE),
        "recheck-lean" => archive(RECHECK),
        "replay-lean" => archive(REPLAY),
        _ => return None,
    })
}
