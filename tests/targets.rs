use crabsden::crate_target;
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn fixture(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, body) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    dir
}

fn cli(dir: &Path, args: &[&str], success: bool) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(out.status.success(), success, "{out:?}");
    serde_json::from_slice(if success { &out.stdout } else { &out.stderr }).unwrap()
}

fn run(dir: &Path) -> Vec<u8> {
    let result = Command::new(env!("CARGO"))
        .current_dir(dir)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    result.stdout
}

#[test]
fn local_types_traits_and_statics_survive_both_crate_projections() {
    let tmp = fixture(&[(
        "src/main.rs",
        r#"
fn main() {
    static STEP: u16 = 7;
    type Number = u16;
    trait Value { const INITIAL: Self; }
    impl Value for u16 { const INITIAL: Self = STEP; }
    struct Count(Number);
    enum State { Ready(Count), Empty }
    fn begin<T: Value>() -> T { T::INITIAL }
    impl Count { fn twice(&self) -> Number { self.0 + self.0 } }
    let mut state = State::Ready(Count(begin()));
    if let State::Ready(count) = state {
        println!("{}",count.twice());
        state = State::Empty;
    }
    let _ = state;
}
"#,
    )]);
    let dir = tmp.path();
    cli(
        dir,
        &["to-rattle", "src/main.rs", "--crate", "--out", "translated"],
        true,
    );
    cli(
        dir,
        &["to-rust", "translated", "--crate", "--out", "projected"],
        true,
    );
    assert_eq!(run(&dir.join("projected")), b"14\n");
}

#[test]
fn freestanding_library_and_legacy_imports_stay_in_the_complete_crate() {
    let tmp = fixture(&[
        (
            "ready/Cargo.toml",
            "[package]\nname='ready'\nedition='2015'\n[dependencies]\nunits={path='../units'}\n",
        ),
        (
            "ready/src/lib.rs",
            "#![no_std]\nextern crate units as measure;\npub fn length(n: u16) -> u16 { measure::length(n) }",
        ),
        (
            "units/Cargo.toml",
            "[package]\nname='units'\nedition='2024'\n",
        ),
        (
            "units/src/lib.rs",
            "#![no_std]\npub fn length(n: u16) -> u16 { n }",
        ),
    ]);
    let dir = tmp.path();
    let translate =
        || crate_target::to_rattle_workspace(&dir.join("ready"), dir, None, false, true);
    let package = translate().unwrap();
    assert!(
        package
            .file("src/lib.rs")
            .unwrap()
            .contains("extern crate units as measure;")
    );
    assert!(
        package
            .file("deps/units/src/lib.rt")
            .unwrap()
            .contains("#![no_std]")
    );
    assert!(
        package
            .report()
            .obligations
            .iter()
            .any(|message| message.contains("no_std"))
    );
    assert!(
        !package
            .file("BUILD.bazel")
            .unwrap()
            .contains("//library/std")
    );
    for (source, code) in [
        ("#[macro_use] extern crate units;", "unsupported-attribute"),
        ("extern crate not_present;", "rustc"),
        ("#![no_std(other)]", "unsupported-attribute"),
        ("#![no_std]\nfn f() { unsafe {} }", "unsupported-expression"),
    ] {
        fs::write(dir.join("ready/src/lib.rs"), source).unwrap();
        assert_eq!(translate().unwrap_err().code, code, "{source}");
    }
}

#[test]
fn nested_library_round_trip_keeps_every_declaration_and_compiles() {
    let files = [
        (
            "src/lib.rs",
            "mod data;\nmod api { pub mod math; }\npub use api::math::twice;\npub use data::Number;\n",
        ),
        (
            "src/data/mod.rs",
            "pub struct Number(pub u8);\nimpl Number { pub fn get(&self) -> u8 { self.0 } }\n",
        ),
        (
            "src/api/math.rs",
            "use crate::Number as N;\npub fn twice(n: N) -> u16 { u16::from(n.get()) * 2 }\n",
        ),
    ];
    let tmp = fixture(&files);
    let dir = tmp.path();
    fs::write(dir.join("src/unrelated.rs"), "this is not source").unwrap();
    let rt = cli(dir, &["to-rattle", ".", "--crate", "--out", "rt"], true);
    assert_eq!(rt["check"]["status"], "generated");
    let target = &rt["crate_target"];
    assert_eq!(target["files"].as_object().unwrap().len(), 3);
    assert!(
        target["round_trip_compiler"]
            .as_str()
            .unwrap()
            .starts_with("rustc ")
    );
    assert_eq!(rt["functions"].as_array().unwrap().len(), 2);
    assert!(!dir.join("rt/src/unrelated.rs").exists());
    let rust = cli(dir, &["to-rust", "rt", "--crate", "--out", "rust"], true);
    assert_eq!(rust["check"]["status"], "rust_compiled");
    assert_eq!(
        rust["crate_target"]["files"]["src/lib.rt"]["erasures"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    for (path, body) in files {
        let actual = fs::read_to_string(dir.join("rust").join(path)).unwrap();
        assert_eq!(actual.trim(), body.trim());
    }
    fs::write(dir.join("rust/src/main.rs"), "fn main(){ panic!() }").unwrap();
    fs::create_dir(dir.join("rust/tests")).unwrap();
    fs::write(dir.join("rust/tests/runtime.rs"),"#[test] fn exhaustive() { for n in 0..=255 { assert_eq!(migrated::twice(migrated::Number(n)), 2*u16::from(n)); } }").unwrap();
    let test = Command::new(env!("CARGO"))
        .current_dir(dir.join("rust"))
        .args([
            "test",
            "--test",
            "runtime",
            "--offline",
            "--locked",
            "--quiet",
        ])
        .output()
        .unwrap();
    assert!(test.status.success(), "{test:?}");
}

#[test]
fn path_override_in_old_edition_preserves_module_routing_and_binary_output() {
    let tmp = fixture(&[
        (
            "Cargo.toml",
            "[package]\nname=\"runner\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
        ),
        (
            "src/main.rs",
            r#"#[path="parts/ops.rs"] mod data;
fn main() { println!("{}",data::value()); }"#,
        ),
        (
            "src/parts/ops.rs",
            "mod nested; pub fn value()->u8 { nested::VALUE }",
        ),
        ("src/parts/nested.rs", "pub const VALUE:u8 = 7;"),
    ]);
    let dir = tmp.path();
    let rt = cli(dir, &["to-rattle", ".", "--crate", "--out", "rt"], true);
    assert_eq!(rt["crate_target"]["binary"], true);
    let build = fs::read_to_string(dir.join("rt/BUILD.bazel")).unwrap();
    assert!(build.contains("rattle_binary(") && build.contains("root = \"src/main.rs\""));
    let rust = cli(dir, &["to-rust", "rt", "--crate", "--out", "rust"], true);
    assert_eq!(rust["crate_target"]["edition"], "2021");
    assert_eq!(run(&dir.join("rust")), b"7\n");
    assert!(crate_target::to_rattle(dir, "demo", true, None).is_err());
    assert!(crate_target::to_rattle(dir, "demo", false, Some("2024")).is_err());
}

#[test]
fn full_target_checks_hidden_errors_and_does_not_publish_partial_results() {
    let tmp = fixture(&[("src/lib.rs", "mod private; pub fn ok() -> u8 { 1 }")]);
    let dir = tmp.path();
    for bad in [
        "fn broken() -> u8 {false}",
        "fn f(){let _ = include_str!(\"note\");}",
        "unsafe fn bad() {}",
        "use anywhere::thing;",
        "fn missing(",
    ] {
        fs::write(dir.join("src/private.rs"), bad).unwrap();
        let err = cli(
            dir,
            &["to-rattle", ".", "--crate", "--out", "result"],
            false,
        );
        if bad.contains("broken") {
            assert_eq!(err["code"], "rustc");
        }
        assert!(!dir.join("result").exists());
    }
    fs::write(dir.join("src/private.rs"), "pub fn foo(){}").unwrap();
    let err = cli(
        dir,
        &[
            "to-rattle",
            ".",
            "--crate",
            "--function",
            "ok",
            "--out",
            "result",
        ],
        false,
    );
    assert_eq!(err["code"], "usage");
    fs::write(dir.join("src/main.rs"), "fn main(){}").unwrap();
    assert_eq!(
        crate_target::to_rattle(dir, "demo", false, None)
            .unwrap_err()
            .code,
        "crate-target"
    );
    let lib = crate_target::to_rattle(&dir.join("src/lib.rs"), "demo", true, None).unwrap();
    assert!(lib.file("src/lib.rt").unwrap().contains("#![total]"));
    assert!(lib.file("proofs/Lib.antt").is_some());
}

#[test]
fn native_rattle_with_contracts_in_a_child_and_exit_status_main() {
    let tmp = fixture(&[
        (
            "src/main.rt",
            "mod bits;\nfn main() -> u8 { bits::mask(7) }",
        ),
        (
            "src/bits.rt",
            "#[total]\npub fn mask(n: u8) -> u8 ensures { ⊤ } { n & 3 }",
        ),
    ]);
    let dir = tmp.path();
    let report = cli(dir, &["to-rust", ".", "--crate", "--out", "out"], true);
    assert_eq!(
        report["crate_target"]["files"]["src/bits.rt"]["erasures"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let out = Command::new(env!("CARGO"))
        .current_dir(dir.join("out"))
        .args(["run", "--offline", "--locked", "--quiet"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{out:?}");
}

#[test]
fn custom_target_and_build_and_proof_discovery_failures() {
    let tmp = fixture(&[
        (
            "Cargo.toml",
            "[package]\nname=\"demo\"\nversion=\"1.0.0\"\nedition=\"2024\"\n[lib]\npath=\"lib/root.rs\"\n",
        ),
        ("lib/root.rs", "mod other;"),
        ("lib/other.rs", "pub fn check()->bool{true}"),
    ]);
    let dir = tmp.path();
    let pkg = crate_target::to_rattle(dir, "demo", false, None).unwrap();
    assert!(pkg.file("src/other.rs").is_some());
    fs::create_dir(dir.join("lib/anneal")).unwrap();
    fs::write(
        dir.join("lib/anneal/request.json"),
        r#"{"scope":{"roots":["check"]}}"#,
    )
    .unwrap();
    assert_eq!(
        crate_target::to_rattle(dir, "demo", false, None)
            .unwrap_err()
            .code,
        "anneal-selection"
    );
    fs::write(dir.join("build.rs"), "fn main(){panic!()}").unwrap();
    assert_eq!(
        crate_target::to_rattle(dir, "demo", false, None)
            .unwrap_err()
            .code,
        "crate-target"
    );
}

#[test]
fn test_only_modules_are_linked_but_the_tests_are_never_run() {
    let tmp = fixture(&[
        ("src/lib.rs", "#[cfg(test)] mod tests; pub fn foo()->u8{4}"),
        ("src/tests.rs", "#[test] fn hidden(){ let _x:u8 = false; }"),
    ]);
    let dir = tmp.path();
    let args = ["to-rattle", ".", "--crate", "--out", "result"];
    assert_eq!(cli(dir, &args, false)["code"], "rustc-test");
    assert!(!dir.join("result").exists());
    fs::write(
        dir.join("src/tests.rs"),
        "#[test] fn hidden(){assert_eq!(crate::foo(), 99);}",
    )
    .unwrap();
    let result = cli(dir, &args, true);
    assert_eq!(
        result["crate_target"]["files"].as_object().unwrap().len(),
        2
    );
    let other = fixture(&[
        ("src/lib.rs", "#[cfg(not(test))] mod normal;"),
        ("src/normal.rs", "pub fn foo(){}"),
    ]);
    let result = cli(other.path(), &args, true);
    assert_eq!(
        result["crate_target"]["files"]["src/lib.rs"]["output"],
        "src/lib.rs"
    );
}

#[test]
fn source_archive_is_private_by_default_and_opt_in_for_whole_targets() {
    let tmp = fixture(&[
        ("src/lib.rt", "mod bits; pub use bits::mask;"),
        (
            "src/bits.rt",
            "pub fn mask(n: u8) -> u8 ensures { ⊤ } { n & 3 }",
        ),
        ("proofs/Rules/Limit.antt", "-- local proof\n"),
        ("lemmas/Library.antt", "-- shared proof\n"),
        ("specs/Lib.antt", "-- specification\n"),
        ("BUILD.bazel", "never copy or execute this\n"),
    ]);
    let dir = tmp.path();
    let plain = crate_target::to_rust(dir, "demo", None).unwrap();
    assert!(plain.file("formal/rattle/src/lib.rt").is_none());
    let report = cli(
        dir,
        &[
            "to-rust",
            ".",
            "--crate",
            "--preserve-rattle",
            "--out",
            "kept",
        ],
        true,
    );
    assert_eq!(report["formal"]["status"], "retained_only");
    for path in [
        "src/lib.rt",
        "src/bits.rt",
        "proofs/Rules/Limit.antt",
        "lemmas/Library.antt",
        "specs/Lib.antt",
    ] {
        assert_eq!(
            fs::read(dir.join(path)).unwrap(),
            fs::read(dir.join("kept/formal/rattle").join(path)).unwrap()
        );
    }
    assert!(!dir.join("kept/formal/rattle/BUILD.bazel").exists());
    let restored = cli(
        dir,
        &[
            "to-rattle",
            "kept",
            "--crate",
            "--restore-rattle",
            "--out",
            "back",
        ],
        true,
    );
    assert_eq!(restored["goal"], "restored");
    assert_eq!(restored["check"]["status"], "generated");
    for path in [
        "src/lib.rt",
        "src/bits.rt",
        "proofs/Rules/Limit.antt",
        "lemmas/Library.antt",
        "specs/Lib.antt",
    ] {
        assert_eq!(
            fs::read(dir.join(path)).unwrap(),
            fs::read(dir.join("back").join(path)).unwrap()
        );
    }
    assert!(
        !fs::read_to_string(dir.join("back/BUILD.bazel"))
            .unwrap()
            .contains("never copy")
    );
    let archived = dir.join("kept");
    assert!(crate_target::restore_rattle(&archived, Some("renamed"), false).is_err());
    for path in [
        "src/bits.rs",
        "Cargo.lock",
        "formal/rattle/src/lib.rt",
        "formal/rattle/specs/Lib.antt",
        "formal/rattle/proofs/Rules/Limit.antt",
    ] {
        let file = archived.join(path);
        let text = fs::read_to_string(&file).unwrap();
        fs::write(&file, format!("{text}\n")).unwrap();
        assert!(
            crate_target::restore_rattle(&archived, None, false).is_err(),
            "{path}"
        );
        fs::write(file, text).unwrap();
    }
    fs::write(
        archived.join("formal/rattle/lemmas/Added.antt"),
        "-- new proof",
    )
    .unwrap();
    assert!(crate_target::restore_rattle(&archived, None, false).is_err());
}

#[test]
fn restore_rejects_receipt_paths_outside_the_archive() {
    let temp = fixture(&[("src/main.rt", "fn main() {}")]);
    let output = temp.path().join("rust");
    crate_target::preserve_rattle(temp.path(), "demo", None)
        .unwrap()
        .publish(&output)
        .unwrap();
    let proof = crate_target::restore_rattle(&output, None, true).unwrap();
    assert!(
        proof
            .file("BUILD.bazel")
            .unwrap()
            .contains("rattle_binary(")
    );
    let path = output.join("migration.json");
    let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    value["crate_target"]["files"]["../bad.rs"] =
        value["crate_target"]["files"]["src/main.rt"].clone();
    fs::write(path, serde_json::to_string(&value).unwrap()).unwrap();
    assert!(crate_target::restore_rattle(&output, None, true).is_err());
}

#[test]
fn conventional_binary_filename_can_be_an_ordinary_library_module() {
    let tmp = fixture(&[
        (
            "Cargo.toml",
            "[package]\nname=\"demo\"\nversion=\"1.0.0\"\nedition=\"2024\"\nautobins=false\n",
        ),
        ("src/lib.rs", "mod main; pub fn run() -> u8 {main::value()}"),
        ("src/main.rs", "pub fn value()->u8{4}"),
    ]);
    let pkg = crate_target::to_rattle(tmp.path(), "demo", false, None).unwrap();
    assert!(pkg.file("src/main.rs").is_some());
    assert!(!pkg.report().crate_target.as_ref().unwrap().binary);
}

#[test]
fn dependency_options_are_explicit_and_never_ignored() {
    let tmp = fixture(&[
        (
            "main/src/main.rt",
            "fn main() -> u8 { metric::first() + units::second() }",
        ),
        ("one/src/lib.rt", "pub fn first()->u8 ensures { ⊤ } { 3 }"),
        ("two/src/lib.rt", "mod data; pub use data::second;"),
        ("two/src/data.rt", "pub fn second()->u8{4}"),
    ]);
    let dir = tmp.path();
    for opts in [
        vec!["--dependency", "metric=one"],
        vec!["--crate", "--dependency", "one"],
        vec![
            "--crate",
            "--dependency",
            "metric=one",
            "--dependency",
            "metric=two",
        ],
        vec!["--crate", "--dependency", "metric=one", "--preserve-rattle"],
    ] {
        let mut args = vec!["to-rust", "main", "--out", "result"];
        args.extend(opts);
        assert_eq!(cli(dir, &args, false)["code"], "usage");
        assert!(!dir.join("result").exists());
    }
    let receipt = cli(
        dir,
        &[
            "to-rust",
            "main",
            "--out",
            "result",
            "--crate",
            "--dependency",
            "metric=one",
            "--dependency",
            "units=two",
        ],
        true,
    );
    assert_eq!(
        receipt["crate_target"]["dependencies"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        receipt["crate_target"]["dependencies"]["metric"]["files"]["src/lib.rt"]["erasures"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let out = Command::new(env!("CARGO"))
        .current_dir(dir.join("result"))
        .args(["run", "--offline", "--locked", "--quiet"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(7), "{out:?}");
}
