//! Exercise caller-supplied Cargo values without reading the migration
//! environment or executing a process from the selected input.
use crabsden::{checks, project, to_rust};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const MANIFEST: &str = "[package]\nname='clockwork-demo'\nversion='0.1.0'\nedition='2024'\n";
fn target(root: &Path, body: &str) -> PathBuf {
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), MANIFEST).unwrap();
    fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
    let test = root.join("tests/probe.rs");
    fs::write(&test, body).unwrap();
    test
}

#[test]
fn only_the_resolved_helper_accepts_the_build_context() {
    let temp = tempfile::tempdir().unwrap();
    let file = target(
        temp.path(),
        r#"
        mod a { pub fn path() -> &'static str { "literal" } }
        mod b { pub fn path() -> &'static str { env!("CARGO_MANIFEST_DIR") } }
        pub fn probe() -> (&'static str, &'static str) { (a::path(), b::path()) }
    "#,
    );
    let package = project::convert(&file, "probe", Some("probe"), false, None).unwrap();
    let resolution = package.report().resolution.as_ref().unwrap();
    let context = resolution.cargo_context.as_ref().unwrap();
    assert!(
        context
            .functions
            .contains(&resolution.renamed["crate::b::path"])
    );
    assert!(context.functions.contains("probe"));
    assert!(!context.functions.contains("path"));
    checks::compile(to_rust(package.file("src/lib.rt").unwrap(), "probe").unwrap()).unwrap();
}

#[test]
fn explicit_static_context_preserves_bindings_repeated_use_and_borrows() {
    let temp = tempfile::tempdir().unwrap();
    let file = target(
        temp.path(),
        r#"
mod data {
    pub fn location() -> &'static &'static str { &env!("CARGO_MANIFEST_DIR") }
}
use data::location as read;
fn choose(default: &str) -> &str {
    let root = *read();
    if root.is_empty() { default } else { root }
}
pub fn probe(s: &str) -> (String, &str, &'static &'static str) {
    let binary = env!("CARGO_BIN_EXE_clockwork-demo");
    let printed = format!("{}/{}:{}", env!("CARGO_MANIFEST_DIR"), binary, binary);
    let _nested = format!("{}", *read());
    (printed, choose(s), read())
}
"#,
    );
    let pk = project::convert(&file, "probe", Some("probe"), false, None).unwrap();
    let evidence = pk.report().resolution.as_ref().unwrap();
    let context = evidence.cargo_context.as_ref().unwrap();
    assert!(evidence.sources.contains_key(Path::new("Cargo.toml")));
    assert_eq!(context.fields["manifest_dir"], "CARGO_MANIFEST_DIR");
    assert_eq!(context.fields["binary"], "CARGO_BIN_EXE_clockwork-demo");
    assert_eq!(
        context
            .functions
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["choose", "location", "probe"]
    );
    let rt = pk.file("src/lib.rt").unwrap();
    assert!(!rt.contains("CARGO_"));
    assert!(!rt.contains(temp.path().to_str().unwrap()));
    assert_eq!(
        project::convert(&file, "probe", Some("probe"), true, None)
            .unwrap_err()
            .code,
        "cargo-contract"
    );
    let rust = to_rust(rt, "probe").unwrap();
    let source = rust.file("src/lib.rs").unwrap();
    let exe = temp.path().join("run");
    let src = temp.path().join("run.rs");
    fs::write(&src, format!("{source}\n") + r#"
fn main() {
    static A: CrabsdenCargo = CrabsdenCargo { manifest_dir: "test path", binary: "tools/clock" };
    static B: CrabsdenCargo = CrabsdenCargo { manifest_dir: "", binary: "b" };
    let s = String::from("fallback");
    assert_eq!(probe(&s, &A), ("test path/tools/clock:tools/clock".into(), "test path", &"test path"));
    assert_eq!(probe(&s, &B), ("/b:b".into(), "fallback", &""));
}
"#).unwrap();
    assert!(
        Command::new("rustc")
            .env("RUSTUP_TOOLCHAIN", "stable")
            .args(["--edition=2024", "-o"])
            .arg(&exe)
            .arg(&src)
            .status()
            .unwrap()
            .success()
    );
    assert!(Command::new(exe).status().unwrap().success());
}

#[test]
fn cargo_and_process_hosts_compose_without_launching_a_command() {
    let dir = tempfile::tempdir().unwrap();
    let file = target(
        dir.path(),
        r#"
use std::process::{Command, Output};
pub fn probe(arg: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_worker")).arg(arg).output().unwrap()
}
"#,
    );
    fs::create_dir(dir.path().join("src/bin")).unwrap();
    fs::write(dir.path().join("src/bin/worker.rs"), "fn main() {}").unwrap();
    let pk = project::convert(&file, "probe", Some("probe"), false, None).unwrap();
    let evidence = pk.report().resolution.as_ref().unwrap();
    assert!(evidence.process_host.is_some());
    assert!(evidence.cargo_context.is_some());
    checks::compile(to_rust(pk.file("src/lib.rt").unwrap(), "probe").unwrap()).unwrap();
}

#[test]
fn refuses_other_variables_missing_targets_shadowing_and_function_escapes() {
    let dir = tempfile::tempdir().unwrap();
    for source in [
        r#"fn probe() -> &'static str { env!("OTHER") }"#,
        r#"fn probe() -> &'static str { env!("CARGO_BIN_EXE_missing") }"#,
        r#"fn probe() -> &'static str { env!("CARGO_MANIFEST_DIR", "custom") }"#,
        r#"fn probe() -> &'static str { env!(concat!("CARGO_", "MANIFEST_DIR")) }"#,
        r#"fn probe() -> &'static str { option_env!("CARGO_MANIFEST_DIR").unwrap() }"#,
        r#"fn probe() -> &'static str { let __crabsden_cargo = ""; env!("CARGO_MANIFEST_DIR") }"#,
        r#"macro_rules! env { ($x:expr) => { "wrong" } } fn probe() -> &'static str { env!("CARGO_MANIFEST_DIR") }"#,
        r#"mod x { #[macro_export] macro_rules! env { ($x:expr) => { "wrong" } } } fn probe() -> &'static str { env!("CARGO_MANIFEST_DIR") }"#,
        r#"fn probe() -> &'static str { fn nested() -> &'static str { env!("CARGO_MANIFEST_DIR") } nested() }"#,
        r#"fn get() -> &'static str { env!("CARGO_MANIFEST_DIR") } fn probe() -> &'static str { let f = get; f() }"#,
        r#"fn probe() -> &'static str { let f = || env!("CARGO_MANIFEST_DIR"); f() }"#,
        r#"fn probe() -> String { format!("{}", (|| env!("CARGO_MANIFEST_DIR"))()) }"#,
        r#"fn probe() { let _s = &mut env!("CARGO_MANIFEST_DIR"); }"#,
        r#"fn probe() { let _s = [0; env!("CARGO_MANIFEST_DIR").len()]; }"#,
        r#"#[test] #[should_panic] fn probe() { assert!(!env!("CARGO_MANIFEST_DIR").is_empty()); }"#,
    ] {
        let file = target(dir.path(), source);
        assert!(
            project::convert(&file, "probe", Some("crate::probe"), false, None).is_err(),
            "{source}"
        );
    }
    let source = r#"fn probe() -> &'static str { env!("CARGO_BIN_EXE_clockwork-demo") }"#;
    let file = target(dir.path(), source);
    fs::write(dir.path().join("src/lib.rs"), source).unwrap();
    assert!(project::convert(dir.path(), "probe", Some("probe"), false, None).is_err());
    fs::write(
        dir.path().join("Cargo.toml"),
        format!("{MANIFEST}autobins=false\n"),
    )
    .unwrap();
    assert!(project::convert(&file, "probe", Some("probe"), false, None).is_err());
}
