//! Synthetic projections with an external caller using the actual locked
//! serde_json. The caller alone has access to its Serialize implementation.
use crabsden::{checks, package::Package, project, to_rust};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

const CARGO: &str = r#"
[package]
name = "crabsden"
version = "0.1.0"
edition = "2024"
[dependencies]
serde_json = "1"
serde = {version = "1", features = ["derive"]}
sha2 = "0.10"
"#;
const LOCK: &str = include_str!("../Cargo.lock");

const ARGUMENT: &str = r#"
use sha2::{Digest, Sha256};
use serde::Serialize as Encode;
type Stamp = [u8; 32];
pub fn run(prefix: &[u8], record: &impl Encode) -> Stamp {
    let mut digest = Sha256::new();
    digest.update(prefix);
    digest.update(serde_json::to_vec(record).expect("record encoding failed"));
    digest.finalize().into()
}
"#;

const TREE: &str = r#"
use serde_json::Value as Node;
pub fn run(node: &Node) -> (Vec<u8>, String) {
    use serde_json::Value::*;
    let bytes = |item: &Node| serde_json::to_vec(item).unwrap();
    let label = match node {
        Null => "empty".to_string(),
        Array(elements) => format!("{:?}", elements),
        Number(value) => format!("{:?}", value),
        _ => format!("{:#?}", node),
    };
    (bytes(node), label)
}
"#;

fn project(source: &str, cargo: &str, lock: &str) -> crabsden::Result<Package> {
    let input = tempfile::tempdir().unwrap();
    fs::create_dir(input.path().join("src")).unwrap();
    fs::write(input.path().join("src/lib.rs"), source).unwrap();
    fs::write(input.path().join("Cargo.toml"), cargo).unwrap();
    fs::write(input.path().join("Cargo.lock"), lock).unwrap();
    project::convert(input.path(), "projected", Some("crate::run"), false, None)
}

fn compare(source: &str, operations: &[&str], assertions: &str) {
    let workspace = tempfile::tempdir().unwrap();
    let rt = project(source, CARGO, LOCK).unwrap();
    let resolution = rt.report().resolution.as_ref().unwrap();
    assert_eq!(
        resolution
            .json_operations
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        operations
    );
    assert_eq!(
        resolution.sources[Path::new("Cargo.lock")],
        format!("{:x}", Sha256::digest(LOCK))
    );
    if operations.contains(&"serialize_argument") {
        assert_eq!(
            resolution.json_adapter,
            Some(format!(
                "{:x}",
                Sha256::digest(include_bytes!("../src/modules/slice/json/serialize.rs"))
            ))
        );
    }
    let projected = to_rust(rt.file("src/lib.rt").unwrap(), "projected").unwrap();
    assert!(!projected.file("Cargo.toml").unwrap().contains("serde"));
    checks::compile(projected)
        .unwrap()
        .publish(&workspace.path().join("projected"))
        .unwrap();
    let caller = workspace.path().join("caller");
    fs::create_dir_all(caller.join("src")).unwrap();
    fs::write(
        caller.join("Cargo.toml"),
        format!("{CARGO}\nprojected = {{ path = \"../projected\" }}\n"),
    )
    .unwrap();
    fs::write(caller.join("Cargo.lock"), LOCK).unwrap();
    let adapter = rt.file("adapters/serde_json.rs").unwrap();
    fs::write(
        caller.join("src/main.rs"),
        format!("mod original {{ {source} }}\n{adapter}\n{assertions}"),
    )
    .unwrap();
    let result = Command::new(env!("CARGO"))
        .args(["run", "--offline", "--quiet"])
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", workspace.path().join("build"))
        .current_dir(caller)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn borrowed_serializer_retains_bytes_order_and_exact_error_on_failure() {
    compare(
        ARGUMENT,
        &["serialize_argument"],
        r#"
use projected::CrabsdenJsonSerialize;
use serde::{Serialize, Serializer};
use std::cell::Cell;
#[derive(Serialize)]
struct Document { z: String, a: Vec<f64> }
struct Refuses(Cell<u32>);
impl Serialize for Refuses {
    fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        self.0.set(self.0.get() + 1);
        Err(serde::ser::Error::custom("input declined"))
    }
}
fn main() {
    let doc = Document { z: "雪\n".into(), a: vec![-0.0, 1e-10] };
    assert_eq!(original::run(b"abc", &doc), projected::run(b"abc", &CrabsdenJsonArgument(&doc)));
    let a = Refuses(Cell::new(0));
    let b = Refuses(Cell::new(0));
    let left = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| original::run(b"", &a))).unwrap_err();
    let right = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| projected::run(b"", &CrabsdenJsonArgument(&b)))).unwrap_err();
    assert_eq!((a.0.get(), b.0.get()), (1,1));
    let message = left.downcast_ref::<String>().unwrap();
    assert!(message.contains("input declined"));
    assert_eq!(right.downcast_ref::<String>().unwrap(), message);
}
"#,
    );
}

#[test]
fn typed_closures_and_variant_imports_preserve_numeric_and_nested_debug() {
    compare(
        TREE,
        &["to_vec", "value_debug"],
        r#"
use projected::{CrabsdenJsonNumber,CrabsdenJsonValue};
use serde_json::json;
fn main() {
    for value in [json!(null), json!(-0.0), json!(u64::MAX), json!(1e23),
        json!([true, null, "\r\n", -3, -1.5]),
        json!({"a":[1e-5, false, {}], "b":"snow 雪"})] {
        let tree = from_serde_json(&value).unwrap();
        assert_eq!(original::run(&value), projected::run(&tree));
        assert_eq!(format!("{tree:#?}"), format!("{value:#?}"));
    }
}
"#,
    );
}

#[test]
fn reject_ambiguous_dispatch_escape_wrong_digest_width_and_dependency_changes() {
    for source in [
        ARGUMENT.replace("serde::Serialize", "other::Serialize"),
        ARGUMENT.replace("&impl Encode", "&impl Encode + Clone"),
        ARGUMENT.replace("let mut digest", "let alias = record; let mut digest"),
        ARGUMENT.replace("let mut digest", "let record = 5; let mut digest"),
        ARGUMENT.replace(
            "let mut digest",
            "let _ = stringify!(record); let mut digest",
        ),
        ARGUMENT.replace(".expect(\"record encoding failed\")", ".unwrap()"),
        ARGUMENT.replace("to_vec(record)", "to_vec(&record)"),
        ARGUMENT.replace("[u8; 32]", "[u8; 16]"),
        ARGUMENT.replace("[u8; 32]", "Vec<u8>"),
        ARGUMENT.replace("digest.finalize().into()", "digest.finalize()"),
        format!("trait Other {{fn into(self);}} {ARGUMENT}"),
        TREE.replace("|item: &Node|", "|item: &str|"),
        TREE.replace("|item: &Node|", "|item|"),
        TREE.replace("use serde_json::Value::*;", "use serde_json::Other::*;"),
        TREE.replace(
            "use serde_json::Value::*;",
            "use serde_json::Value::*; use std::fmt::Debug;",
        ),
    ] {
        assert!(project(&source, CARGO, LOCK).is_err(), "{source}");
    }
    for lock in [
        LOCK.replace("\"zmij\",", "\"other\","),
        LOCK.replace("\"serde_core\",", "\"other\","),
        LOCK.replace("1.0.157", "1.0.156"),
        LOCK.replace("1.0.230", "1.0.227"),
    ] {
        assert!(project(ARGUMENT, CARGO, &lock).is_err());
    }
    assert!(
        project(
            ARGUMENT,
            &CARGO.replace(
                "serde_json = \"1\"",
                "serde_json = {version = \"1\",features=[\"preserve_order\"]}"
            ),
            LOCK
        )
        .is_err()
    );
}
