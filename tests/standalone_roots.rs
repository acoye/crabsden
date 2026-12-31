//! Selected source resolution for standalone programs and external unit tests.
use crabsden::{batch, project};
use std::{fs, path::Path};

fn write(base: &Path, file: &str, body: &str) {
    let path = base.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "Cargo.toml",
        "[package]\nname='sample'\nedition='2024'\nautobins=false\nbuild='tools/setup.rs'\n",
    );
    write(tmp.path(), "src/lib.rs", "const OFFSET:u8 = 99;");
    tmp
}

#[test]
fn standalone_program_owns_only_declared_files_and_records_each_binding() {
    let tmp = fixture();
    let dir = tmp.path();
    let root = dir.join("tools/count.rs");
    let leaf = dir.join("tools/data/value.rs");
    let program = r#"mod data; const OFFSET:u8 = 17; fn main() { panic!("compile only"); }"#;
    write(dir, "tools/count.rs", program);
    write(dir, "tools/data.rs", "pub mod value;");
    write(
        dir,
        "tools/data/value.rs",
        "pub fn count() -> u8 { crate::OFFSET }",
    );
    let selection = project::convert(
        &root,
        "sample",
        Some("crate::data::value::count"),
        false,
        None,
    )
    .unwrap();
    let report = selection.report().resolution.as_ref().unwrap();
    assert_eq!(report.selected, "crate::data::value::count");
    assert_eq!(report.sources.len(), 4);
    for path in [
        "Cargo.toml",
        "tools/count.rs",
        "tools/data.rs",
        "tools/data/value.rs",
    ] {
        assert!(report.sources.contains_key(Path::new(path)));
    }
    let body = selection.file("src/lib.rt").unwrap();
    assert!(body.contains("17") && !body.contains("99"));
    let batch = batch::require_all(&leaf, &dir.join("result"), false).unwrap();
    assert_eq!(batch.converted, 1);
    assert_eq!(batch.inventory.files[0].resolutions["count"], *report);
    fs::write(&root, program.replace("17", "23")).unwrap();
    let updated = project::inspect(&leaf).unwrap();
    assert_ne!(updated.files[0].resolutions["count"], *report);
    fs::write(&root, "mod data; const OFFSET:u8 = 17;").unwrap();
    assert_eq!(project::inspect(&leaf).unwrap().eligible, 0);
}

#[test]
fn selected_program_root_compiles_without_running_or_bypassing_proof_discovery() {
    let tmp = fixture();
    let dir = tmp.path();
    write(
        dir,
        "tools/run.rs",
        r#"mod sizes; fn main() { assert_eq!(sizes::width(), 99); }"#,
    );
    write(dir, "tools/sizes.rs", "pub fn width() -> u8 { 1 }");
    let root = dir.join("tools/run.rs");
    let batch = batch::require_all(&root, &dir.join("result"), false).unwrap();
    assert_eq!(batch.converted, 1);
    let evidence = &batch.inventory.files[0].resolutions["main"];
    assert_eq!(evidence.selected, "crate::main");
    assert!(evidence.sources.contains_key(Path::new("tools/sizes.rs")));
    write(dir, "tools/anneal/request.json", "{}");
    let error = project::convert(&root, "sample", Some("main"), false, None).unwrap_err();
    assert_eq!(error.code, "anneal-discovery");
}

#[test]
fn standalone_program_cannot_borrow_cargo_dependencies() {
    let tmp = fixture();
    let dir = tmp.path();
    write(
        dir,
        "Cargo.toml",
        "[package]\nname='sample'\nedition='2024'\n[dependencies]\nthiserror='2'",
    );
    write(
        dir,
        "tools/read.rs",
        r#"fn main() {}
        #[derive(Debug, thiserror::Error)]
        enum Fault { #[error("bad number")] Bad }
        fn read() -> Fault { Fault::Bad }"#,
    );
    let err = project::convert(
        &dir.join("tools/read.rs"),
        "sample",
        Some("crate::read"),
        false,
        None,
    )
    .unwrap_err();
    assert_eq!(err.code, "unsupported-derive");
}

#[test]
fn neither_orphans_nor_disabled_targets_become_scripts() {
    let tmp = fixture();
    let dir = tmp.path();
    for (file, prefix) in [
        ("tools/orphan.rs", "// fn main() {}\n"),
        ("tools/nested.rs", "mod inner { fn main() {} }"),
        ("tools/disabled.rs", "#[cfg(unix)] fn main() {}"),
        ("tools/conflict.rs", "fn main() {} fn main() {}"),
        ("tools/bad.rs", "fn main(_:u8) {}"),
        ("tools/harness.rs", "#[test] fn main() {}"),
        ("tools/setup.rs", "fn main() {}"),
        ("build.rs", "fn main() {}"),
        ("src/bin/off.rs", "fn main() {}"),
    ] {
        write(dir, file, &format!("{prefix}\n#[test] fn chosen() {{}}"));
        let err =
            project::convert(&dir.join(file), "sample", Some("chosen"), false, None).unwrap_err();
        assert_eq!(err.code, "module-unlinked", "{file}");
    }
}

#[test]
fn multiple_programs_require_qualification_and_unsafe_dependencies_stay_fatal() {
    let tmp = fixture();
    let dir = tmp.path();
    for (file, n) in [("tools/red.rs", 5), ("tools/blue.rs", 9)] {
        write(
            dir,
            file,
            &format!("mod tint; const N:u8 = {n}; fn main() {{}}"),
        );
    }
    write(dir, "tools/tint.rs", "pub fn level() -> u8 { crate::N }");
    let red = dir.join("tools/red.rs");
    let err = project::convert(
        &dir.join("tools/tint.rs"),
        "sample",
        Some("level"),
        false,
        None,
    )
    .unwrap_err();
    assert_eq!(err.code, "module-ambiguous");
    let qualified = || project::convert(&red, "sample", Some("crate::tint::level"), false, None);
    assert!(
        qualified()
            .unwrap()
            .file("src/lib.rt")
            .unwrap()
            .contains('5')
    );
    write(
        dir,
        "tools/tint.rs",
        "pub unsafe fn level() -> u8 { crate::N }",
    );
    assert_eq!(qualified().unwrap_err().code, "function-signature");
}

#[test]
fn linked_tests_keep_their_gate_on_helpers_and_require_a_harness() {
    let tmp = fixture();
    let dir = tmp.path();
    write(dir, "src/lib.rs", "mod unit;");
    write(
        dir,
        "src/unit.rs",
        "const LIMIT:u8 = 8; #[cfg(test)] mod checks;",
    );
    write(
        dir,
        "src/unit/checks.rs",
        "fn sample() -> u8 { super::LIMIT } #[test] fn check() { assert_eq!(sample(), 8); }",
    );
    let file = dir.join("src/unit/checks.rs");
    let test = project::convert(&file, "sample", Some("check"), false, None).unwrap();
    assert_eq!(
        test.file("src/lib.rt")
            .unwrap()
            .matches("#[cfg(test)]")
            .count(),
        2
    );
    assert_eq!(
        test.report().test_harness.as_ref().unwrap().function,
        "check"
    );
    let evidence = test.report().resolution.as_ref().unwrap();
    assert_eq!(evidence.selected, "crate::unit::checks::check");
    assert_eq!(evidence.sources.len(), 3);
    let qualified =
        project::convert(dir, "sample", Some("unit::checks::check"), false, None).unwrap();
    assert_eq!(qualified.report().resolution.as_ref(), Some(evidence));
    assert!(project::convert(dir, "sample", Some("unit::checks::sample"), false, None).is_err());
    assert!(project::convert(&file, "sample", Some("sample"), false, None).is_err());
    write(
        dir,
        "src/unit/checks.rs",
        "#[test] fn check() { let _:u8 = false; }",
    );
    assert_eq!(
        project::convert(&file, "sample", Some("check"), false, None)
            .unwrap_err()
            .code,
        "rustc-test"
    );
}

#[test]
fn external_test_modules_refuse_mixed_conditions_and_multiple_owners() {
    let tmp = fixture();
    let dir = tmp.path();
    write(dir, "src/checks.rs", "#[test] fn chosen() {}");
    let file = dir.join("src/checks.rs");
    for attrs in [
        "#[cfg_attr(test, allow(dead_code))]",
        "#[cfg(not(test))]",
        "#[cfg(any(test))]",
        "#[cfg(test)] #[cfg(test)]",
        "#[cfg(test)] #[cfg(unix)]",
        "#[cfg(test)] #[cfg_attr(test, path=\"other.rs\")]",
    ] {
        write(dir, "src/lib.rs", &format!("{attrs} mod checks;"));
        assert_eq!(project::inspect(&file).unwrap().eligible, 0, "{attrs}");
        assert!(project::convert(dir, "sample", Some("checks::chosen"), false, None).is_err());
    }
    write(
        dir,
        "src/lib.rs",
        "#[cfg(test)] mod checks; #[path=\"checks.rs\"] mod extra;",
    );
    let err = project::convert(&file, "sample", Some("chosen"), false, None).unwrap_err();
    assert_eq!(err.code, "module-ambiguous");
    write(
        dir,
        "src/lib.rs",
        "const READY: bool = true; #[cfg(test)] mod checks;",
    );
    write(
        dir,
        "src/checks.rs",
        "use super::*; #[test] fn chosen() { assert!(READY); }",
    );
    assert_eq!(project::inspect(&file).unwrap().eligible, 1);
    let package = project::convert(dir, "sample", Some("checks::chosen"), false, None).unwrap();
    assert!(package.file("src/lib.rt").unwrap().contains("const READY"));
    for source in [
        "use other::*; #[test] fn chosen() {}",
        "use super::absent::*; #[test] fn chosen() {}",
        "use other::test; #[test] fn chosen() {}",
        "#[test] fn chosen() { unsafe {} }",
        "#[cfg(not(test))] #[test] fn chosen() {}",
    ] {
        write(dir, "src/checks.rs", source);
        assert_eq!(project::inspect(&file).unwrap().eligible, 0, "{source}");
        assert!(project::convert(dir, "sample", Some("checks::chosen"), false, None).is_err());
    }
}
