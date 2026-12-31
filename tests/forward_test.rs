//! A test selection is a library plus a linked test harness. No harness runs.
use crabsden::{batch, project, to_rattle};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

fn write(root: &Path, file: &str, data: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn manifest(root: &Path) {
    write(
        root,
        "Cargo.toml",
        "[package]\nname='pixel'\nversion='0.1.0'\nedition='2024'\n",
    );
}

#[test]
fn direct_conversion_links_a_private_test_without_running_it() {
    let text = "#[test] fn test() { panic!(\"this harness must never execute\"); }";
    let pkg = to_rattle(text, "palette", Some("test"), false, None).unwrap();
    let rt = pkg.file("src/lib.rt").unwrap();
    assert!(rt.contains(text));
    assert!(!rt.contains("pub fn test"));
    assert!(pkg.file("BUILD.bazel").unwrap().contains("//library/std"));
    let harness = pkg.report().test_harness.as_ref().unwrap();
    assert_eq!(harness.function, "test");
    assert!(harness.compiler.starts_with("rustc "));
    assert_eq!(harness.theorem_sha256, None);
    let projected = crabsden::reverse::project(rt).unwrap();
    assert_eq!(
        harness.rust_sha256,
        format!("{:x}", Sha256::digest(projected.rust))
    );
    assert!(to_rattle(text, "palette", None, false, None).is_err());
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        to_rattle(text, "palette", Some("test"), false, Some(dir.path()))
            .unwrap_err()
            .code,
        "test-contract"
    );
}

#[test]
fn raw_reverse_command_checks_tests_even_without_selection_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (n, source) in [
        "#[test] fn hidden() { let _: u16 = false; }",
        "fn main() {} #[cfg(test)] fn helper() { let _: bool = 1; }",
        "#[cfg(test)] mod checks { #[test] #[ignore] fn item() { unknown(); } }",
    ]
    .into_iter()
    .enumerate()
    {
        write(dir, "lib.rt", source);
        let out = Command::new(env!("CARGO_BIN_EXE_crabsden"))
            .current_dir(dir)
            .args(["to-rust", "lib.rt", "--out", "result"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "case {n} unexpectedly passed");
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["code"], "rustc-test", "{err}");
        assert!(!dir.join("result").exists());
    }
}

#[test]
fn selected_test_links_in_both_directions_and_keeps_source_evidence() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    let output = temp.path().join("pairs");
    manifest(&input);
    write(&input, "src/lib.rs", "mod view; pub const LIMIT: u8 = 48;");
    write(
        &input,
        "src/view.rs",
        r#"
#[cfg(test)]
const FIRST: u8 = 47;

#[cfg(test)]
#[test]
#[ignore]
fn adjacent() { assert_eq!(FIRST + 1, crate::LIMIT); }
"#,
    );
    let stats = batch::require_all(&input, &output, true).unwrap();
    assert_eq!(stats.converted, 1);
    assert_eq!(stats.failed, 0);
    assert!(stats.all_functions_converted);
    let pair = output.join(stats.attempts[0].output.as_deref().unwrap());
    let read = |file: &str| fs::read_to_string(pair.join(file)).unwrap();
    let rt = read("rattle/src/lib.rt");
    let rust = read("rust/src/lib.rs");
    assert!(rt.contains("#[total]"));
    assert!(!rt.contains("pub fn adjacent"));
    assert!(rust.contains("#[ignore]"));
    assert!(rust.contains("#[test]"));
    assert_eq!(rust.matches("#[cfg(test)]").count(), 2);
    let from: Value = serde_json::from_str(&read("rattle/migration.json")).unwrap();
    let to: Value = serde_json::from_str(&read("rust/migration.json")).unwrap();
    assert_eq!(from["goal"], "total");
    assert_eq!(from["check"]["status"], "generated");
    assert_eq!(to["check"]["status"], "rust_compiled");
    assert_eq!(from["test_harness"], to["test_harness"]);
    assert_eq!(from["test_harness"]["function"], "adjacent");
    assert_eq!(
        from["test_harness"]["rust_sha256"],
        to["artifacts"]["src/lib.rs"]
    );
    assert_eq!(from["resolution"]["selected"], "crate::view::adjacent");
    assert_eq!(from["resolution"]["sources"].as_object().unwrap().len(), 2);
}

#[test]
fn selected_test_does_not_discard_discovered_proof_requests() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    write(dir, "lib.rs", "#[test] fn check_flag() {}");
    write(
        dir,
        "anneal/request.json",
        r#"{"scope":{"roots":["check_flag"]}}"#,
    );
    let error = project::convert(
        &dir.join("lib.rs"),
        "sample",
        Some("check_flag"),
        false,
        None,
    )
    .unwrap_err();
    assert_eq!(error.code, "test-contract");
}

#[test]
fn hidden_type_errors_never_publish_or_count_as_compiled() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path();
    let source = "#[test] #[ignore] fn broken() { let _: u16 = false; }";
    write(path, "case.rs", source);
    let result = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .current_dir(path)
        .args([
            "to-rattle",
            "case.rs",
            "--function",
            "broken",
            "--name",
            "sample",
            "--out",
            "published",
        ])
        .output()
        .unwrap();
    assert!(!result.status.success());
    let error: Value = serde_json::from_slice(&result.stderr).unwrap();
    assert_eq!(error["code"], "rustc-test");
    assert!(!path.join("published").exists());
    let input = path.join("case.rs");
    let stats = batch::migrate(&input, &path.join("pairs"), false).unwrap();
    assert_eq!((stats.converted, stats.failed), (0, 1));
    assert_eq!(stats.attempts[0].error.as_ref().unwrap().code, "rustc-test");
    assert!(stats.attempts[0].output.is_none());
    assert!(!stats.all_functions_converted);
    assert_eq!(
        batch::require_all(&input, &path.join("strict"), false)
            .unwrap_err()
            .code,
        "rustc-test"
    );
    assert!(!path.join("strict").exists());
}

#[test]
fn rejects_hidden_configuration_shadowing_and_unsupported_test_forms() {
    for source in [
        "#[cfg(not(test))] #[test] fn chosen() {}",
        "#[cfg(unix)] #[test] fn chosen() {}",
        "#[cfg_attr(test, ignore)] #[test] fn chosen() {}",
        "#[test] #[test] fn chosen() {}",
        "#[test] #[ignore] #[ignore] fn chosen() {}",
        "#[test] #[should_panic(expected = \"error\")] fn chosen() {}",
        "#[test] fn chosen(input:u8) {}",
        "#[test] fn chosen<T>() {}",
        "#[test] fn chosen() -> u8 { 0 }",
        "#[test] async fn chosen() {}",
        "#[test] fn chosen() { unsafe {} }",
        "#[test] fn chosen() { env!(\"BAD\"); }",
        "#[test] fn chosen() { helper(); } #[test] fn helper() {}",
        "#[test] fn chosen() { helper(); } #[cfg(not(test))] fn helper() {}",
        "use elsewhere::test; #[test] fn chosen() {}",
    ] {
        assert!(
            to_rattle(source, "sample", Some("chosen"), false, None).is_err(),
            "{source}"
        );
    }
    let panic = "#[test] #[should_panic] fn chosen() { panic!() }";
    let pkg = to_rattle(panic, "sample", Some("chosen"), false, None).unwrap();
    assert!(pkg.file("src/lib.rt").unwrap().contains("#[should_panic]"));
    assert_eq!(
        to_rattle(panic, "sample", Some("chosen"), true, None)
            .unwrap_err()
            .code,
        "test-totality"
    );
}

#[test]
fn even_self_contained_tests_need_unambiguous_membership_and_original_visibility() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    manifest(dir);
    let direct = dir.join("src/view.rs");
    write(dir, "src/view.rs", "#[test] fn chosen() {}");
    for root in ["", "#[cfg(unix)] mod view;", "#[cfg(not(test))] mod view;"] {
        write(dir, "src/lib.rs", root);
        assert!(
            project::convert(&direct, "sample", Some("chosen"), false, None).is_err(),
            "{root}"
        );
        let inventory = project::inspect(&direct).unwrap();
        assert_eq!(inventory.eligible, 0);
        let diagnostics = &inventory.files[0].functions[0].diagnostics;
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, "module-unlinked");
    }
    write(dir, "src/lib.rs", "mod view;");
    for source in [
        "#[test] pub(super) fn chosen() {}",
        "use other::test; #[test] fn chosen() {}",
        "#[cfg_attr(test, test)] fn chosen() {}",
    ] {
        write(dir, "src/view.rs", source);
        assert!(project::convert(&direct, "sample", Some("chosen"), false, None).is_err());
        assert!(project::convert(dir, "sample", Some("crate::view::chosen"), false, None).is_err());
    }
}
