use crabsden::{checks, reverse::project, to_rust};

#[test]
fn field_destruction_is_distinct_from_a_user_destructor() {
    let source = r#"mod storage {
    pub struct Envelope<T>(T);
    impl<T: Drop> Drop for Envelope<T> {
        fn drop(&mut self)
            total_if { safe-to-drop self }
            panics_only_if { ⊥ };
    }
    pub fn unwrap<T>(x: Envelope<T>) -> T {
        let Envelope(value) = x;
        value
    }
    struct Resource;
    impl Drop for Resource { fn drop(&mut self) {} }
}"#;
    let projected = project(source).unwrap();
    assert_eq!(projected.erasures.len(), 1);
    let edit = &projected.erasures[0];
    assert_eq!(edit.kind, "field-drop-impl");
    assert!(source[edit.start..edit.end].starts_with("impl<T: Drop>"));
    assert_eq!(projected.rust.lines().count(), source.lines().count());
    assert!(
        projected
            .rust
            .contains("impl Drop for Resource { fn drop(&mut self) {} }")
    );
    checks::compile(to_rust(source, "storage").unwrap()).unwrap();
}

#[test]
fn ambiguous_and_nonstandard_drop_declarations_fail_closed() {
    for shadow in [
        "trait Drop { fn drop(&mut self); }",
        "trait r#Drop { fn drop(&mut self); }",
        "use local::Cleanup as r#Drop;",
        "use local::Drop::{self};",
        "use local::*;",
        "declare_trait!();",
        "#![no_implicit_prelude]",
    ] {
        let src = format!("{shadow} struct Token; impl Drop for Token {{ fn drop(&mut self); }}");
        assert!(project(&src).is_err(), "{src}");
    }
    for item in [
        "impl Drop for Token { fn drop(self); }",
        "impl Drop for Token { fn drop(&self); }",
        "impl Drop for Token { unsafe fn drop(&mut self); }",
        "impl Drop for Token { fn drop(&mut self); fn other() {} }",
        "impl Drop for Token { #[cfg(test)] fn drop(&mut self); }",
        "impl Drop for Token { fn drop(&mut self) -> u8; }",
        "impl Other for Token { fn drop(&mut self); }",
        "impl<r#Drop> Drop for Token { fn drop(&mut self); }",
        "impl Token { fn drop(&mut self); }",
        "impl Drop for Missing { fn drop(&mut self); }",
        "unsafe impl Drop for Token { fn drop(&mut self); }",
        "mod nested { use local::Drop; struct Token; impl Drop for Token { fn drop(&mut self); } }",
    ] {
        let src = format!("struct Token; {item}");
        assert!(project(&src).is_err(), "{src}");
    }
    let custom = "trait Drop { fn drop(&mut self); } struct S; impl Drop for S { fn drop(&mut self) { log(); } }";
    assert_eq!(project(custom).unwrap().rust, custom);
}

#[test]
fn mutable_local_is_pinned_once_and_reborrowed_for_each_poll() {
    let source = r#"use core::future::Future;
use core::task::{Context, Waker};
async fn value() -> u16 { 7 }
pub fn poll_twice() -> bool
    ensures { result ≡ true }
{
    let mut r#pending = value();
    let mut context = Context::from_waker(Waker::noop());
    if Future::poll(&pin /* α */ mut pending, &mut context).is_ready() {
        return true;
    }
    Future::poll(&pin mut r#pending, &mut context).is_ready()
}"#;
    let projected = project(source).unwrap();
    assert_eq!(
        projected.rust.matches("::core::pin::pin!(value())").count(),
        1
    );
    assert_eq!(
        projected.rust.matches("::core::pin::Pin::as_mut(").count(),
        2
    );
    assert!(projected.rust.contains("/* α */"));
    let pins: Vec<_> = projected
        .erasures
        .iter()
        .filter(|edit| edit.kind == "pin-borrow")
        .map(|edit| &source[edit.start..edit.end])
        .collect();
    assert_eq!(pins, ["pin", "pin"]);
    checks::compile(to_rust(source, "polling").unwrap()).unwrap();
}

#[test]
fn pin_requires_an_unambiguous_exclusive_binding() {
    let alias =
        "extern crate alternate as r#core; fn f(){ let mut p = task(); use_it(&pin mut p); }";
    assert_eq!(project(alias).unwrap_err().code, "pin-borrow");
    for body in [
        "let mut p = task(); use_it(&pin mut p); take(p);",
        "let mut p = task(); observe(&r#p); use_it(&pin mut p);",
        "let mut p = task(); let mut r#p = task(); use_it(&pin mut p);",
        "let mut p = task(); { use_it(&pin mut p); }",
        "let mut p = task(); let f = || use_it(&pin mut p);",
        "let mut p = task(); use_it(&pin mut p.field);",
        "let p = task(); use_it(&pin mut p);",
        "let mut p = task(); use_it(&pin mut p); log!(\"{p}\");",
        "use_it(&pin mut p); let mut p = task();",
    ] {
        let src = format!("fn test() {{ {body} }}");
        assert_eq!(project(&src).unwrap_err().code, "pin-borrow", "{src}");
    }
    let nested = "fn f(){ let p = 1; { let mut p = task(); use_it(&pin mut p); } take(p); }";
    let out = project(nested).unwrap().rust;
    assert!(out.contains("let p = 1;"));
    assert!(out.contains("::core::pin::pin!(task())"));
    assert!(out.contains("take(p);"));
    let untouched = "fn f(){ let pin = 1; let x = &pin; let s = \"&pin mut v\"; }";
    assert_eq!(project(untouched).unwrap().rust, untouched);
}

#[test]
fn pinning_does_not_bypass_macro_or_unsafe_checks() {
    for (source, expected) in [
        ("fn f() { wrap!(&pin mut p); }", "proof-in-macro"),
        (
            "fn f() { let mut p = unsafe { task() }; use_it(&pin mut p); }",
            "unsafe-runtime",
        ),
        (
            "fn f() { let mut p = task(); use_it(&pin mut p); wrap!(prove! { ⊤ }); }",
            "proof-in-macro",
        ),
        (
            "fn f() { let mut p = task(); use_it(&pin mut p); include!(\"x\"); }",
            "external-macro",
        ),
    ] {
        assert_eq!(project(source).unwrap_err().code, expected, "{source}");
    }
}
