//! A block import of local enum variants is distinct from a module glob.
use crabsden::{Result, checks, package::Package, project, to_rust};
use std::{fs, process::Command};

fn project(source: &str) -> Result<Package> {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("lib.rs");
    fs::write(&file, source).unwrap();
    project::convert(&file, "example", Some("crate::app::run"), false, None)
}

fn checked(source: &str) -> String {
    let package = project(source).unwrap();
    let rust = to_rust(package.file("src/lib.rt").unwrap(), "example").unwrap();
    checks::compile(rust)
        .unwrap()
        .file("src/lib.rs")
        .unwrap()
        .to_owned()
}

#[test]
fn variant_imports_bind_before_their_statement_and_stop_at_block_exit() {
    let source = r#"
        mod model {
            #[derive(Clone, Copy)]
            pub enum Status { None, Ready(u8), Paused }
        }
        mod app {
            use crate::model::Status as Phase;
            pub fn run(input: Option<u8>) -> Option<u8> {
                let n = {
                    let state = match input {
                        Option::None => None,
                        Some(0) => Paused,
                        Some(n) => Ready(n),
                    };
                    use Phase::*;
                    if matches!(state, Paused) { return Option::Some(42); }
                    match state { None => 0, Paused => 1, Ready(n) => n }
                };
                if n == 0 { None } else { Some(n) }
            }
        }
    "#;
    let rust = checked(source);
    assert!(!rust.contains("Phase"));
    let tmp = tempfile::tempdir().unwrap();
    let body = format!(
        r#"
        {source}
        {rust}
        fn main() {{
            for value in [None, Some(0), Some(1), Some(255)] {{
                assert_eq!(app::run(value),run(value));
            }}
        }}
    "#
    );
    fs::write(tmp.path().join("check.rs"), body).unwrap();
    let binary = tmp
        .path()
        .join(format!("check{}", std::env::consts::EXE_SUFFIX));
    let status = Command::new("rustc")
        .env("RUSTUP_TOOLCHAIN", "stable")
        .current_dir(tmp.path())
        .args(["--edition=2024", "--forbid=unsafe_code", "check.rs", "-o"])
        .arg(&binary)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(Command::new(binary).status().unwrap().success());
}

#[test]
fn explicit_owner_paths_retain_module_visibility_checks() {
    let source = r#"
        mod data { pub(crate) enum Switch { Off, On(u8) } }
        mod app {
            pub fn run() -> u8 {
                use super::data::Switch::*;
                match On(3) { Off => 0, On(value) => value }
            }
        }
    "#;
    checked(source);
    assert_eq!(
        project(&source.replace("pub(crate)", "")).unwrap_err().code,
        "module-visibility"
    );
}

#[test]
fn ambiguous_conditional_or_opaque_scopes_stay_closed() {
    for source in [
        "use Unknown::*; Idle",
        "use std::io::*; Idle",
        "use crate::api::*; Idle",
        "use Mode::*; use Other::*; Idle",
        "use Mode::*; { use Other::*; Idle }",
        "use Mode::*; const Idle: u8 = 0; Idle",
        "use Mode::*; { fn Idle() {} Idle() }",
        "use Mode::*; let mut Idle = 0; Idle",
        "use Mode::*; Missing",
        "use Mode::*; Idle::missing()",
        "use Mode::*; foreign!()",
        "#[cfg(unix)] use Mode::*; Idle",
        "use Conditional::*; Idle",
        "use Alias::*; Idle",
    ] {
        let body = format!(
            r#"
            mod api {{ pub trait Implicit {{ fn probe(&self); }} }}
            mod app {{
                enum Mode {{Idle, Ready(u8)}}
                enum Other {{Idle}}
                enum Conditional {{#[cfg(unix)] Idle}}
                type Alias = Mode;
                pub fn run() -> Mode {{ {source} }}
            }}
        "#
        );
        assert!(project(&body).is_err(), "{source}");
    }
}

#[test]
fn no_module_or_parameter_shadowing() {
    let source = "mod app { enum Mode { Idle } pub fn run() -> Mode { use Mode::*; Idle } }";
    checked(source);
    for conflict in [
        source.replace("enum Mode", "fn Idle() {} enum Mode"),
        source.replace("run()", "run(Idle: u8)"),
        source.replace("run()", "run<Mode>()"),
        source.replace("enum Mode", "#[cfg(Clone)] enum Mode"),
    ] {
        assert!(project(&conflict).is_err(), "{conflict}");
    }
}
