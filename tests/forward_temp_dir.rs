use crabsden::{checks, forward, to_rattle, to_rust};

#[test]
fn temporary_paths_keep_both_environment_and_filesystem_obligations() {
    let source = r#"
use std::env::temp_dir as location;
pub fn run() -> bool {
    let root = location().join("cache");
    root.join("flag").exists() && ::std::env::temp_dir().is_dir()
}
"#;
    let rt = to_rattle(source, "probe", Some("run"), false, None).unwrap();
    assert!(rt.report().obligations.iter().any(|o| o.contains("TMPDIR")));
    assert_eq!(
        forward::lower(source, Some("run"), true).unwrap_err().code,
        "totality-io"
    );
    checks::compile(to_rust(rt.file("src/lib.rt").unwrap(), "probe").unwrap()).unwrap();
}

#[test]
fn does_not_guess_temporary_path_types() {
    for source in [
        "fn run() { std::env::temp_dir(1).exists(); }",
        "fn run() { std::env::temp_dir::<u8>().exists(); }",
        "fn run() { std::env::current_dir().exists(); }",
        "fn run<std>() { std::env::temp_dir().exists(); }",
        "fn run() { fn temp_dir() -> u8 { 0 } temp_dir().exists(); }",
        "use std::env::temp_dir; fn run(temp_dir: fn() -> u8) { temp_dir().exists(); }",
        "fn run() { let path = std::env::temp_dir(); let path = 1u8; path.exists(); }",
        "trait Different { fn exists(&self) -> bool; } fn run() { std::env::temp_dir().exists(); }",
    ] {
        assert!(
            forward::lower(source, Some("run"), false).is_err(),
            "{source}"
        );
    }
}
