use crabsden::{batch, forward, project};
use std::fs;

#[test]
fn selects_a_standalone_helper_from_mixed_standard_imports() {
    let source = r#"
use ::std::{
    env, fs::{self, File},
    path::{Path as Location, Component},
    fmt::Write as _, // the trait binding is implicit
    process::Command,
};

fn piece(p: &Location) -> Option<&str> {
    match p.components().next()? {
        Component::Normal(name) => name.to_str(),
        _ => None,
    }
}

fn label(p: &Location) -> String {
    let mut result = String::new();
    // Keep this comment and the expression intact.
    write!(result, "{}", piece(p).unwrap_or("?")).unwrap();
    result
}
fn open(p: &Location) -> std::io::Result<File> { File::open(p) }
fn arguments() { let _ = env::args(); }
fn command() { let _ = Command::new("program"); }
"#;
    let lowered = forward::lower(source, Some("label"), true).unwrap();
    assert_eq!(lowered.functions, ["piece", "label"]);
    assert!(lowered.rust.contains("path::{Path as Location, Component}"));
    assert!(lowered.rust.contains("fmt::Write as _"));
    assert!(lowered.rust.contains("use ::std::"));
    assert!(lowered.rust.contains("Keep this comment"));
    assert!(!lowered.rust.contains("Command"));
    assert!(!lowered.rust.contains("fs::"));
    assert!(!lowered.rust.contains("env"));
    assert!(forward::lower(source, None, false).is_err());
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Cargo.toml"), "[package]\nname='demo'").unwrap();
    let script = dir.path().join("helpers.rs");
    fs::write(&script, source).unwrap();
    let stats = batch::migrate(&script, &dir.path().join("pairs"), false).unwrap();
    assert_eq!((stats.converted, stats.failed), (4, 0), "{stats:?}");
    assert!(stats.inventory.files[0].functions[2].eligible);
    assert!(stats.inventory.files[0].functions[3].eligible);
    assert_eq!(stats.inventory.functions, 5);
    assert!(!stats.all_functions_converted);
    assert!(stats.inventory.files[0].resolutions.is_empty());
    assert_eq!(stats.inventory.files[0].functions[1].line, 16);

    fs::create_dir(dir.path().join("anneal")).unwrap();
    fs::write(dir.path().join("anneal/request.json"), "{}").unwrap();
    let error = project::convert(&script, "demo", Some("label"), false, None).unwrap_err();
    assert_eq!(error.code, "anneal-discovery");
}

#[test]
fn rejects_unsupported_paths_hidden_dependencies_and_uncertain_imports() {
    for source in [
        "use std::{path::Path, fs}; fn f(p:&Path) { let _ = fs::hard_link(p, p); }",
        "use std::{path::Path, process::Command as Run}; fn f(_: &Path) {Run::new(\"x\");}",
        "use std::{env, cmp::min}; fn g(){ env::set_current_dir(\".\"); } fn f(){ min(1,2); g(); }",
        "use std::{cmp::min, env}; fn f(){ min(1,2); unsafe {} }",
        "use std::{cmp::min, io::Read as _}; fn f(s:&str){min(1,2); s.bytes();}",
        "use std::{cmp::min, io::BufRead as Trait}; fn f(s:&str){min(1,2); s.lines();}",
        "use std::{cmp::min, env, other::Unknown}; fn f(){ min(1,2); }",
        "use std::{cmp::min, env, fs::*}; fn f(){ min(1,2); }",
        "use std::{cmp::min, env as min}; fn f(){ min(1,2); }",
        "use std::{cmp::min, env}; mod std {} fn f(){ min(1,2); }",
        "use external::{cmp::min, env}; fn f(){ min(1,2); }",
        "#[cfg(unix)] use std::{cmp::min, env}; fn f(){min(1,2);}",
        "pub use std::{cmp::min, process::Command}; fn f(){min(1,2);}",
    ] {
        assert!(
            forward::lower(source, Some("f"), false).is_err(),
            "{source}"
        );
        let functions = forward::inspect(source).unwrap();
        assert!(
            !functions.iter().find(|f| f.name == "f").unwrap().eligible,
            "{source}"
        );
    }
}

#[test]
fn slice_array_chunks_retain_width_and_totality_obligations() {
    let text =
        "fn pieces(x:&mut [u8]) { let _ = x.as_chunks::<2>(); let _ = x.as_chunks_mut::<3>(); }";
    let lowered = forward::lower(text, Some("pieces"), true).unwrap();
    assert_eq!(lowered.rust.trim(), format!("pub {text}"));
    assert!(lowered.obligations.iter().any(|o| o.contains("panic")));
    let invalid = "fn pieces(x: &[u8]) { x.as_chunks_unchecked::<2>(); }";
    assert!(forward::lower(invalid, Some("pieces"), false).is_err());
}
