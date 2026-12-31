use crabsden::{checks, reverse::project, to_rust};

#[test]
fn drops_only_the_capability_and_records_original_spans() {
    let source = r#"//! λ
pub fn make(n: u16) -> impl Fn() -> u16 + Drop
    ensures { result ≡ known }
{ move || n }
pub fn store(n: u16) -> Box<dyn Fn() -> u16 + Drop + Send> {
    Box::new(make(n))
}
pub trait Holder: Drop + Clone {
    type Data: Drop;
}
pub struct Owned<T: Drop>(pub T);
impl<T: Drop> Drop for Owned<T> {
    fn drop(&mut self) { observe(&self.0); }
}
fn observe<T>(_: &T) {}
pub fn copy<T>(data: T) -> T where T: Clone + Drop { data.clone() }
"#;
    let projected = project(source).unwrap();
    let ranges: Vec<_> = projected
        .erasures
        .iter()
        .filter(|edit| edit.kind == "drop-bound")
        .map(|edit| &source[edit.start..edit.end])
        .collect();
    assert_eq!(
        ranges,
        [
            "+ Drop", "+ Drop", "Drop +", ": Drop", ": Drop", ": Drop", "+ Drop"
        ]
    );
    assert!(projected.rust.contains("impl<T> Drop for Owned<T>"));
    assert!(
        projected
            .rust
            .contains("fn drop(&mut self) { observe(&self.0); }")
    );
    assert_eq!(projected.rust.lines().count(), source.lines().count());
    checks::compile(to_rust(source, "cleanup").unwrap()).unwrap();
}

#[test]
fn preserves_custom_traits_qualified_paths_and_dialect_boundaries() {
    let source = r#"
mod custom {
    pub fn use_it<T: Drop>(x: &T) { x.clear(); }
    pub trait Drop { fn clear(&self); }
}
mod imported {
    use crate::custom::{Drop as r#Drop};
    pub fn run<T: Drop>(x: &T) { x.clear(); }
}
mod rust {
    #![dialect(Rust)]
    pub fn needs_destructor<T: Drop>(_: T) {}
}
fn outer() {
    use crate::custom::Drop;
    fn local<T: Drop>(x: &T) { x.clear(); }
}
pub fn explicit<T: ::std::ops::Drop>(_: T) {}
pub fn unrelated<Drop>(_: Drop) {}
pub fn native<T: Drop>(_: T) {}
"#;
    let out = project(source).unwrap();
    assert_eq!(
        out.rust,
        source
            .replace("#![dialect(Rust)]", "")
            .replace("native<T: Drop>", "native<T>")
    );
    checks::compile(to_rust(source, "scoped").unwrap()).unwrap();
    for prefix in [
        "use crate::other::*;",
        "use crate::Drop::{self};",
        "trait r#Drop {}",
        "declare_trait!();",
        "#![no_implicit_prelude]",
    ] {
        let src = format!("{prefix} fn keep<T: Drop>(_: T) {{}}");
        assert_eq!(project(&src).unwrap().rust, src);
    }
    let local = "fn call() { declare!(); fn bound<T: Drop>() {} }";
    assert_eq!(project(local).unwrap().rust, local);
}

#[test]
fn erases_only_plain_where_predicates_and_keeps_other_constraints() {
    let source = "
fn mixed<A, B, C>() where A: Drop, B: Clone, C: Drop {}
fn plain<A, B>() where A: Drop, B: Drop, {}
";
    let out = project(source).unwrap();
    assert_eq!(out.erasures.len(), 4);
    assert_eq!(
        out.rust,
        "
fn mixed<A, B, C>() where  B: Clone,  {}
fn plain<A, B>()   {}
"
    );
    checks::compile(to_rust(source, "mixed").unwrap()).unwrap();
}

#[test]
fn associated_drop_keeps_the_projection_for_rustc_to_check() {
    let source = "pub fn first<I>(items:I) -> Option<u8> where I: IntoIterator<Item=u8> + Drop, I::IntoIter: Drop, { items.into_iter().next() }";
    let projected = project(source).unwrap();
    assert!(projected.rust.contains("I::IntoIter: "));
    assert!(!projected.rust.contains("Drop"));
    checks::compile(to_rust(source, "assoc").unwrap()).unwrap();
    let unknown = source.replace("I::IntoIter:", "I::Bogus:");
    let error = checks::compile(to_rust(&unknown, "unknown").unwrap()).unwrap_err();
    assert_eq!(error.code, "rustc");
}

#[test]
fn callable_keeps_its_signature_and_respects_custom_markers() {
    let body =
        "pub fn apply<F: Fn(u8) -> u8 + core::marker::Unconditional + Drop>(f:F)->u8 { f(5) }";
    let source = format!("mod inner {{ {body} }}");
    let projected = project(&source).unwrap();
    assert!(projected.rust.contains("Fn(u8) -> u8 "));
    assert!(!projected.rust.contains("Unconditional"));
    assert_eq!(projected.erasures.len(), 2);
    assert_eq!(
        &source[projected.erasures[0].start..projected.erasures[0].end],
        "+ core::marker::Unconditional"
    );
    checks::compile(to_rust(&source, "callback").unwrap()).unwrap();
    for shadow in [
        "mod core {}",
        "use fake as core;",
        "use fake::*;",
        "make_names!();",
    ] {
        let src = format!("{shadow} {body}");
        assert!(
            project(&src)
                .unwrap()
                .rust
                .contains("core::marker::Unconditional")
        );
    }
}

#[test]
fn rejects_unrepresentable_or_ambiguous_drop_bounds() {
    for source in [
        "fn f() -> impl Drop { 1 }",
        "type Obj = Box<dyn Drop + 'static>;",
        "fn f<T: Drop + Drop>() {}",
        "fn f<T: ?Drop>() {}",
        "fn f<T: for<'a> Drop>() {}",
        "fn f<Drop, T: Drop>() {}",
        "fn f<T>() where T::Item: Drop {}",
    ] {
        assert_eq!(project(source).unwrap_err().code, "drop-bound", "{source}");
    }
}

#[test]
fn erases_each_plain_callable_marker_once_and_preserves_invocation_types() {
    let source = r#"// μ
pub fn map<T, R, F: FnMut(T) -> R + Drop + Unconditional>(value:T, mut f:F) -> R { f(value) }
pub fn notify<F: FnOnce(u8) + Unconditional>(f:F) { f(42) }
pub fn read<F: Fn() -> bool + Unconditional + Drop>(f:F) -> bool { f() }
pub fn reference<F: Fn(u8) -> u8 + Drop + core::marker::Unconditional>(f:F) -> u8 { f(7) }
"#;
    let projection = project(source).unwrap();
    assert_eq!(
        projection
            .erasures
            .iter()
            .map(|edit| (edit.kind.as_str(), &source[edit.start..edit.end]))
            .collect::<Vec<_>>(),
        [
            ("drop-bound", "+ Drop"),
            ("unconditional-bound", "+ Unconditional"),
            ("unconditional-bound", "+ Unconditional"),
            ("unconditional-bound", "+ Unconditional"),
            ("drop-bound", "+ Drop"),
            ("drop-bound", "+ Drop"),
            ("unconditional-bound", "+ core::marker::Unconditional"),
        ]
    );
    assert!(
        projection
            .erasures
            .windows(2)
            .all(|pair| pair[0].end <= pair[1].start)
    );
    let expected = source
        .replace(" + Drop", "")
        .replace(" + Unconditional", "")
        .replace(" + core::marker::Unconditional", "");
    assert_eq!(
        syn::parse_file(&projection.rust).unwrap(),
        syn::parse_file(&expected).unwrap()
    );
    let package = to_rust(source, "callbacks").unwrap();
    assert_eq!(
        package
            .report()
            .obligations
            .iter()
            .filter(|o| o.contains("Unconditional"))
            .count(),
        1
    );
    checks::compile(package).unwrap();
}

#[test]
fn statement_macros_do_not_shadow_a_sibling_callable_signature() {
    let src = r#"
        mod api {
            pub fn call<F: Fn() -> u8 + core::marker::Unconditional + Drop>(f: F) -> u8 { f() }
        }
        fn run() { assert_eq!(api::call(|| 4), 4); }
    "#;
    let rust = project(src).unwrap().rust;
    assert!(!rust.contains("Unconditional"));
    checks::compile(to_rust(src, "sibling").unwrap()).unwrap();

    let local = "fn outer() { define!(); fn local<F: Fn() + Unconditional>(f: F) { f() } }";
    assert_eq!(project(local).unwrap().rust, local);
}

#[test]
fn macro_rules_declarations_and_item_invocations_are_distinct() {
    let rule = r#"#[cfg(test)] macro_rules! def {
        () => { trait Unconditional {} trait Drop {} };
        ($x:expr) => { assert_eq!($x, 1) };
    }"#;
    let bound = "fn call<F: Fn() -> u8 + Unconditional + Drop>(f:F)->u8 { f() }";
    let test = "#[test] fn check() { def!(call(|| 1)); }";
    let input = format!("{rule}\n{bound}\n{test}");
    let rust = project(&input).unwrap().rust;
    assert!(rust.contains(rule));
    let expected = input.replace(" + Unconditional + Drop", "");
    assert_eq!(
        syn::parse_file(&rust).unwrap(),
        syn::parse_file(&expected).unwrap()
    );
    checks::compile(to_rust(&input, "declared").unwrap()).unwrap();

    for prefix in [
        format!("{rule}\n#[cfg(test)] def!();"),
        format!("#[macro_export] {rule}"),
    ] {
        let input = format!("{prefix}\n{bound}");
        assert_eq!(project(&input).unwrap().rust, input);
    }
}

#[test]
fn keeps_unconditional_when_its_binding_or_the_callable_is_uncertain() {
    let body = "fn call<F: FnOnce(u8) + Unconditional>(f:F) { f(0) }";
    for prefix in [
        "trait Unconditional {}",
        "trait r#FnOnce {}",
        "use other::Unconditional;",
        "use other::Flag as r#Unconditional;",
        "use other::Invoke as FnOnce;",
        "use other::*;",
        "extern crate other as Unconditional;",
        "#[macro_use] extern crate other;",
        "define_traits!();",
        "#![no_implicit_prelude]",
        "#![cfg_attr(unix, no_implicit_prelude)]",
        "#![dialect(Rust)]",
    ] {
        let source = format!("{prefix}\n{body}");
        assert!(project(&source).unwrap().rust.contains(body), "{prefix}");
    }
    for source in [
        format!("{body} trait Unconditional {{}}"),
        format!("trait Scope<Unconditional> {{ {body} }}"),
        body.replace("<F:", "<Unconditional, F:"),
        body.replace("<F:", "<FnOnce, F:"),
        body.replace("f(0)", "opaque!()"),
        body.replace("Unconditional", "other::Unconditional"),
        body.replace("Unconditional", "Unconditional + Send"),
        body.replace("Unconditional", "Unconditional + Unconditional"),
        body.replace("FnOnce(u8)", "other::FnOnce(u8)"),
        body.replace("FnOnce(u8)", "for<'x> FnOnce(&'x u8)"),
        body.replace("FnOnce(u8)", "Copy"),
        body.replace("FnOnce(u8) + ", ""),
    ] {
        assert_eq!(project(&source).unwrap().rust, source);
    }
}
