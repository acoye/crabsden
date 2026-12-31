use crabsden::{checks, forward, to_rattle, to_rust};

fn partial_path(source: &str) {
    let selection = forward::lower(source, Some("run"), false).unwrap();
    assert!(selection.needs_std);
    assert!(
        selection
            .obligations
            .iter()
            .any(|o| o.contains("unconfined filesystem"))
    );
    assert_eq!(
        forward::lower(source, Some("run"), true).unwrap_err().code,
        "totality-io"
    );
    assert_eq!(
        forward::annotate(&selection, None, true).unwrap_err().code,
        "totality-io"
    );
    let package = to_rattle(source, "paths", Some("run"), false, None).unwrap();
    checks::compile(to_rust(package.file("src/lib.rt").unwrap(), "paths").unwrap()).unwrap();
}

const TOOL: &str = r#"
use std::path::PathBuf as Location;
struct Pair { left: Location, right: std::path::PathBuf }
impl Pair {
    fn check(left: Location, right: Location) -> bool {
        let pair = Self { left, right };
        for file in [&pair.left, &pair.right] {
            if !file.is_file() { return false; }
        }
        true
    }
}
fn run(a: Location, b: Location) -> bool { Pair::check(a, b) }
"#;

#[test]
fn array_bindings_come_from_the_actual_record_and_each_field() {
    partial_path(TOOL);
    partial_path(&TOOL.replace("let pair = Self", "let pair: Self = Self"));
    partial_path(&TOOL.replace("let pair = Self", "let pair = Pair"));
    partial_path(&TOOL.replace(
        "if !file.is_file()",
        "let file = file.join(\"x\"); if !file.exists()",
    ));
    partial_path(&TOOL.replace("let pair = Self", "type Location = u8; let pair = Self"));
}

#[test]
fn canonicalized_paths_survive_shadowing_and_loop_local_joins() {
    partial_path(
        r#"
use std::{fs as disk, io, path::Path};
fn run(input: &Path) -> io::Result<bool> {
    let input = disk::canonicalize(input)?;
    for item in ["alpha", "beta"] {
        let candidate = input.join(item);
        if candidate.exists() { return Ok(true); }
    }
    Ok(input.join("final").exists())
}
"#,
    );
    partial_path(
        r#"
fn run(input: &str) -> std::io::Result<bool> {
    use ::std::fs::canonicalize as resolve;
    let input = resolve(input)?;
    Ok(input.join("file").exists())
}
"#,
    );
    partial_path(
        r#"
fn run(input: &str) -> std::io::Result<bool> {
    Ok(std::fs::canonicalize(input)?.join("file").exists())
}
"#,
    );
}

#[test]
fn neither_neighbors_nor_shadowed_bindings_supply_missing_type_evidence() {
    for s in [
        TOOL.replace("&pair.right]", "&right_unknown]"),
        TOOL.replace("&pair.right]", "&0u8]"),
        TOOL.replace("if !file", "let file = 0u8; if !file"),
        TOOL.replace("if !file", "let file = pair; if !file"),
        TOOL.replace("if !file", "let file = false; if !file"),
        TOOL.replace("if !file", "if !pair"),
        TOOL.replace("is_file()", "is_file(1)"),
        TOOL.replace("is_file()", "is_file::<u8>()"),
        TOOL.replace("right: std::path::PathBuf", "right: u8"),
        TOOL.replace("struct Pair", "struct Pair<Location>").replace("impl Pair", "impl Pair<u8>"),
        TOOL.replace("let pair = Self { left, right };", "struct Local { left: u8, right: u8 } let pair = Local { left: 0, right: 0 };"),
        TOOL.replace("let pair = Self { left, right };", "let pair = Self { left, right }; let pair = 1u8;"),
        TOOL.replace("true\n", "file.is_file()\n"),
        "trait Different { fn exists(&self) -> bool; } fn run(p: &std::path::PathBuf) { p.exists(); }".into(),
        "fn run(p: &str) -> Option<bool> { fn canonicalize(s: &str) -> Option<u8> { None } Some(canonicalize(p)?.exists()) }".into(),
        "use std::fs as disk; fn run<disk>(p: &str) -> Option<bool> { Some(disk::canonicalize(p)?.exists()) }".into(),
        "fn run<std>(p: &str) -> Option<bool> { Some(std::fs::canonicalize(p)?.exists()) }".into(),
        "fn run<std>(p: &std::path::Path) { for x in [&p] { x.is_file(); } }".into(),
        "fn run(p: &str) { let p = std::fs::canonicalize(p); p.exists(); }".into(),
        "fn run(p: &str) -> std::io::Result<bool> { let p = std::fs::canonicalize(p)?; let p = 2; Ok(p.join(1).exists()) }".into(),
        "use std::fs::canonicalize; fn run(canonicalize: fn(&str) -> Option<u8>) -> Option<bool> { Some(canonicalize(\"f\")?.exists()) }".into(),
        "fn run(p: &str) -> std::io::Result<bool> { Ok(std::fs::canonicalize(p, p)?.exists()) }".into(),
        "fn run(p: &std::path::Path) { p.join().exists(); }".into(),
        "fn run(p: &std::path::Path) { p.exists(1); }".into(),
    ] {
        assert!(forward::lower(&s, Some("run"), false).is_err(), "{s}");
    }
}
