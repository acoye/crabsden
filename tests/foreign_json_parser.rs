//! A terminal parse preserves its validation prefix and the exact error
//! variant. Only synthetic, independently authored code runs in these tests.
use crabsden::{package::Package, project};
use std::{fs, path::Path, process::Command};

const MANIFEST: &str = r#"
[package]
name = "fixture"
edition = "2024"
version = "0.1.0"
[dependencies]
serde = "1"
serde_json = "1"
thiserror = "2"
zip = { version = "4.6", default-features = false, features = ["deflate"] }
"#;

fn lock() -> String {
    let mut lock = include_str!("../runtime/json_parser/source-lock.toml")
        .replace("crabsden-json-parser", "fixture")
        .replace(" \"png\",", " \"thiserror\",");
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
#[derive(Debug, thiserror::Error)]
pub enum Fault {
    #[error("package: {0}")]
    Package(#[from] zip::result::ZipError),
    #[error("syntax: {0}")]
    Syntax(#[from] serde_json::Error),
    #[error("empty")]
    Empty,
}
pub fn decode<Value: serde::de::DeserializeOwned>(data: &[u8]) -> Result<Value, Fault> {
    if data.is_empty() { return Err(Fault::Empty); }
    Ok(serde_json::from_slice(data)?)
}
"#;

fn convert(dir: &Path, source: &str, manifest: &str, lock: &str) -> crabsden::Result<Package> {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/lib.rs"), source).unwrap();
    fs::write(dir.join("Cargo.toml"), manifest).unwrap();
    fs::write(dir.join("Cargo.lock"), lock).unwrap();
    project::convert(dir, "sample", Some("crate::decode"), false, None)
}

fn run(out: &Path, main: &str) {
    fs::write(out.join("src/main.rs"), main).unwrap();
    let result = Command::new(env!("CARGO"))
        .args(["run", "--quiet", "--locked", "--offline"])
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", out.join("build"))
        .current_dir(out)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn callback_observes_validated_bytes_and_keeps_distinct_payload_positions() {
    let t = tempfile::tempdir().unwrap();
    let input = t.path().join("input");
    let pkg = convert(&input, SOURCE, MANIFEST, &lock()).unwrap();
    let p = pkg
        .report()
        .resolution
        .as_ref()
        .unwrap()
        .error_parameter
        .as_ref()
        .unwrap();
    assert!(p.json_from_slice);
    assert_eq!(p.functions, ["crate::decode"]);
    assert_eq!(p.argument, "zip::result::ZipError");
    assert_eq!(p.additional[0].argument, "serde_json::Error");
    assert_eq!(p.omitted_from, ["Package", "Syntax"]);
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("original::decode") && o.contains("DeserializeOwned"))
    );
    assert!(
        pkg.file("adapters/serde_json_parser/Cargo.toml")
            .unwrap()
            .contains("default = [\"zip\"]")
    );
    let generated_lock = pkg.file("adapters/serde_json_parser/Cargo.lock").unwrap();
    assert!(generated_lock.contains("name = \"zip\"\nversion = \"9.0.5\""));
    assert!(generated_lock.contains("name = \"serde\"\nversion = \"1.0.230\""));
    let projected = crabsden::to_rust(pkg.file("src/lib.rt").unwrap(), "sample").unwrap();
    assert!(
        pkg.file("adapters/serde_json_parser/src/lib.rs")
            .unwrap()
            .starts_with(projected.file("src/lib.rs").unwrap())
    );
    let out = t.path().join("projection");
    projected.publish(&out).unwrap();
    run(
        &out,
        r#"
use std::{error::Error, num::{ParseFloatError,ParseIntError}};
type Fault = sample::Fault<ParseFloatError,ParseIntError>;
fn parse(data:&[u8])->Result<u8,ParseIntError> {
    assert!(!data.is_empty());
    std::str::from_utf8(data).unwrap().parse()
}
fn decode(data:&[u8])->Result<u8,Fault>{sample::decode(data,parse)}
fn main(){
    assert_eq!(decode(b"15").unwrap(),15);
    assert!(matches!(decode(b""),Err(Fault::Empty)));
    let error = decode(b"bad").unwrap_err();
    assert!(error.source().unwrap().is::<ParseIntError>());
    assert!(matches!(error,Fault::Syntax(_)));
}
"#,
    );
    assert_eq!(
        project::convert(&input, "sample", Some("crate::decode"), true, None)
            .unwrap_err()
            .code,
        "error-contract"
    );
}

#[test]
fn rejects_ambiguous_dispatch_residuals_and_unverified_ownership() {
    let t = tempfile::tempdir().unwrap();
    for source in [
        format!("mod serde {{}}\n{SOURCE}"),
        format!("mod serde_json {{}}\n{SOURCE}"),
        format!("type Result<A,B> = (A,B);\n{SOURCE}"),
        SOURCE.replace("if data", "let data = &data[1..]; if data"),
        SOURCE.replace("if data", "let __crabsden_parse = 0; if data"),
        SOURCE.replace("if data", "let _v:Option<Value> = None; if data"),
        SOURCE.replace("if data", "let _v = data.first().ok_or(0u8)?; if data"),
        SOURCE.replace("if data", "use other::serde_json; if data"),
        SOURCE.replace(
            "if data",
            "let _code = rustix::io::Errno::NOENT.raw_os_error(); if data",
        ),
        SOURCE.replace("Fault::Empty", "0u8.into()"),
        SOURCE.replace(
            "from_slice(data)?",
            "from_slice(data).map_err(|_| Fault::Empty)?",
        ),
        SOURCE.replace("from_slice(data)?", "from_slice(&data[1..])?"),
        SOURCE.replace("serde::de::DeserializeOwned", "Default"),
        SOURCE.replace("Syntax(#[from]", "Syntax("),
        SOURCE.replace("serde_json::Error", "std::io::Error"),
    ] {
        assert!(
            convert(t.path(), &source, MANIFEST, &lock()).is_err(),
            "{source}"
        );
    }
}

#[test]
fn lone_json_payload_retains_its_original_generic_conversion() {
    let t = tempfile::tempdir().unwrap();
    let source = SOURCE.replace(
        "    #[error(\"package: {0}\")]\n    Package(#[from] zip::result::ZipError),\n",
        "",
    );
    let pkg = convert(t.path(), &source, MANIFEST, &lock()).unwrap();
    let p = pkg
        .report()
        .resolution
        .as_ref()
        .unwrap()
        .error_parameter
        .as_ref()
        .unwrap();
    assert!(p.omitted_from.is_empty() && p.additional.is_empty());
    assert_eq!(p.argument, "serde_json::Error");
    assert!(
        pkg.file("adapters/serde_json_parser/Cargo.toml")
            .unwrap()
            .contains("default = []")
    );
    let source = pkg.file("adapters/serde_json_parser/src/lib.rs").unwrap();
    assert_eq!(source.matches("convert :: From").count(), 1);
}

#[test]
fn rejects_dependency_substitutions_and_parser_feature_changes() {
    let t = tempfile::tempdir().unwrap();
    for manifest in [
        MANIFEST.replace("serde = \"1\"", "serde = {path=\"local\"}"),
        MANIFEST.replace(
            "serde_json = \"1\"",
            "serde_json = {version=\"1\", features=[\"arbitrary_precision\"]}",
        ),
        format!("{MANIFEST}\n[features]\nalternate=[\"serde_json/float_roundtrip\"]"),
    ] {
        assert!(
            convert(t.path(), SOURCE, &manifest, &lock()).is_err(),
            "{manifest}"
        );
    }
    for dependency in ["serde_json", "serde_json 1.0.154"] {
        let hidden = format!(
            "{}\n[[package]]\nname='other'\nversion='1.0.0'\ndependencies=['{dependency}']\n",
            lock()
        );
        assert!(convert(t.path(), SOURCE, MANIFEST, &hidden).is_err());
    }
    for pin in ["1.0.229", "1.0.154", "4.6.1", "2.0.21", "1.0.18", "2.8.3"] {
        assert!(
            convert(t.path(), SOURCE, MANIFEST, &lock().replace(pin, "9.9.9")).is_err(),
            "{pin}"
        );
    }
}

#[test]
#[ignore = "cache the reviewed runtime/json_parser manifest first with cargo fetch --locked"]
fn original_signature_accepts_owned_results_and_restores_both_conversions() {
    let t = tempfile::tempdir().unwrap();
    let out = t.path().join("output");
    convert(&t.path().join("input"), SOURCE, MANIFEST, &lock())
        .unwrap()
        .publish(&out)
        .unwrap();
    run(
        &out.join("adapters/serde_json_parser"),
        r#"
use crabsden_json_parser::original::{decode, Fault};
use std::error::Error;
fn main() {
    assert!(matches!(decode::<String>(b""),Err(Fault::Empty)));
    assert_eq!(decode::<Vec<i32>>(b"[4,5]").unwrap(),[4,5]);
    let bad = decode::<String>(b"true").unwrap_err();
    assert!(bad.source().unwrap().is::<serde_json::Error>());
    let other: Fault = serde_json::from_slice::<String>(b"true").unwrap_err().into();
    assert_eq!(bad.to_string(),other.to_string());
    assert!(matches!(bad,Fault::Syntax(_)));
    let archive: Fault = zip::result::ZipError::FileNotFound.into();
    assert!(matches!(archive,Fault::Package(_)));
}
"#,
    );
}
