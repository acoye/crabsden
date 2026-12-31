use crabsden::{Result, crate_target, package::Package};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

const GENERIC: &str = r#"
use std::vec::Zeroable;

fn cleared<Element: Zeroable + Copy>(quantity: usize) -> Vec<Element> {
    let mut dst = Vec::new();
    dst.extend_zeroed(quantity);
    dst
}
"#;

const FIELD: &str = r#"
struct Sheet<'a> {
    name: &'a str,
    cells: Vec<u32>,
}
impl<'a> Sheet<'a> {
    fn create(name: &'a str, size: usize) -> Self {
        let mut cells = Vec::new();
        cells.extend_zeroed(size);
        Self { name, cells }
    }
}
"#;

fn write(root: &Path, file: &str, text: &str) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src").join(file), text).unwrap();
}

fn library(text: &str) -> Result<Package> {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "lib.rt", text);
    crate_target::to_rust(root.path(), "grid", None)
}

#[test]
fn private_zero_factory_and_primitive_field_build_with_imports() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let dims = dir.join("dimensions");
    write(
        &dims,
        "lib.rt",
        "pub const WIDTH: usize = 7; pub fn title() -> &'static str { \"sheet\" }",
    );
    write(dir, "sizes.rt", "pub const SMALL: usize = 2;");
    write(
        dir,
        "main.rt",
        &format!(
            r#"
mod sizes;
use sizes::SMALL;
use dimensions::{{title, WIDTH}};
{GENERIC}
{FIELD}
fn main() -> u8 {{
    let values: Vec<i128> = cleared(WIDTH);
    let bits = cleared::<bool>(SMALL);
    let floats = cleared::<f32>(SMALL);
    let blank = cleared::<usize>(0);
    let row = Sheet::create(title(), WIDTH);
    if values.as_slice() != &[0; WIDTH] || bits.as_slice() != &[false; SMALL]
        || floats[0].to_bits() != 0 || !blank.is_empty() {{ return 1; }}
    if row.name != "sheet" || row.cells.as_slice() != &[0; WIDTH] {{ return 2; }}
    0
}}
"#
        ),
    );
    let pkg = crate_target::with_dependencies(
        dir,
        "grid",
        None,
        &BTreeMap::from([("dimensions".into(), dims)]),
    )
    .unwrap();
    let main = pkg.file("src/main.rs").unwrap();
    assert!(main.contains("::Zeroable + Copy>"));
    assert!(!main.contains("pub fn cleared") && !main.contains("unsafe"));
    assert_eq!(main.matches("::try_reserve_exact(").count(), 2);
    let output = dir.join("out");
    pkg.publish(&output).unwrap();
    let run = Command::new(env!("CARGO"))
        .current_dir(output)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .args(["run", "--offline", "--locked", "--quiet"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
}

#[test]
fn rejects_custom_elements_open_bounds_and_unrecognized_generic_bodies() {
    for source in [
        format!(
            "{GENERIC} #[derive(Clone, Copy)] struct Tag(u32); fn f() -> Vec<Tag> {{ cleared(2) }}"
        ),
        format!("{GENERIC} fn f() -> Vec<char> {{ cleared(1) }}"),
        format!("{GENERIC} #[derive(Clone, Copy)] struct Tag; impl Zeroable for Tag {{ }}"),
        format!(
            "{GENERIC} #[derive(Clone, Copy)] struct Tag; impl __rr_checked_storage::Zeroable for Tag {{ const ZERO: Self = Tag; }}"
        ),
        GENERIC.replace("fn cleared", "pub fn cleared"),
        GENERIC.replace("Zeroable + Copy", "Zeroable"),
        GENERIC.replace("dst.extend", "dst.clear(); dst.extend"),
        FIELD.replace("Vec<u32>", "Vec<char>"),
        FIELD.replace("cells.extend", "cells.push(1); cells.extend"),
    ] {
        assert_eq!(library(&source).unwrap_err().code, "rustc");
    }
}

#[test]
fn preserves_custom_and_shadowed_extension_methods() {
    for source in [
        format!(
            r#"
trait Refill {{ fn extend_zeroed(&mut self, n: usize); }}
impl Refill for Vec<u32> {{ fn extend_zeroed(&mut self, n: usize) {{ self.push(n as u32); }} }}
{FIELD}
"#
        ),
        format!(
            r#"
struct Vec<T>(::std::vec::Vec<T>);
impl<T> Vec<T> {{
    fn new() -> Self {{ Self(::std::vec::Vec::new()) }}
    fn extend_zeroed(&mut self, _: usize) {{}}
}}
{FIELD}
"#
        ),
        format!(
            r#"
mod std {{ pub mod vec {{ pub trait Zeroable {{}} }} }}
trait Alternate {{ fn extend_zeroed(&mut self, n: usize); }}
impl<T> Alternate for Vec<T> {{ fn extend_zeroed(&mut self, _: usize) {{}} }}
{GENERIC}
"#
        ),
    ] {
        let pkg = library(&source).unwrap();
        assert_eq!(pkg.file("src/lib.rs").unwrap().trim(), source.trim());
    }
}

#[test]
fn primitive_constructors_in_the_presence_of_imports_require_a_closed_graph() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let provider = dir.join("provider");
    write(
        &provider,
        "lib.rt",
        "pub fn length(k: usize) -> usize { k + 1 }",
    );
    write(
        dir,
        "lib.rt",
        "use provider::length; pub fn run(k:usize) -> Vec<u8> { Vec::zeroed(length(k)) }",
    );
    let deps = BTreeMap::from([("provider".to_owned(), provider.clone())]);
    let package = crate_target::with_dependencies(dir, "grid", None, &deps).unwrap();
    let source = package.file("src/lib.rs").unwrap();
    assert!(source.contains("__rr_checked_zeroed"));
    assert_eq!(source.matches("length(k)").count(), 1);

    write(
        &provider,
        "lib.rt",
        r#"
pub trait Custom { fn zeroed(n:usize) -> Self; }
impl Custom for Vec<u8> { fn zeroed(n:usize) -> Self { vec![9;n] } }
"#,
    );
    write(
        dir,
        "lib.rt",
        "use provider::Custom; pub fn run(k:usize) -> Vec<u8> { Vec::zeroed(k) }",
    );
    let error = crate_target::with_dependencies(dir, "grid", None, &deps).unwrap_err();
    assert_eq!(error.code, "collection");
    assert!(error.message.contains("zeroed"));
}

#[test]
fn allocation_does_not_change_diagnostic_macros_or_rewrite_their_arguments() {
    let source = r#"
use std::io::Read;
pub fn read(mut source: impl Read) -> Vec<u8> {
    let mut dst = Vec::zeroed(8);
    assert!(dst.len() == 8);
    if source.read(&mut dst).is_err() { eprintln!("short read"); }
    dst
}"#;
    let package = library(source).unwrap();
    let generated = package.file("src/lib.rs").unwrap();
    assert!(generated.contains("__rr_checked_zeroed"));
    assert!(generated.contains("assert!(dst.len() == 8);"));
    assert!(generated.contains("eprintln!(\"short read\");"));
    let opaque = source.replace("8);\n    if", "Vec::<u8>::zeroed(8).len());\n    if");
    assert!(library(&opaque).is_err());
}

#[test]
fn rules_out_extensions_reexported_by_dependencies() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let imported = dir.join("imported");
    let provider = dir.join("provider");
    write(
        &provider,
        "lib.rt",
        r#"
pub trait Refill { fn extend_zeroed(&mut self, n: usize); }
impl Refill for Vec<u32> { fn extend_zeroed(&mut self, n: usize) { self.push(n as u32); } }
"#,
    );
    write(&imported, "lib.rt", "pub use provider::Refill;");
    write(dir, "lib.rt", &format!("use imported::Refill; {FIELD}"));
    let error = crate_target::with_graph(
        dir,
        "grid",
        None,
        &BTreeMap::from([("imported".into(), imported), ("provider".into(), provider)]),
        &BTreeMap::from([
            ("grid".into(), ["imported".into()].into()),
            ("imported".into(), ["provider".into()].into()),
            ("provider".into(), Default::default()),
        ]),
    )
    .unwrap_err();
    assert_eq!(error.code, "collection");
    assert!(error.message.contains("extend_zeroed"));
}
