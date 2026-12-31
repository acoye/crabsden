use crabsden::{crate_target, package::Package};
use std::collections::{BTreeMap, BTreeSet};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn write(dir: &Path, file: &str, text: &str) -> PathBuf {
    let path = dir.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

fn run(package: &Package, dir: &Path) {
    let output = dir.join("result");
    package.publish(&output).unwrap();
    let result = Command::new(env!("CARGO"))
        .current_dir(output)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
}

#[test]
fn one_registry_orders_independent_crates_and_reexports_for_each_worker() {
    // All four workers use the same Rust payload type in four packages.
    // The crate spawning a worker declares no keys of its own.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let base = write(
        root,
        "store/src/lib.rt",
        r#"
        use std::sync::atomic::{AtomicUsize,Ordering};
        static TRACE: AtomicUsize = AtomicUsize::new(0);
        pub struct Mark(pub usize);
        impl Drop for Mark {
            fn drop(&mut self) {
                let prior=TRACE.load(Ordering::SeqCst);
                TRACE.store(prior*10+self.0,Ordering::SeqCst);
            }
        }
        pub fn trace() -> usize { TRACE.swap(0,Ordering::SeqCst) }
        access::thread_local! { pub static FINAL: Option<Mark> = None; }
        #[uses(FINAL)]
        pub struct Bound;
        pub fn base(){ FINAL.replace(Some(Mark(1))); }
    "#,
    );
    let sibling = write(
        root,
        "other/src/lib.rt",
        r#"
        use store::{FINAL,Mark};
        use access::thread_local;
        thread_local! { #[uses(FINAL)] pub static SECOND: Option<Mark> = None; }
        pub fn side() { SECOND.replace(Some(Mark(2))); }
    "#,
    );
    let relay = write(
        root,
        "relay/src/lib.rt",
        r#"
        pub use store::Bound as Limit;
        use store::Mark;
        use std::thread_local::{self, ThreadLocal};
        #[thread_local(uses(store::FINAL))]
        pub static THIRD: ThreadLocal<Mark>;
        fn swap(x: Option<Mark>) -> Option<Mark> {
            unsafe { thread_local::replace(&raw const THIRD,x,thread_local::destroy::<Mark>,thread_local::stage(&raw const THIRD)) }
        }
        pub fn fill(){ swap(Some(Mark(3))); }
    "#,
    );
    let worker = write(
        root,
        "launcher/src/lib.rt",
        r#"
        pub fn run(f: fn()) { std::thread::join(f, || ()); }
    "#,
    );
    let entry = write(
        root,
        "app/src/main.rt",
        r#"
        use relay::Limit;
        use store::Mark;
        access::thread_local! {
            #[uses(other::SECOND, relay::THIRD, Limit)]
            static FIRST: Option<Mark> = None;
        }
        fn forward(){ FIRST.replace(Some(Mark(4))); other::side(); relay::fill(); store::base(); }
        fn reverse(){ store::base(); relay::fill(); other::side(); FIRST.replace(Some(Mark(4))); }
        fn main(){
            launcher::run(forward);
            assert_eq!(store::trace(),4321);
            launcher::run(reverse);
            assert_eq!(store::trace(),4231);
            std::thread::spawn(forward).join();
            assert_eq!(store::trace(),4321);
            std::thread::scope(|s| { s.spawn(forward); });
            assert_eq!(store::trace(),4321);
            std::thread::join(reverse, forward);
            assert_eq!(store::trace(),4231);
            assert_eq!(FIRST.replace(None).unwrap().0,4);
        }
    "#,
    );
    let libraries = BTreeMap::from([
        ("store".into(), base),
        ("other".into(), sibling),
        ("relay".into(), relay),
        ("launcher".into(), worker),
    ]);
    let edges = BTreeMap::from([
        ("run_test".into(), libraries.keys().cloned().collect()),
        ("other".into(), BTreeSet::from(["store".into()])),
        ("relay".into(), BTreeSet::from(["store".into()])),
        ("store".into(), BTreeSet::new()),
        ("launcher".into(), BTreeSet::new()),
    ]);
    let package = crate_target::with_graph(&entry, "run_test", None, &libraries, &edges).unwrap();
    let target = package.report().crate_target.as_ref().unwrap();
    assert_eq!(target.dependencies.len(), 5);
    assert_eq!(
        target.dependencies["crabsden_tls"].files["src/lib.rs"].generated_runtime,
        Some("thread-local")
    );
    assert!(
        !package
            .file("deps/relay/src/lib.rs")
            .unwrap()
            .contains("unsafe")
    );
    assert_eq!(
        target.dependencies["launcher"].direct_dependencies,
        ["crabsden_tls"]
    );
    run(&package, root);
}

#[test]
fn keep_original_coordinates_and_preserve_lazy_reentrant_initialization() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
        // 🍓 prior characters have multi-byte encodings
        use access::thread_local;
        use std::alloc::Global;
        thread_local! {
            #[uses(Global)]
            static LOCAL: u8 = initial();
        }
        fn initial()->u8 ensures { result ≡ 8 } { LOCAL.replace(9) }
        fn tick()->u8 { let a=LOCAL.replace(8); let b=LOCAL.replace(5); a+b }
        fn main() {
            let key: LOCAL::LocalKey = LOCAL;
            assert_eq!(std::mem::size_of_val(&key),0);
            let (child,parent)=std::thread::join(tick,tick);
            assert_eq!((child,parent),(17,17));
            assert_eq!(LOCAL.replace(6),5);
        }
    "#;
    let input = write(dir.path(), "src/main.rt", source);
    let pkg = crate_target::to_rust(&input, "fresh", None).unwrap();
    let target = pkg.report().crate_target.as_ref().unwrap();
    let file = &target.files[&target.root];
    assert!(
        file.erasures
            .iter()
            .any(|e| source[e.start..e.end].contains("result ≡ 8"))
    );
    assert!(
        file.thread_local_edits
            .iter()
            .any(|span| source[span.clone()].starts_with("thread_local!"))
    );
    assert!(target.dependencies.is_empty());
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|s| s.contains("descending stage"))
    );
    run(&pkg, dir.path());
}

#[test]
fn key_and_storage_stages_differ() {
    let dir = tempfile::tempdir().unwrap();
    let input = write(
        dir.path(),
        "src/main.rt",
        r#"
        use std::sync::atomic::{AtomicU8, Ordering};
        static DIGITS: AtomicU8=AtomicU8::new(0);
        struct Record(u8);
        impl Drop for Record {
            fn drop(&mut self) {
                let old=DIGITS.load(Ordering::Relaxed);
                DIGITS.store(old*10+self.0,Ordering::Relaxed);
            }
        }
        access::thread_local! {
            static ROOT: u8=0;
            #[uses(ROOT)]
            static HIGH: Option<Record>=None;
            #[uses(ROOT::SLOT)]
            static LOW: Option<Record>=None;
        }
        fn main(){
            std::thread::join(|| {
                HIGH.replace(Some(Record(1)));
                LOW.replace(Some(Record(2)));
            },|| ());
            assert_eq!(DIGITS.load(Ordering::Relaxed),12);
        }
    "#,
    );
    let pkg = crate_target::to_rust(&input, "stages", None).unwrap();
    run(&pkg, dir.path());
}

#[test]
fn custom_access_is_an_ordinary_library_even_without_an_os_package() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let input = write(
        root,
        "app/src/lib.rt",
        "pub fn f() -> u8 { access::value() }",
    );
    write(
        root,
        "library/access/src/lib.rt",
        "pub fn value() -> u8 { 7 }",
    );
    write(
        root,
        "library/access/BUILD.bazel",
        r#"load("//bazel:rules.bzl","rattle_library")
rattle_library(name="access",deps=["//library/std"])"#,
    );
    write(
        root,
        "app/BUILD.bazel",
        r#"load("//bazel:rules.bzl","rattle_library")
rattle_library(name="app",deps=["//library/access","//library/std"])"#,
    );
    let pkg = crate_target::from_workspace(&input, root, None).unwrap();
    assert!(
        pkg.report()
            .crate_target
            .as_ref()
            .unwrap()
            .dependencies
            .contains_key("access")
    );
}

#[test]
fn workspace_requires_the_system_macro_dependency() {
    let dir = tempfile::tempdir().unwrap();
    let input = write(
        dir.path(),
        "app/src/lib.rt",
        "access::thread_local! { static ITEM:u8=1; }",
    );
    write(
        dir.path(),
        "app/BUILD.bazel",
        r#"load("//bazel:rules.bzl","rattle_library")
rattle_library(name="app",deps=["//library/std"])"#,
    );
    let error = crate_target::from_workspace(&input, dir.path(), None).unwrap_err();
    assert_eq!(error.code, "crate-workspace", "{error}");
    assert!(error.message.contains("declared access"), "{error}");
}

#[test]
fn rejects_fake_stages_invalid_scopes_cycles_and_disguised_operations() {
    let dir = tempfile::tempdir().unwrap();
    for source in [
        "std::thread_local!{ static X:u8=0; }",
        "mod hidden { thread_local! { static OTHER:u8=7; } }",
        "access::thread_local!{ #[uses(Y)] static X:u8=0; #[uses(X)] static Y:u8=0; }",
        "access::thread_local!{ #[uses(Z)] static X:u8=0; }",
        "access::thread_local!{ #[uses(Y,Y)] static X:u8=0; static Y:u8=1; }",
        "access::thread_local!{ #[cfg(test)] static X:u8=0; }",
        "access::thread_local!{ static X:u8=unsafe { 9 }; }",
        "access::thread_local!{ static X:u8=include!(\"unavailable\"); }",
        "access::thread_local!{ static X:u8=0; } struct Inject; impl Inject { const __RR_STAGE:u64=3; }",
        "mod access {} access::thread_local!{ static X:u8=0; }",
        "use access::thread_local; access::thread_local!{ static X: u8 = 0; } unsafe fn other(){}",
        "use std::alloc::Global; access::thread_local!{ #[uses(Global)] static X:u8=0; } fn leak(_:Global){}",
    ] {
        let input = write(dir.path(), "src/lib.rt", source);
        assert!(
            crate_target::to_rust(&input, "negative", None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn stages_cross_a_library_and_module_that_declare_no_keys() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let store = write(
        root,
        "store/src/lib.rt",
        "access::thread_local! { pub static BASE: u8 = 0; }",
    );
    let bridge = write(root, "bridge/src/lib.rt", "mod step; pub use step::Limit;");
    write(
        root,
        "bridge/src/step.rt",
        "#[uses(store::BASE)] pub struct Limit;",
    );
    let entry = write(
        root,
        "app/src/main.rt",
        r#"
        use std::sync::atomic::{AtomicU8,Ordering};
        static TRACE: AtomicU8 = AtomicU8::new(0);
        struct Record(u8);
        impl Drop for Record {
            fn drop(&mut self) {
                let prior=TRACE.load(Ordering::Relaxed);
                TRACE.store(prior*10+self.0,Ordering::Relaxed);
            }
        }
        access::thread_local! {
            #[uses(bridge::Limit)]
            static HIGH: Option<Record> = None;
            #[uses(store::BASE)]
            static LOW: Option<Record> = None;
        }
        fn main(){
            std::thread::join(|| {
                HIGH.replace(Some(Record(1)));
                LOW.replace(Some(Record(2)));
            }, || ());
            assert_eq!(TRACE.load(Ordering::Relaxed),12);
        }
    "#,
    );
    let libraries = BTreeMap::from([("store".into(), store), ("bridge".into(), bridge)]);
    let edges = BTreeMap::from([
        ("run_test".into(), libraries.keys().cloned().collect()),
        ("store".into(), BTreeSet::new()),
        ("bridge".into(), BTreeSet::from(["store".into()])),
    ]);
    let pkg = crate_target::with_graph(&entry, "run_test", None, &libraries, &edges).unwrap();
    let target = &pkg.report().crate_target.as_ref().unwrap().dependencies["bridge"];
    let file = &target.files["src/step.rt"];
    assert_eq!(file.thread_local_edits.len(), 1);
    assert!(file.thread_local_origins.is_empty());
    run(&pkg, root);
}

#[test]
fn type_uses_alone_do_not_enable_a_registry() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        "src/lib.rt",
        "#[uses(Outside)] pub struct Bound;",
    );
    let pkg = crate_target::to_rust(&path, "alone", None).unwrap();
    let target = pkg.report().crate_target.as_ref().unwrap();
    assert!(target.files[&target.root].thread_local_edits.is_empty());
    assert!(!pkg.file("src/lib.rs").unwrap().contains("__rr_tls"));
}

#[test]
fn mixed_raw_declarations_require_both_system_libraries() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        "app/src/lib.rt",
        r#"
        use std::thread_local::{self, ThreadLocal};
        #[thread_local] static A: ThreadLocal<u8>;
        #[thread_local(uses(A))] static B: access::ThreadLocal<u8>;
    "#,
    );
    let pkg = crate_target::to_rust(&path, "mixed", None).unwrap();
    let target = pkg.report().crate_target.as_ref().unwrap();
    assert_eq!(
        target.files[&target.root].thread_local_origins,
        BTreeSet::from(["access", "std"])
    );
    write(
        dir.path(),
        "app/BUILD.bazel",
        r#"load("//bazel:rules.bzl","rattle_library")
rattle_library(name="app",deps=["//library/std"])"#,
    );
    let error = crate_target::from_workspace(&path, dir.path(), None).unwrap_err();
    assert!(error.message.contains("declared access"), "{error}");
}
