use crabsden::anneal::emit_native_all;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

fn fixture(file: &str, body: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("input/src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join(file), body).unwrap();
    dir
}

const ALL: &[&str] = &["--crate", "--emit-anneal", "--all-functions"];

fn project(dir: &Path, flags: &[&str], success: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .current_dir(dir)
        .args(["to-rust", "input", "--out", "result"])
        .args(flags)
        .env_remove("ANNEAL_CLI")
        .output()
        .unwrap();
    assert_eq!(output.status.success(), success, "{output:?}");
    let out = dir.join("result");
    if !success {
        assert!(!out.exists());
        return serde_json::from_slice(&output.stderr).unwrap();
    }
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let saved: Value =
        serde_json::from_slice(&fs::read(out.join("migration.json")).unwrap()).unwrap();
    assert_eq!(report, saved);
    for (name, hash) in report["artifacts"].as_object().unwrap() {
        assert_eq!(
            hash.as_str().unwrap(),
            format!("{:x}", Sha256::digest(fs::read(out.join(name)).unwrap()))
        );
    }
    assert_eq!(report["check"]["status"], "rust_compiled");
    assert_eq!(report["formal"]["status"], "proof_generated_unverified");
    assert!(report["formal"].get("selected_unit").is_none());
    assert!(!out.join("request.json").exists());
    report
}

#[test]
fn uses_one_tree_and_indexed_proof_roots_in_path_order() {
    let dir = fixture(
        "lib.rt",
        "#![total]\npub fn key()->u8 ensures { result ≡ 2 } { 2 } pub mod data;",
    );
    fs::write(dir.path().join("input/src/data.rt"),
        "pub fn key(n:u8)->u8 ensures { result ≡ n } { n } fn after()->u8 ensures { result ≡ 6 } { 6 }").unwrap();
    let r = project(dir.path(), ALL, true);
    let all = r["formal"]["selected_units"].as_array().unwrap();
    assert_eq!(all.len(), 3);
    for (i, symbol) in ["data::after", "data::key", "key"].into_iter().enumerate() {
        let job = &all[i];
        let root = format!("anneal_{:04}", i + 1);
        let request = format!("request_{:04}.json", i + 1);
        assert_eq!(job["rattle_function"], symbol);
        assert_eq!(job["rust_function"], symbol);
        assert_eq!(job["request"], request);
        assert_eq!(job["proof_root"], root);
        assert!(job.get("audit").is_none());
        let out = dir.path().join("result");
        let req: Value = serde_json::from_slice(&fs::read(out.join(request)).unwrap()).unwrap();
        assert_eq!(
            req["scope"],
            json!({"kind":"selected_unit","roots":[symbol]})
        );
        assert_eq!(
            req["compilation"]["source_files"],
            json!(["src/data.rs", "src/lib.rs"])
        );
        assert_eq!(req["proof"]["source_root"], root);
        let path = format!("{root}/Spec.lean");
        assert_eq!(job["spec_sha256"], r["artifacts"][&path]);
        let spec = fs::read_to_string(out.join(path)).unwrap();
        assert!(spec.contains(&format!("\"rust-path-v1::{symbol}\"")));
        assert!(out.join(root).join("Proof.lean").is_file());
    }
}

#[test]
fn each_predicate_caller_includes_the_local_helper_independently() {
    let dir = fixture(
        "lib.rt",
        "#![total]
        pub fn before<level h>(b: u8) -> u8 where h >= 1, logic h
            ghost color: { ℕ → Type 0 }
            requires { color b } ensures { color result } { map__ROOT__(b) }
        fn map__ROOT__<level k>(v: u8) -> u8 where k >= 1, logic k
            ensures { specs.Preserves v result } { v }
        pub fn next<level depth>(n: u8) -> u8 where depth >= 1, logic depth
            ghost shape: { ℕ → Type 0 }
            requires { shape n } ensures { shape result } { map__ROOT__(n) }",
    );
    let specs = dir.path().join("input/specs");
    fs::create_dir(&specs).unwrap();
    fs::write(
        specs.join("Lib.antt"),
        "from Prim.Native.Nat use ℕ
abbrev pub Preserves : (lo hi : ℕ) → Type 1
Preserves lo hi = (Family : ℕ → Type 0) → Family lo → Family hi",
    )
    .unwrap();
    let report = project(dir.path(), ALL, true);
    let units = report["formal"]["selected_units"].as_array().unwrap();
    assert_eq!(units.len(), 3);
    assert_eq!(units[1]["postcondition"], "predicate_transport_u8");
    for (index, caller) in [(0, "before"), (2, "next")] {
        let unit = &units[index];
        assert_eq!(unit["postcondition"], "predicate_call_u8");
        let out = dir.path().join("result");
        let path = out
            .join(unit["proof_root"].as_str().unwrap())
            .join("Spec.lean");
        let spec = fs::read_to_string(path).unwrap();
        assert!(spec.contains(&format!("\"rust-path-v1::{caller}\"")));
        assert!(spec.contains("\"rust-path-v1::map__ROOT__\""));
        let request: Value =
            serde_json::from_slice(&fs::read(out.join(unit["request"].as_str().unwrap())).unwrap())
                .unwrap();
        assert_eq!(request["scope"]["roots"], json!([caller]));
    }
}

#[test]
fn entry_adapter_is_never_an_extra_lemma() {
    let dir = fixture(
        "main.rt",
        "#![total]\nfn main()->u8 ensures { result ≡ 3 } { 3 }",
    );
    let r = project(dir.path(), ALL, true);
    let all = r["formal"]["selected_units"].as_array().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0]["rattle_function"], "main");
    assert_eq!(all[0]["rust_function"], "__rr_entry");
    assert!(
        r["obligations"]
            .to_string()
            .contains("process exit adapter")
    );
}

#[test]
fn one_uncovered_function_or_mismatched_neighbor_stops_publication() {
    let good = "#[total] pub fn a()->u8 ensures { result ≡ 7 } { 7 }";
    for bad in [
        "fn z()->u8 { 1 }",
        "#[total] fn z()->u8 ensures { result ≡ 4 } { 1 }",
        "#[total] fn z()->u8 ensures { result ≡ 4 } { fn hidden() {} 4 }",
        "struct T; impl T { fn z() -> u8 { 1 } }",
        "trait T { fn z() -> u8 { 1 } }",
    ] {
        let dir = fixture("lib.rt", &format!("{good}\n{bad}"));
        let error = project(dir.path(), ALL, false);
        assert_eq!(error["code"], "ANN001", "{error:?}");
    }
    let dir = fixture("lib.rt", &format!("{good}\npub mod deeper;"));
    fs::write(dir.path().join("input/src/deeper.rt"), "fn forgotten() {}").unwrap();
    assert!(
        project(dir.path(), ALL, false)["message"]
            .as_str()
            .unwrap()
            .contains("deeper::forgotten")
    );
    let empty = fixture("lib.rt", "pub mod empty;");
    fs::write(empty.path().join("input/src/empty.rt"), "").unwrap();
    assert!(emit_native_all(&empty.path().join("input"), "example").is_err());
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn unix_dependencies_block_both_native_proof_modes_before_publication() {
    let dir = fixture(
        "lib.rt",
        "use std::os::linux;
         #[total] pub fn key() -> u8 ensures { result ≡ 2 } { 2 }
         pub fn open() -> isize { linux::socket(0, 1, 0) }",
    );
    for flags in [ALL, &["--crate", "--emit-anneal", "--function", "key"][..]] {
        let error = project(dir.path(), flags, false);
        assert_eq!(error["code"], "ANN001", "{error}");
        assert!(error["message"].as_str().unwrap().contains("Unix runtime"));
    }
}

#[test]
fn no_implicit_partial_selection_or_downgrade() {
    let dir = fixture(
        "lib.rt",
        "#[total] fn echo(v:u8)->u8 ensures { result ≡ v } { v }",
    );
    for extra in [
        &["--function", "echo"][..],
        &["--all-functions"],
        &["--verify-anneal"],
        &["--edition", "2024"],
        &["--workspace-root", "."],
    ] {
        assert_eq!(
            project(dir.path(), &[ALL, extra].concat(), false)["code"],
            "usage"
        );
    }
    for flags in [
        &["--all-functions"][..],
        &["--crate", "--all-functions"],
        &["--emit-anneal", "--all-functions"],
    ] {
        assert_eq!(project(dir.path(), flags, false)["code"], "usage");
    }
}
