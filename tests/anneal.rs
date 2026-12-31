use std::{fs, path::Path};

use crabsden::anneal;
use tempfile::TempDir;

// A source-only fixture for the translator. It deliberately has no MIR
// capture or verifier result.
const SPEC: &str = r#"
module
prelude
public import Trusted.MirSemantics

@[expose] public section
namespace Spec
open Trusted.MirAst Trusted.MirSemantics

def asQuery (digit : BitVec 8) : Query :=
  { args := [.scalar ⟨.i8, false, BitVec.ofNat 128 digit.toNat⟩], callerMem := ⟨[]⟩ }

def shifted (digit : BitVec 8) (state : TerminalOut) : Prop :=
  if digit.toNat < 7 then
    ∃ number : BitVec 128,
      state = .returned ⟨.optionVal (some (.scalar ⟨.isize, false, number⟩)), ⟨[]⟩⟩ ∧
      number.toNat = digit.toNat + 1
  else
    state = .returned ⟨.optionVal none, ⟨[]⟩⟩

noncomputable def selectedContract (machine : Program) : Prop :=
  ∀ input : BitVec 8,
    let target := entryProgForBody machine 0
    let data := asQuery input
    SatisfiesPostV2 target data (shifted input) ∧
      (¬ DivergesV2 target data) ∧
      ∃ output : TerminalOut, BehaviorV2 target data output ∧ shifted input output

noncomputable def specs : SpecsV2 := ⟨fun _ _ => True, selectedContract⟩
end Spec
end
"#;

const PROOF: &str = "module\nprelude\npublic import Expected\nnamespace Proof\npublic theorem verify : Expected.claim := by decide\nend Proof\n";
const BODY: &str = "fn increment(digit: u8) -> Option<usize> { if digit < 7 { Some(digit as usize + 1) } else { None } }";

const SLICE_SPEC: &str = r#"
module
prelude
public import Trusted.MirSemantics

@[expose] public section
namespace Spec
open Trusted.MirAst Trusted.MirSemantics

def octet : AllocByte → Nat
  | .uninit => 0
  | .init digits _ => digits.toNat

noncomputable def readOctet (arena : CallerMemory) (start : PtrVal) (offset : Nat) : Nat :=
  match start.allocId with
  | none => 0
  | some address =>
    match findAllocation address arena.allocations with
    | none => 0
    | some region => octet ((region.bytes.drop (start.offsetBytes.toNat + offset)).headD .uninit)

noncomputable def postcondition (request : Query) (status : TerminalOut) : Prop :=
  match request.args with
  | [.slicePtr begin count] =>
    let first := readOctet request.callerMem begin 0
    let second := readOctet request.callerMem begin 1
    if count.toNat < 2 ∨ count.toNat < first * 32 + second + 3 then
      status = .returned ⟨.optionVal none, request.callerMem⟩
    else
      ∃ offset : BitVec 128,
        status = .returned ⟨.optionVal (some (.scalar ⟨.isize, false, offset⟩)), request.callerMem⟩ ∧
        offset.toNat = first * 32 + second + 3
  | _ => False

noncomputable def chosen (binary : Program) : Prop :=
  ∀ input : Query,
    match Trusted.MirSemantics.getElem? binary.bodies 0 with
    | none => False
    | some function =>
      ValidEntryArgsV2 function input →
      SatisfiesPostV2 (entryProgForBody binary 0) input (postcondition input) ∧
      (¬ DivergesV2 (entryProgForBody binary 0) input) ∧
      ∃ output, BehaviorV2 (entryProgForBody binary 0) input output ∧ postcondition input output

noncomputable def specs : SpecsV2 := ⟨fun _ _ => True, chosen⟩
end Spec
end
"#;

const SLICE_BODY: &str = r#"
fn increment(packet: &[u8]) -> Option<usize> {
    if packet.len() < 2 {
        return None;
    }
    let mut total = 0usize;
    let mut position = 0usize;
    while position < 2 {
        total = total * 32 + packet[position] as usize;
        position += 1;
    }
    if total + 3 <= packet.len() { Some(total + 3) } else { None }
}
"#;

fn write_bundle(directory: &Path, spec: &str, proof: &str, target: &str) {
    let request = serde_json::json!({
        "schema_version": 1,
        "compilation": {"source_root": ".", "crate_root": "entry.rs", "crate_name": "fixture", "source_files": ["entry.rs"], "edition": "2024", "target": target},
        "scope": {"kind": "selected_unit", "roots": ["increment"]},
        "proof": {"source_root": ".", "sources": [
            {"module": "Spec", "path": "Spec.lean", "role": "specification"},
            {"module": "Proof", "path": "Proof.lean", "role": "proof"}
        ]}
    });
    fs::write(directory.join("request.json"), request.to_string()).unwrap();
    fs::write(directory.join("Spec.lean"), spec).unwrap();
    fs::write(directory.join("Proof.lean"), proof).unwrap();
}

fn translate(directory: &Path) -> crabsden::Result<anneal::Contract> {
    anneal::translate(directory, &syn::parse_str(BODY).unwrap(), "demo")
}

const TARGET: &str = "x86_64-unknown-linux-gnu";

#[test]
fn whole_library_keeps_anneal_and_all_module_bodies() {
    use crabsden::{crate_target, package::Goal};
    for (spec, body) in [(SPEC, BODY), (SLICE_SPEC, SLICE_BODY)] {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        let bundle = dir.join("src/anneal");
        fs::create_dir_all(&bundle).unwrap();
        write_bundle(&bundle, spec, PROOF, TARGET);
        fs::write(bundle.join("entry.rs"), body).unwrap();
        let source =
            format!("pub mod detail;\n{body}\npub fn unrelated()->u8{{ detail::value() }}");
        let child = "pub fn value()->u8 { 6 }";
        fs::write(dir.join("src/lib.rs"), &source).unwrap();
        fs::write(dir.join("src/detail.rs"), child).unwrap();
        let package = crate_target::to_rattle(dir, "demo", false, None).unwrap();
        assert_eq!(package.report().goal, Goal::Contract);
        assert!(
            package
                .report()
                .anneal
                .as_ref()
                .unwrap()
                .colocated_rust_matches
        );
        assert!(package.file("formal/input.rs").is_none());
        assert!(package.file("src/lib.rt").unwrap().contains("#![total]"));
        assert_eq!(
            package
                .file("src/lib.rt")
                .unwrap()
                .matches("ensures")
                .count(),
            1
        );
        assert_eq!(package.file("src/detail.rs"), Some(child));
        if body == SLICE_BODY {
            assert!(
                package
                    .file("proofs/Lib.antt")
                    .unwrap()
                    .contains("with_elements")
            );
            assert!(package.file("proofs/Invariants.antt").is_some());
        }
        let out = dir.join("rt");
        package.preserve_anneal().unwrap().publish(&out).unwrap();
        let recovered = crate_target::restore_anneal(&out, None).unwrap();
        assert_eq!(recovered.file("src/detail.rs"), Some(child));
        assert_eq!(recovered.file("src/anneal/Proof.lean"), Some(PROOF));
        assert_eq!(recovered.file("src/anneal/Spec.lean"), Some(spec));
        assert_eq!(recovered.file("formal/input.rs"), Some(source.as_str()));
        assert!(
            recovered
                .file("formal/equivalence/Recovered.lean")
                .is_some()
        );
        fs::write(out.join("src/detail.rs"), child.replace('6', "7")).unwrap();
        assert!(crate_target::restore_anneal(&out, None).is_err());
        fs::write(out.join("src/detail.rs"), child).unwrap();
        fs::write(out.join("formal/anneal/Proof.lean"), format!("{PROOF}\n")).unwrap();
        assert!(crate_target::restore_anneal(&out, None).is_err());
    }
}

#[test]
fn whole_library_never_drops_an_ambiguous_or_nested_request() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    fs::create_dir_all(dir.join("src/anneal")).unwrap();
    write_bundle(&dir.join("src/anneal"), SPEC, PROOF, TARGET);
    for body in [
        format!("mod inner {{ {BODY} }}"),
        format!("{BODY} mod inner {{ {BODY} }}"),
        BODY.replace("increment", "r#increment"),
        format!("#[cfg(test)] {BODY}"),
    ] {
        fs::write(dir.join("src/lib.rs"), body).unwrap();
        assert!(crabsden::crate_target::to_rattle(dir, "demo", false, None).is_err());
    }
}

#[test]
fn discovers_the_request_and_compares_the_declared_crate_root() {
    use crabsden::{package::Goal, project};
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("input.rs");
    let proof = dir.path().join("anneal");
    fs::create_dir(&proof).unwrap();
    fs::write(&source, BODY).unwrap();
    write_bundle(&proof, SPEC, PROOF, TARGET);
    let convert = || project::convert(&source, "sample", None, false, None);
    let first = convert().unwrap();
    assert_eq!(first.report().goal, Goal::Contract);
    assert!(
        first
            .file("src/lib.rt")
            .unwrap()
            .contains("specs.post digit result")
    );
    assert!(
        !first
            .report()
            .anneal
            .as_ref()
            .unwrap()
            .colocated_rust_matches
    );
    fs::write(proof.join("entry.rs"), BODY).unwrap();
    assert!(
        convert()
            .unwrap()
            .report()
            .anneal
            .as_ref()
            .unwrap()
            .colocated_rust_matches
    );
    fs::write(proof.join("entry.rs"), BODY.replace("+ 1", "+ 2")).unwrap();
    assert_eq!(convert().unwrap_err().code, "stale-source");
    fs::write(
        dir.path().join("request.json"),
        fs::read(proof.join("request.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(convert().unwrap_err().code, "anneal-ambiguous");
}

#[test]
fn derives_antt_from_source_and_binds_the_input_bytes() {
    let directory = TempDir::new().unwrap();
    write_bundle(directory.path(), SPEC, PROOF, TARGET);
    let original = translate(directory.path()).unwrap();
    assert_eq!(original.ensures, "specs.post digit result");
    assert!(original.specs.contains("post arg0 none = 7 ≤ arg0"));
    assert!(original.specs.contains("value ≡ (arg0 + 1)"));
    assert!(original.invariants.is_none());
    assert_eq!(original.tactic, "auto");
    assert_eq!(original.spec_sha256.len(), 64);
    // Captured from the pre-rename v1 implementation on the same fixture.
    assert_eq!(
        original.proof_sha256,
        "00c4193fa0c3aa5466e5966661e68a30bccea40c13c6015c3a843308ded89d65"
    );
    assert!(
        original
            .obligations
            .iter()
            .any(|entry| entry.contains("does not replay"))
    );

    let changed = SPEC.replace("< 7", "< 11").replace("+ 1", "+ 3");
    write_bundle(directory.path(), &changed, PROOF, TARGET);
    let changed = translate(directory.path()).unwrap();
    assert!(changed.specs.contains("11 ≤ arg0"));
    assert!(changed.specs.contains("value ≡ (arg0 + 3)"));
    assert_ne!(original.spec_sha256, changed.spec_sha256);
    assert_ne!(original.proof_sha256, changed.proof_sha256);

    let commented = format!("/- nested /- while reading -/ comment -/\n{SPEC}");
    write_bundle(directory.path(), &commented, PROOF, TARGET);
    let commented = translate(directory.path()).unwrap();
    assert_eq!(original.specs, commented.specs);
    assert_ne!(original.spec_sha256, commented.spec_sha256);
}

#[test]
fn rejects_unrelated_or_weaker_lean_claims() {
    let directory = TempDir::new().unwrap();
    for changed in [
        SPEC.replace("entryProgForBody machine 0", "entryProgForBody machine 1"),
        SPEC.replace("(¬ DivergesV2 target data) ∧", ""),
        SPEC.replace("True, selectedContract", "True, fun _ => True"),
        SPEC.replace(".isize, false", ".i8, false"),
        SPEC.replace("number.toNat = digit.toNat + 1", "digit.toNat"),
        SPEC.replace("digit.toNat + 1", "digit.toNat / 0"),
        SPEC.replace("digit.toNat + 1", "digit.toNat * number.toNat"),
        SPEC.replace("shifted input output", "another input output"),
        SPEC.replace(".i8, false", ".i8, true"),
    ] {
        write_bundle(directory.path(), &changed, PROOF, TARGET);
        assert!(translate(directory.path()).is_err(), "accepted {changed}");
    }
}

#[test]
fn rejects_mismatched_target_scope_and_explicit_proof_holes() {
    let directory = TempDir::new().unwrap();
    write_bundle(directory.path(), SPEC, PROOF, "aarch64-unknown-linux-gnu");
    assert!(translate(directory.path()).is_err());

    write_bundle(directory.path(), SPEC, PROOF, TARGET);
    let wrong = syn::parse_str::<syn::ItemFn>(&BODY.replace("increment", "decrement")).unwrap();
    assert!(anneal::translate(directory.path(), &wrong, "demo").is_err());

    let hole = PROOF.replace("by decide", "by sorry");
    write_bundle(directory.path(), SPEC, &hole, TARGET);
    assert!(translate(directory.path()).is_err());

    let nested_claim = PROOF
        .replace("namespace Proof", "namespace Other\nnamespace Proof")
        .replace("end Proof", "end Proof\nend Other");
    write_bundle(directory.path(), SPEC, &nested_claim, TARGET);
    assert!(translate(directory.path()).is_err());

    let comment = format!("{PROOF}\n/- sorry is mentioned in a comment -/\n");
    write_bundle(directory.path(), SPEC, &comment, TARGET);
    let amended = translate(directory.path()).unwrap();
    write_bundle(directory.path(), SPEC, PROOF, TARGET);
    let original = translate(directory.path()).unwrap();
    assert_eq!(original.spec_sha256, amended.spec_sha256);
    assert_ne!(original.proof_sha256, amended.proof_sha256);
}

#[test]
fn lowers_slice_arithmetic_and_derives_its_own_loop_evidence() {
    let directory = TempDir::new().unwrap();
    write_bundle(directory.path(), SLICE_SPEC, PROOF, TARGET);
    let original = anneal::translate(
        directory.path(),
        &syn::parse_str(SLICE_BODY).unwrap(),
        "sink",
    )
    .unwrap();
    assert_eq!(original.ensures, "specs.post packet.now result");
    assert_eq!(original.tactic, "with_elements");
    assert!(original.specs.contains("(length input) < 2"));
    assert!(original.specs.contains("(get_or input 0 0) * 32"));
    let invariant = original.invariants.unwrap();
    assert!(invariant.contains("loop-position-measure = λ now. 2 - now.position"));
    assert!(
        invariant
            .contains("now.total ≡ get_or now.packet.now 0 0 * 32 + get_or now.packet.now 1 0")
    );

    let reversed = SLICE_BODY.replace("packet[position]", "packet[1 - position]");
    let reversed = anneal::translate(
        directory.path(),
        &syn::parse_str(&reversed).unwrap(),
        "sink",
    )
    .unwrap();
    assert_eq!(original.specs, reversed.specs);
    assert!(
        reversed
            .invariants
            .unwrap()
            .contains("now.total ≡ get_or now.packet.now 1 0 * 32 + get_or now.packet.now 0 0")
    );
}

#[test]
fn positional_fold_evidence_tracks_every_prefix_and_rejects_possible_overflow() {
    let tmp = TempDir::new().unwrap();
    write_bundle(tmp.path(), SLICE_SPEC, PROOF, TARGET);
    let lower = |count: u64, reverse: bool| {
        let mut source = SLICE_BODY
            .replace("position < 2", &format!("position < {count}"))
            .replace("total * 32", "total * 256")
            .replace("packet.len() < 2", &format!("packet.len() < {count}"));
        if reverse {
            source = source.replace(
                "packet[position]",
                &format!("packet[{} - position]", count - 1),
            );
        }
        anneal::translate(tmp.path(), &syn::parse_str(&source).unwrap(), "sample")
    };
    let text = lower(8, true).unwrap().invariants.unwrap();
    assert!(text.contains(
        "8 ≤ length now.packet.now × now.position ≤ 8 × now.total < 18446744073709551616"
    ));
    assert!(text.contains("loop-position-measure = λ now. 8 - now.position"));
    assert_eq!(text.matches("→ now.total ≡").count(), 9);
    assert!(text.contains("get_or now.packet.now 7 0 * 256 + get_or now.packet.now 6 0"));
    let text = lower(3, false).unwrap().invariants.unwrap();
    assert!(text.contains("(get_or now.packet.now 0 0 * 256 + get_or now.packet.now 1 0) * 256 + get_or now.packet.now 2 0"));
    for count in [0, 9, 17] {
        assert!(lower(count, false).is_err());
    }
}

#[test]
fn contract_type_names_cannot_be_shadowed() {
    let dir = TempDir::new().unwrap();
    write_bundle(dir.path(), SPEC, PROOF, TARGET);
    let convert = |source: &str| {
        crabsden::to_rattle(source, "sample", Some("increment"), true, Some(dir.path()))
    };
    assert!(convert(&format!("type usize = u16; {BODY}")).is_err());
    assert!(convert(&BODY.replace("digit", "result")).is_err());
}

#[test]
fn rejects_a_slice_translation_that_could_observe_outside_bytes() {
    let directory = TempDir::new().unwrap();
    let function = syn::parse_str(SLICE_BODY).unwrap();
    for changed in [
        SLICE_SPEC.replace("count.toNat < 2 ∨ ", ""),
        SLICE_SPEC.replace("count.toNat < 2", "count.toNat < 1"),
        SLICE_SPEC.replace("start.offsetBytes.toNat + offset", "offset"),
        SLICE_SPEC.replace("ValidEntryArgsV2 function input →", ""),
        SLICE_SPEC.replace(")), request.callerMem", ")), ⟨[]⟩"),
    ] {
        write_bundle(directory.path(), &changed, PROOF, TARGET);
        assert!(
            anneal::translate(directory.path(), &function, "sink").is_err(),
            "accepted {changed}"
        );
    }
}

#[cfg(unix)]
#[test]
fn rejects_a_symlink_in_the_bundle() {
    let directory = TempDir::new().unwrap();
    write_bundle(directory.path(), SPEC, PROOF, TARGET);
    let spec = directory.path().join("Spec.lean");
    fs::rename(&spec, directory.path().join("other.lean")).unwrap();
    std::os::unix::fs::symlink("other.lean", spec).unwrap();
    assert!(translate(directory.path()).is_err());
}

fn run(dir: &Path, args: &[&str], success: bool) -> serde_json::Value {
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        result.status.success(),
        success,
        "{args:?} {}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(if success {
        &result.stdout
    } else {
        &result.stderr
    })
    .unwrap()
}

fn preview(dir: &Path, spec: &str, rust: &str, archive: bool) -> serde_json::Value {
    let inputs = dir.join("anneal");
    fs::create_dir(&inputs).unwrap();
    fs::write(dir.join("input.rs"), rust).unwrap();
    fs::write(inputs.join("entry.rs"), rust).unwrap();
    write_bundle(&inputs, spec, PROOF, TARGET);
    fs::write(inputs.join("unlisted.lean"), "not an input").unwrap();
    let mut args = vec![
        "to-rattle",
        "input.rs",
        "--function",
        "increment",
        "--out",
        "preview",
        "--require-anneal",
    ];
    if archive {
        args.push("--preserve-anneal");
    }
    run(dir, &args, true)
}

#[test]
fn original_sources_are_opt_in_and_restored_exactly_without_inheriting_trust() {
    for (spec, body) in [(SPEC, BODY), (SLICE_SPEC, SLICE_BODY)] {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        let forward = preview(dir, spec, body, true);
        assert_eq!(forward["anneal"]["originals_included"], true);
        assert_eq!(forward["anneal"]["colocated_rust_matches"], true);
        let result = run(
            dir,
            &[
                "to-rust",
                "preview",
                "--restore-anneal",
                "--out",
                "restored",
            ],
            true,
        );
        assert_eq!(result["formal"]["logic"], forward["anneal"]["logic"]);
        assert_eq!(
            result["formal"]["source_proof_sha256"],
            forward["anneal"]["proof_sha256"]
        );
        assert_eq!(result["check"]["status"], "rust_compiled");
        assert_eq!(result["formal"]["status"], "original_sources_restored");
        assert_eq!(result["formal"]["original_colocated_rust_matches"], true);
        let eq = dir.join("restored/formal/equivalence");
        assert_eq!(fs::read_to_string(eq.join("Spec.lean")).unwrap(), spec);
        assert!(
            fs::read_to_string(eq.join("Equivalence.lean"))
                .unwrap()
                .contains("theorem roundtrip : Spec.specs = Recovered.specs")
        );
        assert!(
            fs::read_to_string(eq.join("Recovered.lean"))
                .unwrap()
                .contains("namespace Recovered")
        );
        assert!(result["anneal"].is_null());
        for path in ["request.json", "Spec.lean", "Proof.lean", "entry.rs"] {
            assert_eq!(
                fs::read(dir.join("anneal").join(path)).unwrap(),
                fs::read(dir.join("restored/src/anneal").join(path)).unwrap()
            );
        }
        assert!(!dir.join("restored/src/anneal/unlisted.lean").exists());
        let again = run(
            dir,
            &[
                "to-rattle",
                "restored",
                "--function",
                "increment",
                "--require-anneal",
                "--out",
                "again",
            ],
            true,
        );
        assert_eq!(again["anneal"]["logic"], forward["anneal"]["logic"]);
        assert_eq!(
            again["anneal"]["proof_sha256"],
            forward["anneal"]["proof_sha256"]
        );
    }
}

#[test]
fn inverse_reconstructs_both_return_cases_without_access_to_the_original_proof() {
    let nested=SPEC.replace("if digit.toNat < 7 then","let n := digit.toNat + 1\n  if n ≤ 7 then\n    if n = 1 then state = .returned ⟨.optionVal none, ⟨[]⟩⟩ else");
    for (spec, body) in [(SPEC, BODY), (SLICE_SPEC, SLICE_BODY), (&nested, BODY)] {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path();
        let forward = preview(dir, spec, body, false);
        assert!(!dir.join("preview/formal").exists());
        fs::remove_dir_all(dir.join("anneal")).unwrap();
        fs::remove_file(dir.join("preview/migration.json")).unwrap();
        let result = run(
            dir,
            &["to-rust", "preview", "--emit-anneal", "--out", "synth"],
            true,
        );
        assert_eq!(result["formal"]["logic"], forward["anneal"]["logic"]);
        assert_eq!(result["formal"]["status"], "specification_only");
        assert!(result["formal"]["source_proof_sha256"].is_null());
        let folder = dir.join("synth/src/anneal");
        assert!(!folder.join("Proof.lean").exists());
        assert!(!folder.join("request.json").exists());
        let text = fs::read_to_string(folder.join("Spec.lean")).unwrap();
        for marker in ["SatisfiesPostV2", "¬ DivergesV2", "BehaviorV2", "SpecsV2"] {
            assert!(text.contains(marker));
        }
        assert_eq!(
            fs::read(folder.join("lib.rs")).unwrap(),
            fs::read(dir.join("synth/src/lib.rs")).unwrap()
        );
        assert!(folder.join("request.template.json").is_file());
        assert_eq!(
            fs::read(dir.join("preview/specs/Lib.antt")).unwrap(),
            fs::read(dir.join("synth/formal/rattle/specs/Lib.antt")).unwrap()
        );
        if body == SLICE_BODY {
            assert_eq!(
                fs::read(dir.join("preview/proofs/Invariants.antt")).unwrap(),
                fs::read(dir.join("synth/formal/rattle/proofs/Invariants.antt")).unwrap()
            );
        }
    }
}

#[test]
fn changing_evidence_executable_or_invariants_stops_restoration_before_publication() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    preview(dir, SLICE_SPEC, SLICE_BODY, true);
    for path in [
        "formal/input.rs",
        "formal/anneal/entry.rs",
        "formal/anneal/Spec.lean",
        "formal/anneal/Proof.lean",
        "formal/anneal/request.json",
        "src/lib.rt",
        "specs/Lib.antt",
        "proofs/Invariants.antt",
        "proofs/Lib.antt",
        "BUILD.bazel",
    ] {
        let input = dir.join("preview").join(path);
        let original = fs::read_to_string(&input).unwrap();
        fs::write(&input, format!("{original}\n")).unwrap();
        run(
            dir,
            &[
                "to-rust",
                "preview",
                "--restore-anneal",
                "--out",
                "rejected",
            ],
            false,
        );
        assert!(!dir.join("rejected").exists());
        fs::write(input, original).unwrap();
    }
}

#[test]
fn rejects_weaker_or_misbound_export_but_can_keep_opaque_evidence() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    preview(dir, SPEC, BODY, false);
    let root = dir.join("preview/src/lib.rt");
    let rt = fs::read_to_string(&root).unwrap();
    let emit = ["to-rust", "preview", "--emit-anneal", "--out", "rejected"];
    for changed in [
        rt.replace("#[total]", ""),
        rt.replace("specs.post digit result", "specs.post result digit"),
        rt.replace("ensures {", "requires { 0 ≡ 0 } ensures {"),
        rt.replace("ensures {", "ensures { 0 ≡ 0 } ensures {"),
        rt.replace("#![targets(\"x86_64-linux\")]", ""),
        rt.replace("specs.post digit result", "other.post digit result"),
    ] {
        fs::write(&root, changed).unwrap();
        run(dir, &emit, false);
        assert!(!dir.join("rejected").exists());
    }
    run(
        dir,
        &[
            "to-rust",
            "preview",
            "--restore-anneal",
            "--out",
            "rejected",
        ],
        false,
    );
    run(
        dir,
        &[
            "to-rust",
            "preview",
            "--emit-anneal",
            "--preserve-rattle",
            "--out",
            "rejected",
        ],
        false,
    );
    let preserved = run(
        dir,
        &["to-rust", "preview", "--preserve-rattle", "--out", "copy"],
        true,
    );
    assert_eq!(preserved["formal"]["status"], "retained_only");
    assert_eq!(
        fs::read(root).unwrap(),
        fs::read(dir.join("copy/formal/rattle/src/lib.rt")).unwrap()
    );
    assert!(!dir.join("copy/src/anneal").exists());
}

// Only these synthetic fixtures are elaborated. Proof.lean is never imported.
#[test]
#[ignore = "requires CRABSDEN_LEAN and CRABSDEN_LEAN_LIB with Anneal Trusted modules"]
fn lean_checks_record_equality_and_detects_a_changed_result() {
    let lean = std::env::var_os("CRABSDEN_LEAN").expect("absolute path to Lean");
    let trusted = std::env::var_os("CRABSDEN_LEAN_LIB").expect("absolute path to Lean libraries");
    for (spec, body, from, to) in [
        (SPEC, BODY, "arg0.toNat + 1", "arg0.toNat + 2"),
        (SLICE_SPEC, SLICE_BODY, "byte0 * 32", "byte0 * 31"),
    ] {
        let temp = TempDir::new().unwrap();
        let dir = temp.path();
        preview(dir, spec, body, true);
        run(
            dir,
            &["to-rust", "preview", "--restore-anneal", "--out", "rust"],
            true,
        );
        let check = dir.join("rust/formal/equivalence");
        let compile = |unit: &str, success: bool| {
            let result = std::process::Command::new(&lean)
                .current_dir(&check)
                .env(
                    "LEAN_PATH",
                    std::env::join_paths([check.as_os_str(), trusted.as_os_str()]).unwrap(),
                )
                .args([
                    "-DwarningAsError=true",
                    "-o",
                    &format!("{unit}.olean"),
                    &format!("{unit}.lean"),
                ])
                .output()
                .unwrap();
            let log = format!(
                "{}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            assert_eq!(result.status.success(), success, "{unit}: {log}");
            log
        };
        compile("Spec", true);
        compile("Recovered", true);
        let report = compile("Equivalence", true);
        assert!(
            report.contains("roundtrip") && !report.contains("sorryAx"),
            "{report}"
        );
        let path = check.join("Recovered.lean");
        let original = fs::read_to_string(&path).unwrap();
        let changed = original.replace(from, to);
        assert_ne!(original, changed);
        fs::write(&path, changed).unwrap();
        fs::remove_file(check.join("Equivalence.olean")).unwrap();
        compile("Recovered", true);
        let rejection = compile("Equivalence", false);
        assert!(
            rejection.contains("grind") || rejection.contains("unsolved goals"),
            "{rejection}"
        );
        assert!(!check.join("Equivalence.olean").exists());
    }
}
