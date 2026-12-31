use crabsden::{checks, reverse::project, to_rust};

#[test]
fn keeps_the_declared_portable_body_and_records_exact_erasure_ranges() {
    let source = r#"mod palette {
    #[total]
    pub(crate) asm /* qualifier */ fn brighten<'a>(pixels: &'a mut [u8], delta: u8)
        requires room { limit pixels delta }
        ensures after { brighter pixels delta }
        for "x86-64-v4+vbmi2+vnni+vpopcntdq" {
            machine_code [
                -- An opaque term, never assembled.
                symbolic (operand (position 0x11_22)),
                finish
            ]
        }
    {
        for pixel in pixels { *pixel += delta; }
    }
}
"#;
    let projection = project(source).unwrap();
    let edits = projection
        .erasures
        .iter()
        .map(|e| (e.kind.as_str(), &source[e.start..e.end]))
        .collect::<Vec<_>>();
    assert!(edits.contains(&("asm-qualifier", "asm")));
    let payloads = edits
        .iter()
        .filter(|(k, _)| *k == "processor-clause")
        .collect::<Vec<_>>();
    assert_eq!(payloads.len(), 1);
    assert!(payloads[0].1.starts_with("for \"x86-64-v4+"));
    assert!(payloads[0].1.ends_with("]\n        }"));
    assert_eq!(projection.rust.lines().count(), source.lines().count());
    assert!(
        projection
            .rust
            .contains("pub(crate)  /* qualifier */ fn brighten")
    );
    assert!(
        projection
            .rust
            .contains("for pixel in pixels { *pixel += delta; }")
    );
    assert!(!projection.rust.contains("machine_code"));
    let package = checks::compile(to_rust(source, "shade").unwrap()).unwrap();
    assert!(
        package
            .report()
            .obligations
            .iter()
            .any(|s| s.contains("portable reference body"))
    );
}

#[test]
fn one_named_processor_term_per_function_and_no_touches_to_ordinary_identifiers() {
    let source = r#"
fn asm() -> u8 { 2 }
pub asm fn identity(value: u8) -> u8
    for "x86-64-v3" { specs.identity }
    ensures { result ≡ value }
{ value }
asm fn copied(value: u8) -> u8 for "x86-64-v3" { body } { value }
fn plain() -> u8 {
    // asm fn inside trivia
    let asm = asm();
    let _ = "asm fn example() for instruction";
    copied(identity(asm))
}
"#;
    let projection = project(source).unwrap();
    assert_eq!(
        projection
            .erasures
            .iter()
            .filter(|e| e.kind == "asm-qualifier")
            .count(),
        2
    );
    assert_eq!(
        projection
            .erasures
            .iter()
            .filter(|e| e.kind == "processor-clause")
            .count(),
        2
    );
    assert!(projection.rust.contains("let asm = asm();"));
    assert!(projection.rust.contains("asm fn example() for instruction"));
    checks::compile(to_rust(source, "colors").unwrap()).unwrap();
}

#[test]
fn rejects_missing_wrong_or_non_free_reference_implementations() {
    let phrase = r#"for "x86-64-v3" { machine_code [ symbolic ] }"#;
    for invalid in [
        "fn a() @ { () }",
        "asm fn a() { () }",
        "asm fn a() @;",
        "asm fn a() @",
        "asm fn a() @ {}",
        "asm fn a() @ { ; }",
        "asm fn a() @ { prove! { evidence }; }",
        "asm fn a() @ { todo!() }",
        "asm fn a() @ { let _ = helper!(); () }",
        "asm fn a() @ { unsafe { action(); } }",
        "asm fn a() @ { asm!(\"\"); }",
        "asm fn a() @ @ { () }",
        "asm fn a() @; fn b() { () }",
        "asm fn main() @ { () }",
        "const asm fn a() @ { () }",
        "async asm fn a() @ { () }",
        "unsafe asm fn a() @ { () }",
        "extern \"C\" asm fn a() @ { () }",
        "asm fn a<T>(v: T) @ { () }",
        "asm fn a<'a,'b:'a>(v:&'b u8) @ { () }",
        "asm fn a(v:&'static u8) @ { () }",
        "asm fn a(v:*mut u8) @ { () }",
        "asm fn a(v:u128) @ { () }",
        "asm fn a(v:&u8) -> &u8 @ { v }",
        "#[inline] asm fn a() @ { () }",
        "asm fn a() requires* { p } @ { () }",
        "asm fn a() ensures io { p } @ { () }",
        "asm fn a() spec { p } @ { () }",
        "asm fn a() ghost v: { Nat } @ { () }",
        "impl Paint { asm fn f() @ { () } }",
        "trait Paint { asm fn f() @ { () } }",
        "fn outer() { asm fn inner() @ { () } }",
        "const COLOR: u8 = { asm fn inner() @ { () } 1 };",
        "wrapper! { asm fn f() @ { () } }",
        "macro_rules! example { () => { asm fn f() @ { () } }; }",
        "fn f() { let _ = || @ { () }; }",
        "fn f() { let _ = async @ { () }; }",
        "fn a() @ { () } asm fn b() { () }",
        "r#asm fn a() @ { () }",
    ] {
        let source = invalid.replace('@', phrase);
        assert!(project(&source).is_err(), "{invalid}");
    }
}

#[test]
fn rejects_unknown_processors_unbalanced_lists_and_non_terms() {
    for selector in [
        "\"other\"",
        "r#\"x86-64-v3\"#",
        "b\"x86-64-v3\"",
        "FEATURE",
        "\"x86-64-v3\"suffix",
    ] {
        let source = format!("asm fn x() -> u8 for {selector} {{ specs.code }} {{ 3 }}");
        assert!(project(&source).is_err(), "{selector}");
    }
    for body in [
        "",
        "machine_code",
        "machine_code []",
        "machine_code [word",
        "machine_code [word]]",
        "machine_code [(term)]",
        "machine_code [term(]",
        "machine_code [term)]",
        "machine_code [term ()]",
        "machine_code [term,,end]",
        "machine_code [,term]",
        "machine_code [term 0x]",
        "machine_code [term ?]",
        "machine_code [term] + extra",
        "machine_code [run!()]",
        "machine_code [item;]",
        "machine_code [term] { 1 }",
        "machine_code [term\n -- ]",
        "specs.",
        "specs..name",
        "specs.name()",
        "specs.name; return",
    ] {
        let source = format!("asm fn x() -> u8 for \"x86-64-v3\" {{\n {body}\n}} {{ 3 }}");
        assert!(project(&source).is_err(), "{body}");
    }
}
