use crabsden::{checks, forward, to_rattle, to_rust};

fn round_trip(source: &str) {
    let package = to_rattle(source, "result_match", Some("run"), false, None).unwrap();
    assert!(
        package
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("unconfined filesystem"))
    );
    assert_eq!(
        forward::lower(source, Some("run"), true).unwrap_err().code,
        "totality-io"
    );
    checks::compile(to_rust(package.file("src/lib.rt").unwrap(), "result_match").unwrap()).unwrap();
}

#[test]
fn file_evidence_survives_distinct_guarded_and_unconditional_error_returns() {
    round_trip(
        r#"
use std::fs::File as Handle;
use std::io;
pub fn run(input: &str) -> io::Result<bool> {
    let mut opened = match Handle::open(input) {
        Ok(resource) => resource,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Ok(false),
        Err(other) => return Err(other),
    };
    let attr = opened.metadata().map_err(|e| e)?;
    Ok(attr.is_file())
}
"#,
    );
}

#[test]
fn matches_preserve_the_specific_success_type_with_either_arm_order() {
    round_trip(
        r#"
pub fn run(input: &str) -> bool {
    use std::fs::metadata as lookup;
    let info = match lookup(input) { Err(..) => return false, Ok(info) => info };
    info.is_file()
}
"#,
    );
    round_trip(
        r#"
pub fn run() -> bool {
    let dir = match ::std::env::current_dir() { Ok(path) => path, Err(_) => return false };
    dir.is_dir()
}
"#,
    );
}

#[test]
fn only_the_exact_success_binding_may_continue() {
    for arms in [
        "Ok(file) => other, Err(_) => return",
        "Ok(file) => { let file = other; file }, Err(_) => return",
        "Ok(ref file) => file, Err(_) => return",
        "Ok(file) if true => file, Err(_) => return",
        "Ok(file) => file, Err(_) if true => return",
        "Ok(file) => file, Err(_) => other",
        "Ok(file) => file, Err(_) if true => other, Err(_) => return",
        "Ok(file) => file, _ => return",
        "Ok(file) => file, Err(_) => || return",
        "Ok(file) => file, Ok(alt) => alt, Err(_) => return",
        "Other(file) => file, Err(_) => return",
        "Ok(file) => file, Err(0) => return",
    ] {
        let source = format!(
            "fn run(other: u8) {{ let f = match std::fs::File::open(\"a\") {{ {arms} }}; f.metadata(); }}"
        );
        assert!(
            forward::lower(&source, Some("run"), false).is_err(),
            "{arms}"
        );
    }
}

#[test]
fn shadowed_variants_unknown_producers_and_other_receivers_are_not_evidence() {
    let source = r#"
use std::fs::File;
fn run() {
    let f = match File::open("a") { Ok(file) => file, Err(_) => return };
    f.metadata();
}
"#;
    for altered in [
        format!("struct Ok(u8); {source}"),
        format!("struct Err(u8); {source}"),
        format!("const file: u8 = 0; {source}"),
        format!("use std::time::UNIX_EPOCH as file; {source}"),
        source.replace("let f =", "use std::time::UNIX_EPOCH as file; let f ="),
        source.replace("let f =", "use std::io::Error as Ok; let f ="),
        source.replace("run()", "run<File>()"),
        source
            .replace("File::open", "std::fs::File::open")
            .replace("run()", "run<std>()"),
        source.replace("let f =", "struct File; let f ="),
        source.replace("let f =", "let Ok = 1u8; let f ="),
        source.replace("File::open", "File::open::<u8>"),
        source.replace("File::open", "::File::open"),
        source.replace("File::open", "unknown"),
        source.replace("File::open", "std::fs::metadata"),
        source.replace("File::open(\"a\")", "File::open()"),
        source.replace("File::open(\"a\")", "File::open(\"a\").ok()"),
        source.replace("f.metadata()", "let f = 1u8; f.metadata()"),
    ] {
        assert!(
            forward::lower(&altered, Some("run"), false).is_err(),
            "{altered}"
        );
    }
}

#[test]
fn a_local_callable_can_hide_the_imported_result_producer() {
    let source = r#"
use std::fs::metadata as lookup;
fn run(lookup: fn(&str) -> Result<u8, ()>) {
    let attr = match lookup("input") { Ok(attr) => attr, Err(_) => return };
    attr.is_file();
}
"#;
    assert!(forward::lower(source, Some("run"), false).is_err());
}
