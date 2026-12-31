use crabsden::{Result, project};
use sha2::{Digest, Sha256};
use std::fs;

const SOURCE: &str = r#"
use serde::Deserialize as Decode;
fn enabled() -> bool { true }
#[derive(Clone, Decode)]
pub struct Options {
    #[serde(default = "enabled")]
    active: bool,
    #[serde(default, alias = "sampleCount")]
    count: u16,
    #[serde(default)]
    threshold: f32,
}
pub fn count(x: &Options) -> u16 {
    if x.active { x.count } else { 0 }
}
"#;

fn project_source(source: &str) -> Result<crabsden::package::Package> {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), source).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        r#"
[package]
name="sample"
edition="2024"
version="0.1.0"
[dependencies]
serde={version="1", features=["derive"]}
"#,
    )
    .unwrap();
    project::convert(root, "sample", Some("crate::count"), false, None)
}

#[test]
fn omitted_scalar_defaults_and_aliases_record_original_ranges() {
    let pkg = project_source(SOURCE).unwrap();
    let resolution = pkg.report().resolution.as_ref().unwrap();
    let [edit] = resolution.serde_omissions.as_slice() else {
        panic!()
    };
    assert_eq!(edit.attributes.len(), 4);
    let mut previous = edit.start;
    for (index, attr) in edit.attributes.iter().enumerate() {
        assert!(attr.start >= previous && attr.end <= edit.end);
        assert_eq!(&SOURCE[attr.start..attr.end], attr.original);
        assert_eq!(
            attr.sha256,
            format!("{:x}", Sha256::digest(attr.original.as_bytes()))
        );
        assert_eq!(attr.replacement.is_some(), index == 0);
        previous = attr.end;
    }
    let rt = pkg.file("src/lib.rt").unwrap();
    assert!(rt.contains("Clone") && rt.contains("threshold"));
    assert!(!rt.contains("serde") && !rt.contains("enabled"));
    crabsden::checks::compile(crabsden::to_rust(rt, "sample").unwrap()).unwrap();
}

#[test]
fn field_defaults_reject_unknown_callbacks_and_conflicts() {
    for bad in [
        SOURCE.replace("Deserialize", "Serialize"),
        SOURCE.replace("true", "panic!()"),
        SOURCE.replace("fn enabled()", "fn enabled(x: u8)"),
        SOURCE.replace("fn enabled()", "async fn enabled()"),
        SOURCE.replace("fn enabled()", "#[cfg(unix)] fn enabled()"),
        SOURCE.replace("fn enabled() -> bool { true }", ""),
        SOURCE.replace("fn enabled() -> bool { true }", "fn enabled() -> u8 { 1 }"),
        SOURCE.replace("\"enabled\"", "\"crate::enabled\""),
        SOURCE.replace("\"enabled\"", "\"other\""),
        SOURCE.replace("active: bool", "active: u8"),
        SOURCE.replace("count: u16", "count: Vec<u16>"),
        SOURCE.replace("sampleCount", "threshold"),
        SOURCE.replace("sampleCount", ""),
        SOURCE.replace("default, alias", "default, default, alias"),
        SOURCE.replace("default, alias", "default, deserialize_with"),
        SOURCE.replace("default, alias", "default, alias = \"other\", alias"),
        SOURCE.replace("#[serde(default)]", "#[serde(default)] #[serde(default)]"),
        SOURCE.replace("fn enabled()", "type bool = u8; fn enabled()"),
        SOURCE.replace("fn enabled()", "type u16 = i16; fn enabled()"),
    ] {
        assert!(project_source(&bad).is_err(), "{bad}");
    }
}
