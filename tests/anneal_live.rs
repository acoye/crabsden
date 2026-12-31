//! On Linux, run cargo test --test anneal_live -- --ignored --nocapture.
//! Supply ANNEAL_CLI, ANNEAL_CAPTURE, ANNEAL_SYSROOT and ANNEAL_LEAN.
#![cfg(target_os = "linux")]

use std::{env, fs, path::Path, process::Command};

use crabsden::anneal::emit_native;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn run_anneal(dir: &Path, expected_code: i32) -> Value {
    let receipts = tempfile::tempdir().unwrap();
    let file = receipts.path().join("receipt.json");
    let output = Command::new(env::var_os("ANNEAL_CLI").expect("ANNEAL_CLI"))
        .args(["verify", "--child-timeout-secs", "120"])
        .arg("--capture")
        .arg(env::var_os("ANNEAL_CAPTURE").expect("ANNEAL_CAPTURE"))
        .arg("--sysroot")
        .arg(env::var_os("ANNEAL_SYSROOT").expect("ANNEAL_SYSROOT"))
        .arg("--lean")
        .arg(env::var_os("ANNEAL_LEAN").expect("ANNEAL_LEAN"))
        .arg("--receipt-out")
        .arg(&file)
        .arg("--request")
        .arg(dir.join("request.json"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(expected_code), "{output:?}");
    let receipt: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(receipt["schema_version"], 3);
    assert_eq!(receipt["taint_reasons"], json!([]));
    assert!(matches!(
        receipt["elaboration_sandbox"].as_str(),
        Some("linux_bwrap" | "linux_landlock_seccomp")
    ));
    receipt
}

#[test]
#[ignore = "requires a trusted x86-64 Linux Anneal toolchain"]
fn live_cli_publishes_only_the_verified_selection() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("input/src")).unwrap();
    fs::write(
        dir.path().join("input/src/lib.rt"),
        "#![total]\npub fn echo(b: u8) -> u8 ensures { result ≡ b } { b }",
    )
    .unwrap();
    let cli = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_crabsden"));
        cmd.current_dir(dir.path()).args([
            "to-rust",
            "input",
            "--crate",
            "--function",
            "echo",
            "--emit-anneal",
            "--verify-anneal",
            "--out",
            "result",
        ]);
        cmd
    };
    let failed = cli()
        .env("ANNEAL_CLI", dir.path().join("missing"))
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(!dir.path().join("result").exists());
    let live = cli().output().unwrap();
    assert!(live.status.success(), "{live:?}");
    let report: Value = serde_json::from_slice(&live.stdout).unwrap();
    let saved: Value =
        serde_json::from_slice(&fs::read(dir.path().join("result/migration.json")).unwrap())
            .unwrap();
    assert_eq!(report, saved);
    assert_eq!(report["check"]["status"], "rust_compiled");
    assert_eq!(report["formal"]["status"], "selected_unit_verified");
    let unit = &report["formal"]["selected_unit"];
    assert_eq!(unit["rust_function"], "echo");
    assert_eq!(unit["audit"]["kernels_passed"], json!(["con-ron"]));
    assert_eq!(
        unit["audit"]["proof_sha256"],
        report["artifacts"]["anneal/Proof.lean"]
    );
    assert!(unit["audit"]["replayed_declarations"].as_u64().unwrap() > 0);
    assert!(!report.to_string().contains(dir.path().to_str().unwrap()));
}

#[test]
#[ignore = "requires a trusted x86-64 Linux Anneal toolchain"]
fn verifies_the_qualified_body_even_with_a_same_named_root() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("input/src");
    fs::create_dir_all(src.join("a")).unwrap();
    fs::write(
        src.join("lib.rt"),
        "#![total]\npub mod a; pub fn code() -> u8 ensures { result ≡ 2 } { 2 }",
    )
    .unwrap();
    fs::write(src.join("a.rt"), "pub mod b;").unwrap();
    fs::write(
        src.join("a/b.rt"),
        "pub fn code(n: u8) -> u8 ensures { result ≡ n } { n }",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .current_dir(temp.path())
        .args([
            "to-rust",
            "input",
            "--crate",
            "--function",
            "a::b::code",
            "--emit-anneal",
            "--verify-anneal",
            "--out",
            "nested",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["formal"]["status"], "selected_unit_verified");
    let selected = &report["formal"]["selected_unit"];
    assert_eq!(selected["rust_function"], "a::b::code");
    assert_eq!(selected["audit"]["kernels_passed"], json!(["con-ron"]));
    let dir = temp.path().join("nested");
    fs::write(dir.join("src/a/b.rs"), "pub fn code(_: u8) -> u8 { 2 }").unwrap();
    let failed = run_anneal(&dir, 1);
    assert_eq!(failed["status"], "proof_failed");
    assert_eq!(failed["phase"], "audit");
    assert!(failed["detail"].as_str().unwrap().contains("Proof.lean"));
}

#[test]
#[ignore = "requires ANNEAL_CLI, ANNEAL_CAPTURE, ANNEAL_SYSROOT and ANNEAL_LEAN"]
fn verifies_emitted_rust_and_rejects_wrong_results_with_frozen_proofs() {
    let entry = "#[total] fn main() -> u8 ensures { result ≡ 41 } { 41 }";
    let triple = "fn main() -> u8
        spec { λ run. total (λ _. panics_only_if ⊥) (λ _. ⊤) run (λ _ result. result ≡ 93) }
        { 93 }";
    let identity = "#![total] pub fn unchanged(x: u8) -> u8 ensures { result ≡ x } { x }";
    let add = "#[total] pub fn bump(b: u8) -> u8 requires { b < 239 }
        ensures { result ≡ b + 17 } { b + 17 }";
    let mul = "#[total] pub fn scale(b: u8) -> u8 requires { 1 ≤ b × b ≤ 15 }
        ensures { result ≡ b * 17 } { b * 17 }";
    let transport = "#[total] pub fn relay<level h>(b: u8) -> u8
        where h >= 1, logic h ensures { specs.Preserves b result } { b }";
    let family = "from Prim.Native.Nat use ℕ
abbrev pub Preserves : (lo hi : ℕ) → Type 1
Preserves lo hi = (Family : ℕ → Type 0) → Family lo → Family hi";
    let countdown = "#[total] pub fn deplete(mut x: u8) -> u8 ensures { result ≡ 0 } {
        'remaining: while x > 0 { x -= 1; }
        x
    }";
    let maximum = "#[total] pub fn bigger(left: u8, right: u8) -> u8
        ensures { result ≡ specs.highest left right } { if left < right { right } else { left } }";
    let loop_body = "#[total] pub fn twice(units: u8) -> u16 ensures { result ≡ 2 * units } {
        let (mut steps, mut amount) = (units, 0);
        while steps > 0 { steps -= 1; amount += 2; }
        amount
    }";
    let specs = "from Prim.Native.Nat use ℕ
from native.Bool use ltb
from std.Bool use cond
abbrev pub highest : ℕ → ℕ → ℕ
highest first second = cond (ltb first second) second first";

    for (stem, source, function, root, before, after) in [
        ("main", entry, "main", "__rr_entry", "41", "42"),
        ("main", triple, "main", "__rr_entry", "93", "94"),
        ("lib", identity, "unchanged", "unchanged", "{ x }", "{ 0 }"),
        ("lib", add, "bump", "bump", "+ 17", "+ 16"),
        ("lib", mul, "scale", "scale", "* 17", "* 16"),
        ("lib", transport, "relay", "relay", "{ b }", "{ 0 }"),
        ("lib", countdown, "deplete", "deplete", "-= 1", "+= 1"),
        ("lib", loop_body, "twice", "twice", "+= 2", "+= 3"),
        (
            "lib",
            maximum,
            "bigger",
            "bigger",
            "left < right",
            "left > right",
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("input");
        let dir = temp.path().join("output");
        fs::create_dir_all(input.join("src")).unwrap();
        fs::write(input.join(format!("src/{stem}.rt")), source).unwrap();
        let definition = match function {
            "bigger" => Some(specs),
            "relay" => Some(family),
            _ => None,
        };
        if let Some(definition) = definition {
            fs::create_dir(input.join("specs")).unwrap();
            fs::write(input.join("specs/Lib.antt"), definition).unwrap();
        }
        let package = emit_native(&input, "live_test", function).unwrap();
        package.publish(&dir).unwrap();
        let path = format!("src/{stem}.rs");
        let rust = package.file(&path).unwrap();
        let mutant = rust.replacen(before, after, 1);
        assert_ne!(mutant, rust);
        let receipt = run_anneal(&dir, 0);
        assert_eq!(receipt["status"], "selected_unit_verified");
        assert_eq!(receipt["spec_warnings"], json!([]));
        for (binding, field) in [
            ("requestSha256", "request_sha256"),
            ("captureSha256", "capture_sha256"),
            (
                "specificationManifestSha256",
                "specification_manifest_sha256",
            ),
            ("modelManifestSha256", "model_manifest_sha256"),
        ] {
            assert!(receipt[field].is_string());
            assert_eq!(receipt["audit"]["bindings"][binding], receipt[field]);
        }
        assert_eq!(receipt["scope"]["roots"], json!([root]));
        assert_eq!(receipt["sources"][0]["relative_path"], path);
        assert_eq!(
            receipt["sources"][0]["sha256"],
            format!("{:x}", Sha256::digest(rust))
        );
        let audit = &receipt["audit"];
        assert_eq!(audit["theorem"], "Proof.verify");
        let (profile, theorem, axioms) = if function == "twice" {
            (
                2,
                "Trusted.MirSemantics.UnitTheoremV2",
                json!(["Quot.sound", "propext"]),
            )
        } else {
            (1, "Trusted.MirSemantics.UnitTheorem", json!(["propext"]))
        };
        let formal = package.report().formal.as_ref().unwrap();
        assert_eq!(formal.selected_unit.as_ref().unwrap().mir_profile, profile);
        assert_eq!(audit["canonicalRoot"], theorem);
        assert_eq!(audit["axioms"], axioms);
        assert_eq!(audit["specWarnings"], json!([]));
        assert_eq!(audit["exactType"], true);
        assert_eq!(audit["replay"], true);
        assert!(audit["replayedDeclarations"].as_u64().unwrap() > 0);
        assert_eq!(audit["sorryDeclarations"], json!([]));
        assert!(
            audit["kernelsPassed"]
                .as_array()
                .unwrap()
                .contains(&json!("con-ron"))
        );

        // Change just the executable result. A compiler error or missing tool
        // does not count as a rejected proof.
        fs::write(dir.join(&path), mutant).unwrap();
        let failed = run_anneal(&dir, 1);
        assert_eq!(failed["status"], "proof_failed");
        assert_eq!(failed["phase"], "audit");
        assert!(failed["detail"].as_str().unwrap().contains("Proof.lean"));
    }
}

#[test]
#[ignore = "requires a trusted x86-64 Linux Anneal toolchain"]
fn each_native_request_gets_its_own_fresh_audit() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("input/src");
    fs::create_dir_all(&src).unwrap();
    fs::write(
        src.join("lib.rt"),
        "#![total]
        pub mod leaf;
        pub fn copy(x: u8) -> u8 ensures { result ≡ x } { x }",
    )
    .unwrap();
    fs::write(
        src.join("leaf.rt"),
        "pub fn copy() -> u8 ensures { result ≡ 9 } { 9 }",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .current_dir(dir.path())
        .args([
            "to-rust",
            "input",
            "--crate",
            "--all-functions",
            "--emit-anneal",
            "--verify-anneal",
            "--out",
            "result",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["formal"]["status"], "selected_units_verified");
    let jobs = report["formal"]["selected_units"].as_array().unwrap();
    assert_eq!(jobs.len(), 2);
    assert_ne!(
        jobs[0]["audit"]["request_sha256"],
        jobs[1]["audit"]["request_sha256"]
    );
    for (i, symbol) in ["copy", "leaf::copy"].into_iter().enumerate() {
        let job = &jobs[i];
        assert_eq!(job["rust_function"], symbol);
        assert_eq!(job["audit"]["kernels_passed"], json!(["con-ron"]));
        let root = job["proof_root"].as_str().unwrap();
        assert_eq!(
            job["audit"]["proof_sha256"],
            report["artifacts"][format!("{root}/Proof.lean")]
        );
    }
}
