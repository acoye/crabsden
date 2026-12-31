use crabsden::{checks, crate_target, reverse::project, to_rust};
use std::collections::BTreeMap;
use std::fs;

#[test]
fn callback_references_erase_only_proven_level_arguments() {
    let source = r#"fn wrap<level u, F: FnOnce<u>(u8) -> u8 + Drop>(f: F) -> u8 { f(5) }
fn twice(x: u8) -> u8 { x * 2 }
fn invoke<T, R, F: FnMut(T) -> R + Drop + Unconditional>(mut f: F, arg: T) -> R { f(arg) }
fn bias<const N: u8, T>(_: T) -> u8 { N }
pub fn sample<level v>() -> u8 {
    let saved: fn(fn(u8) -> u8) -> u8 = wrap::<v, fn(u8) -> u8>;
    invoke(wrap::<0, _>, twice) + saved(twice) + wrap::<1, _>(twice)
        + invoke(bias::<2, _>, true)
}
"#;
    let projection = project(source).unwrap();
    assert_eq!(
        projection
            .erasures
            .iter()
            .filter(|e| e.kind == "level-argument")
            .map(|e| &source[e.start..e.end])
            .collect::<Vec<_>>(),
        ["<u>", "v,", "0,", "1,"]
    );
    assert!(projection.rust.contains("invoke(wrap::< _>, twice)"));
    assert!(projection.rust.contains("invoke(bias::<2, _>, true)"));
    assert!(projection.rust.contains("wrap::< fn(u8) -> u8>"));
    checks::compile(to_rust(source, "callbacks").unwrap()).unwrap();
}

#[test]
fn function_references_require_a_unique_matching_level_signature() {
    let declaration = "fn route<level l, T>(x: T) -> T { x }";
    for shadow in [
        "let route = other;",
        "fn route<const N: u8, T>(x: T) -> T { x }",
        "use crate::tools::forward as r#route;",
        "use crate::tools::*;",
        "bind!();",
    ] {
        let source = format!("{declaration} fn sample() {{ {shadow} take(route::<0, _>); }}");
        assert_eq!(
            project(&source).unwrap_err().code,
            "logic-level",
            "{shadow}"
        );
    }
    for argument in ["17", "0usize", "{ run() }", "outside"] {
        let source = format!("{declaration} fn sample() {{ take(route::<{argument}, _>); }}");
        assert_eq!(
            project(&source).unwrap_err().code,
            "logic-level",
            "{argument}"
        );
    }
    let source = format!(
        "{declaration} fn sample() {{ take(route::<u8>, other::route::<0, _>, foreign::<1, _>); }}"
    );
    assert_eq!(
        project(&source).unwrap().rust,
        source.replace("level l,", "")
    );
}

#[test]
fn callback_fields_preserve_runtime_generics_and_round_trip() {
    let source = r#"use core::marker::Unconditional;

pub struct Pair<level u, T> {
    pub read: fn<u>(T) -> T,
    pub next: Box<dyn Fn<u>(T) -> T + Drop + Unconditional>,
}

pub fn route<level x, level y>(value: u16, callback: &Pair<{ max(x, y) }, u16>) -> u16 {
    (callback.next)((callback.read)(value))
}
pub fn borrow<level z>(f: &mut (dyn FnMut<z>(u16) + Unconditional)) { f(8) }
pub fn zero<level u>(p: &Pair<0, u16>) { (p.read)(0); }
"#;
    let out = project(source).unwrap();
    assert_eq!(out.rust.lines().count(), source.lines().count());
    assert!(out.rust.contains("Pair< T>"));
    assert!(out.rust.contains("read: fn(T) -> T"));
    assert!(out.rust.contains("dyn Fn(T) -> T"));
    assert!(out.rust.contains("callback: &Pair< u16>"));
    assert!(!out.rust.contains("Unconditional"));
    let edits = |kind: &str| out.erasures.iter().filter(|e| e.kind == kind).count();
    assert_eq!(edits("unconditional-bound"), 2);
    assert_eq!(edits("unconditional-import"), 1);
    assert_eq!(edits("drop-bound"), 1);
    assert!(
        out.erasures
            .windows(2)
            .all(|pair| pair[0].end <= pair[1].start)
    );
    let package = checks::compile(to_rust(source, "pairing").unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("package");
    package.publish(&path).unwrap();
    let back = crate_target::to_rattle(&path, "pairing", false, None).unwrap();
    assert!(
        back.report()
            .crate_target
            .as_ref()
            .unwrap()
            .round_trip_compiler
            .is_some()
    );
}

#[test]
fn structs_and_safe_impls_share_their_declared_level_positions() {
    let source = r#"pub struct Stamp<level outer, level sub> where outer >= sub + 1, logic outer {
    pub amount: u8,
    ghost witness: { Type sub },
}
impl<level a, level b> Stamp<a,b> where a >= { b + 1 }, logic a {
    pub fn amount(&self) -> u8 { self.amount }
}
pub fn view<level x, level y>(v: &Stamp<x,y>) -> u8
where x >= y + 1, logic x { v.amount() }
"#;
    let parsed = project(source).unwrap();
    assert!(parsed.rust.contains("impl Stamp "));
    assert!(parsed.rust.contains("v: &Stamp)"));
    checks::compile(to_rust(source, "stamped").unwrap()).unwrap();
}

#[test]
fn a_consumer_can_instantiate_safe_callbacks_in_a_validated_dependency() {
    fn library(source: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/lib.rt"), source).unwrap();
        dir
    }
    let base = library(
        r#"
pub struct Visitor<level u> { pub inspect: fn<u>(u8) -> u8 }
pub fn run<level x>(visitor: &Visitor<{max(x, 1)}>) -> u8 { (visitor.inspect)(21) }
pub fn move_one<level x, F: FnOnce<x>(u8) -> u8>(f: F) -> u8 { f(6) }
"#,
    );
    let consumer = library(
        r#"
use visits::{Visitor, run, move_one};
fn twice(v: u8) -> u8 { v * 2 }
pub fn sample() -> u8 {
    run::<0>(&Visitor { inspect: twice }) + move_one::<2, _>(twice)
}
"#,
    );
    let deps = BTreeMap::from([("visits".into(), base.path().to_owned())]);
    let pkg = crate_target::with_dependencies(consumer.path(), "sample", None, &deps).unwrap();
    let rust = pkg.file("src/lib.rs").unwrap();
    assert!(rust.contains("run(&Visitor"));
    assert!(rust.contains("move_one::< _>(twice)"));
}

#[test]
fn foreign_paths_and_ordinary_rust_generic_names_are_unchanged() {
    let ordinary = "struct Call<level>(level); struct Fn<T>(T); trait Unconditional {}
        fn f<const N: usize>(v: Call<u8>) -> Call<u8> { v }";
    assert_eq!(project(ordinary).unwrap().rust, ordinary);
    let source = "struct Callback<level u> { a: fn<u>() }
        fn f(x: other::Callback<1>) {}";
    assert!(project(source).unwrap().rust.contains("other::Callback<1>"));
    for prefix in ["trait Unconditional {}", "use other::Unconditional;"] {
        let input = format!("{prefix} struct X<level u> {{ f: Box<dyn Fn<u>() + Unconditional> }}");
        assert!(project(&input).unwrap().rust.contains("+ Unconditional"));
    }
    let shadowed = "mod core { pub mod marker { pub trait Unconditional {} } }
        use core::marker::Unconditional;
        struct Slot<level n> { task: Box<dyn Fn<n>() + Unconditional> }";
    let projected = project(shadowed).unwrap();
    assert!(projected.rust.contains("use core::marker::Unconditional;"));
    assert!(projected.rust.contains("+ Unconditional"));
}

#[test]
fn refuses_runtime_expressions_and_misplaced_or_shadowed_level_names() {
    let decl = "struct Boxed<level z> { f: fn<z>() }";
    for use_site in [
        "fn f<level x>(p: Boxed<{ debug(x) }>) {}",
        "fn f<level x>(p: Boxed<{ max(x, effect()) }>) {}",
        "fn f<level x>(p: Boxed<{ max(x, 17) }>) {}",
        "fn f<level x>(p: Boxed<{ max(x, y) }>) {}",
        "fn f<level x>(p: Boxed<{ max(x, 1); 1 }>) {}",
        "fn max() {} fn f<level x>(p: Boxed<{ max(x, 1) }>) {}",
        "fn f<level x, Boxed>(p: Boxed<x>) {}",
        "fn f<level x>(p: Boxed<x>) { let x = 1; }",
        "fn f(p: Boxed<other>) {}",
        "unsafe impl<level u> Owns for Boxed<u> {}",
    ] {
        let input = format!("{decl}\n{use_site}");
        assert!(project(&input).is_err(), "{input}");
    }
    for source in [
        "struct X<level u> { ghostless: u }",
        "struct X<level u> { f: fn<other>() }",
        "trait Fn {} struct X<level u> { f: Box<dyn Fn<u>()> }",
        "use core::marker::Unconditional; struct X<level u> { f: Box<dyn Fn<u>() + Unconditional> } fn f<T: Unconditional>() {}",
    ] {
        assert!(project(source).is_err(), "{source}");
    }
}
