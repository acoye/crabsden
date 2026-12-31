use crabsden::crate_target;
use std::{fs, process::Command};

const PAIR: &str = r#"
use std::fmt::{self, Write, Display, Formatter};
struct Row(u32, u32);
impl Display for Row {
    #[total]
    fn fmt_to<Sink: Write>(&self, target: &mut Formatter<'_, Sink>) -> fmt::Result {
        write!(target, "✓{}:{}", self.0, self.1)
    }
    fn fmt(&self, out: &mut Formatter<'_>) -> fmt::Result {
        self.fmt_to(out)
    }
}
"#;

#[test]
fn nested_formatting_propagates_writer_failure_and_keeps_source_offsets() {
    let source = format!(
        "#![deny(unused_imports)]\n{PAIR}{}",
        r#"
struct Card { row: Row }
impl Display for Card {
    fn fmt_to<W: Write>(&self, f: &mut Formatter<'_, W>) -> fmt::Result {
        write!(f, "[{}]", self.row)
    }
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result { self.fmt_to(f) }
}
struct Stop(String);
impl Write for Stop {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if text.contains(':') { return Err(fmt::Error); }
        self.0.push_str(text);
        Ok(())
    }
}
fn proof() -> u8 ensures { result ≡ 2 } { 2 }
fn main() {
    let card = Card { row: Row(19, 41) };
    assert_eq!(format!("{card}"), "[✓19:41]");
    let mut stop = Stop(String::new());
    assert!(write!(&mut stop, "{card}").is_err());
    assert_eq!(stop.0, "[✓19");
    assert_eq!(proof(), 2);
}
"#
    );
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input/src");
    fs::create_dir_all(&input).unwrap();
    fs::write(input.join("main.rt"), &source).unwrap();
    let pkg = crate_target::to_rust(&input.join("main.rt"), "rows", None).unwrap();
    let file = &pkg.report().crate_target.as_ref().unwrap().files["src/main.rt"];
    assert_eq!(file.display_adaptations, Some(2));
    let proof = file.erasures.iter().find(|e| e.kind == "ensures").unwrap();
    assert_eq!(&source[proof.start..proof.end], "ensures { result ≡ 2 }");
    let rust = pkg.file("src/main.rs").unwrap();
    assert!(!rust.contains("fmt_to"));
    assert!(rust.contains(r#"write!(target, "✓{}:{}", self.0, self.1)"#));
    let out = dir.path().join("app");
    pkg.publish(&out).unwrap();
    let run = Command::new(env!("CARGO"))
        .current_dir(out)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
}

#[test]
fn refuses_nonforwarders_and_unchecked_expressions() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("src");
    fs::create_dir_all(&input).unwrap();
    let lib = input.join("lib.rt");
    for source in [
        PAIR.replace("self.fmt_to(out)", "observe(); self.fmt_to(out)"),
        PAIR.replace("self.fmt_to(out)", "self.fmt_to(other)"),
        PAIR.replace("self.0,", "get(self.0),"),
        PAIR.replace("Sink: Write", "Sink: Clone"),
        PAIR.replace("✓{}", "{target}{}"),
        PAIR.replace("write!(target", "write!(other"),
        format!("{PAIR} fn other(r:&Row, f:&mut Formatter<'_>) {{ r.fmt_to(f); }}"),
    ] {
        fs::write(&lib, &source).unwrap();
        let err = crate_target::to_rust(&lib, "rows", None).unwrap_err();
        assert_eq!(err.code, "display", "{source}: {err:?}");
    }
}
