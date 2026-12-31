use crabsden::{crate_target, reverse::project};
use std::fs;

const WRITER: &str = r#"
use std::fmt::Write;
#[derive(Drop)]
struct Archive;
impl Write for Archive as Discard {
    fn write_str(&mut self, _: &str) -> std::fmt::Result { Ok(()) }
}
pub fn log(out: &mut dyn Write) -> bool ensures { result ≡ true } {
    out.write_str("message").is_ok()
}
"#;

#[test]
fn isolated_writer_retains_method_and_ordinary_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("src/lib.rt");
    fs::create_dir(input.parent().unwrap()).unwrap();
    fs::write(&input, WRITER).unwrap();
    let pkg = crate_target::to_rust(&input, "writer", None).unwrap();
    let rust = pkg.file("src/lib.rs").unwrap();
    assert!(rust.contains("struct Discard(Archive);"));
    let text = rust.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(text.contains("impl Write for Discard"));
    assert!(!text.contains("impl Write for Archive"));
    assert!(rust.contains("fn write_str(&mut self, _: &str) -> std::fmt::Result { Ok(()) }"));
    assert!(rust.contains("out.write_str(\"message\").is_ok()"));
    let e = pkg
        .report()
        .erasures
        .iter()
        .find(|e| e.kind == "named-writer")
        .unwrap();
    assert_eq!(&WRITER[e.start..e.end], "Archive as");
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("isolated wrapper"))
    );
}

#[test]
fn rejects_receiver_observation_escaped_names_and_other_bodies() {
    for input in [
        WRITER.replace("Ok(())", "let _ = self; Ok(())"),
        WRITER.replace("Ok(())", "let _ = std::mem::size_of::<Self>(); Ok(())"),
        WRITER.replace("Ok(())", "unsafe { Ok(()) }"),
        WRITER.replace("Ok(())", "Err(std::fmt::Error)"),
        WRITER.replace("Result {", "Result ensures { true } {"),
        WRITER.replace("struct Archive;", "struct Archive(u8);"),
        WRITER.replace("impl Write", "pub impl Write"),
        WRITER.replace("std::fmt::Write", "other::Write"),
        WRITER.replace("&mut self", "&self"),
        WRITER.replace("Ok(()) }", "Ok(()) } fn extra() {}"),
        format!("{WRITER} fn f(a: Archive) {{}}"),
        format!("{WRITER} fn f() {{ consume::<Discard>() }}"),
        format!("{WRITER} fn f() {{ assert!(copy::<r#Discard>()); }}"),
        format!("{WRITER} fn f() {{ inject!(); }}"),
        format!("{WRITER} mod std {{}}"),
        format!("{WRITER} use std::fmt::*;"),
        format!("#![dialect(Rust)]\n{WRITER}"),
    ] {
        assert!(project(&input).is_err(), "{input}");
    }
    assert_eq!(
        project(&format!("{WRITER} unsafe fn hidden() {{}}"))
            .unwrap_err()
            .code,
        "unsafe-runtime"
    );
}
