//! File-operation residuals and foreign payload parameters must coexist.
//! Only the synthetic programs defined here are executed.
#![cfg(unix)]
use crabsden::{package::Package, project};
use std::{fs, path::Path, process::Command};

const SOURCE: &str = r#"
use std::io::{self, Read};
use std::fs::File;
use std::path::Path;
use rustix::fs::{open, Mode, OFlags};

#[derive(Debug,thiserror::Error)]
pub enum Fault {
    #[error("stream: {0}")]
    Stream(#[from] io::Error),
    #[error("picture: {0}")]
    Picture(#[from] png::DecodingError),
    #[error("full")]
    Full,
}
pub struct Ledger { pub amount: usize }
impl Ledger {
    fn copy_chunk(&mut self, stream: impl Read, n: u64) -> Result<Vec<u8>, Fault> {
        if n>8 {return Err(Fault::Full);}
        let mut result = Vec::new();
        stream.take(n).read_to_end(&mut result)?;
        self.amount+=result.len();
        Ok(result)
    }
    fn tick(&mut self) -> Result<(), Fault> {
        self.amount+=1;
        Ok(())
    }
}
fn access(path:&Path)->io::Result<File>{
    Ok(open(path,OFlags::RDONLY,Mode::empty())?.into())
}
fn chunk(path:&Path, ledger:&mut Ledger)->Result<Vec<u8>,Fault>{
    let handle=access(path)?;
    let n=handle.metadata()?.len();
    ledger.copy_chunk(&handle,n)
}
pub fn fetch(path:&Path, ledger:&mut Ledger)->Result<Vec<u8>,Fault>{
    let bytes=chunk(path,ledger)?;
    Ok(bytes)
}
pub fn scan(path:&Path, ledger:&mut Ledger)->Result<(),Fault>{
    use rustix::fs::Dir;
    let dir = match access(path) {
        Ok(f) => f,
        Err(failure) => return Err(failure.into()),
    };
    for tick in Dir::read_from(&dir).map_err(io::Error::from)? {
        let tick = tick.map_err(io::Error::from)?;
        if tick.file_name().to_bytes() == b"x" { ledger.tick()?; }
    }
    Ok(())
}
"#;

fn lock() -> String {
    let mut text = include_str!("../runtime/filesystem/Cargo.lock")
        .replace(" \"rustix\",", " \"rustix\",\n \"png\",\n \"thiserror\",");
    text.push_str(
        r#"
[[package]]
name = "png"
version = "0.18.1"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "60769b8b31b2a9f263dae2776c37b1b28ae246943cf719eb6946a1db05128a61"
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
    text
}

fn select(dir: &Path, source: &str, lock: &str, function: &str) -> crabsden::Result<Package> {
    let manifest = format!(
        "{}\npng = \"0.18\"\nthiserror = \"2\"\n",
        include_str!("../runtime/filesystem/Cargo.toml")
    );
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("Cargo.toml"), manifest).unwrap();
    fs::write(dir.join("Cargo.lock"), lock).unwrap();
    fs::write(dir.join("src/lib.rs"), source).unwrap();
    project::convert(dir, "synthetic", Some(function), false, None)
}

#[test]
fn host_and_error_parameters_follow_independent_call_graphs() {
    let temp = tempfile::tempdir().unwrap();
    for (function, method) in [("fetch", "copy_chunk"), ("scan", "tick")] {
        let pkg = select(temp.path(), SOURCE, &lock(), function).unwrap();
        let resolution = pkg.report().resolution.as_ref().unwrap();
        let host = resolution.filesystem_host.as_ref().unwrap();
        let cause = resolution.error_parameter.as_ref().unwrap();
        assert!(host.functions.contains(function) && host.functions.contains("access"));
        assert_eq!(host.functions.contains("chunk"), function == "fetch");
        assert_eq!(
            host.operations.contains("rustix::fs::Dir::read_from"),
            function == "scan"
        );
        assert_eq!(cause.argument, "png::DecodingError");
        assert_eq!(cause.omitted_from, ["Picture"]);
        assert!(
            cause
                .functions
                .contains(&format!("crate::Ledger::{method}"))
        );
        assert!(!cause.functions.contains(&"crate::access".to_owned()));
        assert_eq!(
            project::convert(temp.path(), "synthetic", Some(function), true, None)
                .unwrap_err()
                .code,
            "totality-filesystem"
        );
    }
}

#[test]
fn cannot_guess_a_receiver_io_conversion_or_external_feature_set() {
    let temp = tempfile::tempdir().unwrap();
    for (function, source) in [
        ("fetch", SOURCE.replace("Stream(#[from]", "Stream(")),
        (
            "fetch",
            SOURCE.replace("let n=handle", "let handle=path; let n=handle"),
        ),
        (
            "fetch",
            SOURCE.replace("let n=handle", "let ledger=ledger; let n=handle"),
        ),
        (
            "fetch",
            SOURCE.replace("let mut result", "let stream = stream; let mut result"),
        ),
        (
            "fetch",
            SOURCE.replace(
                "ledger.copy_chunk(&handle,n)",
                "Ledger::copy_chunk(ledger,&handle,n)",
            ),
        ),
        (
            "fetch",
            SOURCE.replace("fn copy_chunk(&mut self", "fn copy_chunk(&self"),
        ),
        (
            "fetch",
            SOURCE.replace("fn copy_chunk(&mut self", "fn copy_chunk<T>(&mut self"),
        ),
        (
            "fetch",
            SOURCE.replace("stream.take(n)", "stream.take::<u64>(n)"),
        ),
        (
            "fetch",
            SOURCE.replace("handle.metadata()?", "path.metadata()?"),
        ),
        (
            "fetch",
            SOURCE.replace("let handle=access(path)?;", "let handle=path; if ledger.amount==0 { let handle=access(path)?;")
                  .replace("ledger.copy_chunk(&handle,n)", "ledger.copy_chunk(&handle,n) } else { let _m=handle.metadata()?; Err(Fault::Full) }"),
        ),
        (
            "fetch",
            SOURCE.replace("let n=handle", "let _unused=Err(1u8)?; let n=handle"),
        ),
        (
            "fetch",
            format!("trait Other {{ fn read_to_end(&self); }}\n{SOURCE}"),
        ),
        (
            "scan",
            SOURCE.replace("failure.into()", "io::Error::other(\"unknown\").into()"),
        ),
        (
            "scan",
            SOURCE.replace("return Err(failure.into())", "None.ok_or(failure.into())?"),
        ),
        (
            "scan",
            SOURCE.replace(
                "return Err(failure.into())",
                "{ let failure=1; return Err(failure.into()); }",
            ),
        ),
        (
            "scan",
            SOURCE.replace(
                "tick.map_err(io::Error::from)?",
                "tick.map_err(|_| Fault::Full)?",
            ),
        ),
    ] {
        assert!(
            select(temp.path(), &source, &lock(), function).is_err(),
            "{source}"
        );
    }
    for reference in ["rustix", "rustix 1.1.6"] {
        let other = format!(
            "{}\n[[package]]\nname='other'\nversion='1.0.0'\ndependencies=['{reference}']\n",
            lock()
        );
        assert!(select(temp.path(), SOURCE, &other, "fetch").is_err());
    }
}

#[test]
#[ignore = "cache the reviewed runtime/filesystem manifest first with cargo fetch --locked"]
fn run_the_native_projection_on_synthetic_success_and_error_paths() {
    let temp = tempfile::tempdir().unwrap();
    for (function, check) in [
        (
            "fetch",
            r#"
        assert_eq!(fetch::<Payload>(path,&mut state,host).unwrap(),b"abc");
        assert_eq!(state.amount,3);
        std::fs::write(path,b"more than eight").unwrap();
        assert!(matches!(fetch::<Payload>(path,&mut state,host),Err(Fault::Full)));
        assert_eq!(state.amount,3);
        let err=fetch::<Payload>(missing,&mut state,host).unwrap_err();
    "#,
        ),
        (
            "scan",
            r#"
        scan::<Payload>(Path::new("."),&mut state,host).unwrap();
        assert_eq!(state.amount,1);
        let err=scan::<Payload>(missing,&mut state,host).unwrap_err();
    "#,
        ),
    ] {
        let out = temp.path().join(function);
        select(&temp.path().join("input"), SOURCE, &lock(), function)
            .unwrap()
            .publish(&out)
            .unwrap();
        let dir = out.join("adapters/rustix");
        let main = format!(
            r#"
use crabsden_filesystem::*;
use std::{{error::Error,path::Path}};
type Payload = std::num::ParseIntError;
fn main() {{
    let path=Path::new("x");
    let missing=Path::new("absent");
    std::fs::write(path,b"abc").unwrap();
    let host=CrabsdenRustix;
    let mut state=Ledger{{amount:0}};
    {check}
    let original=err.source().unwrap().downcast_ref::<std::io::Error>().unwrap();
    assert_eq!(original.kind(),std::io::ErrorKind::NotFound);
    let other=Fault::Picture("".parse::<u32>().unwrap_err());
    assert!(other.source().unwrap().is::<Payload>());
}}
"#
        );
        fs::write(dir.join("src/main.rs"), main).unwrap();
        let result = Command::new(env!("CARGO"))
            .args(["run", "--locked", "--offline", "--quiet"])
            .current_dir(&dir)
            .env("RUSTUP_TOOLCHAIN", "stable")
            .env("CARGO_TARGET_DIR", out.join("build"))
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}
