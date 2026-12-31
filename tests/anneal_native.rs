use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

const LIB: &str = r#"
pub fn another() -> u8 { 11 }

#[doc = "Pick the greater byte."]
#[inline]
#[total]
pub fn higher(red: u8, blue: u8) -> u8
    ensures { result ≡ specs.upper red blue }
{
    if red < blue { blue } else { red }
}
"#;
const SPECS: &str = "from Prim.Native.Nat use ℕ
from native.Bool use ltb
from std.Bool use cond

abbrev pub upper : ℕ → ℕ → ℕ
upper first second = cond (ltb first second) second first
";
const BIN: &str = "#[total] fn main() -> u8 ensures { result ≡ 241 } { 241 }";
const LIB_ARGS: &[&str] = &["--crate", "--function", "higher", "--emit-anneal"];
const BIN_ARGS: &[&str] = &["--crate", "--function", "main", "--emit-anneal"];

fn fixture(root: &str, source: &str, specs: Option<&str>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    fs::create_dir_all(input.join("src")).unwrap();
    fs::write(input.join(root), source).unwrap();
    if let Some(text) = specs {
        fs::create_dir(input.join("specs")).unwrap();
        fs::write(input.join("specs/Lib.antt"), text).unwrap();
    }
    dir
}

fn cli(dir: &Path, args: &[&str], success: bool) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .current_dir(dir)
        .args(["to-rust", "input"])
        .args(args)
        .args(["--name", "chosen", "--out", "new"])
        .output()
        .unwrap();
    assert_eq!(out.status.success(), success, "{args:?}: {out:?}");
    if !success {
        assert!(!dir.join("new").exists(), "{args:?} published on failure");
        return serde_json::from_slice(&out.stderr).unwrap();
    }
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let saved: Value =
        serde_json::from_slice(&fs::read(dir.join("new/migration.json")).unwrap()).unwrap();
    assert_eq!(report, saved);
    assert_eq!(report["formal"]["status"], "proof_generated_unverified");
    assert_eq!(report["check"]["status"], "rust_compiled");
    report
}

#[test]
fn live_verification_requires_a_selected_native_request_and_explicit_tools() {
    let tmp = fixture("src/lib.rt", LIB, Some(SPECS));
    for args in [
        vec!["--verify-anneal"],
        vec!["--emit-anneal", "--verify-anneal"],
        vec!["--crate", "--verify-anneal"],
        vec!["--crate", "--emit-anneal", "--verify-anneal"],
        vec![
            "--crate",
            "--emit-anneal",
            "--function",
            "higher",
            "--verify-anneal",
            "--verify-anneal",
        ],
    ] {
        assert_eq!(cli(tmp.path(), &args, false)["code"], "usage");
    }

    for relative in [None, Some("untrusted-relative-path")] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_crabsden"));
        cmd.current_dir(tmp.path())
            .args(["to-rust", "input"])
            .args(LIB_ARGS)
            .args(["--out", "new", "--verify-anneal"])
            .env_remove("ANNEAL_CLI");
        if let Some(value) = relative {
            cmd.env("ANNEAL_CLI", value);
        }
        let output = cmd.output().unwrap();
        assert!(!output.status.success());
        assert!(!tmp.path().join("new").exists());
        let err: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(err["code"], "usage");
        let message = err["message"].as_str().unwrap();
        assert!(message.contains("ANNEAL_CLI"));
        assert!(!message.contains("untrusted-relative-path"));
    }
    let report = cli(tmp.path(), LIB_ARGS, true);
    assert!(report["formal"]["selected_unit"].get("audit").is_none());
}

#[test]
fn nested_selection_binds_the_qualified_name_and_every_generated_source() {
    let tmp = fixture(
        "src/lib.rt",
        "#![total]\npub mod a; pub fn code() -> u8 ensures { result ≡ 2 } { 2 }",
        None,
    );
    let src = tmp.path().join("input/src");
    fs::create_dir(src.join("a")).unwrap();
    fs::write(src.join("a.rt"), "pub mod b;").unwrap();
    fs::write(
        src.join("a/b.rt"),
        "pub fn code(n: u8) -> u8 ensures { result ≡ n } { n }",
    )
    .unwrap();
    let run = |function, ok| {
        cli(
            tmp.path(),
            &["--crate", "--function", function, "--emit-anneal"],
            ok,
        )
    };
    for bad in [
        "missing::code",
        "a::code",
        "a::b::other",
        "a::b::code\"",
        "a/b::code",
    ] {
        assert_eq!(run(bad, false)["code"], "ANN001");
    }
    let report = run("a::b::code", true);
    let unit = &report["formal"]["selected_unit"];
    assert_eq!(unit["postcondition"], "identity_u8");
    assert_eq!(unit["rust_function"], "a::b::code");
    assert!(unit.get("audit").is_none());
    let out = tmp.path().join("new");
    let request: Value =
        serde_json::from_slice(&fs::read(out.join("request.json")).unwrap()).unwrap();
    assert_eq!(
        request["scope"],
        json!({"kind":"selected_unit","roots":["a::b::code"]})
    );
    assert_eq!(request["compilation"]["crate_root"], "src/lib.rs");
    let sources = ["src/a/b.rs", "src/a.rs", "src/lib.rs"];
    assert_eq!(request["compilation"]["source_files"], json!(sources));
    for name in sources {
        let body = fs::read(out.join(name)).unwrap();
        assert_eq!(
            report["artifacts"][name],
            format!("{:x}", Sha256::digest(body))
        );
    }
    let spec = fs::read_to_string(out.join("anneal/Spec.lean")).unwrap();
    assert!(spec.contains("\"rust-path-v1::a::b::code\""));
    assert!(!spec.contains("\"rust-path-v1::code\""));
}

#[test]
fn emits_selected_library_and_adapted_program_with_distinct_proof_requests() {
    for (stem, source, specs, args, entry) in [
        ("lib", LIB, Some(SPECS), LIB_ARGS, "higher"),
        ("main", BIN, None, BIN_ARGS, "__rr_entry"),
    ] {
        let root = format!("src/{stem}.rt");
        let rust = format!("src/{stem}.rs");
        let tmp = fixture(&root, source, specs);
        let report = cli(tmp.path(), args, true);
        let selected = &report["formal"]["selected_unit"];
        assert_eq!(selected["rattle_function"], args[2]);
        assert_eq!(selected["rust_function"], entry);
        assert_eq!(selected["mir_profile"], 1);
        assert_eq!(selected["target"], "x86_64-unknown-linux-gnu");
        assert_eq!(
            report["formal"]["spec_sha256"],
            report["artifacts"]["anneal/Spec.lean"]
        );
        let package = tmp.path().join("new");
        let read = |file: &str| {
            let text = fs::read_to_string(package.join(file)).unwrap();
            assert_eq!(
                report["artifacts"][file],
                format!("{:x}", Sha256::digest(&text)),
                "{file}"
            );
            text
        };
        assert_eq!(read(&format!("formal/rattle/{root}")), source);
        let projected = read(&rust);
        assert!(projected.contains(&format!("fn {entry}(")));
        assert!(!projected.contains("ensures"));

        let request: Value = serde_json::from_str(&read("request.json")).unwrap();
        assert_eq!(request["schema_version"], 1);
        assert_eq!(request["compilation"]["source_root"], ".");
        assert_eq!(request["compilation"]["crate_root"], rust);
        assert_eq!(request["compilation"]["crate_name"], "chosen");
        assert_eq!(request["compilation"]["source_files"], json!([rust]));
        assert_eq!(request["scope"]["kind"], "selected_unit");
        assert_eq!(request["scope"]["roots"], json!([entry]));
        assert_eq!(request["proof"]["source_root"], "anneal");
        assert_eq!(
            request["proof"]["sources"],
            json!([
                {"path":"Spec.lean", "role":"specification", "module":"Spec"},
                {"path":"Proof.lean", "role":"proof", "module":"Proof"}
            ])
        );

        let spec = read("anneal/Spec.lean");
        let proof = read("anneal/Proof.lean");
        assert!(spec.contains(&format!("rust-path-v1::{entry}\"")));
        for term in ["SatisfiesPost", "¬ Diverges", "Behavior"] {
            assert!(spec.contains(term));
        }
        assert!(proof.contains("theorem verify : Expected.claim"));
        assert!(!proof.contains("sorry"));
        if let Some(module) = specs {
            assert_eq!(selected["postcondition"], "maximum_u8");
            assert_eq!(read("formal/rattle/specs/Lib.antt"), module);
            assert!(projected.contains("fn another("));
            assert!(spec.contains("x.toNat ≤ z.toNat ∧ y.toNat ≤ z.toNat"));
            assert!(spec.contains("z = x ∨ z = y"));
        } else {
            assert_eq!(selected["postcondition"], "constant_u8");
            assert!(projected.contains("ExitCode::from(__rr_entry())"));
            assert!(spec.contains("BitVec.ofNat 128 241"));
        }
    }
}

#[test]
fn whole_entry_spec_and_marked_constant_emit_identical_lean() {
    let whole = "fn main() -> u8 spec { λ run. total (λ _. panics_only_if ⊥) (λ _. ⊤) run (λ _ result. result ≡ 241) } { 241 }";
    let explicit = fixture("src/main.rt", whole, None);
    let marked = fixture("src/main.rt", BIN, None);
    for package in [&explicit, &marked] {
        let report = cli(package.path(), BIN_ARGS, true);
        let unit = &report["formal"]["selected_unit"];
        assert_eq!(unit["postcondition"], "constant_u8");
        assert_eq!(unit["rust_function"], "__rr_entry");
        assert!(unit.get("audit").is_none());
    }
    for file in ["request.json", "anneal/Spec.lean", "anneal/Proof.lean"] {
        let artifact = |dir: &Path| fs::read(dir.join("new").join(file)).unwrap();
        assert_eq!(artifact(explicit.path()), artifact(marked.path()), "{file}");
    }
    assert_eq!(
        fs::read_to_string(explicit.path().join("new/formal/rattle/src/main.rt")).unwrap(),
        whole
    );
    for source in [
        whole.replace("total", "partial"),
        whole.replace("{ 241 }", "{ 242 }"),
    ] {
        let tmp = fixture("src/main.rt", &source, None);
        assert_eq!(cli(tmp.path(), BIN_ARGS, false)["code"], "ANN001");
    }
}

#[test]
fn refuses_mismatched_postconditions_or_bodies_before_publication() {
    for source in [
        LIB.replace("red < blue", "red > blue"),
        LIB.replace("else { red }", "else { blue }"),
        LIB.replace("if red", "let _ = another(); if red"),
        LIB.replace("specs.upper red blue", "specs.upper blue red"),
        LIB.replace("#[total]", ""),
    ] {
        let tmp = fixture("src/lib.rt", &source, Some(SPECS));
        assert_eq!(cli(tmp.path(), LIB_ARGS, false)["code"], "ANN001");
    }
    let changed = SPECS.replace(") second first", ") first second");
    for module in [None, Some(changed.as_str())] {
        let tmp = fixture("src/lib.rt", LIB, module);
        assert_eq!(cli(tmp.path(), LIB_ARGS, false)["code"], "ANN001");
    }
    for source in [
        BIN.replace("≡ 241", "≡ 240"),
        BIN.replace("{ 241 }", "{ 240 + 1 }"),
        BIN.replace("#[total]", r##"#[doc = "#[total]"]"##),
        r#"#[doc = "ensures { result ≡ 241 }"] #[total] fn main() -> u8 { 241 }"#.to_owned(),
    ] {
        let tmp = fixture("src/main.rt", &source, None);
        assert_eq!(cli(tmp.path(), BIN_ARGS, false)["code"], "ANN001");
    }
}

#[test]
fn byte_claims_are_independent_of_neighboring_levels_and_local_specs() {
    let source = r#"//! π
#![total]
pub fn compare<level u>(left: u8, right: u8) -> u8
    where u >= 1, logic u
    ghost check: { ℕ → Type 0 }
    requires { check left }
    ensures { result ≡ specs.upper left right }
{ if left < right { right } else { left } }

pub fn shade() -> u8 ensures { result ≡ 31 } { 31 }
pub fn relay(tint: u8) -> u8 ensures { result ≡ tint } { tint }
"#;
    for (name, post) in [("shade", "constant_u8"), ("relay", "identity_u8")] {
        let args = ["--crate", "--function", name, "--emit-anneal"];
        let tmp = fixture("src/lib.rt", source, Some(SPECS));
        let report = cli(tmp.path(), &args, true);
        let selected = &report["formal"]["selected_unit"];
        assert_eq!(selected["rust_function"], name);
        assert_eq!(selected["postcondition"], post);
        assert_eq!(selected["mir_profile"], 1);
        let out = tmp.path().join("new");
        let read = |file: &str| fs::read_to_string(out.join(file)).unwrap();
        assert_eq!(read("formal/rattle/specs/Lib.antt"), SPECS);
        assert_eq!(read("formal/rattle/src/lib.rt"), source);
        let request: Value = serde_json::from_str(&read("request.json")).unwrap();
        assert_eq!(request["scope"]["roots"], json!([name]));
        let spec = read("anneal/Spec.lean");
        assert!(spec.contains(&format!("rust-path-v1::{name}\"")));
        assert!(!spec.contains("upper") && !spec.contains("compare"));
        assert!(read("anneal/Proof.lean").contains("theorem verify : Expected.claim"));
        if name == "relay" {
            for term in [
                "body.argumentCount = 1",
                "∀ x : BitVec 8",
                "byte x, (input x).callerMem",
                "SatisfiesPost",
                "¬ Diverges",
                "Behavior",
            ] {
                assert!(spec.contains(term), "{term}");
            }
        } else {
            assert!(spec.contains("BitVec.ofNat 128 31"));
        }
    }
}

#[test]
fn rejects_identity_claims_with_computation_or_additional_conditions() {
    let source = "#![total]\npub fn relay(tint: u8) -> u8 ensures { result ≡ tint } { tint }";
    let args = ["--crate", "--function", "relay", "--emit-anneal"];
    for changed in [
        source.replace("{ tint }", "{ 0 }"),
        source.replace("{ tint }", "{ tint + 0 }"),
        source.replace("{ tint }", "{ let tint = 1; tint }"),
        source.replace("{ tint }", "{ return tint; }"),
        source.replace("≡ tint", "≡ specs.upper tint tint"),
        source.replace("ensures", "requires { tint < 10 } ensures"),
        source.replace("#![total]", "#![total(derives)]"),
        source.replace("#![total]", "#![total] #[partial]"),
    ] {
        let tmp = fixture("src/lib.rt", &changed, Some(SPECS));
        assert_eq!(cli(tmp.path(), &args, false)["code"], "ANN001", "{changed}");
    }
}

#[test]
fn selected_loop_tracks_the_accumulator_and_counter_bindings() {
    let source = "#[total] pub fn twice(units: u8) -> u16
        ensures { result ≡ 2 * units } {
            let (mut steps, mut amount) = (units, 0);
            while steps > 0 { steps -= 1; amount += 2; }
            amount
        }";
    let args = ["--crate", "--function", "twice", "--emit-anneal"];
    let tmp = fixture("src/lib.rt", source, None);
    let report = cli(tmp.path(), &args, true);
    let unit = &report["formal"]["selected_unit"];
    assert_eq!(unit["postcondition"], "double_u8_to_u16");
    assert_eq!(unit["mir_profile"], 2);
    let spec = fs::read_to_string(tmp.path().join("new/anneal/Spec.lean")).unwrap();
    for term in [
        "rust-path-v1::twice",
        "SatisfiesPostV2",
        "¬ DivergesV2",
        "BehaviorV2",
        "word (2 * x.toNat)",
        "validCallerMemory",
    ] {
        assert!(spec.contains(term), "{term}");
    }
    for changed in [
        source.replace("amount += 2", "amount += 3"),
        source.replace("steps -= 1", "steps -= 2"),
        source.replace("(units, 0)", "(units, 1)"),
        source.replace("steps > 0", "steps > 1"),
        source.replace("2 * units", "3 * units"),
        source.replace("2 * units", "2 * steps"),
    ] {
        let tmp = fixture("src/lib.rt", &changed, None);
        assert_eq!(cli(tmp.path(), &args, false)["code"], "ANN001");
    }
}

#[test]
fn requires_all_native_options_and_rejects_mixed_modes() {
    let tmp = fixture("src/lib.rt", LIB, Some(SPECS));
    let file = tmp.path().join("input/src/lib.rt");
    let err = crabsden::anneal::emit_native(&file, "chosen", "higher").unwrap_err();
    assert_eq!(err.code, "ANN001");
    for args in [
        &["--crate", "--emit-anneal"][..],
        &["--crate", "--function", "higher"],
        &["--emit-anneal", "--function", "higher"],
    ] {
        assert_eq!(cli(tmp.path(), args, false)["code"], "usage");
    }
    for extra in [
        &["--restore-anneal"][..],
        &["--preserve-rattle"],
        &["--dependency", "a=other"],
        &["--library", "other"],
        &["--edition", "2021"],
        &["--function", "another"],
    ] {
        let args = [LIB_ARGS, extra].concat();
        assert_eq!(cli(tmp.path(), &args, false)["code"], "usage");
    }
}

#[test]
fn countdown_requires_totality_and_the_exact_decreasing_byte_loop() {
    let source = "#[total] pub fn exhaust(mut fuel: u8) -> u8
        ensures { result ≡ 0 } {
            'remaining: while fuel > 0 { fuel -= 1; }
            fuel
        }";
    let args = ["--crate", "--function", "exhaust", "--emit-anneal"];
    for sample in [source.to_owned(), source.replace("'remaining: ", "")] {
        let tmp = fixture("src/lib.rt", &sample, None);
        let report = cli(tmp.path(), &args, true);
        let unit = &report["formal"]["selected_unit"];
        assert_eq!(unit["postcondition"], "countdown_u8");
        assert_eq!(unit["mir_profile"], 1);
        let spec = fs::read_to_string(tmp.path().join("new/anneal/Spec.lean")).unwrap();
        for term in [
            "rust-path-v1::exhaust",
            "∀ x : BitVec 8",
            "SatisfiesPost",
            "¬ Diverges",
            "Behavior",
            "byte 0, (input x).callerMem",
        ] {
            assert!(spec.contains(term), "{term}");
        }
    }
    for changed in [
        source.replace("fuel -= 1", "fuel -= 2"),
        source.replace("fuel -= 1", "fuel -= 0"),
        source.replace("fuel > 0", "fuel > 1"),
        source.replace("fuel -= 1", "break 'remaining"),
        source.replace("≡ 0", "≡ 1"),
        source.replace("ensures", "requires { fuel < 2 } ensures"),
        source.replace("#[total]", ""),
        "#[total] pub fn exhaust(mut fuel:u8)->u8 ensures { result ≡ fuel } { fuel }".to_owned(),
    ] {
        let tmp = fixture("src/lib.rt", &changed, None);
        assert_eq!(cli(tmp.path(), &args, false)["code"], "ANN001", "{changed}");
    }
}
