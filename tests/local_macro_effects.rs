//! Exercise the selected source path using original synthetic packages only.
use crabsden::{project, to_rust};
use std::{fs, path::Path, process::Command};

fn fixture(root: &Path, source: &str) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), source).unwrap();
    fs::write(root.join("Cargo.lock"), include_str!("../Cargo.lock")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        r#"
[package]
name = "crabsden"
version = "0.1.0"
edition = "2024"
[dependencies]
serde_json = "1"
"#,
    )
    .unwrap();
}

#[test]
fn nested_constructors_keep_order_borrows_and_format_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path();
    fixture(
        input,
        r#"
use serde_json::{Value, json as tree};
fn next(counter: &mut i32) -> i32 { *counter += 1; *counter }
pub fn make(key: &str, list: Vec<Value>, inc: i32, on: bool) -> Vec<Value> {
    let mut counter = 0;
    vec![tree!({
        "same": format!("{}", next(&mut counter)),
        "same": format!("{}", next(&mut counter)),
        "counter": format!("{}", next(&mut counter)),
        "items": [null, key, inc, on, 1, list, {"leaf": true,}, ],
        "more": serde_json::json!([{}, [], "tail", -128i8, 18446744073709551615u64]),
    }), tree!(list)]
}
"#,
    );
    let rt = project::convert(input, "demo", Some("crate::make"), false, None).unwrap();
    assert!(
        rt.report()
            .resolution
            .as_ref()
            .unwrap()
            .json_adapter
            .is_some()
    );
    let rust = to_rust(rt.file("src/lib.rt").unwrap(), "demo").unwrap();
    let source = rust.file("src/lib.rs").unwrap();
    assert!(!source.contains("serde_json::"));
    let file = input.join("demo.rs");
    fs::write(
        &file,
        format!("{source}\n")
            + r#"
fn main() {
    let v = make("sun", vec![CrabsdenJsonValue::Bool(false)], -2, true);
    assert_eq!(v[0]["same"].as_str(), Some("2"));
    assert_eq!(v[0]["counter"].as_str(), Some("3"));
    let CrabsdenJsonValue::String(text) = &v[0]["same"] else { panic!() };
    assert_eq!(text.capacity(), String::from("2").capacity());
    let items = &v[0]["items"];
    assert!(items[0].is_null());
    assert_eq!(items[1].as_str(), Some("sun"));
    assert_eq!(items[2].as_i64(), Some(-2));
    assert_eq!(items[3].as_bool(), Some(true));
    assert_eq!(items[4].as_u64(), Some(1));
    assert_eq!(items[5][0].as_bool(), Some(false));
    assert!(items[5] == v[1]);
    assert_eq!(items[6]["leaf"].as_bool(), Some(true));
    assert_eq!(v[0]["more"][2].as_str(), Some("tail"));
    assert_eq!(v[0]["more"][3].as_i64(), Some(-128));
    assert_eq!(v[0]["more"][4].as_u64(), Some(u64::MAX));
}
"#,
    )
    .unwrap();
    let exe = input.join("demo");
    assert!(
        Command::new("rustc")
            .args(["--edition=2024", "-o"])
            .arg(&exe)
            .arg(&file)
            .env("RUSTUP_TOOLCHAIN", "stable")
            .status()
            .unwrap()
            .success()
    );
    assert!(Command::new(exe).status().unwrap().success());
}

#[test]
fn inspect_and_bare_names_resolve_only_pinned_constructors() {
    let dir = tempfile::tempdir().unwrap();
    fixture(
        dir.path(),
        r#"
use serde_json::{Value, json};
pub fn make(key: &str) -> Value { json!({"title": key}) }
pub fn plain() -> bool { serde_json::json!([null]).is_array() }
pub fn opaque() -> bool { mystery::json!(true) }
"#,
    );
    let inventory = project::inspect(dir.path()).unwrap();
    assert_eq!(inventory.eligible, 2);
    for selected in ["make", "plain"] {
        let package = project::convert(dir.path(), "demo", Some(selected), false, None).unwrap();
        assert!(
            package
                .report()
                .resolution
                .as_ref()
                .unwrap()
                .json_adapter
                .is_some()
        );
        assert_eq!(
            project::convert(dir.path(), "demo", Some(selected), true, None)
                .unwrap_err()
                .code,
            "totality-json"
        );
    }
    assert_eq!(
        project::convert(dir.path(), "demo", Some("opaque"), false, None)
            .unwrap_err()
            .code,
        "uncontrolled-macro"
    );
    fs::write(dir.path().join("Cargo.lock"), "").unwrap();
    assert!(project::convert(dir.path(), "demo", Some("plain"), false, None).is_err());
}

#[test]
fn rejects_hidden_effects_ambiguous_types_and_shadowed_macros() {
    let dir = tempfile::tempdir().unwrap();
    for body in [
        r#"json!({"k": [env!("SECRET")]})"#,
        r#"json!({"k": format!("{}", include_str!("absent"))})"#,
        r#"json!([json!([external!()])])"#,
        r#"json!({field(): "value"})"#,
        r#"json!({"k": path})"#,
        r#"let key = path; json!({"k": key})"#,
        r#"json!({"k": 3u128})"#,
        r#"json!({"k": 256u8})"#,
        r#"json!({"k": -129i8})"#,
        r#"json!({"k": -1u8})"#,
        r#"json!({"k": 1 "x": true})"#,
        r#"other::json!(true)"#,
        r#"macro_rules! json { ($v:expr) => { Value::Null } } json!(true)"#,
    ] {
        let source = format!(
            r#"
use serde_json::{{Value, json}};
pub fn make(key: &str, path: &std::ffi::OsStr) -> Value {{ {body} }}
"#
        );
        fixture(dir.path(), &source);
        assert!(
            project::convert(dir.path(), "demo", Some("crate::make"), false, None).is_err(),
            "{body}"
        );
    }
}
