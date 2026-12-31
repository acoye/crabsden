use crabsden::{crate_target, forward};
use std::fs;

#[test]
fn literal_keys_keep_their_initializers_in_the_complete_crate() {
    let source = r#"
use ::std::cell::RefCell;
::std::thread_local! {
    /// An independent value per thread.
    pub static CURRENT: RefCell<u8> = RefCell::default();
    static NEXT: u8 = const { 9 }
}
std::thread_local! { static OTHER: u8 = 4; }
mod child {
    thread_local! { pub(crate) static FLAG: bool = true; }
}
pub fn read() -> u8 {
    CURRENT.with_borrow_mut(|n| *n += 1);
    NEXT.with(|n| *n)
}
"#;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("lib.rs");
    fs::write(&path, source).unwrap();
    let package = crate_target::to_rattle(&path, "keys", false, None).unwrap();
    assert!(package.file("src/lib.rt").unwrap().ends_with(source));
    assert!(
        package
            .file("BUILD.bazel")
            .unwrap()
            .contains("const_eval = True")
    );
    assert!(
        package
            .report()
            .crate_target
            .as_ref()
            .unwrap()
            .round_trip_compiler
            .is_some()
    );
    assert_eq!(
        forward::lower(source, Some("read"), false)
            .unwrap_err()
            .code,
        "item-macro"
    );
    for (total, core) in [(true, false), (false, true)] {
        assert_eq!(
            crate_target::translate(&path, "keys", total, None, core)
                .unwrap_err()
                .code,
            "uncontrolled-macro"
        );
    }
}

#[test]
fn declarations_are_screened_before_compilation() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("lib.rs");
    let reject = |source: &str| {
        fs::write(&path, source).unwrap();
        let err = crate_target::to_rattle(&path, "keys", false, None).unwrap_err();
        assert_ne!(err.code, "rustc", "{source}: {err}");
    };
    for body in [
        "static mut A: u8 = 1;",
        "static A: *const u8 = 0;",
        "static A: thing!() = 0;",
        "static A: u8 = const { unsafe { 0 } };",
        "static A: u8 = 1; static B: u8 = unsafe { 0 };",
        r#"static A: u8 = { #[path="hidden.rs"] mod hidden; 0 };"#,
        r#"static A: u8 = include!("bad.rs");"#,
        r#"static A: u8 = { env!("HOME"); 0 };"#,
        r#"static A: u8 = { option_env!("HOME"); 0 };"#,
        r#"#[doc=include_str!("foo")] static A: u8 = 3;"#,
        "#[uses(FOO)] static A: u8 = 3;",
        "#[cfg(test)] static A: u8 = unsafe { 0 };",
        "static A: u8 = 0; arbitrary!();",
        "static A: u8 = quote!(prove! { bad });",
        "static A: u8 = { prove! { bad } 0 };",
        "@key true [] static A: u8 = 1;",
    ] {
        reject(&format!("::std::thread_local! {{ {body} }}"));
    }
    for prefix in [
        "use fake as std; std::thread_local!",
        "extern crate fake as std; ::std::thread_local!",
        "use fake as thread_local; thread_local!",
        "foreign::thread_local!",
        "#![no_std] thread_local!",
        "#[derive(Clone)] thread_local!",
        "type KEY = u8; thread_local!",
        "mod KEY {} thread_local!",
    ] {
        reject(&format!("{prefix} {{ static KEY: u8 = 1; }}"));
    }
}
