use crabsden::anneal::{emit_native, emit_native_all};
use std::fs;

const HALF: &str = r#"
#[total]
pub fn halve(n: u8) -> u8
    requires { n % 2 ≡ 0 }
    ensures { result + result ≡ n }
{ n / 2 }
"#;

const TESTS: &str = r#"
#[cfg(test)]
mod checks {
    #[test]
    fn zero() -> u8 ensures { result ≡ 0 } { super::halve(0) }
    #[test]
    fn example() { assert_eq!(super::halve(8), 4); }
}
"#;

#[test]
fn selected_half_preserves_parity_and_keeps_test_code_out_of_the_claim() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    let file = dir.path().join("src/lib.rt");
    let source = format!("{HALF}{TESTS}");
    fs::write(&file, &source).unwrap();
    let pkg = emit_native(dir.path(), "even", "halve").unwrap();
    let formal = pkg.report().formal.as_ref().unwrap();
    assert_eq!(formal.status, "proof_generated_unverified");
    let unit = formal.selected_unit.as_ref().unwrap();
    assert_eq!(unit.rust_function, "halve");
    assert_eq!(unit.postcondition, "even_half_u8");
    assert!(unit.byte_interval.is_none());
    assert!(unit.audit.is_none());
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("input % 2 = 0"))
    );
    assert_eq!(pkg.file("formal/rattle/src/lib.rt"), Some(source.as_str()));
    assert!(pkg.file("src/lib.rs").unwrap().contains("ExitCode"));
    let spec = pkg.file("anneal/Spec.lean").unwrap();
    for term in [
        "rust-path-v1::halve",
        "x.toNat % 2 = 0 → SatisfiesPost",
        "y.toNat + y.toNat = x.toNat",
        "Behavior entry (input x) (result x) ∧ ¬ Diverges",
    ] {
        assert!(spec.contains(term));
    }
    assert!(emit_native_all(dir.path(), "even").is_err());
    assert!(emit_native(dir.path(), "even", "checks::zero").is_err());
    fs::write(&file, HALF).unwrap();
    assert!(emit_native_all(dir.path(), "even").is_ok());
}

#[test]
fn odd_guards_mutated_bodies_and_conditional_production_modules_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    let file = dir.path().join("src/lib.rt");
    for source in [
        HALF.replace("≡ 0", "≡ 1"),
        HALF.replace("n % 2", "n % 4"),
        HALF.replace("result + result", "result + n"),
        HALF.replace("n / 2", "n / 0"),
        HALF.replace("n / 2", "n / 3"),
        HALF.replace("#[total]", "#[partial]"),
        HALF.replace("requires { n % 2 ≡ 0 }", ""),
        format!(
            "{HALF}{}",
            TESTS.replace("cfg(test)", "cfg(any(test, unix))")
        ),
        format!("{HALF}{}", TESTS.replace("cfg(test)", "cfg(not(test))")),
        format!(
            "{HALF}{}",
            TESTS.replace("mod checks", "#[macro_use] mod checks")
        ),
        format!("{HALF}#[cfg(test)] mod another;"),
    ] {
        fs::write(&file, &source).unwrap();
        assert!(
            emit_native(dir.path(), "even", "halve").is_err(),
            "{source}"
        );
    }
}
