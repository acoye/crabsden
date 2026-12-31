use crabsden::{batch, checks, forward, project, to_rattle, to_rust};
use std::{fs, process::Command};

#[test]
fn selects_block_siblings_without_importing_their_module_namesakes() {
    let source = r#"
const START: u16 = 10;
const BASE: u16 = 900;
fn label() { unrelated!(); }
fn widen(x: u8) -> u16 { u16::from(x) }

#[rustfmt::skip]
fn score(x: u8) -> u16 {
    let item = label(pass(x));
    type Points = u16;
    struct Rating(Points);
    enum Choice { First(Rating) }
    static BASE: Points = START;
    fn label(x: u8) -> Choice { Choice::First(Rating(widen(x) + BASE)) }
    fn pass<T>(value: T) -> T { value }
    match item { Choice::First(Rating(n)) => n }
}
"#;
    let selected = forward::lower(source, Some("score"), true).unwrap();
    assert_eq!(selected.functions, ["widen", "score"]);
    assert!(selected.rust.contains("#[rustfmt::skip]\npub fn score"));
    assert!(selected.rust.contains("const START"));
    assert!(!selected.rust.contains("unrelated") && !selected.rust.contains("900"));
    assert!(
        selected
            .obligations
            .iter()
            .any(|o| o.contains("block-local"))
    );
    let package = to_rattle(source, "ratings", Some("score"), true, None).unwrap();
    let rt = package.file("src/lib.rt").unwrap();
    let back = to_rust(rt, "ratings").unwrap();
    assert!(
        back.file("src/lib.rs")
            .unwrap()
            .contains("#[rustfmt::skip]")
    );
    checks::compile(back).unwrap();
}

#[test]
fn rejects_captures_unchecked_helpers_and_missing_dependencies() {
    for (source, code) in [
        ("fn f(p:u8) { fn g()->u8 { p } }", "block-capture"),
        (
            "fn f() { let x = 1; static N: usize = x; }",
            "block-capture",
        ),
        ("fn f<T>() { struct Row(T); }", "block-capture"),
        ("fn f<T>() { type Item = T; }", "block-capture"),
        (
            "fn f<const N: usize>() { fn g() -> usize { N } }",
            "block-capture",
        ),
        ("fn f() { fn g() { unsafe {} } }", "unsupported-expression"),
        ("fn f() { static mut N:u8 = 0; }", "unsupported-item"),
        ("fn f() { #[test] fn g() {} }", "test-function"),
        (
            "fn f() { #[cfg(test)] fn g() {} }",
            "conditional-compilation",
        ),
        (
            "fn f() { fn g() { include_str!(\"missing\"); } }",
            "uncontrolled-macro",
        ),
        ("fn f() { fn g() { missing(); } }", "unresolved-path"),
        ("fn f() { { fn g() {} } g(); }", "unresolved-path"),
        ("fn f() { fn g(x: u8) {} let _ = x; }", "unresolved-path"),
        ("fn f() { fn g<T>() {} let _: T; }", "unresolved-path"),
        ("fn f() { struct A; impl A {} }", "block-item"),
        ("fn f() { trait Nested {} }", "block-item"),
        (
            "fn f() { use std::fmt::Debug as Clone; #[derive(Clone)] struct Row; }",
            "unsupported-derive",
        ),
    ] {
        let err = forward::lower(source, Some("f"), false).unwrap_err();
        assert_eq!(err.code, code, "{source}: {err}");
    }
    let source = "fn f() { async fn g() {} }";
    assert_eq!(
        forward::lower(source, Some("f"), true).unwrap_err().code,
        "async-totality"
    );
}

#[test]
fn only_an_unshadowed_bare_formatter_skip_is_inert() {
    for source in [
        "#[rustfmt::skip()] fn f() {}",
        "#[rustfmt::skip = \"on\"] fn f() {}",
        "#[format::skip] fn f() {}",
        "#[rustfmt::other] fn f() {}",
        "use std::fmt as rustfmt; #[rustfmt::skip] fn f() {}",
        "fn f() { #[rustfmt::skip] fn g() {} use std::fmt as rustfmt; }",
        "fn f() { #[rustfmt::skip] use std::fmt as rustfmt; }",
        "fn f() { #[rustfmt::skip] fn g() {} type rustfmt = u8; }",
        "#[test] fn f() {}",
    ] {
        let err = forward::lower(source, Some("f"), false).unwrap_err();
        assert_eq!(err.code, "unsupported-attribute", "{source}: {err}");
    }
}

#[test]
fn module_retry_preserves_block_shadowing_and_the_scope_after_a_nested_item() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    let output = temp.path().join("pairs");
    fs::create_dir_all(input.join("src")).unwrap();
    fs::write(
        input.join("Cargo.toml"),
        "[package]\nname='sample'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::write(
        input.join("src/lib.rs"),
        "mod view; pub const BIAS:u16=19; pub fn bonus(x:u8)->u16 { u16::from(x) * 2 }",
    )
    .unwrap();
    let source = r#"
use super::bonus;
fn pick(_: u8) -> u8 { 180 }
#[rustfmt::skip]
pub fn score(input: u8) -> u16 {
    let chosen = pick(input);
    fn pick(x: u8) -> u8 { x }
    fn pass(bonus: u8) -> u8 { lower(bonus, u8::MAX) }
    use core::cmp::min as lower;
    static OFFSET: u16 = crate::BIAS;
    bonus(pass(chosen)) + OFFSET
}
"#;
    let view = input.join("src/view.rs");
    fs::write(&view, source).unwrap();
    let result = batch::require_all(&input, &output, false).unwrap();
    assert_eq!(result.inventory.functions, 3);
    assert_eq!(result.converted, 3);
    let attempt = result
        .attempts
        .iter()
        .find(|f| f.function == "score")
        .unwrap();
    let package = output.join(attempt.output.as_ref().unwrap());
    let mut rust = fs::read_to_string(package.join("rust/src/lib.rs")).unwrap();
    assert!(!rust.contains("180"));
    // Run only the authored fixture with a local oracle for all byte inputs.
    rust.push_str(
        "\nfn main() { for x in 0..=u8::MAX { assert_eq!(score(x), 2 * u16::from(x) + 19); } }",
    );
    let probe = temp.path().join("probe.rs");
    fs::write(&probe, rust).unwrap();
    let binary = temp.path().join("probe");
    let build = Command::new("rustc")
        .env("RUSTUP_TOOLCHAIN", "stable")
        .args(["--edition=2024", "--forbid=unsafe_code"])
        .arg(&probe)
        .arg("-o")
        .arg(&binary)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    assert!(Command::new(binary).status().unwrap().success());

    fs::write(&view, format!("use std::fmt as rustfmt; {source}")).unwrap();
    let err =
        project::convert(&input, "sample", Some("crate::view::score"), false, None).unwrap_err();
    assert_eq!(err.code, "unsupported-attribute");

    fs::write(
        &view,
        format!("fn lower(_: u8, _: u8) -> u8 {{ 0 }} {source}"),
    )
    .unwrap();
    let err =
        project::convert(&input, "sample", Some("crate::view::score"), false, None).unwrap_err();
    assert_eq!(err.code, "module-collision");
}
