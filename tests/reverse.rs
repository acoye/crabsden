use crabsden::reverse::project;

#[test]
fn projects_a_small_total_function_with_ordinary_loops() {
    let source = r#"//! A sequence operation.
#![targets("x86_64-linux")]

#[inline]
#[total]
pub fn sum_bytes(bytes: &[u8]) -> u32
    ensures { result ≡ specs.total bytes.now }
{
    let mut total = 0;
    for &byte in bytes {
        total += u32::from(byte);
    }
    while total > 100 {
        total -= 100;
    }
    total
}
"#;
    let projected = project(source).unwrap();
    let expected = source
        .replace("#![targets(\"x86_64-linux\")]", "")
        .replace("#[total]", "")
        .replace("ensures { result ≡ specs.total bytes.now }", "");
    assert_eq!(projected.rust, expected);
    assert_eq!(
        projected
            .erasures
            .iter()
            .map(|edit| (edit.kind.as_str(), &source[edit.start..edit.end]))
            .collect::<Vec<_>>(),
        [
            ("attribute:targets", "#![targets(\"x86_64-linux\")]"),
            ("attribute:total", "#[total]"),
            ("ensures", "ensures { result ≡ specs.total bytes.now }"),
        ]
    );
}

#[test]
fn parses_signature_where_clauses_methods_and_closures() {
    let source = r#"#![dialect(Rust)]
#![total(derives)]
ghost { from std.Path use ◌≡◌ };

pub trait Size {
    fn size<T>(values: &T) -> usize
        where for<'a> &'a T: IntoIterator<Item = &'a u8>,
        requires* storage { ⊤ }
        ensures bounded { result ≤ 10 };
}

pub struct Counter;
impl Size for Counter {
    #[partial]
    fn size<T>(values: &T) -> usize
        where for<'a> &'a T: IntoIterator<Item = &'a u8>,
        ghost count: { ℕ }
        total_if { count < 10 }
        ensures { result ≡ count }
    {
        let map = |n: usize| -> usize
            requires { n < 10 }
            ensures { result ≡ n + 1 }
        { n + 1 };
        values.into_iter().map(|_| map(1)).sum()
    }
}

fn table() -> [u8; { 2 }]
    ensures { result ≡ [ 0, 0 ] }
{ [0; 2] }
"#;
    let projected = project(source).unwrap();
    assert_eq!(projected.erasures.len(), 12);
    assert!(
        projected
            .rust
            .contains("where for<'a> &'a T: IntoIterator<Item = &'a u8>,")
    );
    assert!(projected.rust.contains("let map = |n: usize| -> usize"));
    assert!(projected.rust.contains("fn table() -> [u8; { 2 }]"));
    assert!(!projected.rust.contains("ghost count"));
}

#[test]
fn uses_antt_comment_string_and_byte_rules_at_brace_boundaries() {
    let source = r#"fn inspect(flag: bool)
    ensures lexical {
        -- One ignored close: }
        {- One ignored open: { {- a nested comment -} -}
        specs.read (record { field = "{ quoted }"; other = b'}' }) «}»
    }
{
    prove! {
        {- balanced {- here -} -}
        specs.holds flag
    };
    if flag {}
}
"#;
    let projected = project(source).unwrap();
    assert_eq!(projected.erasures.len(), 2);
    assert_eq!(projected.rust.lines().count(), source.lines().count());
    assert!(projected.rust.contains("if flag {}"));
    let range = &projected.erasures[0];
    let clause = &source[range.start..range.end];
    assert!(clause.starts_with("ensures lexical {"));
    assert!(clause.ends_with("«}»\n    }"));
}

#[test]
fn preserves_literals_comments_macros_and_contextual_identifiers() {
    let source = r####"// requires { bad } #[total] and prove! { bad }
#![allow(non_camel_case_types)]
struct spec { value: u8 }
fn requires_context() -> spec { spec { value: 1 } }
fn examples<'a>(ref_: &'a str) -> &'a str {
    let r#requires = r###"quote \" } ensures { /*"###;
    let r#ghost = br##"prove! { thing }"##;
    let c = c"requires {";
    let x = '{';
    let b = b'}';
    let _ = (r#requires, r#ghost, c, x, b);
    /* nested /* ensures */ ghost { */
    let _ = ::core::stringify!(spec { value: 1 });
    ref_
}
"####;
    let projected = project(source).unwrap();
    assert_eq!(projected.rust, source);
    assert!(projected.erasures.is_empty());
}

#[test]
fn preserves_byte_locations_across_a_bom_shebang_and_unicode() {
    let source =
        "\u{feff}#!/usr/bin/env run-rattle\r\n// α\r\n#[total]\r\nfn α() ensures { ⊤ } {}\r\n";
    let projected = project(source).unwrap();
    assert_eq!(projected.erasures.len(), 2);
    assert_eq!(
        projected.rust.matches("\r\n").count(),
        source.matches("\r\n").count()
    );
    assert_eq!(
        &source[projected.erasures[0].start..projected.erasures[0].end],
        "#[total]"
    );
    assert_eq!(
        &source[projected.erasures[1].start..projected.erasures[1].end],
        "ensures { ⊤ }"
    );
}

#[test]
fn rejects_unsupported_and_malformed_proof_constructs() {
    let cases = [
        ("fn f() ensures { value", "invalid-antt"),
        ("fn f() ensures { value\n } {}", "invalid-antt"),
        ("fn f() ensures { \"unclosed } {}", "invalid-antt"),
        ("fn f() ensures { {- unclosed } {}", "invalid-antt"),
        ("fn f() ensures { «unclosed } {}", "invalid-antt"),
        ("fn f() ensures {} {}", "invalid-antt"),
        ("fn f() ensures value {}", "invalid-antt"),
        ("fn f() ensures { ⊤ } let x = 1;", "clause-terminator"),
        ("fn f() { prove! {\n -- extra }\n ⊤\n }; }", "antt-in-body"),
        ("fn f() { let x = prove! { ⊤ }; }", "proof-position"),
        (
            "fn f() { #[allow(unused)] prove! { ⊤ }; }",
            "proof-statement",
        ),
        (
            "fn f() { while true invariant { ⊤ } {} }",
            "unsupported-syntax",
        ),
        (
            "fn f() ghost spec: { ℕ } { let _ = spec; }",
            "ghost-runtime-use",
        ),
        (
            "fn f() { let x = async || ensures { ⊤ } {}; }",
            "closure-clause",
        ),
        ("pub ghost { from X use Y };", "ghost-import"),
        ("#[allow(unused)] ghost { from X use Y };", "ghost-import"),
        (
            "fn f() for \"cpu\" { specs.machine } {}",
            "processor-clause",
        ),
        (
            "macro_rules! x { () => { fn f() ensures { ⊤ } {} }; }",
            "proof-in-macro",
        ),
        ("fn f() { stringify!(prove! { ⊤ }); }", "proof-in-macro"),
        ("#[derive(Custom)] struct S;", "unsupported-attribute"),
        (
            "#[cfg_attr(test, total)] fn f() {}",
            "unsupported-attribute",
        ),
        ("#[total(unexpected)] fn f() {}", "proof-attribute"),
        ("#[targets(\"x86_64-linux\")] fn f() {}", "proof-attribute"),
        ("unsafe fn f() {}", "unsafe-runtime"),
        ("fn f() { unsafe {} }", "unsafe-runtime"),
        ("extern \"Rattle\" fn f() {}", "foreign-runtime"),
    ];
    for (source, code) in cases {
        let error = project(source).unwrap_err();
        assert_eq!(error.code, code, "{source}: {error}");
        assert!(error.line.is_some() && error.column.is_some(), "{source}");
    }
}

#[test]
fn antt_import_and_proof_cannot_change_adjacent_runtime_syntax() {
    let source = r#"mod sample {
    #![dialect(Rust)]
    ghost { from std.Path use ◌≡◌ };
    pub fn value() -> u8 ghost prove: { ℕ } {
        ghost { from std.Path use refl };
        prove! { 3 ≡ 3 }
        3
    }
}"#;
    let projected = project(source).unwrap();
    assert_eq!(projected.erasures.len(), 5);
    assert!(projected.rust.contains("        3\n"));
    assert!(!projected.rust.contains("use X"));
}

#[test]
fn distinguishes_macro_calls_from_unary_negation_and_rejects_external_macros() {
    let source = r#"fn flip() -> bool {
    return !{
        prove! { ⊤ };
        false
    };
}"#;
    let projected = project(source).unwrap();
    assert_eq!(projected.erasures.len(), 1);
    assert!(projected.rust.contains("return !{"));

    let cases = [
        r#"const TEXT: &str = include_str!("example.txt");"#,
        r#"#[doc = include_str!("example.txt")] pub fn f() {}"#,
        r#"fn f() { let _ = option_env!("EXAMPLE_VALUE"); }"#,
        r#"use core::include_str as read_source; fn f() {}"#,
        r#"macro_rules! expand { ($macro:ident) => { $macro!("EXAMPLE_VALUE") }; } fn f() { expand!(env); }"#,
    ];
    for source in cases {
        assert_eq!(
            project(source).unwrap_err().code,
            "external-macro",
            "{source}"
        );
    }

    let proof_macro = "macro_rules! make { () => { fn f() total_if { true } {} } }";
    assert_eq!(project(proof_macro).unwrap_err().code, "proof-in-macro");
}

#[test]
fn projects_models_invariants_and_trait_members_then_builds_the_library() {
    let source = r#"mod samples {
    use core::marker::Model;
    #[derive(Clone, Drop, Copy)]
    pub struct Gauge {
        ghost nonempty: { 0 < reading },
        pub reading: u8,
        ghost tiny: { reading ≤ 8 }
    }
    /// The public observation.
    impl Model for Gauge {
        ghost Value = { ℕ };
        ghost Gauge = { λ n. n };
    }
    pub trait Read {
        /// An observation in the logic.
        ghost value: { Self → ℕ } = { λ _. 0 };
        fn read(&self) -> u8 ensures { result ≡ value self.now };
    }
    impl Read for Gauge {
        ghost { from std.Path use refl };
        ghost value = { λ gauge. gauge };
        fn read(&self) -> u8 { self.reading }
    }
    #[derive(Drop)]
    #[derive(Default)]
    pub enum Signal {
        High { n: u8, ghost high: { 8 < n } },
        #[default]
        Low,
    }
}
pub fn sample() -> u8 {
    use samples::Read;
    samples::Gauge { reading: 4 }.read()
}
"#;
    let projected = project(source).unwrap();
    assert!(!projected.rust.contains("Model"));
    assert!(!projected.rust.contains("ghost"));
    assert!(!projected.rust.contains("An observation"));
    assert!(projected.rust.contains("#[default]"));
    assert!(
        projected
            .rust
            .contains("fn read(&self) -> u8 { self.reading }")
    );
    assert_eq!(projected.rust.lines().count(), source.lines().count());
    let mut previous = 0;
    for edit in &projected.erasures {
        assert!(edit.start >= previous);
        assert!(edit.end > edit.start);
        assert!(source.get(edit.start..edit.end).is_some());
        previous = edit.end;
    }
    crabsden::checks::compile(crabsden::to_rust(source, "gauges").unwrap()).unwrap();
}

#[test]
fn erases_only_bound_logic_parameters_and_compiles_with_rust_lifetimes() {
    let source = r#"pub struct View<'a>(&'a u8);
impl<'a, level universe> View<'a>
where universe >= 12, logic universe
{
    pub fn first(&self) -> u8 ensures { result ≡ self.now } { *self.0 }
}
pub fn fetch<level scale>(n: &u8) -> u8
    logic scale
    ensures { result ≡ n.now }
{
    View(n).first()
}
"#;
    let projected = project(source).unwrap();
    assert!(projected.rust.contains("impl<'a> View<'a>"));
    assert!(projected.rust.contains("fn fetch(n: &u8) -> u8"));
    assert_eq!(projected.erasures.len(), 6);
    crabsden::checks::compile(crabsden::to_rust(source, "readings").unwrap()).unwrap();
}

#[test]
fn retains_explicit_destructors_and_user_model_traits() {
    let source = r#"struct Token;
impl Drop for Token { fn drop(&mut self) { println!("done"); } }
trait Model { fn tag(&self) -> bool; }
impl Model for Token { fn tag(&self) -> bool { true } }
"#;
    assert_eq!(project(source).unwrap().rust, source);
}

#[test]
fn rejects_ambiguous_or_executable_uses_of_proof_syntax() {
    let cases = [
        ("#[default] struct S;", "unsupported-attribute"),
        ("enum E { #[default] A(u8) }", "unsupported-attribute"),
        ("enum E { #[default(a)] A }", "unsupported-attribute"),
        (
            "fn f() { stringify!(#[derive(Clone, Drop)] struct S;); }",
            "proof-in-macro",
        ),
        ("fn f() { ghost witness = { 1 }; }", "proof-position"),
        ("ghost witness: { ℕ };", "proof-position"),
        ("trait T { ghost n = { 1 }; }", "proof-position"),
        ("impl S { ghost n: { ℕ }; }", "proof-position"),
        ("struct S { pub ghost n: { ℕ }, }", "ghost-field"),
        ("struct S { ghost n: { ℕ } = { 0 }, }", "ghost-member"),
        (
            "impl core::marker::Model for S { ghost Value = { ℕ }; fn hidden() {} }",
            "model-impl",
        ),
        (
            "impl core::marker::Model for S { ghost Value = { ℕ }; unsafe fn f() {} }",
            "unsafe-runtime",
        ),
        (
            "impl core::marker::Model for S { ghost Value = { ℕ }; include!(\"file\"); }",
            "external-macro",
        ),
        ("#[derive(Drop, Other)] struct S;", "unsupported-attribute"),
        ("#[derive(Drop, Drop)] struct S;", "unsupported-attribute"),
        (
            "#[cfg_attr(test, derive(Drop))] struct S;",
            "unsupported-attribute",
        ),
        ("#[path=\"other.rt\"] mod b;", "unsupported-attribute"),
        ("fn f<level m>() where m >= 1, logic n {}", "logic-level"),
        ("fn f<level m>() where m >= x(), logic m {}", "logic-level"),
        (
            "fn f<level m>() logic m { use_it(m); }",
            "ghost-runtime-use",
        ),
        (
            "impl<level m> S logic m { fn f() { use_it(m); } }",
            "ghost-runtime-use",
        ),
        (
            "fn f() { stringify!(ghost witness: { 1 }); }",
            "proof-in-macro",
        ),
        (
            "fn f() { stringify!(fn g<level m>() logic m {}); }",
            "proof-in-macro",
        ),
    ];
    for (input, code) in cases {
        assert_eq!(project(input).unwrap_err().code, code, "{input}");
    }
}

#[test]
fn projects_async_block_contracts_and_preserves_static_allocator_selection() {
    let source = r#"#[global_allocator]
static ALLOC: std::alloc::System = std::alloc::System;

pub async fn echo(n: u8) -> u8 {
    let saved = async move
        ghost bound: { ℕ }
        requires { n ≤ bound }
        ensures { result ≡ n }
    { n };
    async ensures { result ≡ n } { saved.await }.await
}
"#;
    let projected = project(source).unwrap();
    assert_eq!(projected.erasures.len(), 4);
    assert!(projected.rust.starts_with("#[global_allocator]"));
    assert!(projected.rust.contains("async move"));
    assert!(projected.rust.contains("{ saved.await }.await"));
    crabsden::checks::compile(crabsden::to_rust(source, "echoes").unwrap()).unwrap();
}

#[test]
fn preserves_test_and_non_test_branches_and_compiles_the_test_harness() {
    let source = r#"#[cfg(not(test))]
fn number() -> u8 ensures { result ≡ 3 } { 3 }
#[cfg(test)]
fn number() -> u8 ensures { result ≡ 7 } { 7 }
pub fn selected() -> u8 { number() }

#[test]
fn test_number() {
    prove! { 7 ≡ 7 };
    assert_eq!(selected(), 7);
}
"#;
    let projected = project(source).unwrap();
    assert_eq!(projected.erasures.len(), 3);
    for marker in ["#[test]", "#[cfg(test)]", "#[cfg(not(test))]"] {
        assert!(projected.rust.contains(marker));
    }
    crabsden::checks::compile(crabsden::to_rust(source, "branches").unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("lib.rs"), projected.rust).unwrap();
    let result = std::process::Command::new("rustc")
        .current_dir(dir.path())
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env_remove("RUSTC_BOOTSTRAP")
        .args([
            "--edition=2024",
            "--test",
            "--forbid=unsafe_code",
            "lib.rs",
            "-o",
            "test-bin",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn refuses_ambiguous_imports_async_ghost_uses_and_storage_annotations_in_macros() {
    let cases = [
        ("fn f() { ghost { field: side_effect() }; }", "ghost-import"),
        ("fn f() { ghost { from : side_effect() }; }", "ghost-import"),
        (
            "fn f() { async move ghost m: { ℕ } { use_it(m) }; }",
            "ghost-runtime-use",
        ),
        (
            "fn f() { async ensures { ⊤ } { unsafe {} }; }",
            "unsafe-runtime",
        ),
        ("fn f() { async move ensures { ⊤ }; }", "clause-terminator"),
        (
            "fn f() { stringify!(async move canceled { safe } {}); }",
            "proof-in-macro",
        ),
        (
            "thread_local! { #[uses(OTHER)] static NAME: u8 = 0; }",
            "proof-in-macro",
        ),
        ("#[global_allocator] fn f() {}", "unsupported-attribute"),
        (
            "#[global_allocator(custom)] static A: u8 = 1;",
            "unsupported-attribute",
        ),
        ("#[cfg(test)] unsafe fn f() {}", "unsafe-runtime"),
        (
            "#[cfg(not(test))] fn f() { include_str!(\"file\"); }",
            "external-macro",
        ),
    ];
    for (input, code) in cases {
        assert_eq!(project(input).unwrap_err().code, code, "{input}");
    }
    let import = "ghost {\n -- import note\n {- nested {- note -} -} from std.Path use refl\n};";
    assert!(project(import).unwrap().rust.trim().is_empty());
}

#[test]
fn a_local_marker_module_keeps_runtime_trait_implementations() {
    let source = r#"mod core {
    pub mod marker {
        pub trait Model {
            ghost witness: { ℕ };
            fn code() -> u8 { 9 }
        }
    }
}
use core::marker::Model;
pub struct Reading;
impl Model for Reading {
    ghost witness = { 9 };
}
pub fn read() -> u8 { Reading::code() }
"#;
    let projected = project(source).unwrap();
    assert!(projected.rust.contains("impl Model for Reading"));
    assert!(projected.rust.contains("use core::marker::Model;"));
    crabsden::checks::compile(crabsden::to_rust(source, "markers").unwrap()).unwrap();
}
