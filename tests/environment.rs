#![cfg(unix)]
use crabsden::{Result, crate_target, package::Package};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::{ffi::OsStringExt, process::CommandExt};
use std::path::Path;
use std::process::Command;

fn write(root: &Path, file: &str, source: &str) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src").join(file), source).unwrap();
}

fn translate(file: &str, source: &str) -> Result<Package> {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), file, source);
    crate_target::to_rust(dir.path(), "byte_inputs", None)
}

fn count(pkg: &Package) -> Option<usize> {
    let target = pkg.report().crate_target.as_ref().unwrap();
    target.files[&target.root].environment_adaptations
}

// Only run authored fixtures, and always replace both the environment and
// argv[0]. An invalid UTF-8 byte in the program name exercises the raw path.
fn fixture(source: &str) -> (tempfile::TempDir, Command) {
    let package = translate("main.rt", source).unwrap();
    assert!(count(&package).is_some());
    assert!(
        package
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("environment"))
    );
    assert!(!package.file("src/main.rs").unwrap().contains("unsafe"));
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("package");
    package.publish(&output).unwrap();
    let lowered = crate_target::to_rattle_workspace(&output, &output, None, false, false).unwrap();
    assert!(
        lowered
            .report()
            .crate_target
            .as_ref()
            .unwrap()
            .round_trip_compiler
            .is_some()
    );
    let build = Command::new(env!("CARGO"))
        .current_dir(output)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["build", "--locked", "--offline", "--quiet"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let mut child = Command::new(dir.path().join("target/debug/byte_inputs"));
    child
        .current_dir(dir.path())
        .env_clear()
        .arg0(OsString::from_vec(vec![b'q', 255]));
    (dir, child)
}

#[test]
fn try_args_returns_all_strings_or_the_first_invalid_bytes() {
    let (_dir, mut child) = fixture(
        r#"
use std::env;
fn main() -> u8 {
    match env::try_args() {
        Ok(mut words) => {
            if words.len() == 3 && words.next().as_deref() == Some("sample")
                && words.next().as_deref() == Some("") && words.next().as_deref() == Some("λ") { 0 }
            else { 1 }
        }
        Err(e) if e.as_bytes() == &[b'q', 255] => 2,
        Err(e) if e.as_bytes() == &[192, 128] => 3,
        Err(_) => 4,
    }
}
"#,
    );
    assert_eq!(child.output().unwrap().status.code(), Some(2));
    child.arg0("sample").arg("").arg("λ");
    assert!(child.output().unwrap().status.success());
    child
        .arg(OsString::from_vec(vec![192, 128]))
        .arg(OsString::from_vec(vec![255]));
    assert_eq!(child.output().unwrap().status.code(), Some(3));
}

#[test]
fn raw_arguments_survive_iteration_and_private_function_boundaries() {
    let (_dir, mut child) = fixture(
        r#"
use std::env::{self, Args};
fn take(input: &mut Args) -> Option<&'static [u8]> { input.next_bytes() }
fn rest(mut input: Args) -> Vec<u8> {
    let mut bytes = Vec::new();
    while let Some(field) = input.next_bytes() {
        bytes.extend_from_slice(field);
        bytes.push(0);
    }
    bytes
}
fn main() -> u8 {
    let mut input: Args = env::args();
    if input.next_bytes() != Some(&[b'q', 255][..]) { return 1; }
    if ::std::env::args().next_bytes() != Some(&[b'q', 255][..]) { return 2; }
    let Some(initial) = take(&mut input) else { return 3 };
    if input.len() != 3 { return 6; }
    let output = rest(input);
    if initial != &[254, 1] { return 4; }
    if std::io::write_all(1u32, &output).is_err() { return 5; }
    0
}"#,
    );
    let absent = child.output().unwrap();
    assert_eq!(absent.status.code(), Some(3));
    let out = child
        .arg(OsString::from_vec(vec![254, 1]))
        .arg("")
        .arg("part")
        .arg(OsString::from_vec(vec![192, 128, 255]))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"\0part\0\xc0\x80\xff\0");
    assert!(out.stderr.is_empty());
}

#[test]
fn raw_environment_preserves_empty_absent_invalid_and_equals_prefixes() {
    let (_dir, mut child) = fixture(
        r#"
use std::env;
fn lookup() -> Option<&'static [u8]> {
    env::var_bytes(b"DATA\xff")
}
fn main() -> u8 {
    if env::var_bytes(b"").is_some() || env::var_bytes(b"NAME\0").is_some() { return 1; }
    if env::var_bytes(b"MISSING").is_some() { return 2; }
    if env::var_bytes("NAME".as_bytes()) != Some(&b"part=\xfe"[..]) { return 3; }
    if ::std::env::var_bytes(b"NAME=part") != Some(&[254][..]) { return 4; }
    if env::var_bytes(b"NAME=par").is_some() { return 5; }
    if env::var_bytes(b"EMPTY") != Some(&b""[..]) { return 6; }
    if lookup() != Some(&[253, 129][..]) || lookup() != Some(&[253, 129][..]) { return 7; }
    0
}"#,
    );
    let empty = child.output().unwrap();
    assert_eq!(empty.status.code(), Some(3));
    let result = child
        .env("NAME", OsString::from_vec(b"part=\xfe".to_vec()))
        .env("EMPTY", "")
        .env(
            OsString::from_vec(b"DATA\xff".to_vec()),
            OsString::from_vec(vec![253, 129]),
        )
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(result.stdout.is_empty() && result.stderr.is_empty());
}

#[test]
fn preserves_ordinary_iterators_shadowed_modules_and_existing_rust_methods() {
    for source in [
        "pub fn args() -> std::env::Args { std::env::args() }",
        "mod std { pub mod env { pub fn try_args() -> u8 { 1 } } }
         pub fn local() -> u8 { std::env::try_args() }",
        "mod std { pub mod env { pub fn var_bytes(_: &[u8]) -> u8 { 6 } } }
         pub fn key() -> u8 { std::env::var_bytes(b\"TEST\") }",
        "mod local { pub fn var_bytes(_: &[u8]) -> u8 { 3 } } use crate::local as env;
         pub fn key() -> u8 { env::var_bytes(b\"TEST\") }",
        "trait Read { fn next_bytes(&mut self) -> u8; }
         impl Read for std::env::Args { fn next_bytes(&mut self) -> u8 { 9 } }
         pub fn read() -> u8 { let mut v = std::env::args(); v.next_bytes() }",
        "struct Custom; impl Custom { fn next_bytes(&mut self) -> u8 { 6 } }
         pub fn read() -> u8 { let mut x = std::env::args(); let mut x = Custom; x.next_bytes() }",
    ] {
        let pkg = translate("lib.rt", source).unwrap();
        assert_eq!(count(&pkg), None);
        assert_eq!(pkg.file("src/lib.rs").unwrap().trim(), source.trim());
    }
    let mixed = translate(
        "lib.rt",
        "
        pub fn ordinary() -> std::env::Args { std::env::args() }
        pub fn first() -> Option<&'static [u8]> { std::env::args().next_bytes() }
    ",
    )
    .unwrap();
    assert_eq!(count(&mixed), Some(1));
    assert!(
        mixed
            .file("src/lib.rs")
            .unwrap()
            .contains("-> std::env::Args { std::env::args() }")
    );
}

#[test]
fn dynamic_keys_and_exposed_argument_types_need_manual_translation() {
    for source in [
        "pub fn read(key: &[u8]) -> Option<&'static [u8]> { std::env::var_bytes(key) }",
        "pub fn read(mut it: std::env::Args) -> Option<&'static [u8]> { it.next_bytes() }",
    ] {
        assert_eq!(translate("lib.rt", source).unwrap_err().code, "rustc");
    }
}

#[test]
fn external_extension_methods_block_argument_adaptation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let dep = root.join("extra");
    write(
        root,
        "lib.rt",
        "use extra::Read; pub fn read() -> u8 {
        let mut a = std::env::args(); a.next_bytes()
    }",
    );
    write(
        &dep,
        "lib.rt",
        "pub trait Read { fn next_bytes(&mut self) -> u8; }
        impl Read for std::env::Args { fn next_bytes(&mut self) -> u8 { 5 } }",
    );
    let err = crate_target::with_dependencies(
        root,
        "inputs",
        None,
        &BTreeMap::from([("extra".into(), dep)]),
    )
    .unwrap_err();
    assert_eq!(err.code, "environment");
}

#[test]
fn cli_round_trips_byte_readers_and_streams_across_packages() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let dep = root.join("source");
    write(
        &dep,
        "lib.rt",
        r#"
pub fn first() -> Option<&'static [u8]> {
    let mut args = std::env::args();
    args.next_bytes()?;
    args.next_bytes()
}
pub fn all_text() -> bool { std::env::try_args().is_ok() }
"#,
    );
    write(
        root,
        "main.rt",
        r#"
use std::io::{self, Errno};
fn send(data: &[u8]) -> Result<usize, Errno> { io::write(1, data) }
fn main() {
    let default = std::env::var_bytes(b"DEFAULT").unwrap_or(b"");
    let _ = send(source::first().unwrap_or(default));
}
"#,
    );
    let package = crate_target::with_dependencies(
        root,
        "render",
        None,
        &BTreeMap::from([("source".into(), dep)]),
    )
    .unwrap();
    let cargo = root.join("generated");
    package.publish(&cargo).unwrap();
    let lowered = root.join("lowered");
    let out = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .arg("to-rattle")
        .arg(&cargo)
        .args(["--crate", "--workspace-root"])
        .arg(&cargo)
        .arg("--out")
        .arg(&lowered)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let target = &report["crate_target"];
    assert!(target["round_trip_compiler"].is_string());
    assert!(target["dependencies"]["source"]["round_trip_compiler"].is_string());
    assert!(lowered.join("deps/source/src/lib.rt").is_file());
}
