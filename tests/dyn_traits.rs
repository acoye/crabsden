use crabsden::{crate_target, package::Package};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

fn write(base: &Path, file: &str, body: &str) {
    let src = base.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join(file), body).unwrap();
}

fn run(package: &Package) {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("app");
    package.publish(&out).unwrap();
    let result = Command::new(env!("CARGO"))
        .current_dir(out)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["run", "--locked", "--offline", "--quiet"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
}

#[test]
fn heterogeneous_borrows_keep_owned_clone_mutation_and_drop_effects() {
    let dir = tempfile::tempdir().unwrap();
    let provider = dir.path().join("ledger");
    write(
        &provider,
        "lib.rt",
        r#"#![dialect(Rust)]
pub trait Press: Clone {
    fn key(&self) -> u8;
    fn batch(&self) -> Vec<Self>;
    fn release(&mut self) -> Option<Self>;
}
pub fn snapshot(p: &dyn Press) -> u8 {
    let owned = p.clone();
    owned.key()
}
pub fn sum(p: &dyn Press) -> u8 {
    let mut total = 0;
    for item in p.batch() { total += item.key(); }
    total
}
pub fn take(p: &mut dyn Press) -> u8 {
    match p.release() { Some(item) => item.key(), None => 0 }
}
pub fn pair(a: &dyn Press, b: &dyn Press) -> u8 { a.key() + b.key() }
pub fn saved<T: Press>(p: &T) -> T { p.clone() }
pub trait Source<T> {
    type Entry: Press;
    fn issue(&self, seed: T) -> Self::Entry;
}
pub fn code(s: &dyn Source<u8>) -> u8 { s.issue(5).key() }
"#,
    );
    write(
        dir.path(),
        "main.rt",
        r#"#![dialect(Rust)]
use ledger::{Press, Source};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
static COPIES: AtomicUsize = AtomicUsize::new(0);
static DROPS: AtomicUsize = AtomicUsize::new(0);
struct Counter(u8);
impl Clone for Counter {
    fn clone(&self) -> Self { COPIES.fetch_add(1, SeqCst); Counter(self.0) }
}
impl Drop for Counter {
    fn drop(&mut self) { DROPS.fetch_add(1, SeqCst); }
}
impl Press for Counter {
    fn key(&self) -> u8 { self.0 }
    fn batch(&self) -> Vec<Self> { vec![Counter(3),Counter(9)] }
    fn release(&mut self) -> Option<Self> {
        self.0 += 1;
        Some(Counter(self.0))
    }
}
#[derive(Clone)]
struct Label(u8);
impl Press for Label {
    fn key(&self) -> u8 { self.0 }
    fn batch(&self) -> Vec<Self> { vec![Label(21)] }
    fn release(&mut self) -> Option<Self> { None }
}
impl Source<u8> for Label {
    type Entry = Label;
    fn issue(&self, seed: u8) -> Label { Label(seed * 2) }
}
fn main() {
    let mut pool: Vec<Box<dyn Press>> = vec![Box::new(Counter(8)), Box::new(Label(7))];
    assert_eq!(ledger::snapshot(&*pool[0]), 8);
    assert_eq!(COPIES.load(SeqCst), 1);
    assert_eq!(DROPS.load(SeqCst), 1);
    assert_eq!(ledger::sum(&*pool[0]), 12);
    assert_eq!(ledger::sum(&*pool[1]), 21);
    assert_eq!(DROPS.load(SeqCst), 3);
    assert_eq!(ledger::take(&mut *pool[0]), 9);
    assert_eq!(pool[0].key(), 9);
    assert_eq!(ledger::take(&mut *pool[1]), 0);
    assert_eq!(DROPS.load(SeqCst), 4);
    drop(pool);
    assert_eq!(DROPS.load(SeqCst), 5);
    assert_eq!(ledger::pair(&Counter(5), &Label(2)), 7);
    assert_eq!(ledger::saved(&Label(6)).key(), 6);
    assert_eq!(ledger::code(&Label(1)), 10);
}
"#,
    );
    let deps = BTreeMap::from([("ledger".into(), provider)]);
    let pkg = crate_target::with_dependencies(dir.path(), "client", None, &deps).unwrap();
    let body = pkg.file("deps/ledger/src/lib.rs").unwrap();
    assert!(!body.contains("Box"));
    assert!(!body.contains("unsafe"));
    assert!(body.contains("fn snapshot(p: &dyn Press)"));
    run(&pkg);

    // The supertrait must still require Clone from downstream implementors.
    write(
        dir.path(),
        "main.rt",
        r#"#![dialect(Rust)]
struct Bare;
impl ledger::Press for Bare {
    fn key(&self) -> u8 { 1 }
    fn batch(&self) -> Vec<Self> { Vec::new() }
    fn release(&mut self) -> Option<Self> { None }
}
fn main() {}
"#,
    );
    let error = crate_target::with_dependencies(dir.path(), "client", None, &deps).unwrap_err();
    assert_eq!(error.code, "rustc");
}

#[test]
fn local_openings_keep_inherent_methods_hidden() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "main.rt",
        r#"
trait Scale: Clone + Drop {
    fn step(&mut self) -> Self;
    fn score(&self) -> u8;
}
#[derive(Clone, Drop)]
struct Meter(u8);
impl Meter { fn score(&self) -> u8 { 99 } }
impl Scale for Meter {
    fn step(&mut self) -> Self { self.0 += 2; self.clone() }
    fn score(&self) -> u8 { self.0 }
}
fn advance(s: &mut dyn Scale) -> u8 { s.step().score() }
fn main() -> u8 {
    let mut m = Meter(1);
    let after = advance(&mut m);
    let view: &dyn Scale = &m;
    if after == 3 && view.score() == 3 && m.score() == 99 { 0 } else { 1 }
}
"#,
    );
    let pkg = crate_target::to_rust(dir.path(), "meter", None).unwrap();
    run(&pkg);
}

#[test]
fn conforming_and_shadowed_traits_are_not_rewritten() {
    for src in [
        "trait Source { type Out; fn open(&self) -> Self::Out; }
         fn value(x: &dyn Source<Out = u8>) -> u8 { x.open() }",
        "trait Clone {} trait Local: Clone { fn value(&self) -> u8; }
         fn caller(x: &dyn Local) -> u8 { x.value() }",
        "trait Real { fn copy(&self) -> Self where Self: Sized; }
         fn name(_: &dyn Real) -> bool { true }",
        "trait Named: Clone { fn copy(&self) -> Self; }
         fn copy<T: Named>(x:&T) -> T { x.copy() }",
    ] {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "lib.rt", &format!("#![dialect(Rust)]\n{src}"));
        let pkg = crate_target::to_rust(dir.path(), "plain", None).unwrap();
        assert_eq!(pkg.file("src/lib.rs").unwrap().trim(), src.trim());
    }
}

#[test]
fn rejects_unknown_dynamic_uses_and_helper_collisions() {
    for (extra, code) in [
        ("fn opaque() { hidden!(); }", "rustc"),
        ("trait Clone {}", "rustc"),
        ("fn size() -> usize { core::mem::size_of::<u8>() }", "rustc"),
        ("struct Stored(Box<dyn Vote>);", "rustc"),
        ("fn __rr_dyn_open() {}", "dyn-trait"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "lib.rt",
            &format!(
                "trait Vote: Clone {{ fn new_vote(&self) -> Self; }}
          fn poll(v: &dyn Vote) {{ v.new_vote(); }} {extra}"
            ),
        );
        assert_eq!(
            crate_target::to_rust(dir.path(), "election", None)
                .unwrap_err()
                .code,
            code
        );
    }
}
