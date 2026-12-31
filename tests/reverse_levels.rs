use crabsden::{checks, crate_target, reverse::project, to_rust};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

fn library(source: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/lib.rt"), source).unwrap();
    dir
}

#[test]
fn dependency_signatures_travel_one_edge_at_a_time() {
    let leaf = library("pub fn choose<level u, T>(value: T) -> T { value }");
    let middle_source = r#"use base::choose as select;
pub fn count<level high, level low>(n: u8) -> u8
where high >= low + 1, logic high {
    select::<0, u8>(n)
}
pub fn block<level u, const N: usize>() -> usize { N }
pub fn ordinary<const N: usize>() -> usize { N }"#;
    let middle = library(middle_source);
    let root_source = r#"use adapter::{count as read, block, ordinary};
pub fn sum() -> usize {
    usize::from(read::<_, 2>(5)) + block::<4>() + ordinary::<7>()
}"#;
    let root = library(root_source);
    let deps = BTreeMap::from([
        ("adapter".into(), middle.path().to_owned()),
        ("base".into(), leaf.path().to_owned()),
    ]);
    let edges = BTreeMap::from([
        ("consumer".into(), BTreeSet::from(["adapter".into()])),
        ("adapter".into(), BTreeSet::from(["base".into()])),
        ("base".into(), BTreeSet::new()),
    ]);
    let pkg = crate_target::with_graph(root.path(), "consumer", None, &deps, &edges).unwrap();
    let generated = pkg.file("src/lib.rs").unwrap();
    assert!(generated.contains("read(5)"));
    assert!(generated.contains("block::<4>() + ordinary::<7>()"));
    assert!(
        pkg.file("deps/adapter/src/lib.rs")
            .unwrap()
            .contains("select::< u8>(n)")
    );
    let report = pkg.report().crate_target.as_ref().unwrap();
    let edits = &report.files["src/lib.rt"].erasures;
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].kind, "level-argument");
    assert_eq!(&root_source[edits[0].start..edits[0].end], "::<_, 2>");
    let mid = &report.dependencies["adapter"].files["src/lib.rt"];
    let arg = mid
        .erasures
        .iter()
        .find(|e| e.kind == "level-argument")
        .unwrap();
    assert_eq!(&middle_source[arg.start..arg.end], "0,");
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|note| note.contains("universe"))
    );

    // Undeclared transitive imports never receive a signature, even where
    // a known signature would reject this argument before compilation.
    fs::write(
        root.path().join("src/lib.rt"),
        "use base::choose; pub fn bad() { choose::<17, u8>(5); }",
    )
    .unwrap();
    let err = crate_target::with_graph(root.path(), "consumer", None, &deps, &edges).unwrap_err();
    assert_eq!(err.code, "rustc");
}

#[test]
fn direct_imports_require_visible_unambiguous_declarations() {
    let dep = library("pub fn rank<level u>() {}");
    let deps = BTreeMap::from([("base".into(), dep.path().to_owned())]);
    for source in [
        "use base::rank; fn f() { let rank = local; rank::<1>(); }",
        "use base::rank as r; fn f(r#r: u8) { r::<1>(); }",
        "use base::rank; fn f() { use custom::*; rank::<1>(); }",
        "use base::rank; fn f() { fn rank<const N: usize>() {} rank::<1>(); }",
        "use base::rank; fn f() { rank::<17>(); }",
        "use base::rank; fn f() { rank::<{ side_effect() }>(); }",
    ] {
        let root = library(source);
        let err =
            crate_target::with_dependencies(root.path(), "consumer", None, &deps).unwrap_err();
        assert_eq!(err.code, "logic-level", "{source}: {err}");
    }

    for declaration in [
        "fn rank<level u>() {}",
        "pub(crate) fn rank<level u>() {}",
        "#[cfg(test)] pub fn rank<level u>() {}",
        "pub mod child { pub fn rank<level u>() {} } pub use child::rank;",
    ] {
        fs::write(dep.path().join("src/lib.rt"), declaration).unwrap();
        let root = library("use base::rank; fn f() { rank::<17>(); }");
        let err =
            crate_target::with_dependencies(root.path(), "consumer", None, &deps).unwrap_err();
        assert_eq!(err.code, "rustc", "{declaration}: {err}");
    }
}

#[test]
fn scoped_levels_retain_runtime_arguments_and_calls() {
    let source = r#"// α
fn route<level hi,
         level lo, T>(value: T) -> T
where hi >= { lo + 1 }, logic hi
    ghost witness: { T → Type lo }
    ensures { witness result }
{
    value
}
pub fn send<level outer, level inner, F: FnOnce<inner>(u16) -> u16>(f: F) -> u16
where outer >= inner + 1, logic outer
{
    f(route::<outer, inner, u16>(31))
}
pub fn constant() -> u16 { route::<_, 0, _>(99) }
"#;
    let out = project(source).unwrap();
    assert_eq!(out.rust.lines().count(), source.lines().count());
    let edits = out
        .erasures
        .iter()
        .filter(|e| e.kind == "level-argument")
        .map(|e| &source[e.start..e.end])
        .collect::<Vec<_>>();
    assert_eq!(edits, ["<inner>", "outer, inner,", "_, 0,"]);
    assert!(out.rust.contains("FnOnce(u16) -> u16"));
    assert!(out.rust.contains("f(route::< u16>(31))"));
    assert!(out.rust.contains("route::< _>(99)"));
    checks::compile(to_rust(source, "router").unwrap()).unwrap();
}

#[test]
fn callable_and_generic_level_forms_compile_alongside_rust_generics() {
    let source = r#"fn tap<level u>(n: u32) -> u32 { n + 1 }
fn batch<level u, const N: usize>(v: [u32; N]) -> [u32; N] { v }
fn plain<level>(v: level) -> level { v }
pub fn run<'a, level u, F: FnMut<u>(u32) -> u32>(
    f: &'a mut F, pointer: fn<u>(u32) -> u32, other: &dyn Fn<0>(u32) -> u32,
) -> u32 {
    let n = batch::<1>([7])[0];
    let keep: fn<u>(u32) -> u32 = pointer;
    other(f(keep(tap::<u>(plain::<u32>(n)))))
}
pub fn next() -> u32 { tap::<1>(4) }"#;
    let out = project(source).unwrap();
    assert!(out.rust.contains("fn run<'a,  F: FnMut(u32)"));
    assert!(out.rust.contains("batch::<1>([7])"));
    assert!(out.rust.contains("fn plain<level>(v: level) -> level"));
    assert!(out.rust.contains("tap(plain::<u32>(n))"));
    assert!(out.rust.contains("tap(4)"));
    checks::compile(to_rust(source, "runners").unwrap()).unwrap();
}

#[test]
fn rust_only_and_foreign_paths_are_untouched() {
    let source = r#"fn echo<level u, T>(v: T) -> T { v }
fn call() {
    echo::<u8>(1);
    foreign::echo::<0, u8>(1);
    other::<0, _>(3);
    item.echo::<1>(2);
}"#;
    let out = project(source).unwrap();
    assert_eq!(out.erasures.len(), 1);
    assert_eq!(out.rust, source.replace("level u,", ""));
    let rust =
        "struct Fn<T>(T); fn FnOnce<T>(x: T) -> T { x } fn run<level>(x: level) -> level { x }";
    assert_eq!(project(rust).unwrap().rust, rust);
    let names =
        "fn echo<level u, level, logic>(v: level, w: logic) -> logic where level: Copy { w }";
    assert_eq!(project(names).unwrap().rust, names.replace("level u,", ""));
}

#[test]
fn shadowed_callees_and_ambiguous_names_fail_closed() {
    for shadow in [
        "let step = other;",
        "let r#step = other;",
        "use m::step;",
        "use m::other as step;",
        "use m::*;",
        "fn step<const N: usize>() {}",
        "provide!();",
    ] {
        let src = format!("fn step<level u>() {{}} fn run() {{ {shadow} step::<1>(); }}");
        assert_eq!(project(&src).unwrap_err().code, "logic-level", "{src}");
    }
    for shadow in [
        "trait Fn {}",
        "use custom::Fn;",
        "use custom::Other as r#Fn;",
        "use custom::*;",
        "#![no_implicit_prelude]",
        "make_traits!();",
    ] {
        let src = format!("{shadow} fn run<level u, F: Fn<u>()>(_f: F) {{}}");
        assert_eq!(project(&src).unwrap_err().code, "logic-level", "{src}");
    }
}

#[test]
fn level_scope_and_expression_grammar_reject_executable_syntax() {
    for source in [
        "fn f<level u, level u>() {}",
        "fn f<level u, 'a>() {}",
        "fn f<level u, const u: usize>() {}",
        "fn f<level u>() where u >= 17, logic u {}",
        "fn f<level u>() where u >= { side_effect() }, logic u {}",
        "fn f<level u>() where u >= u + 1, logic u {}",
        "fn f<level u, level v>() where u >= v + x, logic u {}",
        "fn f<level u, level v>() where u >= v + 1, logic v {}",
        "fn f<level u>(p: fn<v>()) {}",
        "fn f<level u, F: Fn<{ side_effect() }>()>(_f: F) {}",
        "fn f<level u>() { let r#u = 3; }",
        "fn f<level u>() { consume::<u>(); }",
        "fn f<level u>() { fn nested(p: fn<u>()) {} }",
        "fn f<level u>() {} fn g() { f::<u>(); }",
        "fn f<level u>() logic u {} fn g() { f::<1>(); }",
        "fn f<level u>() {} fn g() { f::<{ side_effect() }>(); }",
        "fn f<level u>() {} fn g() { f::<1u8>(); }",
        "fn f<level u>() {} fn g() { f::<17>(); }",
        "fn f<level u>() {} fn g() { f::<X>(); }",
        "fn f<level u>() { unsafe {} }",
        "fn f() { stringify!(fn<u>(u32)); }",
        "fn f() { stringify!(Fn<u>()); }",
    ] {
        assert!(project(source).is_err(), "{source}");
    }
}
