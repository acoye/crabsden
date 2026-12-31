//! Exercise the generated Lean modules against hand-built MIR models.
//! This is an elaboration test. Only Anneal can capture and verify Rust.
use std::{env, fs, process::Command};

#[path = "anneal_lean/boolean.rs"]
mod boolean;
#[path = "anneal_lean/character.rs"]
mod character;

const MODEL: &str = include_str!("anneal_lean/Captured.lean");

const CLAIM: &str = include_str!("anneal_lean/Expected.lean");

fn nested(source: &str, specs: Option<&str>) -> crabsden::package::Package {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir_all(src.join("a")).unwrap();
    fs::write(src.join("lib.rt"), "#![total]\npub mod a;").unwrap();
    fs::write(src.join("a.rt"), "pub mod b;").unwrap();
    fs::write(src.join("a/b.rt"), source).unwrap();
    if let Some(text) = specs {
        fs::create_dir(dir.path().join("specs")).unwrap();
        fs::write(dir.path().join("specs/Lib.antt"), text).unwrap();
    }
    crabsden::anneal::emit_native(dir.path(), "sample", "a::b::code").unwrap()
}

fn transport() -> crabsden::package::Package {
    nested(
        "pub fn code<level h>(n: u8) -> u8 where h >= 1, logic h
            ensures { specs.Preserves n result } { n }",
        Some(
            "from Prim.Native.Nat use ℕ
abbrev pub Preserves : (lo hi : ℕ) → Type 1
Preserves lo hi = (Family : ℕ → Type 0) → Family lo → Family hi",
        ),
    )
}

fn predicate_call() -> crabsden::package::Package {
    nested(
        "pub fn code<level h>(n: u8) -> u8 where h >= 1, logic h
            ghost color: { ℕ → Type 0 }
            requires { color n } ensures { color result } { carry(n) }
         fn carry<level z>(v: u8) -> u8 where z >= 1, logic z
            ensures { specs.Preserves v result } { v }",
        Some(
            "from Prim.Native.Nat use ℕ
abbrev pub Preserves : (lo hi : ℕ) → Type 1
Preserves lo hi = (Family : ℕ → Type 0) → Family lo → Family hi",
        ),
    )
}

#[test]
fn ghost_family_follows_the_real_two_body_call() {
    let pkg = predicate_call();
    let formal = pkg.report().formal.as_ref().unwrap();
    let unit = formal.selected_unit.as_ref().unwrap();
    assert_eq!(formal.status, "proof_generated_unverified");
    assert_eq!(unit.postcondition, "predicate_call_u8");
    assert_eq!(unit.mir_profile, 1);
    assert!(unit.audit.is_none());
    let spec = pkg.file("anneal/Spec.lean").unwrap();
    for term in [
        "p.bodies = [caller, helper] ∧ p.entryDefId = 0",
        "rust-path-v1::a::b::code",
        "rust-path-v1::a::b::carry",
        "∀ (x : BitVec 8) (P : Nat → Type 0), P x.toNat →",
        "out = result y ∧ y = x ∧ Nonempty (P y.toNat)",
        "SatisfiesPost entry (input x) (preserves x P)",
        "¬ Diverges entry (input x)",
        "Behavior entry (input x) (result x)",
    ] {
        assert!(spec.contains(term), "{term}");
    }
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn lean_checks_the_callee_path_call_target_and_helper_instructions() {
    let pkg = predicate_call();
    let model = include_str!("anneal_lean/Call.lean");
    let spec = pkg.file("anneal/Spec.lean").unwrap();
    let renamed = model.replace("a::b::carry", "carry");
    let recursive = model.replace(".call 1 ", ".call 0 ");
    let constant = model.replace(
        ".assign ⟨0, []⟩ (.use (.copy ⟨1, []⟩))",
        ".assign ⟨0, []⟩ (.use (.constant ⟨.int .i8 false, .scalar (BitVec.ofNat 128 9)⟩))",
    );
    check_cases(
        &pkg,
        vec![
            (model, spec, None),
            (&renamed, spec, Some("rust-path-v1::a::b::carry")),
            (&recursive, spec, Some("evalStep entry 0")),
            (&constant, spec, Some("evalStatement Captured.body_1")),
        ],
    );
}

#[test]
fn transport_ties_the_universal_witness_to_the_actual_return_value() {
    let pkg = transport();
    let formal = pkg.report().formal.as_ref().unwrap();
    let unit = formal.selected_unit.as_ref().unwrap();
    assert_eq!(formal.status, "proof_generated_unverified");
    assert_eq!(unit.postcondition, "predicate_transport_u8");
    assert_eq!(unit.mir_profile, 1);
    assert!(unit.audit.is_none());
    let spec = pkg.file("anneal/Spec.lean").unwrap();
    for term in [
        "rust-path-v1::a::b::code",
        "(P : Nat → Type 0) → P a → P b",
        "out = result y ∧ y = x ∧ Nonempty (Transport x.toNat y.toNat)",
        "SatisfiesPost entry (input x) (preserves x)",
        "¬ Diverges entry (input x)",
        "Behavior entry (input x) (result x)",
    ] {
        assert!(spec.contains(term), "{term}");
    }
    let proof = pkg.file("anneal/Proof.lean").unwrap();
    assert!(proof.contains("Transport a a := fun _ h => h"));
    assert!(proof.contains("witness x.toNat"));
    assert!(proof.contains("theorem verify : Expected.claim"));
}

#[test]
fn caller_tracked_byte_identity_keeps_the_rust_marker_and_plain_mir_contract() {
    let source = "pub fn code(n: u8) -> u8 ensures { result ≡ n } { n }";
    let marked = nested(&format!("#[track_caller] {source}"), None);
    let plain = nested(source, None);
    let formal = marked.report().formal.as_ref().unwrap();
    let unit = formal.selected_unit.as_ref().unwrap();
    assert_eq!(formal.status, "proof_generated_unverified");
    assert_eq!(unit.postcondition, "identity_u8");
    assert_eq!(unit.mir_profile, 1);
    assert!(unit.audit.is_none());
    assert!(
        marked
            .file("src/a/b.rs")
            .unwrap()
            .contains("#[track_caller]")
    );
    for path in ["anneal/Spec.lean", "anneal/Proof.lean", "request.json"] {
        assert_eq!(marked.file(path).unwrap(), plain.file(path).unwrap());
    }
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn lean_checks_caller_tracked_identity_against_the_local_model() {
    check_model(nested(
        "#[track_caller] pub fn code(n: u8) -> u8 ensures { result ≡ n } { n }",
        None,
    ));
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn lean_rejects_the_right_instructions_under_the_wrong_module_path() {
    check_model(nested(
        "pub fn code(n: u8) -> u8 ensures { result ≡ n } { n }",
        None,
    ));
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn lean_checks_transport_with_the_selected_module_path() {
    check_model(transport());
}

fn check_model(pkg: crabsden::package::Package) {
    check_against(
        &pkg,
        MODEL,
        "rust-path-v1::a::b::code",
        "rust-path-v1::code",
    );
}

fn word_equality() -> crabsden::package::Package {
    nested(
        "fn code(offset: usize) -> usize ghost address: { ℕ }
            requires { offset ≡ address } ensures { result ≡ address } { offset }",
        None,
    )
}

#[test]
fn word_equality_keeps_the_logical_parameter_only_in_the_contract() {
    let pkg = word_equality();
    let report = pkg.report();
    let formal = report.formal.as_ref().unwrap();
    let unit = formal.selected_unit.as_ref().unwrap();
    assert_eq!(formal.status, "proof_generated_unverified");
    assert_eq!(unit.postcondition, "ghost_equality_usize");
    assert_eq!(unit.mir_profile, 1);
    assert!(unit.audit.is_none() && unit.byte_interval.is_none());
    assert!(
        report
            .obligations
            .iter()
            .any(|s| s.contains("equal to the unsigned usize input"))
    );
    let rust = pkg.file("src/a/b.rs").unwrap();
    assert!(rust.contains("fn code(offset: usize) -> usize"));
    assert!(!rust.contains("address"));
    let spec = pkg.file("anneal/Spec.lean").unwrap();
    for term in [
        "rust-path-v1::a::b::code",
        "p.entryDefId = 0 ∧ p.pointerWidthBits = 64",
        ".scalar ⟨.isize, false, BitVec.ofNat 128 x.toNat⟩",
        "∀ x : BitVec 64, requiresEq x x.toNat ∧",
        "∀ wanted : Nat, requiresEq x wanted →",
        "out = result y ∧ y.toNat = wanted",
        "SatisfiesPost entry (input x) (ensuresEq wanted)",
        "¬ Diverges entry (input x)",
        "Behavior entry (input x) (result x)",
    ] {
        assert!(spec.contains(term), "{term}");
    }
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn lean_checks_word_equality_and_rejects_weakened_or_impossible_guards() {
    let pkg = word_equality();
    let spec = pkg.file("anneal/Spec.lean").unwrap();
    let model = MODEL.replace(".i8 false", ".isize false");
    let wrong_type = model.replacen(".isize false", ".i64 false", 1);
    let no_copy = model.replace(".copy ⟨1, []⟩", ".copy ⟨0, []⟩");
    let weak = spec.replace("x.toNat = wanted", "x.toNat ≤ wanted");
    let impossible = spec.replace("x.toNat = wanted", "x.toNat = wanted ∧ False");
    let wrong_post = spec.replace("y.toNat = wanted", "y.toNat = wanted + 1");
    check_cases(
        &pkg,
        vec![
            (&model, spec, None),
            (&wrong_type, spec, Some("Captured.body_0.locals")),
            (&no_copy, spec, Some(".copy")),
            (&model, &weak, Some("x.toNat = wanted")),
            (&model, &impossible, Some("requiresEq")),
            (&model, &wrong_post, Some("wanted + 1")),
        ],
    );
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn even_half_checks_the_real_divisor_and_assertion() {
    let pkg = nested(
        "pub fn code(n: u8) -> u8 requires { n % 2 ≡ 0 }
            ensures { result + result ≡ n } { n / 2 }",
        None,
    );
    let spec = pkg.file("anneal/Spec.lean").unwrap();
    let model = include_str!("anneal_lean/Half.lean");
    let wrong = model.replace("128 2", "128 3");
    let branch = model.replace("false .divByZero", "true .divByZero");
    let odd = spec.replace("% 2 = 0", "% 2 = 1");
    check_cases(
        &pkg,
        vec![
            (model, spec, None),
            (&wrong, spec, Some("Captured.two")),
            (&branch, spec, Some("evalStep entry 0")),
            (model, &odd, Some("x.toNat")),
        ],
    );
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn bounded_arithmetic_checks_execution_and_rejects_an_altered_operand() {
    for (op, bin, interval) in [("+", "add", "n < 239"), ("*", "mul", "1 ≤ n × n ≤ 15")] {
        let pkg = nested(
            &format!(
                "pub fn code(n: u8) -> u8 requires {{ {interval} }} ensures {{ result ≡ n {op} 17 }} {{ n {op} 17 }}"
            ),
            None,
        );
        let model = MODEL
            .replace("locals := [", "locals := [.int .i8 false, ")
            .replace(
                "[.assign ⟨0, []⟩ (.use (.copy ⟨1, []⟩))]",
                &format!(
                    "[.storageLive 2, .assign ⟨2, []⟩ (.use (.copy ⟨1, []⟩)),
                  .assign ⟨0, []⟩ (.binaryOp .{bin} (.move ⟨2, []⟩)
                    (.constant ⟨.int .i8 false, .scalar (BitVec.ofNat 128 17)⟩)), .storageDead 2]"
                ),
            );
        check_against(&pkg, &model, "128 17", "128 18");
    }
}

fn check_against(pkg: &crabsden::package::Package, model: &str, from: &str, to: &str) {
    let spec = pkg.file("anneal/Spec.lean").unwrap();
    let too_wide = spec
        .replace("upper : Nat := 239", "upper : Nat := 240")
        .replace("upper : Nat := 16\n", "upper : Nat := 17\n");
    let wrong = model.replace(from, to);
    assert_ne!(model, wrong);
    let mut cases = vec![(model, spec, None), (&wrong, spec, Some(from))];
    if spec.contains("def upper : Nat") {
        assert_ne!(spec, too_wide);
        cases.push((model, &too_wide, Some("decide")));
    }
    check_cases(pkg, cases);
}

fn check_cases(pkg: &crabsden::package::Package, cases: Vec<(&str, &str, Option<&str>)>) {
    let lean = env::var_os("CRABSDEN_LEAN").expect("absolute path to Lean");
    // All models here use profile 1. Require the exact unit theorem and axiom set
    // even if the generated Proof module elaborates without proving the claim.
    let check = include_str!("../src/anneal/native/receipt/Check.lean")
        .replace("@APPROVED_AXIOMS@", "``propext")
        .replace("@UNIT_THEOREM@", "UnitTheorem");
    for (captured, contract, failure) in cases {
        let out = tempfile::tempdir().unwrap();
        let base = out.path();
        let mut libs = vec![base.as_os_str().to_owned()];
        libs.extend(env::var_os("CRABSDEN_MIR_WP"));
        libs.push(env::var_os("CRABSDEN_LEAN_LIB").expect("Anneal library directory"));
        let modules = env::join_paths(libs).unwrap();
        for (name, source) in [
            ("Captured", captured),
            ("Spec", contract),
            ("Expected", CLAIM),
            ("Proof", pkg.file("anneal/Proof.lean").unwrap()),
            ("Check", &check),
        ] {
            fs::write(base.join(format!("{name}.lean")), source).unwrap();
            let result = Command::new(&lean)
                .current_dir(base)
                .env("LEAN_PATH", &modules)
                .args([
                    "-DwarningAsError=true",
                    "-o",
                    &format!("{name}.olean"),
                    &format!("{name}.lean"),
                ])
                .output()
                .unwrap();
            let log = format!(
                "{}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            let bad_proof = failure.is_some() && name == "Proof";
            assert_eq!(result.status.success(), !bad_proof, "{name}: {log}");
            if bad_proof {
                let expected = failure.unwrap();
                if expected == "decide" {
                    assert!(log.contains("decide") && log.contains("false"), "{log}");
                } else if matches!(
                    expected,
                    "execProg entry" | "execProg helper" | "BitVec.toNat x + 1"
                ) {
                    assert!(
                        log.contains("Tactic `rfl` failed") && log.contains(expected),
                        "{log}"
                    );
                } else if expected == "evalStatement Captured.body_1" {
                    assert!(
                        log.contains("'change' tactic failed") && log.contains(expected),
                        "{log}"
                    );
                } else {
                    assert!(log.to_lowercase().contains("type mismatch"), "{log}");
                    assert!(
                        log.contains(expected)
                            || (expected == "128 17"
                                && log.contains("18#128")
                                && log.contains("operand")),
                        "{log}"
                    );
                }
                break;
            }
        }
    }
}

const GUARDED: &str = "pub fn carry(n: u8) -> u8
    ghost cap: { ℕ } requires { n < cap } ensures { result < cap } { n }";
const RELAY: &str = "pub fn relay(a: u8) -> u8
    ghost bound: { ℕ } requires { a < bound } ensures { result < bound + 4 }
    { let saved = carry(a); carry(saved) }";

fn check_natural(
    pkg: &crabsden::package::Package,
    model: &str,
    leaf: usize,
    changed: Option<(&str, &str)>,
) {
    let spec = pkg.file("anneal/Spec.lean").unwrap();
    let weakened = spec.replacen("x.toNat < limit →", "x.toNat ≤ limit →", 1);
    assert_ne!(spec, weakened);
    // A witness for one matching execution is insufficient. Every outcome
    // must return the original byte, even with a loose natural ceiling.
    let shifted = spec.replacen("out = result x)", "out = result (x + 1))", 1);
    assert_ne!(spec, shifted);
    // Keep the declaration available to the proof but remove its program entry.
    let suffix = if leaf == 0 {
        "body_0]".to_owned()
    } else {
        format!(", body_{leaf}]")
    };
    let missing = model.replace(&suffix, "]");
    assert_ne!(model, missing);
    let mut cases = vec![
        (model, spec, None),
        (model, &weakened, Some("x.toNat ≤ limit")),
        (model, &shifted, Some("x + 1")),
        (&missing, spec, Some("helper.bodies = ")),
    ];
    if let Some((wrong, expected)) = changed {
        assert_ne!(model, wrong);
        cases.push((wrong, spec, Some(expected)));
    }
    check_cases(pkg, cases);
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn lean_checks_ghost_bound_u8() {
    let identity = nested(&GUARDED.replace("carry", "code"), None);
    check_natural(&identity, MODEL, 0, None);
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn lean_checks_ghost_call_u8() {
    let call = nested(
        &format!(
            "{GUARDED}
        pub fn code(y: u8) -> u8 ensures {{ result < y + 3 }} {{ carry(y) }}"
        ),
        None,
    );
    let model = include_str!("anneal_lean/Call.lean");
    let wrong = model.replace("a::b::carry", "other");
    check_natural(&call, model, 1, Some((&wrong, "a::b::carry")));
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn lean_checks_ghost_relay_u8() {
    let relay = nested(
        &format!("{GUARDED}\n{}", RELAY.replace("relay", "code")),
        None,
    );
    let two = include_str!("anneal_lean/Relay.lean");
    let wrong = two.replace(".call 1 [.move ⟨4", ".call 0 [.move ⟨4");
    check_natural(&relay, two, 1, Some((&wrong, "evalStep relay 0")));
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn lean_checks_ghost_literal_u8() {
    let literal = nested(
        &format!(
            "{GUARDED}\n{RELAY}
        pub fn code() -> u8 ensures {{ result < 32 }} {{ relay(27) }}"
        ),
        None,
    );
    let three = include_str!("anneal_lean/Literal.lean");
    let wrong = three.replace("128 27", "128 28");
    check_natural(&literal, three, 2, Some((&wrong, "execProg entry")));
}
