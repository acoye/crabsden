use crabsden::anneal::{emit_native, emit_native_all};
use std::fs;

const PAIR: &str = "#![total]
fn choose(ok: bool, value: bool) -> bool
    requires { ok ≡ true } ensures { result ≡ value } { value }
pub fn pass(x: bool) -> bool ensures { result ≡ x } { choose(true, x) }";

fn library(source: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/lib.rt"), source).unwrap();
    dir
}

#[test]
fn boolean_inventory_keeps_the_helper_guard_off_the_callers_signature() {
    let input = library(PAIR);
    let pkg = emit_native_all(input.path(), "sample").unwrap();
    let formal = pkg.report().formal.as_ref().unwrap();
    assert_eq!(formal.status, "proof_generated_unverified");
    let [helper, caller] = formal.selected_units.as_slice() else {
        panic!("expected exactly two jobs");
    };
    assert_eq!(helper.unit.postcondition, "guarded_second_bool");
    assert_eq!(caller.unit.postcondition, "guarded_call_bool");
    for job in [helper, caller] {
        assert_eq!(job.unit.mir_profile, 1);
        assert!(job.unit.audit.is_none());
        let spec = pkg.file(&format!("{}/Spec.lean", job.proof_root)).unwrap();
        assert!(spec.contains("first = true"));
        assert!(spec.contains("allowed first → returns p (guardedInput first second) second"));
        assert!(spec.contains("rust-path-v1::choose"));
        assert!(spec.contains("SatisfiesPost p q"));
        assert!(spec.contains("¬ Diverges p q ∧ Behavior p q"));
    }
    let spec = pkg
        .file(&format!("{}/Spec.lean", caller.proof_root))
        .unwrap();
    assert!(spec.contains("allowed true ∧ guarded (entryProgForBody p 1)"));
    assert!(spec.contains("∀ x : Bool, returns (entryProgForBody p 0) (input x) x"));
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("choose must pass true"))
    );
    assert!(
        !pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("pass must pass true"))
    );
}

#[test]
fn selected_call_requires_the_unchanged_total_local_projection() {
    let ok = library(&format!("{PAIR}\n#[partial] #[unconfined] fn other() {{}}"));
    emit_native(ok.path(), "sample", "pass").unwrap();
    assert!(emit_native_all(ok.path(), "sample").is_err());
    for bad in [
        PAIR.replace("#![total]", ""),
        PAIR.replace("fn choose", "#[partial] fn choose"),
        PAIR.replace("fn choose", "#[unconfined] fn choose"),
        format!("{PAIR}\n#[unconfined] fn unmarked() {{}}"),
        PAIR.replace("ok ≡ true", "ok ≡ false"),
        PAIR.replace("ok ≡ true", "value ≡ true"),
        PAIR.replace("result ≡ value", "result ≡ ok"),
        PAIR.replace("{ value }", "{ ok }"),
        PAIR.replace("choose(true, x)", "choose(false, x)"),
        PAIR.replace("choose(true, x)", "choose(x, true)"),
        PAIR.replace("choose(true, x)", "self::choose(true, x)"),
        PAIR.replace("result ≡ x", "result ≡ true"),
        PAIR.replace(
            "ensures { result ≡ x }",
            "requires { x ≡ true } ensures { result ≡ x }",
        ),
    ] {
        let input = library(&bad);
        assert!(
            emit_native(input.path(), "sample", "pass").is_err(),
            "{bad}"
        );
    }
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn lean_checks_the_boolean_guard_and_body() {
    let input = library(PAIR);
    let pkg = emit_native(input.path(), "sample", "choose").unwrap();
    let spec = pkg.file("anneal/Spec.lean").unwrap();
    let model = include_str!("BoolSecond.lean");
    let changed = model.replace(".copy ⟨2", ".copy ⟨1");
    let invalid = spec.replace("first = true", "first = false");
    super::check_cases(
        &pkg,
        vec![
            (model, spec, None),
            (&changed, spec, Some("execProg helper")),
            (model, &invalid, Some("first = true")),
        ],
    );
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn lean_rejects_a_false_guard_argument_even_when_the_result_is_unchanged() {
    let input = library(PAIR);
    let pkg = emit_native(input.path(), "sample", "pass").unwrap();
    let spec = pkg.file("anneal/Spec.lean").unwrap();
    let model = include_str!("BoolCall.lean");
    let wrong = model.replace("128 1", "128 0");
    let renamed = model.replace("::choose", "::other");
    let recursive = model.replace(".call 1", ".call 0");
    let changed = model.replace(".copy ⟨2", ".copy ⟨1");
    super::check_cases(
        &pkg,
        vec![
            (model, spec, None),
            (&wrong, spec, Some("BitVec.ofNat 128 0")),
            (&renamed, spec, Some("rust-path-v1::choose")),
            (&recursive, spec, Some("execProg entry")),
            (&changed, spec, Some("execProg helper")),
        ],
    );
}
