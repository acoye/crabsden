use super::{MODEL, check_cases, nested};

const CAST: &str = "pub fn code(n: u8) -> char ensures { result ≡ n } { n as char }";
const BOUND: &str = r#"pub fn code(c: char) -> bool
    ensures { result ≡ true } { c <= '\u{10_FFFF}' }"#;

#[test]
fn unicode_contracts_cover_the_complete_source_type() {
    for (source, label, domain, equation) in [
        (CAST, "byte_to_char", "BitVec 8", "c.toNat = x.toNat"),
        (
            BOUND,
            "unicode_scalar_bound",
            "Char",
            "out = .returned ⟨.bool true",
        ),
    ] {
        let pkg = nested(source, None);
        let formal = pkg.report().formal.as_ref().unwrap();
        let unit = formal.selected_unit.as_ref().unwrap();
        assert_eq!(formal.status, "proof_generated_unverified");
        assert_eq!(unit.postcondition, label);
        assert_eq!(unit.mir_profile, 1);
        assert!(unit.audit.is_none() && unit.byte_interval.is_none());
        let spec = pkg.file("anneal/Spec.lean").unwrap();
        assert!(spec.contains(&format!("abbrev Source := {domain}\n")));
        for term in [
            equation,
            "rust-path-v1::a::b::code",
            "∀ x : Source,",
            "SatisfiesPost entry (input x) (post x)",
            "¬ Diverges entry (input x)",
            "Behavior entry (input x) (result x)",
            "post x (result x)",
        ] {
            assert!(spec.contains(term), "{term}");
        }
    }
}

fn model(input: &str, output: &str, op: &str) -> String {
    MODEL
        .replace(
            "locals := [.int .i8 false, .int .i8 false]",
            &format!("locals := [{output}, {input}, {input}]"),
        )
        .replace(
            "[.assign ⟨0, []⟩ (.use (.copy ⟨1, []⟩))]",
            &format!(
                "[.storageLive 2, .assign ⟨2, []⟩ (.use (.copy ⟨1, []⟩)),
                       .assign ⟨0, []⟩ ({op}), .storageDead 2]"
            ),
        )
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn lean_checks_the_actual_integer_to_character_cast() {
    let pkg = nested(CAST, None);
    let spec = pkg.file("anneal/Spec.lean").unwrap();
    let mir = model(
        ".int .i8 false",
        ".char",
        ".cast .intToInt (.move ⟨2, []⟩) .char",
    );
    let constant = mir.replace(
        ".cast .intToInt (.move ⟨2, []⟩) .char",
        ".use (.constant ⟨.char, .scalar (BitVec.ofNat 128 65)⟩)",
    );
    let wrong = spec.replace("c.toNat = x.toNat", "c.toNat = x.toNat + 1");
    check_cases(
        &pkg,
        vec![
            (&mir, spec, None),
            (&constant, spec, Some("operation")),
            (&mir, &wrong, Some("BitVec.toNat x + 1")),
        ],
    );
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn lean_rejects_strict_or_lowered_unicode_comparisons() {
    let pkg = nested(BOUND, None);
    let spec = pkg.file("anneal/Spec.lean").unwrap();
    let mir = model(
        ".char",
        ".bool",
        ".binaryOp .le (.move ⟨2, []⟩) (.constant ⟨.char, .scalar (BitVec.ofNat 128 0x10ffff)⟩)",
    );
    let strict = mir.replace("binaryOp .le", "binaryOp .lt");
    let lower = mir.replace("0x10ffff", "0x10fffe");
    let wrong = spec.replace(
        "out = .returned ⟨.bool true",
        "out = .returned ⟨.bool false",
    );
    check_cases(
        &pkg,
        vec![
            (&mir, spec, None),
            (&strict, spec, Some("operation")),
            (&lower, spec, Some("operation")),
            (&mir, &wrong, Some("post x (result x)")),
        ],
    );
}
