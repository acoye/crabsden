use crabsden::{checks, forward, project, to_rattle, to_rust};

#[test]
fn equality_checks_keep_identity_semantics_and_aliases() {
    for call in [
        "std::ptr::eq(a,b)",
        "core::ptr::eq(a,b)",
        "same(a,b)",
        "p::eq(a,b)",
    ] {
        let source = format!(
            "use core::ptr as p;use std::ptr::eq as same;
             pub fn compare(a:&u32,b:&u32)->bool {{ {call} }}"
        );
        let rt = to_rattle(&source, "identity", Some("compare"), false, None).unwrap();
        assert!(
            rt.report()
                .obligations
                .iter()
                .any(|o| o.contains("sized pointees")),
            "{call}"
        );
        let rust = to_rust(rt.file("src/lib.rt").unwrap(), "identity").unwrap();
        let recovered = rust.file("src/lib.rs").unwrap();
        assert!(recovered.contains(call), "{recovered}");
        checks::compile(rust).unwrap();
    }
}

#[test]
fn equality_import_does_not_authorize_raw_operations_or_bad_calls() {
    for call in [
        "p::read(a)",
        "p::eq(a)",
        "p::eq::<[u32]>(a,b)",
        "(p::eq)(a,b,b)",
        "p::eq(a as *const u32,b)",
        "p::unknown(a,b)",
    ] {
        let source = format!("use std::ptr as p; fn compare(a:&u32,b:&u32) {{ {call}; }}");
        assert!(
            forward::lower(&source, Some("compare"), false).is_err(),
            "{call}"
        );
    }
}

#[test]
fn local_same_spelling_does_not_authorize_a_standard_binding() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lib.rs");
    std::fs::write(
        &file,
        r#"
        mod ptr {
            pub fn eq(_: &u32, _: &u32) -> bool { false }
        }
        pub fn same(a:&u32,b:&u32)->bool { ptr::eq(a,b) }
    "#,
    )
    .unwrap();
    let result = project::convert(&file, "local", Some("same"), false, None).unwrap();
    assert!(
        !result
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("sized pointees"))
    );
    let rust = to_rust(result.file("src/lib.rt").unwrap(), "local").unwrap();
    assert!(rust.file("src/lib.rs").unwrap().contains("false"));
    checks::compile(rust).unwrap();
}
