//! Compile and run only the synthetic Rust projection and trusted host.
use crabsden::{package::Package, project};
use std::{fs, path::Path, process::Command};

const SOURCE: &str = r#"
use std::panic::{catch_unwind as protect, AssertUnwindSafe as Reviewed};
use std::sync::Arc;
#[derive(Debug,thiserror::Error)]
pub enum Cause {
    #[error("bad data")]
    Decode(#[from] png::DecodingError),
}
#[derive(Clone,Debug,thiserror::Error)]
pub enum Failure {
    #[error("rejected")]
    Rejected(#[source] Arc<Cause>),
    #[error("panicked")]
    Panicked,
}
type Outcome<T> = Result<T, Failure>;
type Task<T> = dyn Fn() -> Outcome<T> + Send + Sync;
fn attempt<T>(work:&Task<T>,fallback:&mut usize) -> Outcome<T> {
    let result=protect(Reviewed(|| work())).unwrap_or({ *fallback += 1; Err(Failure::Panicked) });
    if matches!(result,Err(Failure::Rejected(_))) { *fallback+=2; }
    result
}
pub fn run<T>(work:&Task<T>,fallback:&mut usize) -> Outcome<T> {
    attempt(work,fallback)
}
"#;

fn select(dir: &Path, source: &str, total: bool) -> crabsden::Result<Package> {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("Cargo.toml"),"[package]\nname='sample'\nversion='0.1.0'\nedition='2024'\n[dependencies]\nthiserror='2'\npng='0.18'\n").unwrap();
    fs::write(dir.join("src/lib.rs"), source).unwrap();
    project::convert(dir, "synthetic", Some("run"), total, None)
}

fn execute(dir: &Path, source: &str, debug: bool) {
    let src = dir.join("fixture.rs");
    let bin = dir
        .join("fixture")
        .with_extension(std::env::consts::EXE_EXTENSION);
    fs::write(&src, source).unwrap();
    let build = Command::new("rustc")
        .env("RUSTUP_TOOLCHAIN", "stable")
        .args([
            "--edition=2024",
            "--forbid=unsafe_code",
            "-Cpanic=unwind",
            if debug {
                "-Cdebug-assertions=yes"
            } else {
                "-Cdebug-assertions=no"
            },
        ])
        .arg(&src)
        .arg("-o")
        .arg(&bin)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let output = Command::new(bin).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn callback_distinguishes_errors_unwinds_and_eager_fallbacks() {
    let tmp = tempfile::tempdir().unwrap();
    let package = select(tmp.path(), SOURCE, false).unwrap();
    let evidence = package.report().resolution.as_ref().unwrap();
    let host = evidence.unwind_host.as_ref().unwrap();
    assert!(host.functions.contains("run") && host.functions.contains("attempt"));
    let cause = evidence.shared_error.as_ref().unwrap();
    assert_eq!(cause.argument, "crate::Cause");
    assert!(cause.declarations.contains("crate::Outcome"));
    assert_eq!(
        select(tmp.path(), SOURCE, true).unwrap_err().code,
        "totality-unwind"
    );
    assert!(!package.file("src/lib.rt").unwrap().contains("catch_unwind"));
    let projected = package.file("adapters/unwind.rs").unwrap();
    let calls = r#"
fn main(){
    type Cause=std::io::Error;
    let mut count=0;
    let host=CrabsdenRustUnwind;
    assert_eq!(run::<u8,Cause>(&||Ok(7),&mut count,host).unwrap(),7);
    assert_eq!(count,1);
    let original=std::sync::Arc::new(Cause::other("native"));
    let retained=original.clone();
    let err=run::<u8,Cause>(&move ||Err(Failure::Rejected(retained.clone())),&mut count,host).unwrap_err();
    assert_eq!(count,4);
    let copy=err.clone();
    let cause=std::error::Error::source(&copy).unwrap().downcast_ref::<std::sync::Arc<Cause>>().unwrap();
    assert!(std::sync::Arc::ptr_eq(cause,&original));
    assert!(matches!(run::<u8,Cause>(&||panic!("worker"),&mut count,host),Err(Failure::Panicked)));
    assert_eq!(count,5);
}"#;
    execute(tmp.path(), &format!("{projected}\n{calls}"), true);
}

#[test]
fn nested_shared_errors_do_not_require_a_panic_host() {
    let tmp = tempfile::tempdir().unwrap();
    let source = r#"
use std::sync::Arc;
#[derive(Debug,thiserror::Error)]
pub enum Left { #[error("bad data")] Decode(#[from] png::DecodingError) }
#[derive(Debug,thiserror::Error)]
pub enum Right { #[error("short input")] Read(#[from] png::DecodingError) }
#[derive(Debug,thiserror::Error)]
pub enum Cause {
    #[error("first")] First(#[from] Left),
    #[error("second")] Second(#[from] Right),
    #[error("last")] Last(#[from] png::DecodingError),
}
#[derive(Clone,Debug,thiserror::Error)]
pub enum Failure { #[error("rejected")] Rejected(#[source] Arc<Cause>) }
type Outcome<T> = Result<T,Failure>;
pub struct Queue<T>{ entries:Vec<Outcome<T>> }
pub fn run<T>(queue:&mut Queue<T>)->Option<Outcome<T>>{ queue.entries.pop() }
"#;
    let pkg = select(tmp.path(), source, false).unwrap();
    let evidence = pkg.report().resolution.as_ref().unwrap();
    assert!(evidence.unwind_host.is_none());
    assert!(
        evidence
            .shared_error
            .as_ref()
            .unwrap()
            .declarations
            .contains("crate::Queue")
    );
    assert!(pkg.file("adapters/unwind.rs").is_none());
    assert!(select(tmp.path(), source, true).is_err());
}

#[test]
fn reject_hidden_or_changed_unwind_and_payload_boundaries() {
    let tmp = tempfile::tempdir().unwrap();
    for source in [
        SOURCE.replace("protect(Reviewed(|| work()))", "protect(|| work())"),
        SOURCE.replace("protect(Reviewed(|| work()))", "protect(Reviewed(work))"),
        SOURCE.replace("unwrap_or(", "unwrap_or_else(||"),
        SOURCE.replace("let result=", "let __crabsden_unwind=(); let result="),
        SOURCE.replace("let result=", "let __CrabsdenSharedCause=(); let result="),
        SOURCE.replace("attempt(work,fallback)", "(|| attempt(work,fallback))()"),
        SOURCE.replace(
            "attempt(work,fallback)",
            "{let f=attempt; f(work,fallback)}",
        ),
        SOURCE.replace("Rejected(_)", "Rejected(cause)"),
        SOURCE.replace("let result=", "let _:Option<Cause>=None;let result="),
        SOURCE.replace("#[source]", "#[from]"),
    ] {
        assert!(select(tmp.path(), &source, false).is_err(), "{source}");
    }
}

#[test]
fn typed_iterator_and_debug_checks_keep_configuration_and_first_tie() {
    let tmp = tempfile::tempdir().unwrap();
    let source = r#"
use std::collections::BTreeMap;
pub fn run(items:&BTreeMap<u8,u8>,checked:&mut bool) -> Option<u8> {
    debug_assert!({ *checked=true; true }, "check");
    items.iter().filter(|(_,v)| **v>0).min_by_key(|(_,v)| **v).map(|(k,_)|*k)
}"#;
    let pkg = select(tmp.path(), source, false).unwrap();
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("debug_assertions"))
    );
    let rt = pkg.file("src/lib.rt").unwrap();
    assert!(rt.contains("debug_assert"));
    let projection = crabsden::to_rust(rt, "synthetic").unwrap();
    let main = r#"
fn main(){
    let mut checked=false;
    let map=std::collections::BTreeMap::from([(0,0),(2,5),(1,5)]);
    assert_eq!(run(&map,&mut checked),Some(1));
    assert_eq!(checked,cfg!(debug_assertions));
}"#;
    let program = format!("{}\n{main}", projection.file("src/lib.rs").unwrap());
    for debug in [true, false] {
        execute(tmp.path(), &program, debug);
    }
    for bad in [
        source.replace("&BTreeMap<u8,u8>", "&u8"),
        source.replace("min_by_key(", "min_by_key::<u8,_>("),
        source.replace("min_by_key(|(_,v)| **v)", "min_by_key()"),
        source.replace("true }, \"check\"", "true }, \"{}\", env!(\"PRIVATE\")"),
        format!("trait Competing {{fn min_by_key(self);}}\n{source}"),
    ] {
        assert!(select(tmp.path(), &bad, false).is_err(), "{bad}");
    }
}
