//! Integration targets link the ordinary library of the same Cargo package.
use crabsden::{batch, project};
use std::{fs, path::Path};

const MANIFEST: &str = "[package]\nname='number-kit'\nversion='0.1.0'\nedition='2024'\n";

fn write(dir: &Path, path: &str, body: &str) {
    let path = dir.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[test]
fn nested_test_follows_public_aliases_and_keeps_distinct_crate_roots() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    write(dir, "Cargo.toml", MANIFEST);
    write(
        dir,
        "build.rs",
        "compile_error!(\"must not invoke Cargo on the input\");",
    );
    write(
        dir,
        "src/lib.rs",
        r#"
        #![forbid(unsafe_code)]
        mod math;
        pub use math::increase as adjust;
        fn offset() -> u8 { 4 }
    "#,
    );
    write(
        dir,
        "src/math.rs",
        "pub fn increase(x: u8) -> u8 { x + crate::offset() }",
    );
    write(
        dir,
        "tests/check.rs",
        "mod detail; fn offset() -> u8 { 99 } const EXPECTED: u8 = 5;",
    );
    write(
        dir,
        "tests/detail/mod.rs",
        r#"
        use number_kit::{self as lib, adjust as run};
        #[test]
        fn check() {
            assert_eq!(run(1), crate::EXPECTED);
            assert_eq!(lib::adjust(2), 6);
            assert_eq!(::number_kit::adjust(3), 7);
        }
    "#,
    );
    let entry = dir.join("tests/check.rs");
    let file = dir.join("tests/detail/mod.rs");
    let pkg = project::convert(&file, "example", Some("check"), false, None).unwrap();
    let selected =
        project::convert(&entry, "example", Some("crate::detail::check"), false, None).unwrap();
    let evidence = pkg.report().resolution.as_ref().unwrap();
    assert_eq!(Some(evidence), selected.report().resolution.as_ref());
    assert_eq!(
        evidence.modules,
        [
            "crate",
            "::number_kit",
            "::number_kit::math",
            "crate::detail"
        ]
    );
    assert_eq!(evidence.sources.len(), 4);
    assert_eq!(evidence.selected, "crate::detail::check");
    assert_eq!(
        pkg.report().test_harness.as_ref().unwrap().function,
        "check"
    );
    let rt = pkg.file("src/lib.rt").unwrap();
    assert!(
        rt.replace(' ', "").contains("crate::increase")
            && rt.contains("crate::offset")
            && !rt.contains("99"),
        "{rt}"
    );
    assert!(rt.contains("forbid(unsafe_code)"), "{rt}");
    let out = tempfile::tempdir().unwrap();
    let result = batch::require_all(&file, &out.path().join("pairs"), false).unwrap();
    assert_eq!(result.converted, 1);
    assert_eq!(result.inventory.files[0].resolutions["check"], *evidence);
    write(
        dir,
        "tests/detail/anneal/request.json",
        r#"{"scope":{"roots":["check"]}}"#,
    );
    for (path, selector) in [(&file, "check"), (&entry, "crate::detail::check")] {
        assert_eq!(
            project::convert(path, "example", Some(selector), false, None)
                .unwrap_err()
                .code,
            "test-contract"
        );
    }
}

#[test]
fn explicit_test_and_library_names_work_for_non_test_helpers() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    write(
        dir,
        "Cargo.toml",
        &format!(
            "{MANIFEST}autotests=false\n[lib]\nname='units'\npath='base.rs'\n[[test]]\nname='suite'\npath='cases/check.rs'"
        ),
    );
    write(
        dir,
        "base.rs",
        "pub struct Count(pub u8); impl Count { pub fn value(self) -> u8 { self.0 } }",
    );
    write(
        dir,
        "cases/check.rs",
        "use units::Count as N; fn helper(n: N) -> u8 { n.value() }",
    );
    let pkg = project::convert(
        &dir.join("cases/check.rs"),
        "example",
        Some("helper"),
        false,
        None,
    )
    .unwrap();
    assert!(pkg.report().test_harness.is_none());
    let rt = pkg.file("src/lib.rt").unwrap();
    assert!(
        rt.contains("fn value") && rt.contains("struct Count"),
        "{rt}"
    );
    assert_eq!(
        pkg.report().resolution.as_ref().unwrap().modules,
        ["crate", "::units"]
    );
}

#[test]
fn library_is_not_a_test_submodule_and_private_boundaries_survive_flattening() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    write(dir, "Cargo.toml", MANIFEST);
    let entry = dir.join("tests/check.rs");
    for (lib, expr, code) in [
        ("fn f() {}", "number_kit::f()", "module-visibility"),
        (
            "pub(crate) fn f() {}",
            "number_kit::f()",
            "module-visibility",
        ),
        (
            "mod m { pub fn f() {} }",
            "number_kit::m::f()",
            "module-visibility",
        ),
        (
            "mod m { pub fn f() {} } pub use m as api;",
            "number_kit::api::f()",
            "module-visibility",
        ),
        (
            "pub(crate) fn f() {} pub use f as api;",
            "number_kit::api()",
            "module-visibility",
        ),
        (
            "pub fn f() {} use f as hidden; pub use hidden as api;",
            "number_kit::api()",
            "module-visibility",
        ),
        (
            "pub struct N(pub(crate) u8);",
            "number_kit::N(0)",
            "module-visibility",
        ),
        (
            "pub struct N; impl N { pub(crate) fn f(&self) {} }",
            "number_kit::N.f()",
            "module-visibility",
        ),
        (
            "pub fn f() { super::local() }",
            "number_kit::f()",
            "parent-scope",
        ),
        (
            "pub fn f() { crate::local() }",
            "number_kit::f()",
            "unresolved-path",
        ),
        ("pub fn f() {}", "crate::number_kit::f()", "unresolved-path"),
        ("pub fn f() {}", "other::f()", "unresolved-path"),
        (
            "#[cfg(test)] pub fn f() {}",
            "number_kit::f()",
            "conditional-compilation",
        ),
        (
            "pub fn f() { other::run() }",
            "number_kit::f()",
            "unresolved-path",
        ),
        (
            "pub fn f() { arbitrary!() }",
            "number_kit::f()",
            "uncontrolled-macro",
        ),
    ] {
        write(dir, "src/lib.rs", lib);
        write(
            dir,
            "tests/check.rs",
            &format!("fn local() {{}} #[test] fn check() {{ {expr}; }}"),
        );
        let error = project::convert(&entry, "example", Some("check"), false, None).unwrap_err();
        assert_eq!(error.code, code, "{lib}: {expr}");
    }
}

#[test]
fn local_module_shadows_the_extern_prelude_but_not_an_absolute_path() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    write(dir, "Cargo.toml", MANIFEST);
    write(
        dir,
        "src/lib.rs",
        "pub fn f() -> u8 { 99 } pub fn g() -> u8 { 3 }",
    );
    write(
        dir,
        "tests/check.rs",
        r#"
        mod number_kit { pub fn f() -> u8 { 8 } }
        #[test] fn check() {
            assert_eq!(number_kit::f(), 8);
            assert_eq!(::number_kit::g(), 3);
        }
    "#,
    );
    let pkg = project::convert(
        &dir.join("tests/check.rs"),
        "example",
        Some("check"),
        false,
        None,
    )
    .unwrap();
    let rt = pkg.file("src/lib.rt").unwrap();
    assert!(
        rt.contains("fn g") && rt.contains("fn f") && !rt.contains("99"),
        "{rt}"
    );
}

#[test]
fn disabled_targets_and_proc_macro_libraries_do_not_supply_bindings() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    write(dir, "src/lib.rs", "pub fn f() {}");
    write(
        dir,
        "tests/check.rs",
        "#[test] fn check() { number_kit::f(); }",
    );
    for config in [
        "autolib=false",
        "autotests=false",
        "[lib]\nproc-macro=true",
        "[lib]\ncrate-type=['cdylib']",
        "[lib]\nname='different'",
        "[lib]\nedition='2015'",
        "[dev-dependencies]\nnumber-kit={package='another',version='1'}",
        "[target.'cfg(unix)'.dependencies]\nnumber_kit='1'",
        "[[bin]]\nname='app'\npath='tests/check.rs'",
    ] {
        write(dir, "Cargo.toml", &format!("{MANIFEST}{config}"));
        assert!(
            project::convert(
                &dir.join("tests/check.rs"),
                "example",
                Some("check"),
                false,
                None
            )
            .is_err(),
            "{config}"
        );
    }
    write(dir, "Cargo.toml", &MANIFEST.replace("2024", "2015"));
    assert!(
        project::convert(
            &dir.join("tests/check.rs"),
            "example",
            Some("check"),
            false,
            None
        )
        .is_err()
    );
}
