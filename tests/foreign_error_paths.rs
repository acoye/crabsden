//! Selected errors with independent foreign payloads in two local enums.
//! Only the synthetic, projected Rust is executed. No dependency is loaded.
use crabsden::{package::Package, project};
use std::{fs, path::Path, process::Command};

const MANIFEST: &str = r#"
[package]
name = "testdata"
edition = "2024"
version = "0.1.0"
[dependencies]
png = "0.18"
serde_json = "1"
thiserror = "2"
zip = "4.6"
"#;

const LOCK: &str = r#"version = 4
[[package]]
name = "testdata"
version = "0.1.0"
dependencies = ["png","serde_json","thiserror","zip"]
[[package]]
name = "png"
version = "0.18.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "60769b8b31b2a9f263dae2776c37b1b28ae246943cf719eb6946a1db05128a61"
[[package]]
name = "serde_json"
version = "1.0.154"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "e7e9cc8b1b85264074fbcc02a88680c4096b1e47df8f739dceb03bf482f04bd6"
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
[[package]]
name = "zip"
version = "4.6.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "caa8cd6af31c3b31c6631b8f483848b91589021b28fffe50adada48d4f4d2ed1"
"#;

const SOURCE: &str = r#"
use checks::{Reason as Cause, check as verify};
#[derive(Debug, thiserror::Error)]
pub enum Report {
    #[error("bad data: {0}")]
    Data(#[from] Cause),
    #[error("pixel: {0}")]
    Pixel(#[from] png::DecodingError),
    #[error("large")]
    Large,
}
pub fn convert(n: u8) -> Result<u8, Report> {
    let v = verify(n)?;
    finish(v)
}
fn finish(n: u8) -> Result<u8, Report> {
    n.checked_add(1).ok_or(Report::Large)
}
mod checks {
    #[derive(Debug, thiserror::Error)]
    pub enum Reason {
        #[error("stream: {0}")]
        Stream(#[from] std::io::Error),
        #[error("record: {0}")]
        Record(#[from] serde_json::Error),
        #[error("bundle: {0}")]
        Bundle(#[from] zip::result::ZipError),
        #[error("low {0}")]
        Low(u8),
    }
    pub fn check(n:u8) -> Result<u8, Reason> {
        if n == 0 { Err(Reason::Low(n)) } else { Ok(n) }
    }
}
"#;

fn select(dir: &Path, source: &str, manifest: &str, lock: &str) -> crabsden::Result<Package> {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/lib.rs"), source).unwrap();
    fs::write(dir.join("Cargo.toml"), manifest).unwrap();
    fs::write(dir.join("Cargo.lock"), lock).unwrap();
    project::convert(dir, "sample", Some("crate::convert"), false, None)
}

#[test]
fn verified_residual_preserves_inner_arguments_and_separate_outer_payload() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("input");
    let pkg = select(&dir, SOURCE, MANIFEST, LOCK).unwrap();
    let p = pkg
        .report()
        .resolution
        .as_ref()
        .unwrap()
        .error_parameter
        .as_ref()
        .unwrap();
    assert_eq!(p.type_path, "crate::checks::Reason");
    assert_eq!(p.argument, "serde_json::Error");
    assert_eq!(p.additional[0].argument, "zip::result::ZipError");
    assert_eq!(p.omitted_from, ["Record", "Bundle"]);
    assert_eq!(p.wrapper.as_deref(), Some("crate::Report"));
    assert_eq!(p.wrapper_functions, ["crate::convert", "crate::finish"]);
    assert_eq!(
        p.functions,
        ["crate::convert", "crate::finish", "crate::checks::check"]
    );
    let extra = &p.wrapper_payloads[0];
    assert_eq!(extra.argument, "png::DecodingError");
    assert_eq!(extra.variant, "Pixel");
    assert_ne!(extra.parameter, p.parameter);
    assert_ne!(extra.parameter, p.additional[0].parameter);
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("png::DecodingError") && o.contains("Pixel"))
    );
    run_synthetic(
        &pkg,
        r#"
use std::{error::Error, io, num::{ParseFloatError, ParseIntError}, str::ParseBoolError};
type Inner = sample::Reason<ParseFloatError, ParseIntError>;
type Outer = sample::Report<ParseFloatError, ParseIntError, ParseBoolError>;
fn run(n:u8) -> Result<u8, Outer> { sample::convert(n) }
fn main() {
    assert_eq!(run(1).unwrap(), 2);
    assert_eq!(run(255).unwrap_err().to_string(), "large");
    let err = run(0).unwrap_err();
    assert_eq!(err.to_string(), "bad data: low 0");
    assert!(err.source().unwrap().is::<Inner>());
    let inner: Inner = io::Error::other("broken").into();
    let outer: Outer = inner.into();
    assert_eq!(outer.to_string(), "bad data: stream: broken");
    assert!(outer.source().unwrap().source().unwrap().is::<io::Error>());
    let pixel = Outer::Pixel("".parse::<bool>().unwrap_err());
    assert!(pixel.source().unwrap().is::<ParseBoolError>());
    let data: Outer = Inner::Record("".parse::<f32>().unwrap_err()).into();
    assert!(data.source().unwrap().source().unwrap().is::<ParseFloatError>());
    let data: Outer = Inner::Bundle("".parse::<u32>().unwrap_err()).into();
    assert!(data.source().unwrap().source().unwrap().is::<ParseIntError>());
}
"#,
    );
    assert_eq!(
        project::convert(&dir, "sample", Some("crate::convert"), true, None)
            .unwrap_err()
            .code,
        "error-contract"
    );
}

fn run_synthetic(pkg: &Package, checks: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("output");
    crabsden::to_rust(pkg.file("src/lib.rt").unwrap(), "sample")
        .unwrap()
        .publish(&out)
        .unwrap();
    fs::write(out.join("src/main.rs"), checks).unwrap();
    let result = Command::new(env!("CARGO"))
        .current_dir(&out)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", tmp.path().join("build"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn transparent_wrapper_forwards_display_and_the_actual_source() {
    let tmp = tempfile::tempdir().unwrap();
    let source = SOURCE.replace("#[error(\"bad data: {0}\")]", "#[error(transparent)]");
    let pkg = select(tmp.path(), &source, MANIFEST, LOCK).unwrap();
    run_synthetic(
        &pkg,
        r#"
use std::{error::Error, io, num::{ParseFloatError, ParseIntError}, str::ParseBoolError};
type Inner = sample::Reason<ParseFloatError, ParseIntError>;
type Outer = sample::Report<ParseFloatError, ParseIntError, ParseBoolError>;
fn main() {
    let failure: Outer = sample::convert(0).unwrap_err();
    assert_eq!(failure.to_string(), "low 0");
    assert!(failure.source().is_none());
    let nested: Inner = io::Error::other("offline").into();
    let failure: Outer = nested.into();
    assert_eq!(failure.to_string(), "stream: offline");
    assert!(failure.source().unwrap().is::<io::Error>());
}
"#,
    );
}

#[test]
fn slice_result_collection_checks_the_callback_and_the_enclosing_residual() {
    let tmp = tempfile::tempdir().unwrap();
    let source = collection().replace("values", "tail");
    let pkg = select(tmp.path(), &source, MANIFEST, LOCK).unwrap();
    run_synthetic(
        &pkg,
        r#"
use std::{io, num::ParseIntError, str::ParseBoolError};
fn main() {
    let call = sample::convert::<io::Error, ParseIntError, ParseBoolError>;
    assert_eq!(call(&[9]).unwrap(), vec![]);
    assert_eq!(call(&[9,1,3]).unwrap(), vec![2,4]);
    assert_eq!(call(&[9,0,3]).unwrap_err().to_string(), "bad data: low 0");
    assert_eq!(call(&[9,1,255]).unwrap_err().to_string(), "large");
}
"#,
    );
}

fn collection() -> String {
    SOURCE.replace(
        "convert(n: u8) -> Result<u8, Report> {\n    let v = verify(n)?;\n    finish(v)",
        r#"convert(input: &[u8]) -> Result<Vec<u8>, Report> {
    let (_, rest) = input.split_at(1);
    let (tail, _) = rest.split_at(rest.len());
    let values = tail.chunks_exact(1).map(|part| {
        let x = verify(part[0])?;
        if x == 255 { return Err(Report::Large); }
        finish(x)
    }).collect::<Result<Vec<_>, Report>>()?;
    Ok(values)"#,
    )
}

#[test]
fn inner_collection_keeps_its_own_type_parameters() {
    let tmp = tempfile::tempdir().unwrap();
    let source = SOURCE.replace(
        "convert(n: u8) -> Result<u8, Report> {\n    let v = verify(n)?;\n    finish(v)",
        r#"convert(input: &[u8]) -> Result<Vec<u8>, Report> {
    let result = read_values(input)?;
    Ok(result)
}
fn read_values(input: &[u8]) -> Result<Vec<u8>, Cause> {
    let (_, input) = input.split_at(1);
    input.iter().map(|value| verify(*value)).collect::<Result<Vec<_>, Cause>>()"#,
    );
    let pkg = select(tmp.path(), &source, MANIFEST, LOCK).unwrap();
    run_synthetic(
        &pkg,
        r#"
use std::{io, num::ParseIntError, str::ParseBoolError};
fn main() {
    let call = sample::convert::<io::Error, ParseIntError, ParseBoolError>;
    assert_eq!(call(&[1,2,3]).unwrap(), vec![2,3]);
    assert_eq!(call(&[1,0]).unwrap_err().to_string(), "bad data: low 0");
}
"#,
    );
}

#[test]
fn unrelated_callbacks_receivers_and_residuals_are_not_slice_collections() {
    let tmp = tempfile::tempdir().unwrap();
    let source = collection();
    for bad in [
        source.replace("let values =", "let tail = 0u8; let values ="),
        source.replace("let values =", "let tail = input.to_vec(); let values ="),
        source.replace("let values =", "let pending = async { let _ = verify(1)?; Ok::<_, Box<dyn std::error::Error>>(()) }; let values ="),
        source.replace("let (tail, _) = rest.split_at(rest.len());", "let tail = 0u8; { let (tail, _) = rest.split_at(1); }"),
        source.replace("split_at(1)", "split_at_mut(1)"),
        source.replace("chunks_exact(1)", "chunks_exact::<u8>(1)"),
        source.replace("map(|part|", "map(async |part|"),
        source.replace("map(|part|", "map(|part| -> Result<u8, Cause>"),
        source.replace("map(|part|", "filter_map(|part|"),
        source.replace("verify(part[0])?", "verify(part[0]).map_err(Into::into)?"),
        source.replace("finish(x)", "verify(x)"),
        source.replace("finish(x)", "Err(Report::Pixel(x.into()))"),
        source.replace("finish(x)", "Ok(verify(x).unwrap())"),
        source.replace("Result<Vec<_>, Report>", "Result<Vec<_>, Cause>"),
        source.replace("Result<Vec<_>, Report>", "Result<Vec<_>, _>"),
        source.replace("Result<Vec<_>, Report>", "Result<Vec<_>, Box<dyn std::error::Error>>"),
        source.replace("let x = verify", "let _ = || verify(1); let x = verify"),
        format!("trait Alternate {{ fn collect(self); }} {source}"),
        format!("trait Split {{ fn split_at(self); }} {source}"),
        format!("trait Adapter {{ fn map(self); }} {source}"),
    ] {
        assert!(select(tmp.path(), &bad, MANIFEST, LOCK).is_err(), "{bad}");
    }
}

#[test]
fn direct_map_err_requires_the_same_wrapper_edge_in_tail_and_try_positions() {
    let tmp = tempfile::tempdir().unwrap();
    let source = SOURCE
        .replace("verify(n)?", "verify(n).map_err(Report::Data)?")
        .replace(
            "finish(v)",
            "if v == 1 { verify(v).map_err(Report::Data) } else { finish(v) }",
        );
    let pkg = select(tmp.path(), &source, MANIFEST, LOCK).unwrap();
    run_synthetic(
        &pkg,
        r#"
use std::{io, num::ParseIntError, str::ParseBoolError};
fn main() {
    let call = sample::convert::<io::Error, ParseIntError, ParseBoolError>;
    assert_eq!(call(0).unwrap_err().to_string(), "bad data: low 0");
    assert_eq!(call(1).unwrap(),1);
    assert_eq!(call(2).unwrap(),3);
}
"#,
    );
    for bad in [
        source.replace("map_err(Report::Data)", "map_err(Report::Pixel)"),
        source.replace("map_err(Report::Data)", "map_err(Report::from)"),
        source.replace("map_err(Report::Data)", "map_err(|e| Report::Data(e))"),
        source.replace("verify(v).map_err", "finish(v).map_err"),
        source.replace("Data(#[from]", "Data(#[source]"),
        format!("trait Alternate {{ fn map_err(&self); }} {source}"),
    ] {
        assert!(select(tmp.path(), &bad, MANIFEST, LOCK).is_err(), "{bad}");
    }
}

#[test]
fn async_blocks_have_independent_residual_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let nested = SOURCE.replace(
        "let v = verify(n)?;",
        "let _pending = async { let x = verify(n)?; Ok::<_, Box<dyn std::error::Error>>(x) };
         let v = verify(n)?;",
    );
    assert_eq!(
        select(tmp.path(), &nested, MANIFEST, LOCK)
            .unwrap_err()
            .code,
        "unsupported-derive"
    );
    let independent = nested.replace("let x = verify(n)?;", "let x = n;");
    select(tmp.path(), &independent, MANIFEST, LOCK).unwrap();
}

#[test]
fn refuses_missing_edges_wrong_residuals_and_unverified_uses() {
    let tmp = tempfile::tempdir().unwrap();
    for bad in [
        SOURCE.replace("Data(#[from]", "Data(#[source]"),
        SOURCE.replace("Cause),", "std::sync::Arc<Cause>),"),
        SOURCE.replace("verify(n)?", "verify(n).unwrap()"),
        SOURCE.replace("verify(n)?", "verify::<u8>(n)?"),
        SOURCE.replace("verify(n)?", "verify(n).map_err(Into::into)?"),
        SOURCE.replace(
            "let v = verify(n)?;",
            "let other = verify; let v = other(n)?;",
        ),
        SOURCE.replace(
            "let v = verify(n)?;",
            "let mut f = || verify(n); let v = f()?;",
        ),
        SOURCE.replace(
            "let v = verify(n)?;",
            "if n == 0 { return verify(n); } let v = verify(n)?;",
        ),
        SOURCE.replace(
            "let v = verify(n)?;",
            "let _ = std::mem::size_of::<Cause>(); let v = verify(n)?;",
        ),
        SOURCE.replace("Err(Reason::Low(n))", "Err(super::Report::Large)"),
        SOURCE.replace("Err(Reason::Low(n))", "Ok(super::finish(n)?)"),
        SOURCE.replace("Report::Large", "Report::Pixel(n.into())"),
        SOURCE.replace("png::DecodingError", "serde_json::Error"),
        SOURCE.replace("png::DecodingError", "other::DecodingError"),
        SOURCE.replace("Pixel(#[from]", "Pixel(#[source]"),
        format!("mod png {{}} {SOURCE}"),
    ] {
        assert!(select(tmp.path(), &bad, MANIFEST, LOCK).is_err(), "{bad}");
    }
}

#[test]
fn a_test_harness_cannot_supply_a_foreign_type_argument() {
    let tmp = tempfile::tempdir().unwrap();
    let source = format!("{SOURCE}\n#[test] fn exercise() {{ assert!(convert(1).is_ok()); }}");
    select(tmp.path(), &source, MANIFEST, LOCK).unwrap();
    let err =
        project::convert(tmp.path(), "sample", Some("crate::exercise"), false, None).unwrap_err();
    assert_eq!(err.code, "unsupported-derive");
}

#[test]
fn requires_each_independent_direct_dependency_and_lock_pin() {
    let tmp = tempfile::tempdir().unwrap();
    for lock in [
        LOCK.replace("60769b8b", "00000000"),
        LOCK.replace("caa8cd6a", "00000000"),
        LOCK.replace("e7e9cc8b", "00000000"),
        LOCK.replace("0.18.1", "0.18.2"),
        LOCK.replace("\"png\",", ""),
        format!("{LOCK}\n[[package]]\nname='png'"),
    ] {
        assert!(select(tmp.path(), SOURCE, MANIFEST, &lock).is_err());
    }
    for manifest in [
        MANIFEST.replace("png = \"0.18\"", "png = {path='local'}"),
        MANIFEST.replace("png = \"0.18\"", "other = {package='png',version='0.18'}"),
        format!("{MANIFEST}[dev-dependencies]\npng='0.18'"),
    ] {
        assert!(select(tmp.path(), SOURCE, &manifest, LOCK).is_err());
    }
}

const CLASSIFIER: &str = r#"
use std::sync::Arc;
#[derive(Debug, thiserror::Error)]
pub enum Scan {
    #[error("bad input {0}")]
    Text(#[from] serde_json::Error),
    #[error("empty")]
    Empty,
}
#[derive(Debug, thiserror::Error)]
pub enum Decode {
    #[error("bad field {0}")]
    Field(#[from] serde_json::Error),
    #[error("package {0}")]
    Package(#[from] zip::result::ZipError),
}
#[derive(Debug, thiserror::Error)]
#[error("scan {offsets:?}: {why}")]
pub struct Context {
    pub offsets: Vec<u8>,
    #[source]
    pub why: Scan,
}
#[derive(Debug, thiserror::Error)]
pub enum Fault {
    #[error("scan {0}")]
    Direct(#[from] Scan),
    #[error("invalid {0}")]
    Read(#[from] Context),
    #[error(transparent)]
    Unpack(#[from] Decode),
    #[error("missing")]
    Missing,
}
#[derive(Clone, Debug, thiserror::Error)]
pub enum Notice {
    #[error("no data")]
    NoData,
    #[error("details {0}")]
    Details(#[source] Arc<Fault>),
}
pub fn convert(error: Fault) -> Notice {
    match error {
        Fault::Missing => Notice::NoData,
        other => Notice::Details(Arc::new(other)),
    }
}
"#;

#[test]
fn classifiers_share_causes_across_named_contexts_and_clonable_wrappers() {
    let dir = tempfile::tempdir().unwrap();
    let pkg = select(dir.path(), CLASSIFIER, MANIFEST, LOCK).unwrap();
    let p = pkg
        .report()
        .resolution
        .as_ref()
        .unwrap()
        .error_parameter
        .as_ref()
        .unwrap();
    let binding = |path| p.related.iter().find(|b| b.path == path).unwrap();
    assert_eq!(p.type_path, "crate::Scan");
    assert_eq!(binding("crate::Context").arguments, ["serde_json::Error"]);
    let decode = binding("crate::Decode");
    assert_eq!(decode.payloads[0].parameter, p.parameter);
    assert_ne!(decode.payloads[1].parameter, p.parameter);
    assert_eq!(decode.omitted_from, ["Field", "Package"]);
    for path in ["crate::Fault", "crate::Notice", "crate::convert"] {
        assert_eq!(
            binding(path).arguments,
            ["serde_json::Error", "zip::result::ZipError"]
        );
    }
    run_synthetic(
        &pkg,
        r#"
use std::{error::Error, io, num::ParseIntError, sync::Arc};
use sample::{Context, Decode, Fault, Notice, Scan};
type Failure = Fault<io::Error, ParseIntError>;
fn main() {
    let none = sample::convert(Failure::Missing);
    assert_eq!(none.to_string(),"no data");
    let detail = Context {offsets: vec![1,3], why: Scan::from(io::Error::other("syntax"))};
    let msg = sample::convert(Failure::from(detail));
    assert_eq!(msg.to_string(),"details invalid scan [1, 3]: bad input syntax");
    let Notice::Details(first) = &msg else { panic!() };
    let Notice::Details(second) = msg.clone() else { panic!() };
    assert!(Arc::ptr_eq(first,&second));
    assert!(msg.source().unwrap().is::<Arc<Failure>>());
    let left = first.source().unwrap().source().unwrap().source().unwrap();
    assert!(left.is::<io::Error>());
    let right = Failure::from(Decode::Field(io::Error::other("field")));
    assert!(right.source().unwrap().is::<io::Error>());
    let archive = Failure::from(Decode::Package("".parse::<u32>().unwrap_err()));
    assert!(archive.source().unwrap().is::<ParseIntError>());
}
"#,
    );
    assert_eq!(
        project::convert(dir.path(), "sample", Some("crate::convert"), true, None)
            .unwrap_err()
            .code,
        "error-contract"
    );
}

#[test]
fn classifiers_refuse_unknown_dispatch_conversions_and_cause_inspection() {
    let dir = tempfile::tempdir().unwrap();
    for bad in [
        CLASSIFIER.replace("Arc::new(other)", "other.into()"),
        CLASSIFIER.replace(
            "other => Notice::Details(Arc::new(other))",
            "other => Notice::from(other)",
        ),
        CLASSIFIER.replace(
            "Fault::Missing =>",
            "Fault::Unpack(Decode::Field(_)) | Fault::Missing =>",
        ),
        CLASSIFIER.replace("match error {", "let _ = error.to_string(); match error {"),
        CLASSIFIER.replace("match error {", "let _ = || error; match error {"),
        CLASSIFIER.replace(
            "match error {",
            "let _ = format!(\"{error}\"); match error {",
        ),
        CLASSIFIER.replace(
            "match error {",
            "let _ = Result::<(), Fault>::Ok(())?; match error {",
        ),
        CLASSIFIER.replace(
            "match error {",
            "let __CrabsdenCause3 = error; match __CrabsdenCause3 {",
        ),
        CLASSIFIER.replace("zip::result::ZipError", "serde_json::Error"),
        CLASSIFIER.replace("Vec<u8>", "Vec<Scan>"),
        CLASSIFIER.replace("error: Fault", "error: Fault<u8>"),
        CLASSIFIER.replace(
            "other => Notice::Details(Arc::new(other))",
            "other => convert(other)",
        ),
    ] {
        assert!(select(dir.path(), &bad, MANIFEST, LOCK).is_err(), "{bad}");
    }
    for lock in [
        LOCK.replace("caa8cd6a", "00000000"),
        LOCK.replace("e7e9cc8b", "00000000"),
    ] {
        assert!(select(dir.path(), CLASSIFIER, MANIFEST, &lock).is_err());
    }
}
