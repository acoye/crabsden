use crabsden::{Result, crate_target, package::Package};
use std::{fs, process::Command};

fn translate(root: &str, source: &str) -> Result<Package> {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join(root), source).unwrap();
    crate_target::to_rust(dir.path(), "collection_demo", None)
}

fn count(pkg: &Package) -> Option<usize> {
    let target = pkg.report().crate_target.as_ref().unwrap();
    target.files[&target.root].collection_adaptations
}

#[test]
fn reserves_before_growth_and_preserves_owned_arguments() {
    // The test input is authored here. Exercise deterministic capacity overflow
    // without exhausting the allocator, and observe clones through Rc counts.
    let package = translate(
        "main.rt",
        r#"
use std::alloc::AllocError;

fn append(v: &mut Vec<u8>, x: u8) -> Result<(), u8> { v.try_push(x) }

fn sample() -> Result<Vec<u8>, AllocError> {
    let mut v = Vec::new();
    v.try_extend_from_copies(&[3, 5])?;
    v.try_extend_from_copies(&[])?;
    v.try_insert(1, 4).map_err(|_| AllocError)?;
    v.try_resize(5, 6)?;
    v.try_resize(4, 8)?;
    Ok(v)
}

fn valid() -> Result<bool, AllocError> {
    let mut bytes: Vec<u8> = sample()?;
    append(&mut bytes, 7).map_err(|_| AllocError)?;
    if bytes.try_resize(usize::MAX, 1) != Err(AllocError)
        || bytes.as_slice() != &[3, 4, 5, 6, 7] { return Ok(false); }
    let mut label = String::new();
    label.try_push('🦀')?;
    label.try_push_str(" λ")?;
    if label.as_str() != "🦀 λ" { return Ok(false); }

    let item = ::std::rc::Rc::new(1u8);
    let mut list: Vec<::std::rc::Rc<u8>> = Vec::new();
    let mut calls = 0;
    list.try_push({ calls += 1; item.clone() }).map_err(|_| AllocError)?;
    list.try_insert({ calls += 1; 0 }, { calls *= 2; item.clone() }).map_err(|_| AllocError)?;
    list.try_extend_from_slice(::std::slice::from_ref(&item))?;
    if calls != 4 || ::std::rc::Rc::strong_count(&item) != 4 { return Ok(false); }
    drop(list);
    Ok(::std::rc::Rc::strong_count(&item) == 1)
}

fn main() -> u8 { if valid() == Ok(true) { 0 } else { 1 } }
"#,
    )
    .unwrap();
    assert_eq!(count(&package), Some(13));
    let source = package.file("src/main.rs").unwrap();
    assert!(source.contains("try_reserve"));
    assert!(!source.contains("trait "));
    assert!(
        package
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("allocation"))
    );
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("program");
    package.publish(&output).unwrap();
    let run = Command::new(env!("CARGO"))
        .current_dir(output)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["run", "--offline", "--locked", "--quiet"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
}

#[test]
fn preserves_the_diverging_type_of_heap_termination() {
    let pkg = translate(
        "lib.rt",
        r#"
use std::alloc::out_of_memory;
pub fn halt() -> ! { out_of_memory() }
pub fn stop() -> u8 { std::alloc::out_of_memory() }
pub fn finish() -> ! { ::std::alloc::out_of_memory() }
"#,
    )
    .unwrap();
    assert_eq!(count(&pkg), Some(3));
    assert_eq!(
        pkg.file("src/lib.rs")
            .unwrap()
            .matches("::std::process::abort")
            .count(),
        3
    );
}

#[test]
fn leaves_shadowed_names_and_existing_rust_methods_alone() {
    for source in [
        "struct Vec; impl Vec { fn try_push(&mut self, _: u8) -> bool { true } }
         fn f(mut v: Vec) -> bool { v.try_push(1) }",
        "trait Add { fn try_push(&mut self, x: u8) -> bool; }
         impl Add for Vec<u8> { fn try_push(&mut self, x: u8) -> bool { self.contains(&x) } }
         fn f(v: &mut Vec<u8>) -> bool { v.try_push(1) }",
        "mod std { pub mod alloc { pub fn out_of_memory() -> u8 { 8 } } }
         fn f() -> u8 { std::alloc::out_of_memory() }",
        "mod other { pub mod alloc { pub fn out_of_memory() -> u8 { 9 } } }
         use crate::other as std;
         fn f() -> u8 { std::alloc::out_of_memory() }",
        "fn f(v: &mut Vec<u8>) { let _ = v.try_reserve(1); }",
    ] {
        let pkg = translate("lib.rt", source).unwrap();
        assert_eq!(count(&pkg), None);
        assert_eq!(pkg.file("src/lib.rs").unwrap().trim(), source.trim());
    }
}

#[test]
fn does_not_guess_ambiguous_types_or_export_a_replacement_allocator_error() {
    for source in [
        "fn f(v: &mut Vec<u8>) { let mut v = Vec::<u8>::new(); let _ = v.try_push(5); }",
        "use std::alloc::AllocError;
         pub fn f(v: &mut String) -> Result<(), AllocError> { v.try_push('a') }",
        "use std::alloc::AllocError;
         fn f(v: &mut Vec<String>) -> Result<(), AllocError> { v.try_resize(3, String::new()) }",
    ] {
        assert_eq!(translate("lib.rt", source).unwrap_err().code, "rustc");
    }
}

#[test]
fn zeroed_storage_grows_by_count_and_destruction_enforces_emptiness() {
    // Execute only this authored fixture. Overflow and impossible capacity
    // are deterministic failures, with no attempt to exhaust the host.
    let package = translate(
        "main.rt",
        r#"
use std::io;
const N: usize = 2;

fn append(v: &mut Vec<u32>, count: usize) {
    v.extend_zeroed(count);
}

fn consume(v: Vec<String>) { v.destroy_empty(); }

fn main() -> u8 {
    let _ = io::empty();
    let mut calls = 0u8;
    let mut words: Vec<u32> = Vec::zeroed({ calls += 1; N });
    if words.as_slice() != &[0, 0] { return 1; }
    match std::env::args().nth(1).as_deref() {
        Some("nonempty") => { words.destroy_empty(); return 2; }
        Some("overflow") => { append(&mut words, usize::MAX); return 3; }
        Some("capacity") => { let _ = Vec::<u32>::zeroed(usize::MAX); return 4; }
        _ => {}
    }
    words[1] = 17;
    words.extend_zeroed({ calls += 1; 3 });
    append(&mut words, 0);
    if words.as_slice() != &[0, 17, 0, 0, 0] || calls != 2 { return 5; }
    words.clear();
    words.destroy_empty();
    let mut jobs = vec![String::from("job")];
    drop(jobs.pop());
    consume(jobs);
    let zero = Vec::<f64>::zeroed(1);
    let mut flags = Vec::<bool>::zeroed(0);
    flags.extend_zeroed(1);
    if zero[0].to_bits() != 0 || flags.as_slice() != &[false] { return 6; }
    0
}
"#,
    )
    .unwrap();
    let src = package.file("src/main.rs").unwrap();
    assert_eq!(count(&package), Some(10));
    assert!(src.contains("try_reserve_exact") && src.contains("checked_add"));
    assert!(!src.contains("unsafe"));
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("program");
    package.publish(&output).unwrap();
    let build = Command::new(env!("CARGO"))
        .current_dir(output)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["build", "--offline", "--locked", "--quiet"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let exe = dir
        .path()
        .join("target/debug/collection_demo")
        .with_extension(std::env::consts::EXE_EXTENSION);
    let run = |arg: &str| {
        Command::new(&exe)
            .current_dir(dir.path())
            .arg(arg)
            .output()
            .unwrap()
    };
    let ordinary = run("ordinary");
    assert!(ordinary.status.success(), "{ordinary:?}");
    for case in ["nonempty", "overflow", "capacity"] {
        let rejected = run(case);
        assert!(!rejected.status.success(), "{rejected:?}");
        #[cfg(unix)]
        assert!(rejected.status.code().is_none(), "{rejected:?}");
    }
}

#[test]
fn zero_storage_is_closed_to_rattles_builtin_primitives() {
    for source in [
        "fn f() -> Vec<char> { Vec::zeroed(2) }",
        "#[derive(Clone, Copy)] struct Token(u8); fn f(v: &mut Vec<Token>) { v.extend_zeroed(2); }",
        "fn f(v: &mut Vec<u8>) { v.destroy_empty(); }",
        "fn f(v: Vec<u8>) -> Vec<u8> { v.destroy_empty(); v }",
    ] {
        assert_eq!(translate("lib.rt", source).unwrap_err().code, "rustc");
    }
    let custom = translate(
        "lib.rt",
        r#"
struct Vec;
impl Vec {
    fn zeroed(_: usize) -> Self { Self }
    fn extend_zeroed(&mut self, _: usize) {}
    fn destroy_empty(self) {}
}
pub fn run() {
    let mut v = Vec::zeroed(4);
    v.extend_zeroed(1);
    v.destroy_empty();
}"#,
    )
    .unwrap();
    assert_eq!(count(&custom), None);
}

#[test]
fn sibling_imports_allow_plain_items_but_preserve_extension_traits() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("lib.rt"), "mod hooks; mod worker;").unwrap();
    fs::write(
        src.join("worker.rt"),
        r#"
use crate::hooks::Hook;
pub fn run() -> usize {
    let mut v = vec![Hook::new()];
    let _ = v.pop();
    v.destroy_empty();
    0
}"#,
    )
    .unwrap();
    fs::write(
        src.join("hooks.rt"),
        "pub struct Hook; impl Hook { pub fn new() -> Hook { Hook } }",
    )
    .unwrap();
    let ordinary = crate_target::to_rust(dir.path(), "inventory", None).unwrap();
    assert!(
        ordinary
            .file("src/worker.rs")
            .unwrap()
            .contains("__rr_destroy")
    );
    fs::write(
        src.join("hooks.rt"),
        r#"
pub trait Hook {
    fn zeroed(n: usize) -> Self;
    fn extend_zeroed(&mut self, n: usize);
    fn destroy_empty(self) -> usize;
}
impl Hook for Vec<usize> {
    fn zeroed(n: usize) -> Self { vec![n] }
    fn extend_zeroed(&mut self, n: usize) { self.push(n); }
    fn destroy_empty(self) -> usize { self.len() }
}
"#,
    )
    .unwrap();
    let worker = r#"
use crate::hooks::Hook;
pub fn run() -> usize {
    let mut v: Vec<usize> = Vec::zeroed(1);
    v.extend_zeroed(2);
    v.destroy_empty()
}"#;
    fs::write(src.join("worker.rt"), worker).unwrap();
    let custom = crate_target::to_rust(dir.path(), "inventory", None).unwrap();
    assert_eq!(custom.file("src/worker.rs").unwrap().trim(), worker.trim());
}

#[test]
fn bounds_generated_helpers_before_compilation() {
    let source = format!(
        "fn f() {{ {} }}",
        "let _ = Vec::<u8>::zeroed(1);".repeat(1025)
    );
    assert_eq!(translate("lib.rt", &source).unwrap_err().code, "collection");
}
