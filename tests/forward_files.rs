use crabsden::{checks, forward, project, to_rattle, to_rust};
use std::fs;

#[test]
fn file_operations_keep_their_source_and_report_their_limits() {
    let source = r#"
use std::fs::{self as disk, File as Handle};
use std::io::{self, Write};
fn store(path: &str, data: &[u8]) -> io::Result<bool> {
    let mut output = Handle::create(path)?;
    output.write_all(data)?;
    output.sync_all()?;
    let info = output.metadata()?;
    Ok(info.file_type().is_file() && disk::read(path)? == data)
}
"#;
    let package = to_rattle(source, "files", Some("store"), false, None).unwrap();
    let text = package.file("src/lib.rt").unwrap();
    assert!(text.contains("Handle::create(path)?"));
    assert!(text.contains("disk::read(path)?"));
    assert!(
        package
            .file("BUILD.bazel")
            .unwrap()
            .contains("//library/std")
    );
    for term in [
        "special files",
        "unconfined filesystem",
        "effects on failure",
        "blocking I/O",
    ] {
        assert!(
            package
                .report()
                .obligations
                .iter()
                .any(|o| o.contains(term)),
            "{term}"
        );
    }
    checks::compile(to_rust(text, "files").unwrap()).unwrap();
}

#[test]
fn filesystem_is_partial_through_imports_aliases_and_reannotation() {
    for source in [
        "fn f() { let _ = ::std::fs::read_to_string(\"log\"); }",
        "use std::{env, fs}; fn f() { let _ = fs::write(\"log\", \"entry\"); }",
        "use std::fs as dir; use dir::metadata as stat; fn f(p:&str) -> std::io::Result<bool> { Ok(stat(p)?.permissions().readonly()) }",
        "fn f(p:&str) { use std::fs::File as Entry; let _ = Entry::open(p); }",
        "type Stream = std::fs::File; fn f(p:&str) { let _ = <Stream>::create(p); }",
        "fn f(e:&std::fs::DirEntry) -> std::io::Result<bool> { Ok(e.file_type()?.is_dir()) }",
    ] {
        let lowered = forward::lower(source, Some("f"), false).unwrap();
        assert!(lowered.needs_std);
        assert!(
            lowered
                .obligations
                .iter()
                .any(|o| o.contains("special files")),
            "{source}"
        );
        assert!(forward::inspect(source).unwrap()[0].eligible);
        assert!(forward::lower(source, Some("f"), true).is_err(), "{source}");
        assert_eq!(
            forward::annotate(&lowered, None, true).unwrap_err().code,
            "totality-io",
            "{source}"
        );
    }
}

#[test]
fn directory_entries_require_both_results_to_be_handled() {
    let source = r#"
use std::fs::read_dir as entries;
fn f(root: &str) -> std::io::Result<bool> {
    for next in entries(root)? {
        let item = next?;
        if item.file_type()?.is_file() { return Ok(true); }
    }
    Ok(false)
}
"#;
    let package = to_rattle(source, "listing", Some("f"), false, None).unwrap();
    checks::compile(to_rust(package.file("src/lib.rt").unwrap(), "listing").unwrap()).unwrap();
    for invalid in [
        source.replace("entries(root)?", "entries(root)"),
        source.replace("next?", "next"),
        source.replace("file_type()?", "file_type()"),
        source.replace("next?", "next?; let item = 1u8"),
    ] {
        assert_eq!(
            forward::lower(&invalid, Some("f"), false).unwrap_err().code,
            "unresolved-method"
        );
    }
}

#[test]
fn unrelated_imports_add_no_effects_or_totality_restriction() {
    let source = "use std::{cmp::min, fs::File}; fn f()->u8 { min(1,2) }";
    for total in [false, true] {
        let lowered = forward::lower(source, Some("f"), total).unwrap();
        assert!(!lowered.rust.contains("fs"));
        assert!(!lowered.obligations.iter().any(|o| o.contains("filesystem")));
    }
}

#[test]
fn clone_requires_a_file_and_exactly_one_receiver() {
    for expr in [
        "f.try_clone()",
        "std::fs::File::try_clone(f)",
        "<Alias>::try_clone(f)",
    ] {
        let source = format!(
            "type Alias = std::fs::File; fn copy_file(f: &Alias) -> std::io::Result<Alias> {{ {expr} }}"
        );
        let projected = forward::lower(&source, Some("copy_file"), false).unwrap();
        assert!(projected.rust.contains("try_clone"));
        assert!(forward::lower(&source, Some("copy_file"), true).is_err());
    }
    for expr in [
        "f.try_clone(1)",
        "f.try_clone::<u8>()",
        "std::fs::File::try_clone(f, f)",
        "<Alias>::try_clone::<u8>(f)",
    ] {
        let source = format!("type Alias = std::fs::File; fn copy_file(f: &Alias) {{ {expr}; }}");
        assert!(
            forward::lower(&source, Some("copy_file"), false).is_err(),
            "{expr}"
        );
    }
}

#[test]
fn no_wildcards_raw_handles_or_inferred_methods_on_unrelated_values() {
    for source in [
        "fn f() { core::fs::read(\"log\"); }",
        "fn f() { std::fs::read::unknown(); }",
        "use std::fs as dir; fn f() { self::dir::OpenOptions::custom_flags(); }",
        "fn f() { use std::fs as disk; disk::File::from_raw_fd(1); }",
        "use std::fs::File as Handle; type Local = Handle; fn f() { <Local>::try_clone(); }",
        "fn f() { use std::fs::*; }",
        "fn f(x: u8, file: std::fs::File) { x.sync_all(); }",
        "fn f(file: std::fs::File) { let file = 1u8; file.metadata(); }",
        "use std::fs::metadata; fn f(metadata: fn()->Option<u8>) -> Option<bool> { Some(metadata()?.is_file()) }",
        "fn f() { let _ = std::fs::read(env!(\"ROOT\")); }",
        "fn f() { unsafe { std::fs::read(\"log\"); } }",
    ] {
        assert!(
            forward::lower(source, Some("f"), false).is_err(),
            "{source}"
        );
        assert!(!forward::inspect(source).unwrap()[0].eligible, "{source}");
    }
}

#[test]
fn module_reexport_keeps_the_filesystem_boundary_without_running_the_input() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("lib.rs");
    let sentinel = temp.path().join("untouched");
    fs::write(
        &file,
        format!(
            r#"
mod names {{ pub use std::fs as storage; }}
mod worker {{
    use super::names::storage as data;
    pub fn write() {{ let _ = data::write({sentinel:?}, "value"); }}
    pub fn unsupported() {{ let _ = data::File::try_clone(); }}
}}
"#
        ),
    )
    .unwrap();
    let package = project::convert(&file, "files", Some("worker::write"), false, None).unwrap();
    assert!(
        package
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("special files"))
    );
    assert_eq!(
        project::convert(&file, "files", Some("worker::write"), true, None)
            .unwrap_err()
            .code,
        "totality-io"
    );
    assert_eq!(
        project::convert(&file, "files", Some("worker::unsupported"), false, None)
            .unwrap_err()
            .code,
        "unresolved-path"
    );
    assert!(!sentinel.exists());
}
