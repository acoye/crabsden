//! Compile only the synthetic caller and the standard-library projection.
//! Exercise the real pinned serde_json library on the caller side.
use crabsden::{checks, project, to_rust};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

const MANIFEST: &str = r#"
[package]
name = "crabsden"
version = "0.1.0"
edition = "2024"
[dependencies]
serde_json = "1"
"#;
const LOCK: &str = include_str!("../Cargo.lock");
const SOURCE: &str = r#"
use serde_json::Value as Node;
fn number(v: &Node) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}
pub fn inspect(v:&Node, key:&str, path:&str) -> (Option<u64>, Option<i64>, bool, bool, Option<String>) {
    let a = &v[key][0];
    (number(a), a.as_i64(), v["state"] == "ok", v.get(key).is_some(),
      v.pointer(path).and_then(Node::as_str).map(String::from))
}
"#;
fn fixture(dir: &Path, source: &str, manifest: &str, lock: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/lib.rs"), source).unwrap();
    fs::write(dir.join("Cargo.toml"), manifest).unwrap();
    fs::write(dir.join("Cargo.lock"), lock).unwrap();
}

fn compare(source: &str, assertions: &str) {
    compare_operations(source, assertions, &[]);
}

const OPTIONAL: &str = r#"
use serde_json::{Value as Tree, from_slice as parse};
pub fn inspect(bytes: &[u8]) -> Tree {
    Some(bytes)
        .and_then(|input| parse::<Tree>(input).ok())
        .and_then(|mut data| data.get_mut(0).map(Tree::take))
        .unwrap_or_default()
}
"#;

#[test]
fn optional_owned_parse_keeps_failure_and_extraction_semantics() {
    compare_operations(
        OPTIONAL,
        r##"
fn main() {
    for data in [b"".as_slice(), b"[", b"[]", b"null", b"{}", b"[false]", b"[null]",
                 b"[18446744073709551615]", b"[1e9999]", b"[-0.0]", b"[true] trailing",
                 br#"[{"name":"old","name":"new","nested":[[],null]}]"#, b"[\"\xff\"]"] {
        let actual = portable::inspect(data, crabsden_parse_json);
        assert_eq!(to_serde_json(&actual), original::inspect(data));
    }
    let mut tree = crabsden_parse_json(br#"{"a":[true]}"#).unwrap();
    assert!(tree.get_mut("missing").is_none());
    assert!(tree.get_mut(0).is_none());
    assert!(tree.get_mut("a").unwrap().take().is_array());
    assert!(tree["a"].is_null());
}
"##,
        &["from_slice_option", "take"],
    );
}

#[test]
fn reject_parser_substitution_when_the_error_or_binding_can_escape() {
    let t = tempfile::tempdir().unwrap();
    for source in [
        OPTIONAL.replace(".ok()", ".unwrap()"),
        OPTIONAL.replace("parse::<Tree>", "parse::<String>"),
        OPTIONAL.replace("parse::<Tree>", "parse"),
        OPTIONAL.replace("bytes: &[u8]", "bytes: &[u8], __crabsden_parse_json: usize"),
        OPTIONAL.replace("Some(bytes)", "{ let _ = inspect; Some(bytes) }"),
        OPTIONAL
            .replace("Some(bytes)", "{ let _ = helper(); Some(bytes) }")
            .to_owned()
            + "fn helper() {}",
        format!("mod serde_json {{}} {OPTIONAL}"),
        format!(
            "trait Override {{ fn get_mut(&self, k: usize) -> Option<&serde_json::Value>; }} {OPTIONAL}"
        ),
        format!("use another::Override as _; {OPTIONAL}"),
        OPTIONAL.replace("Some(bytes)", "use another::Override; Some(bytes)"),
    ] {
        fixture(t.path(), &source, MANIFEST, LOCK);
        assert!(
            project::convert(t.path(), "portable", Some("crate::inspect"), false, None).is_err(),
            "{source}"
        );
    }
    for lock in [
        LOCK.replace("1.0.157", "1.0.156"),
        LOCK.replace("2.8.4", "2.8.3"),
        format!(
            "{LOCK}\n[[package]]\nname='other'\nversion='1.0.0'\ndependencies=['serde_json 1.0.157']"
        ),
    ] {
        fixture(t.path(), OPTIONAL, MANIFEST, &lock);
        assert!(
            project::convert(t.path(), "portable", Some("crate::inspect"), false, None).is_err()
        );
    }
    fixture(t.path(), OPTIONAL, MANIFEST, LOCK);
    assert!(project::convert(t.path(), "portable", Some("crate::inspect"), true, None).is_err());
}

fn compare_operations(source: &str, assertions: &str, operations: &[&str]) {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("input");
    let mut manifest = MANIFEST.to_owned();
    if operations.contains(&"from_value") {
        manifest.push_str("serde = { version = \"1\", features = [\"derive\"] }\n");
    }
    fixture(&input, source, &manifest, LOCK);
    let rt = project::convert(&input, "portable", Some("crate::inspect"), false, None).unwrap();
    let evidence = rt.report().resolution.as_ref().unwrap();
    assert_eq!(
        evidence
            .json_operations
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        operations
    );
    assert_eq!(
        evidence.json_adapter,
        Some(format!(
            "{:x}",
            Sha256::digest(include_bytes!("../src/modules/slice/json/runtime.rs"))
        ))
    );
    assert_eq!(
        evidence.sources[Path::new("Cargo.lock")],
        format!("{:x}", Sha256::digest(LOCK))
    );
    assert!(
        rt.report()
            .obligations
            .iter()
            .any(|o| o.contains("adapters/serde_json.rs"))
    );
    let out = tmp.path().join("portable");
    let pkg = to_rust(rt.file("src/lib.rt").unwrap(), "portable").unwrap();
    assert!(!pkg.file("Cargo.toml").unwrap().contains("serde_json"));
    if operations.contains(&"from_value") {
        let body = pkg.file("src/lib.rs").unwrap();
        let reader = body.split("impl CrabsdenJsonRead for ").nth(1).unwrap();
        assert!(reader.lines().all(|l| l.len() < 512), "unformatted reader");
    }
    checks::compile(pkg).unwrap().publish(&out).unwrap();
    let client = tmp.path().join("client");
    fs::create_dir_all(client.join("src")).unwrap();
    fs::write(
        client.join("Cargo.toml"),
        r#"
[package]
name = "client"
version = "0.1.0"
edition = "2024"
[dependencies]
portable = { path = "../portable" }
serde_json = "=1.0.157"
serde = { version = "=1.0.230", features = ["derive"] }
"#,
    )
    .unwrap();
    let app = format!("mod original {{ {source} }}\n")
        + rt.file("adapters/serde_json.rs").unwrap()
        + "\nuse portable::{CrabsdenJsonNumber,CrabsdenJsonValue};\n"
        + assertions;
    fs::write(client.join("src/main.rs"), app).unwrap();
    let result = Command::new(env!("CARGO"))
        .args(["run", "--offline", "--quiet"])
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", tmp.path().join("target"))
        .current_dir(client)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn nested_structs_and_compact_output_match_the_actual_serde_implementation() {
    compare_operations(
        r#"
        use serde::Deserialize as ReadJson;
        use serde_json::{Value as Tree, from_value as decode, to_string as compact};
        use std::path::PathBuf;
        #[derive(ReadJson)]
        #[serde(deny_unknown_fields)]
        struct Packet {
            version: u16,
            readers: Vec<Reader>,
            tag: Option<String>,
        }
        #[derive(ReadJson)]
        struct Reader { dir: PathBuf, ready: bool, code: i8 }
        pub fn inspect(tree: Tree) -> (String, Vec<u8>, Option<(u16, usize, Vec<(PathBuf, bool, i8)>, Option<String>)>) {
            let text = compact(&tree).expect("compact");
            let bytes = serde_json::to_vec(&tree).unwrap();
            let parsed: Option<Packet> = decode(tree).ok();
            (text, bytes, parsed.map(|p| (p.version, p.readers.capacity(), p.readers.into_iter()
                .map(|r| (r.dir, r.ready, r.code)).collect(), p.tag)))
        }
    "#,
        r#"
        use serde_json::json;
        fn main() {
            let row = json!({"dir":"a/雪","ready":true,"code":-128,"extra":"ignored"});
            for value in [
                json!({"version":65535,"readers":[row]}),
                json!({"version":1,"readers":[],"tag":null}),
                json!([0,[["here",false,127]],"ok"]),
                json!([1,[]]), json!([1,[],null,4]),
                json!({"version":1,"extra":false,"readers":[]}),
                json!({"version":65536,"readers":[]}),
                json!({"version":-1,"readers":[]}),
                json!({"version":1.0,"readers":[]}),
                json!({"version":1,"readers":[{"ready":true,"code":1}]}),
                json!({"version":1,"readers":[["dir",1,127]]}),
                json!({"version":1,"readers":[["dir",true,-129]]}),
                json!(null), json!(1e80), json!("\\\n\u{0000}")
            ] {
                let tree=from_serde_json(&value).unwrap();
                assert_eq!(portable::inspect(tree),original::inspect(value));
            }
        }
    "#,
        &["from_value", "to_string", "to_vec"],
    );
}

#[test]
fn conversion_errors_cannot_escape_and_unreviewed_schemas_stop_selection() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path();
    let manifest = format!("{MANIFEST}serde = {{ version=\"1\", features=[\"derive\"] }}\n");
    let base = r#"
        #[derive(serde::Deserialize)]
        pub struct Packet { tag:u16 }
        pub fn inspect(tree:serde_json::Value)->Option<Packet>{
            serde_json::from_value(tree).ok()
        }"#;
    for bad in [
        base.replace("tag:u16","#[serde(default)] tag:u16"),
        base.replace("tag:u16","tag:f64"),
        format!("{base} impl Drop for Packet {{fn drop(&mut self){{panic!(\"observable\")}}}}"),
        base.replace("tag:u16","tag:std::ffi::OsString"),
        base.replace(".ok()",".map_err(|e|e.to_string()).ok()"),
        base.replace(".ok()",".err()"),
        base.replace("from_value(tree)","from_value(tree, 2)"),
        base.replace("tree:serde_json::Value", "tree:serde_json::Value, _: Packet")
            .replace("Option<Packet>", "Option<u16>"),
        base.replace("from_value(tree)", "from_value::<u16>(tree)"),
        "pub fn inspect(x:&str)->String{serde_json::to_string(x).unwrap()}".into(),
        "pub fn inspect(x:&serde_json::Value)->String{serde_json::to_string(x).unwrap_err().to_string()}".into(),
    ] {
        fixture(input,&bad,&manifest,LOCK);
        assert!(project::convert(input,"portable",Some("crate::inspect"),false,None).is_err(),"{bad}");
    }
    for (version, source) in [
        ("1.0.230", base),
        (
            "1.0.23",
            "pub fn inspect(x:&serde_json::Value)->String{serde_json::to_string(x).unwrap()}",
        ),
    ] {
        let changed = LOCK.replace(&format!("version = \"{version}\""), "version = \"0.0.0\"");
        assert_ne!(changed, LOCK);
        fixture(input, source, &manifest, &changed);
        assert!(project::convert(input, "portable", Some("crate::inspect"), false, None).is_err());
    }
    fixture(input, base, &manifest, LOCK);
    assert_eq!(
        project::convert(input, "portable", Some("crate::inspect"), true, None)
            .unwrap_err()
            .code,
        "totality-json"
    );
    let explicit = base.replace("from_value(tree)", "from_value::<Packet>(tree)");
    fixture(input, &explicit, &manifest, LOCK);
    let rt = project::convert(input, "portable", Some("crate::inspect"), false, None).unwrap();
    checks::compile(to_rust(rt.file("src/lib.rt").unwrap(), "portable").unwrap()).unwrap();
}

#[test]
fn round_trip_matches_serde_json_for_nested_pointers_and_number_boundaries() {
    compare(
        SOURCE,
        r#"
use serde_json::{Value,json};
fn check(v:&Value) {
    let tree=from_serde_json(v).unwrap();
    assert_eq!(&to_serde_json(&tree),v);
    assert_eq!(tree.is_null(),v.is_null());
    assert_eq!(tree.is_boolean(),v.is_boolean());
    assert_eq!(tree.is_string(),v.is_string());
    assert_eq!(tree.is_number(),v.is_number());
    assert_eq!(tree.is_u64(),v.is_u64());
    assert_eq!(tree.is_i64(),v.is_i64());
    assert_eq!(tree.is_f64(),v.is_f64());
    assert_eq!(tree.as_u64(),v.as_u64());
    assert_eq!(tree.as_i64(),v.as_i64());
    assert_eq!(tree.as_f64().map(f64::to_bits),v.as_f64().map(f64::to_bits));
    assert_eq!(tree.as_bool(),v.as_bool());
    assert_eq!(tree.as_str(),v.as_str());
    for path in ["", "/", "a", "/missing", "/items", "/items/0", "/items/+0",
        "/items/01", "/items/-", "/items/9999999999999999999999999999999", "/x~1y/~0key", "/~01", "/雪"] {
        assert_eq!(tree.pointer(path).map(to_serde_json),v.pointer(path).cloned());
        for key in ["items", "none", "state", ""] {
            assert_eq!(portable::inspect(&tree,key,path),original::inspect(v,key,path));
        }
    }
}
fn main() {
    for v in [Value::Null,json!(true),json!(false),json!(u64::MAX), json!(i64::MAX),json!(i64::MIN),
              json!(0), json!(-1),json!(1.0),json!(-0.0),json!(0.1),json!(1.0e200),json!(f64::MIN_POSITIVE),
              json!("18446744073709551615"),json!("雪"),json!([]),json!({}),json!([null,{"k":true}])] {
        check(&v);
        check(&json!({"state":"ok","items":[v,null],"x/y":{"~key":"yes"},"":"empty","~1":42,"雪":"snow"}));
    }
    assert!(CrabsdenJsonNumber::from_f64(f64::NAN).is_none());
    assert!(CrabsdenJsonNumber::from_f64(f64::INFINITY).is_none());
}
"#,
    );
}

const PATHS: &str = r#"
use serde_json::{Value, json};
use std::path::Path as FileName;
pub fn inspect(mut target: Value, base: &FileName, files: &[&FileName]) -> Value {
    let rows = files.iter().enumerate().map(|(i, file)| {
        json!({"file": file, "position": format!("entry {i}")})
    }).collect::<Vec<_>>();
    let tag = |title| json!({"name": title});
    target["base"] = json!(base);
    target["entries"]["rows"] = json!({"data": rows, "all": files});
    target["titles"] = Value::Array(vec![tag("first"), tag("second")]);
    target
}
"#;

#[test]
fn paths_collections_and_object_updates_match_serde_json_including_failures() {
    compare(
        PATHS,
        r#"
use serde_json::{Value,json};
use std::path::Path;
use std::panic::catch_unwind;
fn check(value: Value, base: &Path, files: &[&Path], succeeds: bool) {
    let src = catch_unwind(|| original::inspect(value.clone(), base, files));
    let projected = catch_unwind(|| portable::inspect(from_serde_json(&value).unwrap(), base, files));
    assert_eq!(src.is_ok(), succeeds);
    assert_eq!(projected.is_ok(), succeeds);
    if let Ok(expected) = src { assert_eq!(to_serde_json(&projected.unwrap()), expected); }
}
fn main() {
    let base = Path::new("été/雪");
    check(Value::Null, base, &[], true);
    check(json!({"base":false,"entries":{"keep":42}}), base, &[Path::new(""),base], true);
    check(json!({"entries":1}), base, &[], false);
    check(json!([]), base, &[], false);
    #[cfg(unix)] {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        let bad = Path::new(OsStr::from_bytes(b"bad\xff"));
        check(Value::Null, bad, &[], false);
        check(Value::Null, base, &[base, bad], false);
    }
}
"#,
    );
}

#[test]
fn interpolation_rejects_unproven_callback_bindings_and_lookalikes() {
    let tmp = tempfile::tempdir().unwrap();
    for bad in [
        PATHS.replace("std::path::Path", "std::ffi::OsStr"),
        PATHS.replace("use std::path::Path as FileName;", "pub struct FileName;"),
        PATHS.replace("files.iter()", "{ let files = [false]; files }.iter()"),
        PATHS.replace("json!({\"file\"", "let file = false; json!({\"file\""),
        PATHS.replace("target[\"base\"]", "let rows = false; target[\"base\"]"),
        PATHS.replace("tag(\"first\")", "tag(false)"),
        PATHS.replace("target[\"base\"]", "let other = tag; target[\"base\"]"),
        PATHS.replace("target[\"base\"]", "let tag = |t| t; target[\"base\"]"),
    ] {
        assert_ne!(bad, PATHS);
        fixture(tmp.path(), &bad, MANIFEST, LOCK);
        assert!(
            project::convert(tmp.path(), "portable", Some("crate::inspect"), false, None).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn json_tree_requires_pinned_bindings_and_keeps_proof_requests_strict() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let convert = |total| project::convert(root, "portable", Some("crate::inspect"), total, None);
    for manifest in [
        MANIFEST.replace("2024", "2015"),
        MANIFEST.replace(
            "serde_json = \"1\"",
            "serde_json={version='1',features=['arbitrary_precision']}",
        ),
        MANIFEST.replace(
            "serde_json = \"1\"",
            "serde_json={package='lookalike',version='1'}",
        ),
        format!("{MANIFEST}\n[patch.crates-io]\nserde_json={{path='override'}}"),
        format!("{MANIFEST}\n[workspace]"),
        format!("{MANIFEST}\n[features]\ndefault=['serde_json/preserve_order']"),
    ] {
        fixture(root, SOURCE, &manifest, LOCK);
        assert!(convert(false).is_err(), "{manifest}");
    }
    for lock in [
        LOCK.replace("1.0.157", "1.0.999"),
        LOCK.replace("debc07d7854b58df", "0000000000000000"),
        LOCK.replace("registry+https", "override+https"),
        String::new(),
    ] {
        fixture(root, SOURCE, MANIFEST, &lock);
        assert!(convert(false).is_err());
    }
    fixture(root, SOURCE, MANIFEST, LOCK);
    assert_eq!(convert(true).unwrap_err().code, "totality-json");
    fs::write(
        root.join("src/request.json"),
        r#"{"scope":{"roots":["inspect"]}}"#,
    )
    .unwrap();
    assert_eq!(convert(false).unwrap_err().code, "totality-json");
    assert!(
        !project::inspect(root)
            .unwrap()
            .files
            .iter()
            .flat_map(|f| &f.functions)
            .any(|f| f.name == "inspect" && f.eligible)
    );
}

#[test]
fn paths_are_resolved_before_mapping_and_parsing_stays_separate() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let convert = || project::convert(root, "portable", Some("crate::inspect"), false, None);
    for source in [
        "pub fn inspect(v:&serde_json::Value) -> bool { v.is_null() }",
        "mod a {pub use serde_json::Value as Document;} pub fn inspect(v:&a::Document) -> bool { v.as_bool() == Some(true) }",
    ] {
        fixture(root, source, MANIFEST, LOCK);
        let rt = convert().unwrap();
        assert!(
            rt.report()
                .resolution
                .as_ref()
                .unwrap()
                .json_adapter
                .is_some()
        );
        checks::compile(to_rust(rt.file("src/lib.rt").unwrap(), "portable").unwrap()).unwrap();
    }
    fixture(
        root,
        "mod serde_json { pub struct Value; } pub fn inspect(_: &serde_json::Value) {}",
        MANIFEST,
        LOCK,
    );
    let local = convert().unwrap();
    assert!(
        local
            .report()
            .resolution
            .as_ref()
            .unwrap()
            .json_adapter
            .is_none()
    );
    assert!(local.file("adapters/serde_json.rs").is_none());
    for source in [
        "pub fn inspect(s:&str)->serde_json::Value {serde_json::from_str(s).unwrap()}",
        "pub fn inspect(v:&serde_json::Value) -> String {serde_json::to_string_pretty(v).unwrap()}",
        "pub fn inspect(v:&serde_json::Value) -> bool {v.unknown_lookup()}",
        "pub struct CrabsdenJsonNumber; pub fn inspect(v:&serde_json::Value)->CrabsdenJsonNumber { CrabsdenJsonNumber }",
        "pub fn inspect(v:&serde_json::Value<u8>) -> bool {v.is_null()}",
    ] {
        fixture(root, source, MANIFEST, LOCK);
        assert!(convert().is_err(), "{source}");
    }
}
