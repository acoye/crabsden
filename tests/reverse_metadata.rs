use crabsden::{checks, reverse::project, to_rust};

#[test]
fn type_metadata_keeps_the_bound_method_and_destructor() {
    let source = r#"// π
pub trait Test<U> { fn accepts(&self, n: U) -> bool; }
impl Test<u8> for u8 {
    fn accepts(&self, n: u8) -> bool { *self < n }
}
#[uses(std::alloc::Global)]
pub struct Token(pub u8);
impl Drop for Token {
    fn drop(&mut self) { self.0 = 0; }
}
mod values {
    #[uses(
        super::Token,
    )]
    #[derive(Clone)]
    #[keyed_by(super::Test, Eq,)]
    pub enum Filter<T: super::Test<u8>> where T: Eq { Off, On(T) }
}
pub fn accepts(n: u8) -> bool {
    let filter = values::Filter::On(4u8);
    match filter { values::Filter::On(k) => k.accepts(n), _ => false }
}"#;
    let out = project(source).unwrap();
    assert_eq!(
        out.erasures
            .iter()
            .map(|e| (e.kind.as_str(), &source[e.start..e.end]))
            .collect::<Vec<_>>(),
        [
            ("attribute:uses", "#[uses(std::alloc::Global)]"),
            ("attribute:uses", "#[uses(\n        super::Token,\n    )]"),
            ("attribute:keyed_by", "#[keyed_by(super::Test, Eq,)]"),
        ]
    );
    assert_eq!(source.lines().count(), out.rust.lines().count());
    for kept in [
        "#[derive(Clone)]",
        "T: super::Test<u8>",
        "T: Eq",
        "k.accepts(n)",
        "self.0 = 0;",
    ] {
        assert!(out.rust.contains(kept), "{kept}");
    }
    let package = checks::compile(to_rust(source, "filters").unwrap()).unwrap();
    for kind in ["thread-local initialization", "default trait dispatch"] {
        assert_eq!(
            package
                .report()
                .obligations
                .iter()
                .filter(|s| s.contains(kind))
                .count(),
            1
        );
    }
}

#[test]
fn malformed_metadata_and_non_data_placements_are_refused() {
    for name in ["uses", "keyed_by"] {
        for args in [
            "",
            "()",
            "(,)",
            "(Eq,,)",
            "[Eq]",
            "{Eq}",
            " = \"Eq\"",
            "(Eq, Eq)",
            "(Eq())",
            "(Eq!)",
            "(Eq::<u8>)",
            "(Eq<T>)",
            "(crate)",
            "(a::super::Eq)",
            "(a::self::Eq)",
            "(Self::Eq)",
            "(::Eq)",
            "(a::)",
            "(r#Eq)",
            "(Eq + Eq)",
        ] {
            let source = format!("#[{name}{args}] struct Token<T: Eq>(T);");
            assert_eq!(
                project(&source).unwrap_err().code,
                "proof-attribute",
                "{source}"
            );
        }
        for template in [
            "@ fn f() {}",
            "@ type S = u8;",
            "@ trait S {}",
            "@ static S: u8 = 0;",
            "@ union S { n: u8 }",
            "struct S { @ n: u8 }",
            "enum S { @ X }",
            "struct S<@ T: Eq>(T);",
            "fn f() { @ let x = 1; }",
            "@ mod m {}",
            "struct S<T: Eq>(T); @ impl<T: Eq> S<T> {}",
            "@! struct S<T: Eq>(T);",
        ] {
            let source = template
                .replace("@!", &format!("#![{name}(Eq)]"))
                .replace('@', &format!("#[{name}(Eq)]"));
            assert!(project(&source).is_err(), "{source}");
        }
        let nested = format!("wrapper! {{ #[{name}(Eq)] struct S<T: Eq>(T); }}");
        assert_eq!(project(&nested).unwrap_err().code, "proof-in-macro");
        let conditional = format!("#[cfg_attr(test, {name}(Eq))] struct S<T: Eq>(T);");
        assert_eq!(
            project(&conditional).unwrap_err().code,
            "unsupported-attribute"
        );
    }
}

#[test]
fn witness_requires_the_same_unconditional_trait_path() {
    for source in [
        "#[keyed_by(Eq)] struct S;",
        "#[keyed_by(Eq)] struct S<T: other::Eq>(T);",
        "#[keyed_by(other::Eq)] struct S<T: Eq>(T);",
        "#[keyed_by(Eq, Ord)] struct S<T: Eq>(T);",
        "#[keyed_by(Eq)] struct S<T> where u8: Eq { value: T }",
        "#[keyed_by(Eq)] struct S<T: ?Eq>(T);",
        "#[keyed_by(Eq)] struct S<#[cfg(test)] T: Eq>(T);",
        "#[keyed_by(Drop)] struct S<T: Drop>(T);",
        "#[keyed_by(Eq)] #[keyed_by(Eq)] struct S<T: Eq>(T);",
    ] {
        assert_eq!(
            project(source).unwrap_err().code,
            "proof-attribute",
            "{source}"
        );
    }
}

#[test]
fn executable_dispatch_and_thread_local_storage_stay_outside_metadata() {
    for (source, code) in [
        (
            "#[dyn_form(Erased)] struct Holder<T>(T);",
            "unsupported-attribute",
        ),
        (
            "#[thread_local(uses(Cache))] static LOCAL: u8 = 0;",
            "unsupported-attribute",
        ),
        (
            "thread_local! { #[uses(Cache)] static LOCAL: u8 = 0; }",
            "proof-in-macro",
        ),
        (
            "#[keyed_by(Rank)] struct S<T: Rank>(T); impl Rank for u8 as Custom {}",
            "unsupported-syntax",
        ),
        (
            "#[uses(Cache)] struct S; fn f() { unsafe {} }",
            "unsafe-runtime",
        ),
    ] {
        assert_eq!(project(source).unwrap_err().code, code, "{source}");
    }
}

#[test]
fn unbounded_drop_derives_allow_moving_fields_and_keep_real_cleanup() {
    let source = r#"pub trait Policy<T> {}
#[derive_where(Drop)]
#[keyed_by(Policy)]
pub struct Coded<T: Drop, P: Policy<T>>(T, P);
pub fn decode<T: Drop, P: Policy<T>>(value: Coded<T, P>) -> T { value.0 }
#[derive_where(Drop,)]
pub enum Wrapped<T> { Item(T), None }
pub struct Resource(u8);
impl Drop for Resource { fn drop(&mut self) { self.0 = 0; } }"#;
    let out = project(source).unwrap();
    assert_eq!(
        out.erasures
            .iter()
            .filter(|e| e.kind == "derive:Drop")
            .map(|e| &source[e.start..e.end])
            .collect::<Vec<_>>(),
        ["#[derive_where(Drop)]", "#[derive_where(Drop,)]"]
    );
    assert!(out.rust.contains("impl Drop for Resource"));
    assert!(out.rust.contains("P: Policy<T>"));
    assert!(!out.rust.contains("T: Drop"));
    checks::compile(to_rust(source, "cleanup").unwrap()).unwrap();

    for source in [
        "#[derive_where(Clone)] struct S;",
        "#[derive_where(Drop, Clone)] struct S;",
        "#[derive_where(Drop, Drop)] struct S;",
        "#[derive_where(Drop)] #[derive(Drop)] struct S;",
        "#[derive_where(Drop)] #[derive_where(Drop)] struct S;",
        "#[derive_where(other::Drop)] struct S;",
        "#[derive_where[Drop]] struct S;",
        "#[derive_where(Drop)] fn f() {}",
        "wrap! { #[derive_where(Drop)] struct S; }",
        "#[cfg_attr(test, derive_where(Drop))] struct S;",
    ] {
        assert!(project(source).is_err(), "{source}");
    }
}
