use crabsden::crate_target;
use std::{fs, process::Command};

#[test]
fn moves_payload_once_and_preserves_early_return() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("src");
    fs::create_dir(&input).unwrap();
    fs::write(
        input.join("main.rt"),
        r#"
#![deny(unused_imports)]
use std::boxed::Box as Heap;
use std::cell::Cell;
struct Token<'a>(&'a Cell<u8>);
impl Drop for Token<'_> {
    fn drop(&mut self) { self.0.set(self.0.get() + 1); }
}
fn extract<T>(b: Option<Box<T>>) -> Option<T> {
    Some(Heap::<T>::into_inner(b?))
}
fn example(count: &Cell<u8>) -> Token<'_> {
    Box::into_inner(Box::into_inner({
        count.set(count.get() + 1);
        Box::new(Box::new(Token(count)))
    }))
}
fn main() {
    let count = Cell::new(0);
    let value = example(&count);
    assert_eq!(count.get(), 1);
    drop(value);
    assert_eq!(count.get(), 2);
    assert_eq!(extract(Some(Box::new(10))), Some(10));
    assert_eq!(extract::<u8>(None), None);
}
"#,
    )
    .unwrap();
    let package = crate_target::to_rust(&input.join("main.rt"), "unpack", None).unwrap();
    let output = dir.path().join("app");
    package.publish(&output).unwrap();
    let run = Command::new(env!("CARGO"))
        .current_dir(output)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn copy_payload_still_consumes_its_box_and_rust_dialect_is_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("src");
    fs::create_dir(&input).unwrap();
    let root = input.join("lib.rt");
    let source = "pub fn f(b: Box<u8>) -> u8 { Box::into_inner(b) }";
    fs::write(&root, source).unwrap();
    let translate = || crate_target::to_rust(&root, "unpack", None);
    assert!(
        translate()
            .unwrap()
            .file("src/lib.rs")
            .unwrap()
            .contains("__rr_unbox")
    );
    fs::write(
        &root,
        source.replace("Box::into_inner(b)", "let _ = Box::into_inner(b); *b"),
    )
    .unwrap();
    assert_eq!(translate().unwrap_err().code, "rustc");
    fs::write(&root, format!("#![dialect(Rust)]\n{source}")).unwrap();
    // Stable toolchains may eventually support this call directly.
    match translate() {
        Ok(pkg) => assert!(pkg.file("src/lib.rs").unwrap().contains(source)),
        Err(e) => assert_eq!(e.code, "rustc"),
    }
}
