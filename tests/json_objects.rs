//! Compare only synthetic constructors against the pinned serde_json.
use crabsden::{checks, project, to_rust};
use std::{fs, path::Path, process::Command};

const SOURCE: &str = r#"
use serde_json::{json as tree, Map as Fields, Value as Data};

fn entry(label: &str) -> Data {
    tree!({"name": label})
}

fn bundle(fields: Fields<String, Data>, meta: &Data) -> Data {
    tree!([fields, meta])
}

pub fn render(tag: [u8; 3], mask: [u8; 32], empty: [u8; 0], label: &str, meta: &Data) -> Data {
    let columns: Fields<String, Data> = ["z", label, "a"]
        .into_iter()
        .map(|key| (key.into(), entry(key)))
        .collect();
    Data::Array(vec![
        tree!({"fields": columns, "raw": [tag, mask, empty], "meta": meta}),
        tree!([columns, meta, tag]),
        bundle(columns, meta),
    ])
}
"#;

fn fixture(dir: &Path, source: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/lib.rs"), source).unwrap();
    fs::write(dir.join("Cargo.lock"), include_str!("../Cargo.lock")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        r#"
[package]
name = "crabsden"
version = "0.1.0"
edition = "2024"
[dependencies]
serde_json = "=1.0.157"
"#,
    )
    .unwrap();
}

#[test]
fn byte_arrays_and_maps_preserve_contents_order_and_reuse() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("input");
    fixture(&input, SOURCE);
    let rt = project::convert(&input, "portable", Some("crate::render"), false, None).unwrap();
    let projected = to_rust(rt.file("src/lib.rt").unwrap(), "portable").unwrap();
    let rust = projected.file("src/lib.rs").unwrap();
    assert!(!rust.contains("serde_json"));
    let app = format!("mod original {{ {SOURCE} }}\n{rust}\n")
        + rt.file("adapters/serde_json.rs").unwrap()
        + r#"
fn main() {
    let mask = std::array::from_fn(|i| (i * 8) as u8);
    let tag = [0, 128, 255];
    for label in ["a", "m", "λ"] {
        let meta = serde_json::json!({"unit":label, "reserved":[false,null,-1,0.5]});
        let owned = from_serde_json(&meta).unwrap();
        let expected = original::render(tag, mask, [], label, &meta);
        let actual = render(tag, mask, [], label, &owned);
        assert_eq!(to_serde_json(&actual), expected);
        assert_eq!(to_serde_json(&owned), meta);
        assert_eq!(actual[0]["fields"].as_object().unwrap().keys().collect::<Vec<_>>(),
            expected[0]["fields"].as_object().unwrap().keys().collect::<Vec<_>>());
    }
}
"#;
    checks::compile(projected).unwrap();
    let client = tmp.path().join("client");
    fixture(&client, "");
    fs::write(client.join("src/main.rs"), app).unwrap();
    let result = Command::new(env!("CARGO"))
        .args(["run", "--offline", "--quiet"])
        .current_dir(&client)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", client.join("target"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn rejects_unverified_element_types_owners_and_shadowing() {
    let tmp = tempfile::tempdir().unwrap();
    for bad in [
        SOURCE.replace("[u8; 32]", "[u8; 33]"),
        SOURCE.replace("[u8; 3]", "[i8; 3]"),
        SOURCE.replace("[u8; 3]", "[u8; 1 + 2]"),
        SOURCE.replace("[u8; 3]", "[u8; 3u32]"),
        SOURCE.replace("Fields<String, Data>", "Fields<u64, Data>"),
        SOURCE.replace("Fields<String, Data>", "Fields<String, String>"),
        SOURCE.replace("Fields<String, Data>", "Fields<String, Data, Data>"),
        SOURCE.replace("Fields<String, Data>", "other::Map<String, Data>"),
        SOURCE
            .replace("Map as Fields, ", "")
            .replace("fn entry", "pub struct Fields<K, V>(K, V); fn entry"),
        SOURCE
            .replace("Value as Data", "Value as Original")
            .replace("fn entry", "pub struct Data; fn entry"),
        SOURCE.replace("meta: &Data", "meta: &mut Data"),
        SOURCE.replace("Data::Array", "let columns = false; Data::Array"),
        SOURCE.replace("Data::Array", "let tag = false; Data::Array"),
        SOURCE.replace("Data::Array", "let meta = false; Data::Array"),
        format!("pub struct String; {SOURCE}"),
        format!("pub struct u8; {SOURCE}"),
    ] {
        assert_ne!(bad, SOURCE);
        fixture(tmp.path(), &bad);
        assert!(
            project::convert(tmp.path(), "portable", Some("crate::render"), false, None).is_err(),
            "{bad}"
        );
    }
}
