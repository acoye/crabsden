//! Exercise record parsers independently of the untyped Value decoder.
use crabsden::{package::Package, project};
use std::{fs, path::Path, process::Command};

const MANIFEST: &str = r#"
[package]
name = "fixture"
edition = "2024"
version = "0.1.0"
[dependencies]
serde = {version = "1", features = ["derive"]}
serde_json = "1"
thiserror = "2"
"#;

fn lock() -> String {
    // Keep the source fixture on its reviewed legacy serde_json pin.
    let mut lock = include_str!("../runtime/json_owned/Cargo.lock")
        .replace(
            "name = \"serde_json\"\nversion = \"1.0.157\"",
            "name = \"serde_json\"\nversion = \"1.0.154\"",
        )
        .replace(
            "debc07d7854b58dfc9e9b75c1ed833dbc8fa7e5a1458fc0c7e33d217567eb9cc",
            "e7e9cc8b1b85264074fbcc02a88680c4096b1e47df8f739dceb03bf482f04bd6",
        )
        .replace("crabsden-json-owned", "fixture")
        .replace(" \"serde_json\",", " \"serde_json\",\n \"thiserror\",");
    lock.push_str(
        r#"
[[package]]
name = "thiserror"
version = "2.0.21"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "09e52cb86a36cede5cb101bf8908837b3e4c6e5e59fe7fd85c23fb56200d189e"
dependencies = ["thiserror-impl"]
[[package]]
name = "thiserror-impl"
version = "2.0.21"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "fe5197923287db20a58125f0bc85c062f7f2c892de97b18c356f9efb14b28524"
"#,
    );
    lock
}

const SOURCE: &str = r#"
use std::io::Read;
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub code: u16,
    pub docs: Vec<Line>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    pub path: std::path::PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum Fault {
    #[error("bad data: {0}")]
    Input(#[from] serde_json::Error),
    #[error("file: {0}")]
    File(#[from] std::io::Error),
    #[error("rejected")]
    Denied,
}

impl Record {
    pub fn load(reader: impl Read) -> Result<Self, Fault> {
        let mut data = Vec::new();
        reader.take(65).read_to_end(&mut data)?;
        if data.len() > 64 { return Err(Fault::Denied); }
        let record: Self = serde_json::from_slice(&data)?;
        record.check()?;
        Ok(record)
    }

    fn check(&self) -> Result<(), Fault> {
        if self.code == 0 { return Err(Fault::Denied); }
        Ok(())
    }
}

fn build(bytes: &[u8]) -> Record { Record::load(bytes).unwrap() }
pub fn decode(bytes: &[u8]) -> Record { build(bytes) }
"#;

fn convert(dir: &Path, source: &str, manifest: &str, lock: &str) -> crabsden::Result<Package> {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/lib.rs"), source).unwrap();
    fs::write(dir.join("Cargo.toml"), manifest).unwrap();
    fs::write(dir.join("Cargo.lock"), lock).unwrap();
    project::convert(dir, "sample", Some("crate::decode"), false, None)
}

#[test]
fn owned_parse_retains_validation_and_threads_the_same_callback() {
    let t = tempfile::tempdir().unwrap();
    let pkg = convert(t.path(), SOURCE, MANIFEST, &lock()).unwrap();
    let res = pkg.report().resolution.as_ref().unwrap();
    assert!(res.json_operations.contains("from_slice_owned"));
    assert_eq!(res.serde_omissions.len(), 2);
    let p = res.error_parameter.as_ref().unwrap();
    assert_eq!(
        p.functions,
        [
            "crate::Record::load",
            "crate::Record::check",
            "crate::decode",
            "crate::build"
        ]
    );
    assert_eq!(p.argument, "serde_json::Error");
    assert_eq!(p.omitted_from, ["Input"]);
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("original::decode") && o.contains("1.0.230"))
    );
    assert_eq!(
        project::convert(t.path(), "sample", Some("crate::decode"), true, None)
            .unwrap_err()
            .code,
        "totality-json"
    );
}

fn tree_source() -> String {
    let head = SOURCE.split_once("impl Record").unwrap().0;
    format!(
        r#"{head}
use serde_json::Value;
impl Record {{
    pub fn parse(bytes: &[u8]) -> Result<Self, Fault> {{
        let value: Self = serde_json::from_slice(bytes)?;
        Ok(value)
    }}
}}
fn object(lines: Vec<Value>) -> Value {{
    serde_json::json!({{"code":3,"docs":lines}})
}}
pub fn decode(lines: Vec<Value>) -> Record {{
    let bytes = serde_json::to_vec(&object(lines)).unwrap();
    Record::parse(bytes.as_slice()).unwrap()
}}
"#
    )
}

#[test]
fn compact_value_arguments_and_direct_slice_parsers_keep_their_own_boundaries() {
    let t = tempfile::tempdir().unwrap();
    let source = tree_source();
    let pkg = convert(t.path(), &source, MANIFEST, &lock()).unwrap();
    let res = pkg.report().resolution.as_ref().unwrap();
    assert!(res.json_operations.contains("to_vec"));
    assert!(res.json_operations.contains("from_slice_owned"));
    let wrapper = pkg.file("adapters/serde_json_owned/src/lib.rs").unwrap();
    let tokens = wrapper.split_whitespace().collect::<String>();
    assert!(tokens.contains("super::from_serde_json"));
    assert!(tokens.contains("parse_owned::<crate::Record>"));
}

#[test]
fn bridged_tree_inputs_cannot_observe_reallocated_capacity() {
    let t = tempfile::tempdir().unwrap();
    for (before, observation) in [
        ("let bytes =", "let _n = lines.capacity();"),
        ("serde_json::json!", "let _n = Vec::capacity(&lines);"),
        (
            "serde_json::json!",
            "assert_eq!(lines.r#capacity(), lines.len());",
        ),
        (
            "serde_json::json!",
            "if let Value::Array(a) = &lines[0] { let _n = a.capacity(); }",
        ),
        (
            "serde_json::json!",
            "if let Value::String(s) = &lines[0] { assert!(s.capacity() > 0); }",
        ),
    ] {
        let source = tree_source().replace(before, &format!("{observation} {before}"));
        let err = convert(t.path(), &source, MANIFEST, &lock()).unwrap_err();
        assert_eq!(err.code, "json-value", "{observation}: {err:?}");
    }

    // Neither unselected helpers nor ordinary byte inputs cross a tree bridge.
    let extra = format!(
        "{}\nfn other(v: Vec<u8>) -> usize {{ v.capacity() }}",
        tree_source()
    );
    convert(t.path(), &extra, MANIFEST, &lock()).unwrap();
    let bytes = SOURCE.replace(
        "build(bytes) }",
        "let _n = bytes.to_vec().capacity(); build(bytes) }",
    );
    convert(t.path(), &bytes, MANIFEST, &lock()).unwrap();
}

#[test]
fn unverified_features_dispatch_and_residuals_are_rejected() {
    let t = tempfile::tempdir().unwrap();
    for source in [
        format!("mod serde_json {{}}\n{SOURCE}"),
        format!("type Result<A, B> = (A, B);\n{SOURCE}"),
        format!("trait Other {{ fn check(self); }}\n{SOURCE}"),
        format!("trait Other {{ fn read_to_end(self); }}\n{SOURCE}"),
        SOURCE.replace(
            "record.check()?;",
            "record.check().map_err(|_| Fault::Denied)?;",
        ),
        SOURCE.replace("record.check()?;", "let _other = record.check()?;"),
        SOURCE.replace("#[from] serde_json", "serde_json"),
        SOURCE.replace("#[from] std::io", "std::io"),
        SOURCE.replace("take(65)", "take(Some(65).ok_or(Fault::Denied)?)"),
        SOURCE.replace("pub code:", "#[serde(alias = \"tag\")] pub code:"),
        SOURCE.replace("pub code:", "#[serde(default)] pub code:"),
        SOURCE.replace("pub code: u16", "pub code: serde_json::Value"),
        SOURCE.replace("deny_unknown_fields", "default"),
        SOURCE.replace("from_slice(&data)", "from_slice(&data[1..])"),
        SOURCE.replace("decode(bytes", "decode(ref bytes"),
        SOURCE.replace(
            "let mut data",
            "let __crabsden_parse_owned = 1; let mut data",
        ),
    ] {
        assert!(
            convert(t.path(), &source, MANIFEST, &lock()).is_err(),
            "unexpectedly admitted {source}"
        );
    }
    let feature = MANIFEST.replace(
        "serde_json = \"1\"",
        "serde_json = {version=\"1\", features=[\"float_roundtrip\"]}",
    );
    assert!(convert(t.path(), SOURCE, &feature, &lock()).is_err());
    let owner = format!(
        "{}\n[[package]]\nname='other'\nversion='1.0.0'\ndependencies=['serde_json 1.0.154']\n",
        lock()
    );
    assert!(convert(t.path(), SOURCE, MANIFEST, &owner).is_err());
}

#[test]
fn os_string_bytes_retain_the_borrow() {
    let source = "pub fn raw(path:&std::path::Path)->&[u8]{ path.as_os_str().as_encoded_bytes() }";
    let p = crabsden::to_rattle(source, "sample", Some("raw"), false, None).unwrap();
    let rust = crabsden::to_rust(p.file("src/lib.rt").unwrap(), "sample").unwrap();
    assert!(
        rust.file("src/lib.rs")
            .unwrap()
            .contains("as_encoded_bytes")
    );
    assert!(
        crabsden::to_rattle(
            &source.replace("as_encoded_bytes", "as_private_bytes"),
            "sample",
            Some("raw"),
            false,
            None
        )
        .is_err()
    );
}

#[test]
#[ignore = "cache runtime/json_owned with cargo fetch --locked first"]
fn native_binding_preserves_strict_parse_errors_and_io_sources() {
    let t = tempfile::tempdir().unwrap();
    let pkg = convert(&t.path().join("input"), SOURCE, MANIFEST, &lock()).unwrap();
    let out = t.path().join("out");
    pkg.publish(&out).unwrap();
    let dir = out.join("adapters/serde_json_owned");
    fs::write(
        dir.join("src/main.rs"),
        r###"
use crabsden_json_owned::{Record, original::{Fault,parse_owned,decode}};
use std::{error::Error,io,path::Path};
struct Broken;
impl io::Read for Broken {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize>{Err(io::Error::other("offline"))}
}
fn main(){
    let input = r#"{"code":1,"docs":[{"path":"café"}]}"#.as_bytes();
    assert_eq!(decode(input).docs[0].path,Path::new("café"));
    for bytes in [
        r#"{"code":1,"code":2,"docs":[]}"#,
        r#"{"code":1,"docs":[],"extra":false}"#,
        r#"{"code":1,"docs":[{"path":"ok","extra":3}]}"#,
        r#"{"code":1,"docs":[{"path":"x","path":"y"}]}"#,
        r#"{"code":-1,"docs":[]}"#,
        r#"{"code":1}"#,
        "{\n",
    ] {
        let expected = serde_json::from_slice::<Record>(bytes.as_bytes()).err().unwrap();
        let err = Record::load(bytes.as_bytes(),parse_owned::<Record>).err().unwrap();
        assert!(err.source().unwrap().is::<serde_json::Error>());
        let Fault::Input(actual) = err else { panic!() };
        assert_eq!(actual.to_string(),expected.to_string());
        assert_eq!((actual.line(),actual.column()),(expected.line(),expected.column()));
        assert!(matches!(Fault::from(actual),Fault::Input(_)));
    }
    let err=Record::load(Broken,parse_owned::<Record>).err().unwrap();
    assert!(err.source().unwrap().is::<io::Error>());
    assert!(matches!(err,Fault::File(_)));
    for bytes in [br#"{"code":0,"docs":[]}"#.as_slice(),&[0;65]] {
        assert!(matches!(Record::load(bytes,parse_owned::<Record>),Err(Fault::Denied)));
    }
}
"###,
    )
    .unwrap();
    let result = Command::new(env!("CARGO"))
        .args(["run", "--quiet", "--locked", "--offline"])
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.join("build"))
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
