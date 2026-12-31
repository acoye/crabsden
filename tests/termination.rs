//! Compile and inspect generated termination paths. No test invokes them.
use crabsden::{Result, crate_target, package::Package};
use std::fs;

fn translate(text: &str) -> Result<Package> {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("lib.rt"), text).unwrap();
    crate_target::to_rust(dir.path(), "stops", None)
}

fn count(pkg: &Package) -> Option<usize> {
    let target = pkg.report().crate_target.as_ref().unwrap();
    target.files[&target.root].termination_adaptations
}

fn unchanged(source: &str) {
    let pkg = translate(source).unwrap();
    assert_eq!(count(&pkg), None);
    assert_eq!(pkg.file("src/lib.rs").unwrap().trim(), source.trim());
}

#[test]
fn direct_prelude_import_and_method_bodies_stay_diverging() {
    let pkg = translate(
        r#"
use core::process as control;
trait Stop { fn stop(&self) -> !; }
impl Stop for i16 { fn stop(&self) -> ! { core::process::abort() } }
pub fn quit() -> ! { control::abort() }
pub fn finish() -> ! { abort() }
pub fn fail() -> ! { ::core::process::abort() }
"#,
    )
    .unwrap();
    let source = pkg.file("src/lib.rs").unwrap();
    assert_eq!(count(&pkg), Some(4));
    assert!(source.contains("use std::process as control;"));
    assert_eq!(source.matches("::std::process::abort()").count(), 3);
    assert!(!source.contains("panic!") && !source.contains("process::exit"));
    assert!(pkg.report().obligations.iter().any(|o| o.contains("abort")));
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("source");
    pkg.publish(&out).unwrap();
    let stage = crate_target::to_rattle(&out, "stops", false, None).unwrap();
    assert!(
        stage
            .report()
            .crate_target
            .as_ref()
            .unwrap()
            .round_trip_compiler
            .is_some()
    );

    let imported =
        translate("use ::core::process::abort as stop; pub fn run() -> ! { stop() }").unwrap();
    assert_eq!(count(&imported), Some(1));
    assert!(
        imported
            .file("src/lib.rs")
            .unwrap()
            .contains("use ::std::process::abort as stop;")
    );
}

#[test]
fn leaves_user_names_existing_rust_process_apis_and_panics_alone() {
    for source in [
        "fn abort() -> u8 { 2 } pub fn f() -> u8 { abort() }",
        "pub fn f(abort: fn() -> u8) -> u8 { abort() }",
        "pub fn f() -> u8 { let r#abort = || 8; abort() }",
        "mod core { pub mod process { pub fn abort() -> u8 { 4 } } }
         pub fn f() -> u8 { core::process::abort() }",
        "trait Stops { fn abort() -> u8; } struct Entry;
         impl Stops for Entry { fn abort() -> u8 { 6 } }
         pub fn f() -> u8 { Entry::abort() }",
        "pub fn f() -> ! { ::std::process::abort() }",
        "pub fn f() -> ! { std::process::exit(2) }",
        "pub fn f() -> ! { panic!(\"core::process::abort()\") }",
        "pub fn f() -> &'static str { stringify!(core::process::abort()) }",
    ] {
        unchanged(source);
    }
}

#[test]
fn only_closed_expression_guards_can_rewrite_macro_output() {
    let pkg = translate(
        r#"
macro_rules! value { () => { 14i32 }; }
macro_rules! require { ($ok:expr) => { if !$ok { core::process::abort(); } }; }
pub fn check(flag: bool) -> i32 { require!(flag); value!() }
"#,
    )
    .unwrap();
    assert_eq!(count(&pkg), Some(1));
    let src = pkg.file("src/lib.rs").unwrap();
    assert!(src.contains("if !$ok { ::std::process::abort(); }"));
    assert!(src.contains("require!(flag);"));

    unchanged(
        r#"
macro_rules! declare { () => { mod core { pub mod process { pub fn abort() {} } } } }
declare!();
macro_rules! check { ($x:expr) => { if !$x { core::process::abort() } }; }
pub fn f() { check!(true); }
"#,
    );
    for source in [
        "#[macro_export] macro_rules! require { ($v:expr) => { if !$v { core::process::abort() } }; }
         pub fn f() { require!(true); }",
        "macro_rules! arbitrary { () => { core::process::abort() } }
         pub fn f() { arbitrary!(); }",
        "use core::process; pub fn f() -> ! { process::abort() }
         pub fn g() -> u32 { process::id() }",
    ] {
        assert_eq!(translate(source).unwrap_err().code, "rustc");
    }
}

#[test]
fn checks_emptiness_and_consumes_only_known_standard_containers() {
    let source = r#"
use std::collections::{LinkedList, HashMap};
pub fn close() {
    let mut keys = LinkedList::new();
    keys.push_back(4u8);
    keys.pop_front();
    keys.destroy_empty();
    let mut counts = HashMap::new();
    counts.insert(3u16, 5u8);
    counts.clear();
    counts.destroy_empty();
}"#;
    let pkg = translate(source).unwrap();
    assert_eq!(count(&pkg), Some(2));
    let src = pkg.file("src/lib.rs").unwrap();
    for (ty, local) in [("HashMap", "counts"), ("LinkedList", "keys")] {
        assert!(src.contains(&format!("if !::std::collections::{ty}::is_empty(&{local})")));
        assert!(src.contains(&format!("::std::mem::drop({local})")));
    }
    assert_eq!(src.matches("::std::process::abort()").count(), 2);
    let used = source.replace(
        "keys.destroy_empty();",
        "keys.destroy_empty(); let _ = keys.len();",
    );
    assert_eq!(translate(&used).unwrap_err().code, "rustc");

    unchanged(
        "use std::collections::LinkedList;
        trait Close { fn destroy_empty(self) -> usize; }
        impl Close for LinkedList<u8> { fn destroy_empty(self) -> usize { self.len() } }
        pub fn f() { let q = LinkedList::new(); q.destroy_empty(); }",
    );
    unchanged(
        "struct HashMap; impl HashMap { fn new() -> Self { Self } fn destroy_empty(self) {} }
        pub fn f() { let q = HashMap::new(); q.destroy_empty(); }",
    );
}

#[test]
fn other_helpers_do_not_register_as_source_aborts() {
    for source in [
        "pub fn f(v: &mut Vec<u8>) -> Result<(), u8> { v.try_insert(0, 7) }",
        "pub fn f() -> Option<&'static [u8]> { std::env::args().next_bytes() }",
        "pub fn f() { let _ = std::io::write_all(1, b\"out\"); }",
        "pub fn f() -> ! { std::alloc::out_of_memory() }",
    ] {
        let pkg = translate(source).unwrap();
        assert_eq!(count(&pkg), None);
    }

    let combined = translate(
        "use core::simd::prelude::u8x16;
         pub fn bytes(buf: &[u8]) -> [u8; 16] {
             if buf.len() < 16 { abort() }
             u8x16::from_slice(buf).to_array()
         }",
    )
    .unwrap();
    assert_eq!(count(&combined), Some(1));
    let source = combined.file("src/lib.rs").unwrap();
    assert!(source.matches("::std::process::abort()").count() > 1);
}

#[test]
fn extracting_a_box_keeps_the_original_abort_binding() {
    let source = "pub fn unpack(value: Option<Box<u32>>) -> u32 {
        match value { Some(n) => Box::into_inner(n), None => abort() }
    }";
    let pkg = translate(source).unwrap();
    let projected = pkg.file("src/lib.rs").unwrap();
    assert_eq!(count(&pkg), Some(1));
    assert!(projected.contains("::std::process::abort()"));
    assert!(projected.contains("__rr_unbox"));
    let local = translate(&format!("fn abort() -> u32 {{ 19 }} {source}")).unwrap();
    assert_eq!(count(&local), None);
    assert!(
        local
            .file("src/lib.rs")
            .unwrap()
            .contains("None => abort()")
    );
}
