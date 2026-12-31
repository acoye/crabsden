//! Exercise only locally authored tests and a synthetic Cargo binary.
//! The adapter belongs in the original test target, so the same Cargo build
//! supplies the manifest and executable paths to both test bodies.
use crabsden::{checks, package::Package, project, to_rust};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const MANIFEST: &str = "[package]\nname='tiny-meter'\nversion='0.1.0'\nedition='2024'\n";
const SCENARIO: &str = r#"
use std::process::Command;
fn observed() -> bool {
    Command::new(env!("CARGO_BIN_EXE_tiny-meter"))
        .arg(env!("CARGO_MANIFEST_DIR"))
        .status().unwrap().success()
}
#[test]
fn accepts_working_tree() {
    let check = || observed();
    let passed = check();
    assert!(passed && observed(), "child disagreed with the target");
}
"#;

fn fixture(dir: &Path, source: &str) -> PathBuf {
    fs::create_dir_all(dir.join("tests")).unwrap();
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("Cargo.toml"), MANIFEST).unwrap();
    fs::write(
        dir.join("src/main.rs"),
        r#"
fn main() {
    if std::env::args().nth(1).as_deref() != Some(env!("CARGO_MANIFEST_DIR"))
        || std::env::var_os("FORCE_METER_FAILURE").is_some()
    {
        std::process::exit(2);
    }
}
"#,
    )
    .unwrap();
    let test = dir.join("tests/scenario.rs");
    fs::write(&test, source).unwrap();
    test
}

fn run(dir: &Path, fail: bool) -> Output {
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .current_dir(dir)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .env_remove("FORCE_METER_FAILURE")
        .args(["test", "--offline", "--quiet", "--test", "scenario"]);
    if fail {
        cargo.env("FORCE_METER_FAILURE", "true");
    }
    cargo.output().unwrap()
}

fn restore(dir: &Path, test: &Path, package: &Package) {
    let rust = to_rust(package.file("src/lib.rt").unwrap(), "portable").unwrap();
    checks::compile(rust)
        .unwrap()
        .publish(&dir.join("translated"))
        .unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        format!("{MANIFEST}\n[dev-dependencies]\nportable={{path='translated'}}\n"),
    )
    .unwrap();
    fs::write(test, package.file("adapters/cargo_test.rs").unwrap()).unwrap();
}

#[test]
fn restores_test_registration_in_original_target_and_preserves_assertion_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let test = fixture(root, SCENARIO);
    let pk =
        project::convert(&test, "portable", Some("accepts_working_tree"), false, None).unwrap();
    let report = pk.report();
    assert!(report.test_harness.is_none());
    let resolution = report.resolution.as_ref().unwrap();
    let cargo = resolution.cargo_context.as_ref().unwrap();
    assert_eq!(cargo.test_scenario.as_deref(), Some("accepts_working_tree"));
    assert_eq!(cargo.fields["binary"], "CARGO_BIN_EXE_tiny-meter");
    assert_eq!(cargo.fields["manifest_dir"], "CARGO_MANIFEST_DIR");
    assert!(resolution.sources.contains_key(Path::new("Cargo.toml")));
    assert!(resolution.process_host.is_some());
    assert!(
        report
            .obligations
            .iter()
            .any(|o| o.contains("callable scenario"))
    );
    let rt = pk
        .file("src/lib.rt")
        .unwrap()
        .split_whitespace()
        .collect::<String>();
    assert!(!rt.contains("#[test]"));
    assert!(!rt.contains("env!"));
    assert!(rt.contains("assert!"));
    let adapter = pk.file("adapters/cargo_test.rs").unwrap();
    assert!(adapter.contains("#[test]"));
    assert!(adapter.contains("::std::process::Command"));
    assert!(!adapter.contains(root.to_str().unwrap()));
    assert_eq!(
        project::convert(&test, "portable", Some("accepts_working_tree"), true, None)
            .unwrap_err()
            .code,
        "cargo-contract"
    );
    for original in [true, false] {
        if !original {
            restore(root, &test, &pk);
        }
        let pass = run(root, false);
        assert!(
            pass.status.success(),
            "{}",
            String::from_utf8_lossy(&pass.stderr)
        );
        assert!(String::from_utf8_lossy(&pass.stdout).contains("1 passed"));
        let fail = run(root, true);
        assert!(!fail.status.success());
        assert!(String::from_utf8_lossy(&fail.stdout).contains("child disagreed with the target"));
    }
}

#[test]
fn direct_build_input_and_unaffected_test_take_distinct_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let file = fixture(
        root,
        r#"
#[test] fn direct() -> () { assert!(!env!("CARGO_MANIFEST_DIR").is_empty()); }
#[test] fn ordinary() { assert!(true); }
"#,
    );
    let ordinary = project::convert(&file, "portable", Some("ordinary"), false, None).unwrap();
    assert!(ordinary.file("adapters/cargo_test.rs").is_none());
    assert_eq!(
        ordinary.report().test_harness.as_ref().unwrap().function,
        "ordinary"
    );
    let direct = project::convert(&file, "portable", Some("crate::direct"), false, None).unwrap();
    assert!(direct.report().test_harness.is_none());
    assert!(
        !direct
            .file("adapters/cargo_test.rs")
            .unwrap()
            .contains("Command")
    );
    restore(root, &file, &direct);
    let pass = run(root, false);
    assert!(
        pass.status.success(),
        "{}",
        String::from_utf8_lossy(&pass.stderr)
    );
    assert!(String::from_utf8_lossy(&pass.stdout).contains("1 passed"));
}

#[test]
fn local_adapters_must_not_escape_or_be_rebound() {
    let dir = tempfile::tempdir().unwrap();
    for escaped in [
        "let other = check; let _ = other();",
        "let _other = || check();",
        "let _ = Some(check);",
        "let check = || observed(); let _ = check();",
        "let _ = &check;",
        "let _ = vec![check];",
    ] {
        let body = SCENARIO.replace(
            "let passed = check();",
            &format!("let passed = check(); {escaped}"),
        );
        let file = fixture(dir.path(), &body);
        let error = project::convert(&file, "portable", Some("accepts_working_tree"), false, None)
            .unwrap_err();
        assert_eq!(error.code, "cargo-context", "{escaped}");
    }
}

#[test]
fn rejects_test_options_invalid_signatures_and_ill_typed_bodies() {
    let tmp = tempfile::tempdir().unwrap();
    for head in [
        "#[ignore] #[test] fn direct()",
        "#[should_panic] #[test] fn direct()",
        "#[test] #[test] fn direct()",
        "#[test(extra)] fn direct()",
        "#[cfg(test)] #[test] fn direct()",
        "#[test] fn direct(n: i32)",
        "#[test] fn direct<T>()",
        "#[test] async fn direct()",
        "#[test] fn direct() -> u32",
    ] {
        let file = fixture(
            tmp.path(),
            &format!(r#"{head} {{ let _ = env!("CARGO_MANIFEST_DIR"); }}"#),
        );
        assert!(
            project::convert(&file, "portable", Some("direct"), false, None).is_err(),
            "{head}"
        );
    }
    let file = fixture(
        tmp.path(),
        r#"#[test] fn direct() { let _: u32 = env!("CARGO_MANIFEST_DIR"); }"#,
    );
    let error = project::convert(&file, "portable", Some("direct"), false, None).unwrap_err();
    assert_eq!(error.code, "rustc");
}
