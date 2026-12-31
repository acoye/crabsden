use crabsden::{forward, reverse};

#[test]
fn import_cycles_cannot_supply_a_missing_crate_definition() {
    for source in [
        "use crate::{Point,Unit}; fn f(x:Point)->Point{x}",
        "use crate::Alias as Point; use crate::Point as Alias; fn f(x:Point)->Point{x}",
    ] {
        assert_eq!(
            forward::lower(source, Some("f"), false).unwrap_err().code,
            "cyclic-import"
        );
    }
}

#[test]
fn extracts_helpers_constants_types_and_imports_in_source_order() {
    let source = r#"
use core::cmp::min as lesser;
use elsewhere::Other;
const OFFSET: u32 = 3;
#[derive(Copy, Clone)]
struct Unit(u32);
impl Unit { fn magnitude(self) -> u32 { self.count() } }
impl Unit { fn count(self) -> u32 { self.0 } }
impl Unit { fn unused(self) -> u32 { unresolved::call() } }
const fn wrap(x: u32) -> Unit { Unit(x + OFFSET) }
fn unrelated(_: Other) {} /* discard this
/* nested */ trailing comment */
// Retain the comment immediately before the public function.
#[must_use]
pub(crate) fn r#type(n: u32) -> u32 {
    // Preserve the executable source, including a non-ASCII location: π.
    lesser(wrap(n).magnitude(), 18)
}
"#;
    let lowered = forward::lower(source, Some("type"), true).unwrap();
    assert_eq!(lowered.functions, ["wrap", "type"]);
    assert!(lowered.rust.contains("pub fn r#type"));
    assert!(lowered.rust.contains("Retain the comment"));
    assert!(lowered.rust.contains("non-ASCII location: π"));
    assert!(lowered.rust.contains("struct Unit(u32)"));
    assert!(lowered.rust.contains("fn magnitude"));
    assert!(lowered.rust.contains("fn count"));
    assert!(!lowered.rust.contains("fn unused"));
    assert!(lowered.rust.contains("use core::cmp::min as lesser"));
    assert!(lowered.rust.contains("const OFFSET: u32 = 3;"));
    assert!(!lowered.rust.contains("discard this"));
    assert!(!lowered.rust.contains("elsewhere"));
    assert!(!lowered.rust.contains("unrelated"));
    assert!(
        lowered
            .obligations
            .iter()
            .any(|entry| entry.contains("arithmetic bounds"))
    );
}

#[test]
fn whole_file_is_lossless_and_nested_lexical_scopes_hold() {
    let source = r##"//! Example crate.
use core::cmp::min;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sample { Count(u8), Missing }

struct Buffer<const N: usize>([u8; N]);
impl<const N: usize> Buffer<N> {
    fn count(&self) -> usize { self.0.len() }
}

fn choose<const N: usize>(values: &Buffer<N>, input: Option<Sample>) -> u8 {
    if let Some(Sample::Count(mut n)) = input {
        let mut i = 0;
        while i < values.count() {
            n = n.saturating_add(values.0[i]);
            i += 1;
        }
        min(n, 10)
    } else {
        let message = r#"a brace { and a comma ,"#;
        let _ = matches!(Sample::Missing, Sample::Count(n) if n > 3);
        message.len() as u8
    }
}
"##;
    let lowered = forward::lower(source, None, true).unwrap();
    assert_eq!(lowered.rust, source);
    assert_eq!(lowered.functions, ["choose"]);
    assert!(lowered.selected.is_none());
    assert!(
        lowered
            .obligations
            .iter()
            .any(|entry| entry.starts_with("termination"))
    );
    assert!(
        lowered
            .obligations
            .iter()
            .any(|entry| entry.ends_with("justify index bounds"))
    );
}

#[test]
fn analyses_only_selected_siblings_and_preserves_local_shadowing() {
    let source = "\
fn shadow() -> u8 { unsafe { *core::ptr::null::<u8>() } }
#[cfg(target_os = \"linux\")]
fn conditional() -> u8 { 1 }
fn main_case(value: Option<u8>) -> u8 {
    let shadow = |x: u8| x + 1;
    match value {
        Some(value) => shadow(value),
        None => 0,
    }
}
";
    let inspected = forward::inspect(source).unwrap();
    assert_eq!(inspected.len(), 3);
    assert_eq!(inspected[0].diagnostics[0].code, "unsupported-expression");
    assert_eq!(inspected[1].diagnostics[0].code, "conditional-compilation");
    assert!(inspected[2].eligible);
    assert_eq!(inspected[2].line, 4);
    let lowered = forward::lower(source, Some("main_case"), false).unwrap();
    assert_eq!(lowered.functions, ["main_case"]);
    assert!(!lowered.rust.contains("unsafe"));
    assert!(!lowered.rust.contains("conditional"));
    assert!(lowered.obligations.is_empty());
}

#[test]
fn reports_recursive_dependencies_and_preserves_free_function_qualification() {
    let source = "\
fn first(x: u64) -> bool { if x == 0 { true } else { crate::second(x - 1) } }
fn second(x: u64) -> bool { if x == 0 { false } else { self::first(x - 1) } }
";
    let lowered = forward::lower(source, Some("first"), true).unwrap();
    assert_eq!(lowered.functions, ["first", "second"]);
    assert!(lowered.rust.contains("pub fn first"));
    assert!(!lowered.rust.contains("pub fn second"));
    assert_eq!(
        lowered
            .obligations
            .iter()
            .filter(|entry| entry.ends_with("justify recursive calls"))
            .count(),
        2
    );
}

#[test]
fn retains_anonymous_extension_trait_imports_and_helper_visibility() {
    let source = r#"
use core::str::FromStr as _;
pub(crate) struct Number(pub(crate) u32);
pub(crate) fn build(value: u32) -> Number { Number(value) }
pub(super) fn from_text(text: &str) -> Option<Number> {
    u32::from_str(text).ok().map(build)
}
"#;
    let lowered = forward::lower(source, Some("from_text"), false).unwrap();
    assert!(lowered.rust.contains("use core::str::FromStr as _;"));
    assert!(lowered.rust.contains("pub(crate) fn build"));
    assert!(
        lowered
            .rust
            .contains("pub(crate) struct Number(pub(crate) u32)")
    );
    assert!(lowered.rust.contains("pub fn from_text"));
    assert_eq!(
        forward::lower(source, None, false).unwrap_err().code,
        "parent-scope"
    );
}

#[test]
fn fails_closed_on_build_inputs_unknown_calls_and_uncontrolled_expansion() {
    let cases = [
        (
            "fn f() -> &'static str { env!(\"LANG\") }",
            "uncontrolled-macro",
        ),
        (
            "fn f() -> &'static str { include_str!(\"notes\") }",
            "uncontrolled-macro",
        ),
        ("fn f() -> usize { other_crate::f() }", "unresolved-path"),
        (
            "fn f() -> u8 { 1u8.unrepresented_method() }",
            "unresolved-method",
        ),
        (
            "#[cfg(feature = \"x\")] fn f() {}",
            "conditional-compilation",
        ),
        ("#![no_std]\nfn f() {}", "unsupported-attribute"),
        (
            "#[deprecated(note = include_str!(\"notes\"))] fn f() {}",
            "unsupported-attribute",
        ),
        ("unsafe extern \"C\" fn f() {}", "function-signature"),
        ("fn f(_: *const u8) {}", "unsupported-type"),
        ("fn f(g: extern \"C\" fn()) { g() }", "function-type"),
        (
            "fn f() { let _ = vec![unsafe { 1 }]; }",
            "unsupported-expression",
        ),
        ("some_macro!(); fn f() {}", "item-macro"),
        (
            "macro_rules! vec { () => {} } fn f() { vec!(); }",
            "uncontrolled-macro",
        ),
        ("use other::*; fn f() {}", "glob-import"),
        ("fn f() {} #[cfg(test)] fn f() {}", "ambiguous-function"),
    ];
    for (source, code) in cases {
        let error = forward::lower(source, Some("f"), false).unwrap_err();
        assert_eq!(error.code, code, "{source}: {error}");
        assert!(error.line.is_some() && error.column.is_some(), "{error}");
    }
}

#[test]
fn annotates_one_contract_and_round_trips_the_executable_ast() {
    let source = "fn helper(a: u8) -> u8 { a.min(9) }\n/// Return a bounded count.\nfn cap(a: u8) -> u8 { helper(a) }";
    let lowered = forward::lower(source, Some("cap"), true).unwrap();
    let annotated = forward::annotate(&lowered, Some("result ≡ specs.bound a"), true).unwrap();
    assert_eq!(annotated.matches("#[total]").count(), 2);
    assert_eq!(annotated.matches("ensures {").count(), 1);
    assert!(annotated.find("pub fn cap").unwrap() < annotated.find("ensures {").unwrap());
    let recovered = reverse::project(&annotated).unwrap().rust;
    assert_eq!(
        syn::parse_file(&recovered).unwrap(),
        syn::parse_file(&lowered.rust).unwrap()
    );
    for contract in [
        "}",
        "{",
        "",
        "{- comment -}",
        "b'{' }",
        "\"string\n} injected\"",
        "«name\n} injected»",
    ] {
        assert!(forward::annotate(&lowered, Some(contract), true).is_err());
    }
    assert!(forward::annotate(&lowered, Some("result ≡ specs.bound «data»"), true).is_ok());
}

#[test]
fn literal_formatting_follows_names_counts_and_explicit_argument_values() {
    let source = r##"
const WIDTH: usize = 6;
const UNUSED: usize = 0;
const LABEL: usize = 1;
fn precision() -> usize { 2 }
fn render(π: f32, n: usize) -> String {
    let _ = format_args!("{n:$>WIDTH$} {{UNUSED}}");
    let _ = format!("{1:0$}", n, n);
    let _ = format!("{:.*}", n, π);
    assert!(n > 0, "count {n}");
    format!(r#"{{{π:>WIDTH$.digits$}}} {LABEL} {n:#04x}"#, digits = precision(), LABEL = n)
}
"##;
    let lowered = forward::lower(source, Some("render"), true).unwrap();
    assert_eq!(lowered.functions, ["precision", "render"]);
    assert!(lowered.rust.contains("const WIDTH"));
    assert!(!lowered.rust.contains("const UNUSED"));
    assert!(!lowered.rust.contains("const LABEL"));
    assert!(lowered.rust.contains("{π:>WIDTH$.digits$}"));
    assert_eq!(lowered.obligations.len(), 1);
    assert!(lowered.obligations[0].contains("panic"));
    assert_eq!(forward::lower(source, None, false).unwrap().rust, source);
}

#[test]
fn format_fields_and_arguments_fail_closed() {
    for (body, code) in [
        (r#"format!("{absent}")"#, "unresolved-path"),
        (r#"format!("{n:width$}")"#, "unresolved-path"),
        (r#"format!("{n:.digits$}")"#, "unresolved-path"),
        (r#"format!("{n}", n = missing())"#, "unresolved-path"),
        (
            r#"format!("{n}", n = unsafe { 1 })"#,
            "unsupported-expression",
        ),
        (r#"format!("{n}", n = env!("BUILD"))"#, "uncontrolled-macro"),
        (r#"format!("{n}", n = 0, n = 1)"#, "macro-syntax"),
        (r#"format!("{a.b}")"#, "macro-syntax"),
        (r#"format!("{n:bad.$}")"#, "macro-syntax"),
        (r#"format!("{n")"#, "macro-syntax"),
        (r#"format!("}")"#, "macro-syntax"),
        (r#"format!(n)"#, "macro-syntax"),
        (r#"write!(out, "{n}")"#, "unresolved-path"),
    ] {
        let source = format!("fn f(n: usize) {{\n    {body};\n}}");
        let error = forward::lower(&source, Some("f"), false).unwrap_err();
        assert_eq!(error.code, code, "{source}");
        assert_eq!(error.line, Some(2), "{source}");
    }
    let source = r#"#[cfg(feature="a")] const A: usize = 1; fn f() { panic!("{A}"); }"#;
    assert_eq!(
        forward::lower(source, Some("f"), false).unwrap_err().code,
        "conditional-compilation"
    );
}

#[test]
fn local_standard_imports_cover_the_whole_block_and_do_not_escape() {
    let source = r#"
fn render(n: usize) -> String {
    let mut out = String::new();
    writeln!(out, "{n}").unwrap();
    out.write_str("!").unwrap();
    let _ = lesser(n, 2);
    use core::{fmt::Write as _, cmp::min as lesser};
    out
}
"#;
    assert!(forward::lower(source, Some("render"), false).is_ok());
    let top = r#"use std::fmt::Write as _; fn f(mut out: String) { write!(out, "ok").unwrap(); }"#;
    assert!(
        forward::lower(top, Some("f"), false)
            .unwrap()
            .rust
            .contains("use std::fmt::Write as _;")
    );
    for (body, code) in [
        ("{ use std::cmp::min; } min(1,2);", "unresolved-path"),
        (
            r#"{ use std::fmt::Write; } out.write_str("");"#,
            "unresolved-method",
        ),
        (r#"write!(out, "ok");"#, "unresolved-method"),
        ("use other::missing;", "unresolved-path"),
        ("use std::env::remove_var;", "unresolved-path"),
        ("use std::cmp::*;", "glob-import"),
        ("use std::cmp::{min, max as min};", "ambiguous-dependency"),
        ("#[cfg(test)] use std::cmp::min;", "conditional-compilation"),
        (
            r#"use std::cmp::min as format; format!("x");"#,
            "uncontrolled-macro",
        ),
    ] {
        let source = format!("fn f(mut out: String) {{ {body} }}");
        assert_eq!(
            forward::lower(&source, Some("f"), false).unwrap_err().code,
            code,
            "{source}"
        );
    }
}

#[test]
fn common_scalar_string_slice_and_path_operations_are_preserved() {
    let source = r#"
fn f(p: &std::path::Path, dest: &mut [u8], source: &[u8], x: f32) -> Option<String> {
    dest.copy_from_slice(source);
    let text = p.file_name()?.to_str()?.to_ascii_lowercase();
    let _ = x.sqrt().powf(2.0);
    text.lines().any(|line| line.eq_ignore_ascii_case("word")).then_some(text)
}"#;
    assert_eq!(forward::lower(source, None, false).unwrap().rust, source);
    for source in [
        "fn f() { std::path::missing(); }",
        "fn f() { std::fs::unknown(\"file\"); }",
        "fn f() { std::process::Command::new(\"program\"); }",
    ] {
        assert_eq!(
            forward::lower(source, None, false).unwrap_err().code,
            "unresolved-path"
        );
    }
}

#[test]
fn safety_preserves_async_code_but_totality_cannot_promise_future_completion() {
    let source = r#"
use core::future::ready;
async fn score(n: u16) -> u16 { ready(n).await }
async fn selected(n: u16) -> u16 { async move { score(n).await }.await }
"#;
    let lowered = forward::lower(source, Some("selected"), false).unwrap();
    assert_eq!(lowered.functions, ["score", "selected"]);
    assert!(lowered.rust.contains("pub async fn selected"));
    assert!(lowered.rust.contains("use core::future::ready;"));
    assert_eq!(
        forward::annotate(&lowered, None, true).unwrap_err().code,
        "async-totality"
    );
    crabsden::to_rattle(source, "scoring", Some("selected"), false, None).unwrap();
    for input in [source, "fn selected() { let _ = async { 1 }; }"] {
        assert_eq!(
            forward::lower(input, Some("selected"), true)
                .unwrap_err()
                .code,
            "async-totality"
        );
    }
    for (input, code) in [
        ("async fn f(){ other::call().await }", "unresolved-path"),
        (
            "async fn f(){ async { unsafe {} }.await }",
            "unsupported-expression",
        ),
        ("async unsafe fn f() {}", "function-signature"),
    ] {
        assert_eq!(
            forward::lower(input, Some("f"), false).unwrap_err().code,
            code
        );
    }
}

#[test]
fn block_constants_see_items_but_cannot_capture_enclosing_parameters() {
    let source = r#"
const LIMIT: usize = outside::unknown();
const fn initial() -> usize { 4 }
static DEFAULT: usize = 0;
fn choose(initial: usize) -> usize {
    let result = match initial { LIMIT => DEFAULT, _ => LIMIT };
    const LIMIT: usize = self::initial();
    result
}
"#;
    let lowered = forward::lower(source, Some("choose"), false).unwrap();
    assert!(lowered.rust.contains("static DEFAULT"));
    assert!(lowered.rust.contains("const fn initial"));
    assert!(!lowered.rust.contains("outside"));
    assert_eq!(lowered.rust.matches("const LIMIT").count(), 1);
    for (input, code) in [
        ("fn f(n: u8) { const N: u8 = n; }", "block-capture"),
        (
            "const fn n() -> u8 { 0 } fn f(n: u8) { const N: u8 = n(); }",
            "block-capture",
        ),
        (
            "fn f() { const N: u8 = unsafe { 0 }; }",
            "unsupported-expression",
        ),
        (
            "fn f() { const N: u8 = env!(\"N\"); }",
            "uncontrolled-macro",
        ),
        (
            "fn f() { { const N: u8 = 1; } let _ = N; }",
            "unresolved-path",
        ),
        (
            "static mut A: u8 = 0; fn f() -> u8 { A }",
            "unsupported-item",
        ),
    ] {
        assert_eq!(
            forward::lower(input, Some("f"), false).unwrap_err().code,
            code
        );
    }
}

#[test]
fn standard_text_operations_and_non_exhaustive_enums_are_retained() {
    let source = r#"
#[non_exhaustive] pub enum Class { Letter, Other }
fn classify(text: &str) -> Class {
    if text.trim_start_matches('_').chars().all(|c| c.is_alphabetic()) {
        Class::Letter
    } else { Class::Other }
}
"#;
    let lowered = forward::lower(source, Some("classify"), false).unwrap();
    assert!(lowered.rust.contains("#[non_exhaustive]"));
    for input in [
        "#[repr(packed)] struct T(u16);",
        "#[repr(C, packed(2))] struct T(u16);",
        "#[repr(C)] enum T { One }",
        "#[repr(u128)] enum T { One }",
    ] {
        assert_eq!(
            forward::lower(input, None, false).unwrap_err().code,
            "unsupported-attribute"
        );
    }
}

#[test]
fn printing_checks_literals_captures_and_arguments_and_rejects_totality() {
    let source = r#"
const WIDTH: usize = 3;
fn sample() -> u8 { 7 }
fn report(n: u16) {
    print!("[");
    println!("{n:WIDTH$}");
    std::eprint!("{value}", value = sample());
    eprintln!();
}"#;
    let lowered = forward::lower(source, Some("report"), false).unwrap();
    assert_eq!(lowered.functions, ["sample", "report"]);
    assert!(lowered.rust.contains("const WIDTH"));
    assert_eq!(
        forward::annotate(&lowered, None, true).unwrap_err().code,
        "totality-io"
    );
    crabsden::to_rattle(source, "summary", Some("report"), false, None).unwrap();
    assert_eq!(
        crabsden::to_rattle(source, "summary", Some("report"), true, None)
            .unwrap_err()
            .code,
        "totality-io"
    );
    for (body, code) in [
        ("println!(\"{missing}\")", "unresolved-path"),
        ("print!()", "macro-syntax"),
        ("eprintln!(text)", "macro-syntax"),
        ("eprint!(\"{}\", unsafe { 1 })", "unsupported-expression"),
        (
            "println!(\"{}\", include_str!(\"file\"))",
            "uncontrolled-macro",
        ),
    ] {
        let input = format!("fn f() {{ {body}; }}");
        assert_eq!(
            forward::lower(&input, Some("f"), false).unwrap_err().code,
            code
        );
    }
}

#[test]
fn crate_test_support_does_not_change_single_file_or_function_selection() {
    for (source, code) in [
        ("#[test] fn chosen() {}", "unsupported-attribute"),
        ("#[cfg(test)] fn chosen() {}", "conditional-compilation"),
        (
            "#[cfg(not(test))] fn chosen() {}",
            "conditional-compilation",
        ),
    ] {
        for selected in [None, Some("chosen")] {
            assert_eq!(
                forward::lower(source, selected, false).unwrap_err().code,
                code
            );
        }
    }
}
