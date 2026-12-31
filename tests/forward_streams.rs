use crabsden::{checks, forward, project, to_rattle, to_rust};
use std::fs;

fn compile_projection(text: &str) {
    checks::compile(to_rust(text, "streams").unwrap()).unwrap();
}

#[test]
fn rebound_string_methods_do_not_acquire_stream_imports() {
    let source = r#"
use std::io::{self, Read, BufRead, Write};
fn label(raw: &str) -> Option<usize> {
    let raw = raw.strip_prefix("note=")?;
    let raw = raw.strip_suffix(";")?;
    Some(raw.bytes().count() + raw.lines().count() + raw.split(',').count())
}
"#;
    let lowered = forward::lower(source, Some("label"), true).unwrap();
    assert!(!lowered.rust.contains("std::io"));
    assert!(forward::inspect(source).unwrap()[0].eligible);
    let package = to_rattle(source, "labels", Some("label"), false, None).unwrap();
    compile_projection(package.file("src/lib.rt").unwrap());

    let nested = source.replace(
        "use std::io::{self, Read, BufRead, Write};",
        "use crate::traits::{Read, BufRead};",
    );
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("lib.rs");
    fs::write(
        &root,
        format!("mod traits {{ pub use std::io::{{Read, BufRead}}; }} mod labels {{ {nested} }}"),
    )
    .unwrap();
    let package = project::convert(&root, "labels", Some("labels::label"), true, None).unwrap();
    assert_eq!(
        package.report().resolution.as_ref().unwrap().modules.len(),
        2
    );
    assert!(
        !package
            .file("BUILD.bazel")
            .unwrap()
            .contains("//library/std")
    );
}

#[test]
fn rebinding_to_a_stream_discards_the_prior_string_type() {
    let source = r#"
use std::io::Read as _;
fn decode(value: &str) -> usize {
    let value = std::io::Cursor::new(value.as_bytes());
    value.bytes().count()
}
"#;
    let lowered = forward::lower(source, Some("decode"), false).unwrap();
    assert!(lowered.rust.contains("Read as _"));
    let package = to_rattle(source, "counts", Some("decode"), false, None).unwrap();
    compile_projection(package.file("src/lib.rt").unwrap());
}

#[test]
fn standard_library_dependency_tracks_only_retained_syntax() {
    let input = r#"
use std::io::Cursor;
fn look() -> u64 { Cursor::new([1u8]).position() }
fn value() -> u8 { ::std::cmp::max(1, 2) }
fn emit() { println!("ok"); }
fn heap() -> Vec<u8> { vec![] }
fn check() { assert_eq!(std::cmp::min(1, 2), 1); }
fn core_only() -> &'static str {
    // std::io::Cursor
    core::convert::identity("std::io")
}
"#;
    for selected in ["look", "value", "emit", "heap", "check", "core_only"] {
        let package = to_rattle(input, "streams", Some(selected), false, None).unwrap();
        assert_eq!(
            package
                .file("BUILD.bazel")
                .unwrap()
                .contains("//library/std"),
            selected != "core_only",
            "{selected}"
        );
    }
}

#[test]
fn import_via_namespace_alias_keeps_both_imports() {
    let input = r#"
use bytes::Read as _;
use std::io as bytes;
fn run(mut data: &[u8]) -> bytes::Result<usize> {
    data.read(&mut [0])
}"#;
    let lowered = forward::lower(input, Some("run"), false).unwrap();
    assert!(lowered.rust.contains("use bytes::Read as _;"));
    let package = to_rattle(input, "streams", Some("run"), false, None).unwrap();
    compile_projection(package.file("src/lib.rt").unwrap());
}

#[test]
fn cursor_selection_keeps_implicit_trait_dependencies_and_aliases() {
    let input = r#"
use std::{fs, io::{self as channel, Cursor as Tape, SeekFrom}};
use std::io::Read as _;
use std::io::Write as Emit;
use std::io::Seek as Move;
use std::io::BufRead as _;
fn packet(data: &[u8]) -> channel::Result<Vec<u8>> {
    let mut tape = Tape::new(Vec::new());
    tape.write_all(data)?;
    writeln!(tape, "end")?;
    tape.seek(SeekFrom::Start(0))?;
    let mut byte = [0];
    tape.read_exact(&mut byte)?;
    let mut line = String::new();
    tape.read_line(&mut line)?;
    tape.set_position(tape.position());
    Ok(tape.into_inner())
}
fn host() { let _ = fs::read("file"); }
"#;
    let package = to_rattle(input, "streams", Some("packet"), false, None).unwrap();
    assert!(
        package
            .file("BUILD.bazel")
            .unwrap()
            .contains("//library/std")
    );
    let text = package.file("src/lib.rt").unwrap();
    for expected in ["Read as _", "Write as Emit", "Seek as Move", "BufRead as _"] {
        assert!(text.contains(expected), "{text}");
    }
    assert!(!text.contains("fs"));
    assert!(
        package
            .report()
            .obligations
            .iter()
            .any(|s| s.contains("blocking"))
    );
    compile_projection(text);
}

#[test]
fn module_resolution_retains_a_trait_through_a_renamed_reexport() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("lib.rs");
    fs::write(
        &root,
        r#"
mod api { pub use std::io::Write as Append; }
mod unrelated { pub struct Other; }
mod worker {
    use super::api::Append as _;
    use super::unrelated::Other;
    pub fn record(output: &mut Vec<u8>) -> std::io::Result<()> {
        writeln!(output, "record")
    }
}"#,
    )
    .unwrap();
    let package = project::convert(&root, "streams", Some("worker::record"), false, None).unwrap();
    let text = package.file("src/lib.rt").unwrap();
    assert!(text.contains("Write as _"), "{text}");
    assert_eq!(
        package.report().resolution.as_ref().unwrap().modules.len(),
        3
    );
    compile_projection(text);
    assert_eq!(
        project::convert(&root, "streams", Some("worker::record"), true, None)
            .unwrap_err()
            .code,
        "totality-io"
    );
}

#[test]
fn qualified_bounds_local_imports_and_adapters_round_trip() {
    let input = r#"
fn prefix(mut reader: impl std::io::Read, output: &mut Vec<u8>) -> std::io::Result<usize> {
    reader.read_to_end(output)
}
fn put(output: &mut Vec<u8>, data: &[u8]) -> std::io::Result<usize> {
    use std::io::{IoSlice, Write as _};
    output.write_vectored(&[IoSlice::new(data)])
}
fn first(input: &[u8]) -> Option<std::io::Result<String>> {
    use std::io::{BufRead, Cursor};
    Cursor::new(input).lines().next()
}
"#;
    let package = to_rattle(input, "streams", None, false, None).unwrap();
    compile_projection(package.file("src/lib.rt").unwrap());
}

#[test]
fn stream_dispatch_prevents_totality_even_on_a_second_annotation_pass() {
    for source in [
        "use std::io::Write as _; fn run(v: &mut Vec<u8>) { let _ = v.flush(); }",
        "fn run(mut r: impl std::io::Read) { let _ = r.read(&mut []); }",
        "fn run(v: &mut Vec<u8>) { use std::io::Write; let _ = write!(v, \"ok\"); }",
        "use std::io as port; fn run(v: &mut Vec<u8>) { let _ = port::Write::flush(v); }",
    ] {
        let lowered = forward::lower(source, Some("run"), false).unwrap();
        assert_eq!(
            forward::lower(source, Some("run"), true).unwrap_err().code,
            "totality-io"
        );
        assert_eq!(
            forward::annotate(&lowered, None, true).unwrap_err().code,
            "totality-io"
        );
    }
    let local = "struct Tool; impl Tool { fn flush(&self) {} } fn run(t:Tool){ t.flush(); }";
    forward::lower(local, Some("run"), true).unwrap();
}

#[test]
fn shared_streams_and_locks_keep_their_types_and_effects() {
    for source in [
        "use std::io as port; fn run(){ port::stdin(); }",
        "use std::io::{self, Write}; fn run(){ self::io::stdout(); }",
        "fn run(){ use std::io as port; port::stderr(); }",
        "use std::io; use io as other; fn run(){ other::stdin(); }",
        "use std::io::{self, Write}; fn run() -> io::Result<()> { let mut buf=io::BufWriter::new(io::stdout().lock()); buf.write_all(b\"ok\")?; buf.flush() }",
        "use std::io::{stdin as input,StdinLock}; fn run() -> StdinLock<'static> { input().lock() }",
        "use std::io::Stdin; fn run(reader: &Stdin, text:&mut String) -> std::io::Result<usize>{ reader.read_line(text) }",
        "type Output = std::io::Stderr; struct Report { out: Output } fn run(r:&Report) { let _guard = r.out.lock(); }",
        "fn run() { let mut lines=::std::io::stdin().lines(); let _ = lines.next(); }",
        "fn run() { let _guard=std::io::Stdout::lock(&std::io::stdout()); }",
    ] {
        let package = to_rattle(source, "handles", Some("run"), false, None)
            .unwrap_or_else(|e| panic!("{source}: {e}"));
        assert!(
            package
                .report()
                .obligations
                .iter()
                .any(|o| o.contains("standard stream locks")),
            "{source}"
        );
        assert!(
            package
                .file("BUILD.bazel")
                .unwrap()
                .contains("//library/std")
        );
        compile_projection(package.file("src/lib.rt").unwrap());
        assert_eq!(
            forward::lower(source, Some("run"), true).unwrap_err().code,
            "totality-io",
            "{source}"
        );
    }
}

#[test]
fn stream_locks_require_a_known_receiver() {
    for source in [
        "use std::io::stdout; fn run() {let stdout=||0; stdout().lock();}",
        "fn run(){std::io::stdout().lock().lock();}",
        "fn run(){std::io::stdin().lock::<u8>();}",
        "fn run(){std::io::stderr().lock(1);}",
        "fn run(){std::io::stderr().read_line(&mut String::new());}",
        "fn run(){std::io::stdin().read_line();}",
        "struct Stdin; fn run(input: Stdin) { input.lock(); }",
        "fn run(input:std::io::StdinLock<'_>) {input.lock();}",
        "fn run(input:std::io::Stdin) { let input=4; input.lock(); }",
    ] {
        assert!(
            forward::lower(source, Some("run"), false).is_err(),
            "{source}"
        );
    }
}

#[test]
fn no_namespace_or_method_wildcards() {
    for source in [
        "use std::io as port; fn run(){ port::stdin_session(); }",
        "use std::io::{self, Write}; fn run(){ self::io::stdout_session(); }",
        "fn run(){ use std::io as port; port::stderr_raw(); }",
        "use std::io; use io as other; fn run(){ other::stdin_raw(); }",
        "use std::io; use io as other; fn run(){ other::unknown(); }",
        "use std::io::Cursor as Tape; fn run(){ Tape::unknown(); }",
        "fn run(){ std::io::Read::unknown(); }",
        "fn run(){ std::io::write_all(1, &[]); }",
        "fn run(){ core::io::Cursor::new(&[]); }",
        "fn run(v: &mut Vec<u8>){ v.write_all(&[]); }",
        "fn run(v: &mut Vec<u8>){ {use std::io::Write;} v.flush(); }",
        "fn run(){ std::io::Cursor::new(&[]).read_exact(&mut []); }",
        "use std::io::Seek; fn run(x: u8){ x.read_line(); }",
    ] {
        assert!(
            forward::lower(source, Some("run"), false).is_err(),
            "{source}"
        );
        assert!(!forward::inspect(source).unwrap()[0].eligible, "{source}");
    }
}
