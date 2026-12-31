use crabsden::anneal::{emit_native, emit_native_all};
use std::fs;

fn library(source: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/lib.rt"), source).unwrap();
    dir
}

const ADD: &str = "#![total]
pub fn advance(index: u8) -> u8
    requires { index < 249 }
    ensures { result ≡ index + 7 }
{ index + 7 }";

#[test]
fn arithmetic_inventory_preserves_bounds_and_natural_results() {
    let input = library(&format!(
        "{ADD}
    pub fn stretch(width: u8) -> u8
        requires {{ 2 < width × width ≤ 51 }}
        ensures {{ result ≡ width * 5 }} {{ width * 5 }}"
    ));
    let pkg = emit_native_all(input.path(), "sample").unwrap();
    let report = pkg.report();
    let formal = report.formal.as_ref().unwrap();
    assert_eq!(formal.status, "proof_generated_unverified");
    assert_eq!(formal.selected_units.len(), 2);
    for (job, (expected, interval, operator)) in formal.selected_units.iter().zip([
        ("bounded_add_u8", 0..249, "+"),
        ("bounded_mul_u8", 3..52, "*"),
    ]) {
        assert_eq!(job.unit.postcondition, expected);
        assert_eq!(job.unit.byte_interval.as_ref(), Some(&interval));
        assert!(job.unit.audit.is_none());
        let spec = pkg.file(&format!("{}/Spec.lean", job.proof_root)).unwrap();
        assert!(spec.contains(&format!("def lower : Nat := {}", interval.start)));
        assert!(spec.contains(&format!("def upper : Nat := {}", interval.end)));
        assert!(spec.contains(&format!(":= n {operator} operand")));
        assert!(spec.contains("lower < upper ∧ upper ≤ 256"));
        assert!(spec.contains("allowed x →"));
        assert!(spec.contains("exactValue x.toNat < 256 ∧"));
        assert!(spec.contains("⟨fun _ _ => True, contract⟩"));
        assert!(
            report
                .obligations
                .iter()
                .any(|o| o.contains(&job.unit.rust_function) && o.contains("precondition"))
        );
    }
}

#[test]
fn refuses_weak_empty_or_spoofed_bounds_and_mismatched_code() {
    for s in [
        ADD.replace("249", "250"),
        ADD.replace("249", "0"),
        ADD.replace("249", "0249"),
        ADD.replace("249", "249 × 248 < index"),
        ADD.replace("index < 249", "index < 249 × other ≤ 20"),
        ADD.replace("index < 249", "index < 249 ×"),
        ADD.replace("index < 249", "index < 249 ∨ True"),
        ADD.replace("requires", "requires named"),
        ADD.replace("index < 249", "other < 249"),
        ADD.replace("index < 249", "index ≤ 249"),
        ADD.replace("index < 249", "index\t< 249"),
        ADD.replace("result ≡ index", "result ≡ other"),
        ADD.replace("{ index + 7 }", "{ index + 6 }"),
        ADD.replace("{ index + 7 }", "{ index * 7 }"),
        ADD.replace("+ 7", "* 7"),
        ADD.replace("+ 7", "+ 256"),
        ADD.replace("#![total]", ""),
        ADD.replace("pub fn", "#[partial] pub fn"),
        ADD.replace("-> u8", "-> u16"),
        ADD.replace("index: u8", "mut index: u8"),
        ADD.replace("ensures", "requires { 0 < index } ensures"),
        ADD.replace("requires", "ghost g: { ℕ } requires"),
    ] {
        let input = library(&s);
        assert!(
            emit_native(input.path(), "sample", "advance").is_err(),
            "{s}"
        );
    }
}

#[test]
fn explicit_selection_does_not_inherit_a_neighbors_spec_or_partiality() {
    let input = library(&format!(
        "{ADD}
        #[partial] fn opaque(t: u8) -> u8 spec {{ unknown }} {{ t }}
        fn consume<F: FnOnce(u8) + Drop + Unconditional>(callback: F) {{ callback(4) }}"
    ));
    let pkg = emit_native(input.path(), "sample", "advance").unwrap();
    assert!(!pkg.file("anneal/Spec.lean").unwrap().contains("unknown"));
    assert!(emit_native(input.path(), "sample", "opaque").is_err());
    assert!(emit_native_all(input.path(), "sample").is_err());
}

#[test]
fn inclusive_last_byte_and_zero_product_keep_the_256_endpoint() {
    let input = library(
        &ADD.replace("index < 249", "254 < index × index ≤ 255")
            .replace("+ 7", "* 0"),
    );
    let pkg = emit_native(input.path(), "sample", "advance").unwrap();
    let unit = pkg
        .report()
        .formal
        .as_ref()
        .unwrap()
        .selected_unit
        .as_ref()
        .unwrap();
    assert_eq!(unit.byte_interval, Some(255..256));
}
