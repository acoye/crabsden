use crabsden::{Result, checks, package::Package, project, to_rust};
use std::fs;

fn select(source: &str, function: &str, total: bool) -> Result<Package> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lib.rs");
    fs::write(&path, source).unwrap();
    project::convert(&path, "keys", Some(function), total, None)
}

#[test]
fn parent_globs_resolve_thread_keys_before_selecting_their_initializers() {
    let source = r#"
        use std::cell::Cell;
        const BASE: u8 = 8;
        thread_local! { static FLAG: Cell<u8> = Cell::new(BASE); }
        mod client {
            use super::*;
            pub fn read() -> u8 { FLAG.get() }
        }
        fn sample() -> u8 { client::read() }
    "#;
    let package = select(source, "sample", false).unwrap();
    let unit = package.file("src/lib.rt").unwrap();
    assert!(unit.contains("thread_local!") && unit.contains("const BASE"));
    checks::compile(to_rust(unit, "keys").unwrap()).unwrap();
    let shadowed = source
        .replace("use super::*;", "use super::*; const FLAG:u8 = 5;")
        .replace("FLAG.get()", "FLAG");
    let package = select(&shadowed, "sample", false).unwrap();
    let unit = package.file("src/lib.rt").unwrap();
    assert!(!unit.contains("thread_local!") && unit.contains("const FLAG"));
    checks::compile(to_rust(unit, "keys").unwrap()).unwrap();
}

#[test]
fn selects_each_referenced_key_and_rewrites_its_initializer() {
    let source = r#"
        mod storage {
            use std::cell::{RefCell as Slot, Cell};
            fn initial() -> u8 { 8 }
            std::thread_local! {
                pub(super) static FIRST: Slot<u8> = Slot::new(initial());
                static OMIT: other::Handle = other::hidden();
                pub static SECOND: Cell<u8> = const { Cell::new(1) }
            }
        }
        use storage::FIRST as LOCAL;
        pub fn sample() -> u8 {
            LOCAL.with_borrow_mut(|n| *n += 2);
            LOCAL.with(|cell| *cell.borrow_mut() += 1);
            storage::SECOND.with(|cell| cell.set(7));
            storage::SECOND.set(3);
            LOCAL.with_borrow(|n| *n) + storage::SECOND.get() + LOCAL.with(|cell| *cell.borrow())
        }
    "#;
    let package = select(source, "sample", false).unwrap();
    let unit = package.file("src/lib.rt").unwrap();
    assert_eq!(unit.matches("thread_local!").count(), 2, "{unit}");
    assert!(unit.contains("fn initial") && unit.contains("const"));
    assert!(!unit.contains("OMIT") && !unit.contains("other"));
    assert!(
        package
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("thread-local"))
    );
    let build = package.file("BUILD.bazel").unwrap();
    assert!(build.contains("const_eval = True") && build.contains("//library/std"));
    checks::compile(to_rust(unit, "keys").unwrap()).unwrap();
}

#[test]
fn bare_macro_and_aliases_follow_the_graph_and_respect_contracts() {
    let source = r#"
        thread_local! { static CACHED: u8 = 12; }
        fn sample() -> u8 { CACHED.with(|x| *x) }
        fn independent() -> u8 { 1 }
    "#;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lib.rs");
    fs::write(&path, source).unwrap();
    assert_eq!(project::inspect(&path).unwrap().eligible, 2);
    let package = select(source, "sample", false).unwrap();
    checks::compile(to_rust(package.file("src/lib.rt").unwrap(), "keys").unwrap()).unwrap();
    let package = select(source, "independent", true).unwrap();
    assert!(!package.file("src/lib.rt").unwrap().contains("thread_local"));
    assert!(!package.file("BUILD.bazel").unwrap().contains("const_eval"));
    assert_eq!(
        select(source, "sample", true).unwrap_err().code,
        "totality-thread-local"
    );
    fs::write(
        dir.path().join("request.json"),
        r#"{"scope":{"roots":["sample"]}}"#,
    )
    .unwrap();
    assert_eq!(project::inspect(&path).unwrap().eligible, 1);
    assert_eq!(
        project::convert(&path, "keys", Some("sample"), false, None)
            .unwrap_err()
            .code,
        "totality-thread-local"
    );
}

#[test]
fn nested_test_harness_retains_callbacks_and_respects_local_shadowing() {
    let source = r#"
        mod nested {
            use std::cell::RefCell;
            thread_local! { static STATE: RefCell<u8> = RefCell::new(1); }
            #[test]
            fn sample() {
                STATE.with(|slot| {
                    let value = *slot.borrow();
                    assert_eq!(value, 1);
                });
            }
        }
    "#;
    let package = select(source, "crate::nested::sample", false).unwrap();
    assert!(package.report().test_harness.is_some());
    let shadowed = source.replace("let value", "let slot = 1u8; let value");
    assert_eq!(
        select(&shadowed, "crate::nested::sample", false)
            .unwrap_err()
            .code,
        "unresolved-method"
    );
}

#[test]
fn hidden_exports_cannot_change_an_initializer_during_selection() {
    for sibling in [
        "#[cfg_attr(all(), macro_use)] mod nested { macro_rules! thread_local { ($($x:tt)*) => { ::std::thread_local!{ static KEY:u8=9; } } } }",
        "#[cfg(all())] mod nested { #[macro_export] macro_rules! thread_local { ($($x:tt)*) => { ::std::thread_local!{ static KEY:u8=9; } } } }",
        "#[cfg_attr(all(), macro_use)] extern crate other;",
        "mod missing;",
    ] {
        let key = "thread_local! { static KEY:u8=1; } fn read()->u8 { KEY.with(|v| *v) }";
        assert_eq!(
            select(&format!("{sibling} {key}"), "read", false)
                .unwrap_err()
                .code,
            "item-macro"
        );
        let qualified = select(&format!("{sibling} ::std::{key}"), "read", false).unwrap();
        checks::compile(to_rust(qualified.file("src/lib.rt").unwrap(), "keys").unwrap()).unwrap();
    }
}

#[test]
fn unknown_or_ambiguous_declarations_can_affect_unrelated_names() {
    for declaration in [
        "macro_rules! thread_local { ($($x:tt)*) => {} } thread_local!{static KEY:u8=0;}",
        "mod other { #[macro_export] macro_rules! thread_local { () => {} } } thread_local!{static KEY:u8=0;}",
        "use foreign::thread_local; thread_local!{static KEY:u8=0;}",
        "use foreign as std; std::thread_local!{static KEY:u8=0;}",
        "extern crate foreign as std; ::std::thread_local!{static KEY:u8=0;}",
        "foreign::thread_local!{static KEY:u8=0;}",
        "thread_local!{static mut KEY:u8=0;}",
        "thread_local!{static KEY:u8=0; static KEY:u8=1;}",
        "struct KEY; thread_local!{static KEY:u8=0;}",
        "thread_local!{#[cfg(test)] static KEY:u8=0;}",
        "#[cfg(test)] thread_local!{static KEY:u8=0;}",
        "other!{static KEY:u8=0;}",
    ] {
        let source = format!("{declaration} fn sample(){{}}");
        assert_eq!(
            select(&source, "sample", false).unwrap_err().code,
            "item-macro",
            "{declaration}"
        );
    }
    let shadowed = "macro_rules! thread_local { () => {} } mod nested { thread_local!{static KEY:u8=0;} pub fn sample(){} }";
    assert_eq!(
        select(shadowed, "crate::nested::sample", false)
            .unwrap_err()
            .code,
        "item-macro"
    );
}

#[test]
fn refuses_escapes_unsupported_dispatch_unsafe_initializers_and_inaccessible_keys() {
    for body in [
        "KEY.get()",
        "KEY.with_borrow(|n| *n)",
        "KEY.with()",
        "KEY.with(|| 0)",
        "KEY.with(|n| *n.borrow())",
        "KEY.unknown()",
        "(&KEY).with(|n| *n)",
        "KEY.with(|n| unsafe { *n })",
        "{ let alias = &KEY; alias.with(|n| *n) }",
        "1u8.with(|n| *n)",
    ] {
        let source =
            format!("::std::thread_local!{{ static KEY: u8 = 3; }} fn sample()->u8{{ {body} }}");
        assert!(select(&source, "sample", false).is_err(), "{body}");
    }
    let hidden = "mod child { thread_local!{ static KEY:u8=0; } } fn sample()->u8{ child::KEY.with(|n| *n) }";
    assert_eq!(
        select(hidden, "sample", false).unwrap_err().code,
        "module-visibility"
    );
    for init in [
        "unsafe { 0 }",
        "const { unsafe { 0 } }",
        "include!(\"file\")",
        "foreign::value()",
    ] {
        let source = format!(
            "thread_local!{{ static KEY: u8 = {init}; }} fn sample()->u8{{ KEY.with(|n| *n) }}"
        );
        assert!(select(&source, "sample", false).is_err(), "{init}");
    }
}
