//! Package-scoped module overrides and integration-target glob imports.
use crabsden::{Result, checks, package::Package, project, to_rust};
use std::{fs, path::Path};

fn put(root: &Path, file: &str, body: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    put(
        tmp.path(),
        "Cargo.toml",
        "[package]\nname='paint-box'\nversion='0.1.0'\nedition='2024'",
    );
    tmp
}

fn select(root: &Path, body: &str) -> Result<Package> {
    put(root, "tests/colors.rs", body);
    project::convert(
        &root.join("tests/colors.rs"),
        "colors",
        Some("crate::shade"),
        false,
        None,
    )
}

#[test]
fn shared_modules_are_evidence_even_when_only_needed_to_check_exports() {
    let tmp = fixture();
    let dir = tmp.path();
    put(
        dir,
        "shared/palette.rs",
        r#"#[path="../parts/detail.rs"] mod detail;"#,
    );
    put(dir, "parts/detail.rs", "const OTHER:u8=42;");
    let body = r#"
        #[path="../shared/palette.rs"] mod palette;
        thread_local! { static TONE: u8 = 3; }
        fn shade() -> u8 { TONE.with(|x| *x) }
    "#;
    let package = select(dir, body).unwrap();
    let sources = &package.report().resolution.as_ref().unwrap().sources;
    for file in [
        "Cargo.toml",
        "tests/colors.rs",
        "shared/palette.rs",
        "parts/detail.rs",
    ] {
        assert!(sources.contains_key(Path::new(file)), "{file}");
    }
    let text = package.file("src/lib.rt").unwrap();
    assert!(text.contains("thread_local!") && !text.contains("OTHER"));
    checks::compile(to_rust(text, "colors").unwrap()).unwrap();
    for shadow in [
        "#[macro_export] macro_rules! thread_local { () => {} }",
        "fn dormant(){ #[macro_export] macro_rules! thread_local { () => {} } }",
        "generate!();",
        "#[foreign::generate] fn hidden() {}",
        "mod missing;",
        "#[cfg(unix)] mod maybe;",
    ] {
        put(dir, "parts/detail.rs", shadow);
        assert_eq!(select(dir, body).unwrap_err().code, "item-macro");
    }
}

#[test]
fn parent_paths_never_escape_or_normalize_unknown_directories() {
    let tmp = fixture();
    let dir = tmp.path();
    put(dir, "other/Cargo.toml", "[package]\nname='other'");
    put(dir, "other/data.rs", "pub fn get(){}");
    put(dir, "tests/data.rs", "pub fn get(){}");
    for path in ["../../outside.rs", "missing/../data.rs", "../other/data.rs"] {
        let body = format!(r#"#[path="{path}"] mod palette; fn shade() {{ palette::get() }}"#);
        assert_eq!(
            select(dir, &body).unwrap_err().code,
            "module-path",
            "{path}"
        );
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("tests"), dir.join("link")).unwrap();
        let body = r#"#[path="../link/data.rs"] mod palette; fn shade() { palette::get() }"#;
        assert_eq!(select(dir, body).unwrap_err().code, "symlink");
    }
}

#[test]
fn package_globs_resolve_public_bindings_and_preserve_local_precedence() {
    let tmp = fixture();
    let dir = tmp.path();
    put(
        dir,
        "src/lib.rs",
        r#"#![no_std]
        pub mod base { pub const START:u8=3; pub trait Tint {fn tint(&self) -> u8;} }
        pub mod math { pub fn half(n:u8) -> u8 { n / 2 } }
    "#,
    );
    let package = select(
        dir,
        r#"
        use paint_box::{base::*,math::*};
        struct Swatch(u8);
        impl Tint for Swatch {fn tint(&self) -> u8 {self.0}}
        #[test] fn shade() { let s = Swatch(START); assert_eq!(half(s.0),1); }
    "#,
    )
    .unwrap();
    let text = package.file("src/lib.rt").unwrap();
    assert!(
        text.contains("trait Tint") && text.contains("fn half") && !text.contains("no_std"),
        "{text}"
    );
    assert!(package.report().test_harness.is_some());
    assert!(
        package
            .report()
            .resolution
            .as_ref()
            .unwrap()
            .sources
            .contains_key(Path::new("Cargo.toml"))
    );
    checks::compile(to_rust(text, "colors").unwrap()).unwrap();

    let local = select(
        dir,
        "mod paint_box {pub const START:u8=27;} use paint_box::*; fn shade()->u8{START}",
    )
    .unwrap();
    assert!(local.file("src/lib.rt").unwrap().contains("27"));
}

#[test]
fn no_hidden_trait_dispatch_private_exports_or_std_prelude_leaks() {
    let tmp = fixture();
    for (library, expr) in [
        ("mod base {pub const VALUE:u8=4;}", "VALUE"),
        ("pub mod base {pub(crate) const VALUE:u8=4;}", "VALUE"),
        (
            "pub mod base {pub trait T {fn len(&self)->usize;}}",
            "vec![2].len()",
        ),
        (
            "pub mod base {pub trait T {fn split(&self);}}",
            r#""a".split('a')"#,
        ),
        ("pub mod base {pub trait T: Copy {}}", "0"),
        ("pub mod base {pub trait T {fn f(){}}}", "0"),
        ("pub mod base {pub use foreign::call;}", "0"),
        ("pub mod base {macro_rules! m {() => {}}}", "0"),
        (
            "pub mod base {pub fn value()->Vec<u8> {loop {}}}",
            "value()",
        ),
        ("pub mod base {pub fn value(){let _=vec![7];}}", "value()"),
        (
            "pub mod base {pub fn value(){let _=7.to_string();}}",
            "value()",
        ),
        (
            "pub mod base {pub fn value(){let _=std::env::args();}}",
            "value()",
        ),
    ] {
        put(tmp.path(), "src/lib.rs", &format!("#![no_std]\n{library}"));
        let source = format!("use paint_box::base::*; fn shade(){{ let _={expr}; }}");
        assert!(select(tmp.path(), &source).is_err(), "{library}");
    }
}
