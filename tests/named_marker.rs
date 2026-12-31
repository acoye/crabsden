use crabsden::{crate_target, reverse::project};
use std::{fs, process::Command};

const SOURCE: &str = r#"
// δ
trait Tagged {}
struct Token;
impl Tagged for Token as Wired {}
impl Tagged for i16 {}
trait Cost {
    ghost amount: { ℕ };
    fn cost() -> u8 ensures { result ≡ amount };
}
impl<X: Tagged> Cost for X {
    ghost amount = { 3 };
    fn cost() -> u8 { 3 }
}
impl Cost for Token {
    ghost amount = { 8 };
    fn cost() -> u8 { 8 }
}
fn read<K: Tagged>() -> u8 ensures { result ≡ 3 } {
    <K as Cost>::cost()
}
fn main() -> u8 {
    if Token::cost() == 8 && read::<Wired>() == 3 && i16::cost() == 3 { 0 } else { 1 }
}
"#;

#[test]
fn explicit_marker_selects_the_blanket_without_changing_default_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("src/main.rt");
    fs::create_dir(input.parent().unwrap()).unwrap();
    fs::write(&input, SOURCE).unwrap();
    let pkg = crate_target::to_rust(&input, "marker", None).unwrap();
    let marker = pkg
        .report()
        .erasures
        .iter()
        .find(|e| e.kind == "named-marker")
        .unwrap();
    assert_eq!(&SOURCE[marker.start..marker.end], "Token as");
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("named marker"))
    );
    let out = dir.path().join("app");
    pkg.publish(&out).unwrap();
    let status = Command::new(env!("CARGO"))
        .current_dir(out)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn rejects_observable_or_unresolved_witnesses() {
    for source in [
        SOURCE.replace("Tagged {}", "Tagged { fn f(); }"),
        SOURCE.replace("struct Token;", "struct Token(u8);"),
        SOURCE.replace("impl Tagged for Token", "pub impl Tagged for Token"),
        SOURCE.replace("{ 3 }\n}", "{ std::mem::size_of::<X>() as u8 }\n}"),
        SOURCE.replace("read::<Wired>()", "other::<Wired>()"),
        SOURCE.replace("read::<Wired>()", "read::<Token>()"),
        format!("{SOURCE} fn escape(v: Wired) {{}}"),
        format!("{SOURCE} fn size() -> usize {{ std::mem::size_of::<Wired>() }}"),
        format!("{SOURCE} fn hidden() {{ inject!(); }}"),
        format!("{SOURCE} #[cfg(test)] fn alternate() {{}}"),
        format!("{SOURCE} impl<T> Other for T {{}}"),
        format!("#![dialect(Rust)]\n{SOURCE}"),
    ] {
        assert_eq!(project(&source).unwrap_err().code, "unsupported-syntax");
    }
    assert_eq!(
        project(&format!("{SOURCE} unsafe fn hidden() {{}}"))
            .unwrap_err()
            .code,
        "unsafe-runtime"
    );
}
