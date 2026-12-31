use crabsden::{checks, forward, project, to_rattle, to_rust};
use std::fs;

fn round_trip(source: &str, total: bool, terms: &[&str]) {
    let package = to_rattle(source, "host", Some("run"), total, None).unwrap();
    assert!(
        package
            .file("BUILD.bazel")
            .unwrap()
            .contains("//library/std")
    );
    for term in terms {
        assert!(
            package
                .report()
                .obligations
                .iter()
                .any(|o| o.contains(term)),
            "{term}"
        );
    }
    let text = package.file("src/lib.rt").unwrap();
    checks::compile(to_rust(text, "host").unwrap()).unwrap();
}

#[test]
fn read_only_inputs_and_status_values_survive_aliases() {
    round_trip(
        r#"
use std::{env::{self as inputs}, process::ExitCode as Status};
use inputs::var_os as lookup;
fn run(key: &str) -> Status {
    let place = inputs::temp_dir();
    if lookup(key).is_some() && place.is_absolute() {
        Status::SUCCESS
    } else {
        Status::from(2u8)
    }
}
"#,
        true,
        &["startup", "TMPDIR", "success 0"],
    );
    round_trip(
        r#"
fn run() -> usize {
    use ::std::env::args_os as values;
    values().count()
}
"#,
        true,
        &["startup"],
    );
    round_trip(
        r#"
use std::process as system;
fn run() {
    if system::id() == 0 { system::exit(2); }
}
"#,
        false,
        &["process ID", "skips destructors"],
    );
}

#[test]
fn effects_follow_the_actual_selection_and_remain_partial_on_reannotation() {
    for source in [
        "use std::env; fn run() { let _ = env::args(); }",
        "fn run() { use std::env::vars as all; let _ = all(); }",
        "fn run() { let _ = std::env::current_dir(); }",
        "fn run() { let _ = std::env::current_exe(); }",
        "fn run() { let _ = std::env::join_paths([\"x\"]); }",
        "fn run() { ::std::process::exit(2); }",
        "use std::process as proc; fn run() -> u32 { self::proc::id() }",
        "use std::path::Path as P; fn run(p:&P) -> bool { p.is_file() }",
        "use std::path::Path as P; fn run(p:&P) -> bool { P::exists(p) }",
        "fn run(p:&str) -> bool { std::path::Path::new(p).is_dir() }",
        "fn run() { let _ = std::io::BufWriter::new(Vec::new()); }",
        "fn run() { let _ = std::io::read_to_string(std::io::empty()); }",
    ] {
        let selection = forward::lower(source, Some("run"), false).unwrap();
        assert!(!selection.obligations.is_empty(), "{source}");
        assert_eq!(
            forward::lower(source, Some("run"), true).unwrap_err().code,
            "totality-io",
            "{source}"
        );
        assert_eq!(
            forward::annotate(&selection, None, true).unwrap_err().code,
            "totality-io",
            "{source}"
        );
    }
    let pure = "use std::{path::Path, process::exit, env::current_dir}; fn run(p:&Path) -> bool { p.is_relative() }";
    let selection = forward::lower(pure, Some("run"), true).unwrap();
    assert!(selection.obligations.is_empty());
    assert!(!selection.rust.contains("exit"));
    assert!(!selection.rust.contains("current_dir"));
}

#[test]
fn file_options_and_buffers_need_known_receivers() {
    round_trip(
        r#"
use std::fs::{File, set_permissions};
use std::io::{self, BufReader, BufWriter, Write};
fn run(input: &str, output: &str) -> io::Result<u64> {
    let source = File::options().read(true).open(input)?;
    let mut mode = source.metadata()?.permissions();
    mode.set_readonly(true);
    let mut reader = BufReader::new(source);
    let target = File::create_new(output)?;
    let mut writer = BufWriter::with_capacity(4096, target);
    let sent = io::copy(&mut reader, &mut writer)?;
    writer.flush()?;
    set_permissions(output, mode)?;
    Ok(sent)
}
"#,
        false,
        &["blocking", "permissions", "write access"],
    );
    round_trip(
        r#"
fn run(p: &std::path::Path) -> std::io::Result<bool> {
    Ok(p.join("file").metadata()?.file_type().is_file())
}
"#,
        false,
        &["special files"],
    );
    round_trip("fn run(s:String) -> Vec<u8> { s.into_bytes() }", true, &[]);
}

#[test]
fn rejects_mutation_process_launch_and_unknown_suffixes() {
    for source in [
        "fn run() { use std::env; env::set_current_dir(\".\"); }",
        "use std::env::{self as data}; fn run() { data::set_var(\"A\", \"1\"); }",
        "use std::env as data; fn run() { let _ = data::args(); }",
        "fn run() { std::env::remove_var(\"A\"); }",
        "fn run() { let _ = env!(\"A\"); }",
        "fn run() { std::env::args::unknown(); }",
        "fn run() { core::env::args(); }",
        "use std::process as tool; fn run() { tool::Command::new(\"x\"); }",
        "fn run() { use std::process as tool; tool::abort(); }",
        "use std::process::ExitCode as S; type Local = S; fn run() { <Local>::exit_process(); }",
        "fn run() { std::io::BufReader::unknown(); }",
        "fn run(f: std::fs::OpenOptions, v:u8) { v.open(\"a\"); }",
        "fn run() { let b = std::io::BufWriter::new(Vec::new()); let b = 0u8; b.buffer(); }",
        "fn run(s:&str, p:&std::path::Path) { s.is_file(); }",
    ] {
        assert!(
            forward::lower(source, Some("run"), false).is_err(),
            "{source}"
        );
        assert!(!forward::inspect(source).unwrap()[0].eligible, "{source}");
    }
}

#[test]
fn module_reexports_preserve_the_host_boundary() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("lib.rs");
    fs::write(
        &root,
        r#"
mod api { pub use std::{process as sys, env as input}; }
mod user {
    use super::api::{sys as tools, input as vars};
    pub fn run() -> u32 { let _ = vars::args_os(); tools::id() }
    pub fn other() { tools::Command::new("x"); }
    pub fn child() { let _ = tools::Command::new("x").spawn(); }
}
"#,
    )
    .unwrap();
    let select = |name, total| project::convert(&root, "host", Some(name), total, None);
    let package = select("user::run", false).unwrap();
    assert!(
        package
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("process ID"))
    );
    assert_eq!(select("user::run", true).unwrap_err().code, "totality-io");
    let builder = select("user::other", false).unwrap();
    let host = builder
        .report()
        .resolution
        .as_ref()
        .unwrap()
        .process_host
        .as_ref()
        .unwrap();
    assert_eq!(host.functions, ["other"]);
    assert!(
        builder
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("CrabsdenCommand"))
    );
    let rt = builder.file("src/lib.rt").unwrap();
    let emitted = crabsden::to_rust(rt, "host").unwrap();
    assert!(
        emitted
            .file("src/lib.rs")
            .unwrap()
            .contains("impl CrabsdenCommand for ::std::process::Command")
    );
    crabsden::checks::compile(emitted).unwrap();
    assert_eq!(
        select("user::other", true).unwrap_err().code,
        "totality-process"
    );
    assert!(select("user::child", false).is_err());
}
