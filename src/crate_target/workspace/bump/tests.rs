use super::{BTreeSet, plan, project};
use crate::package::digest;
use std::fs;

include!("support.rs");

const DIRECT: &str = r#"
use bump::PerThread;
use alloc::boxed::Box;
#[global_allocator]
static STORE: PerThread = PerThread;

fn main() -> u8 ensures { result ≡ 39 } { *Box::new(39) }
"#;

const TRANSFER: &str = r#"
use std::thread;
use bump::PerThread;
use access::thread_local;
use std::alloc::Global;

#[global_allocator]
static STORE: PerThread = PerThread;

struct Parcel(Box<u8>);
impl Drop for Parcel {
    fn drop(&mut self) {
        let retired = Box::new(*self.0);
        drop(retired);
    }
}
thread_local! { #[uses(Global)] static PENDING: Option<Parcel> = None; }
fn retain(input: u8) -> Box<u8> {
    PENDING.replace(Some(Parcel(Box::new(6u8))));
    Box::new(input)
}
fn main() -> u8 {
    let (a, b) = thread::join(|| retain(11), || retain(2));
    *a - *b
}
"#;

fn systems(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn projects_only_the_required_bindings_and_preserves_input_coordinates() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("src/main.rt");
    fs::create_dir(dir.path().join("src")).unwrap();
    for (source, libs, count) in [
        (DIRECT, systems(&["alloc", "bump"]), 3),
        (TRANSFER, systems(&["std", "access", "bump"]), 2),
    ] {
        fs::write(&file, source).unwrap();
        let package = project(dir.path(), "sample", &libs).unwrap();
        assert_eq!(package.report().input_sha256, digest(source));
        assert!(
            package
                .report()
                .obligations
                .iter()
                .any(|note| note.contains("out-of-memory"))
        );
        let target = package.report().crate_target.as_ref().unwrap();
        let report = &target.files["src/main.rt"];
        assert_eq!(report.memory_edits.len(), count);
        for edit in &report.memory_edits {
            let replaced = &source[edit.range.clone()];
            assert!(replaced.starts_with("use ") || replaced.starts_with("#[global_allocator]"));
            assert_eq!(edit.operation, "thread-byte-pool");
        }
        let rust = package.file("src/main.rs").unwrap();
        assert!(rust.contains("__rr_byte_pool"));
        assert!(!rust.contains("unsafe") && !rust.contains("global_allocator"));
        if source == TRANSFER {
            assert!(report.thread_joins.is_some() && !report.thread_local_edits.is_empty());
        } else {
            assert_eq!(
                &source[report.erasures[0].start..report.erasures[0].end],
                "ensures { result ≡ 39 }"
            );
        }
        for name in &libs {
            let mut missing = libs.clone();
            missing.remove(name);
            assert!(plan(source, &missing).is_none());
        }
    }
}

#[test]
fn allocation_observers_shadowing_and_arbitrary_callbacks_are_rejected() {
    let libs = systems(&["std", "access", "bump", "alloc"]);
    for source in [
        DIRECT.replace("39)", "39u32)"),
        DIRECT.replace("39)", "STORE)"),
        DIRECT.replace("39)", "std::mem::size_of::<Box<u8>>())"),
        DIRECT.replace("*Box::new(39)", "Box::into_raw(Box::new(39)) as u8"),
        DIRECT.replace("use bump::PerThread;", "use custom::PerThread;"),
        DIRECT.replace("fn main", "struct Box(u8); fn main"),
        DIRECT.replace("fn main", "mod bump {} fn main"),
        DIRECT.replace("fn main", "fn drop(_: u8) {} fn main"),
        DIRECT.replace("fn main", "fn __rr_byte_pool() {} fn main"),
        DIRECT.replace("= PerThread;", "= alias;"),
        DIRECT.replace("*Box::new(39)", "unsafe { *Box::new(39) }"),
        TRANSFER.replace("drop(retired)", "retain(0)"),
        TRANSFER.replace("drop(retired)", "PENDING.replace(Some(Parcel(retired)))"),
        TRANSFER.replace("drop(retired)", "observe!(retired)"),
        TRANSFER.replace("uses(Global)", "uses(OTHER)"),
        TRANSFER.replace("Option<Parcel>", "Option<Vec<Parcel>>"),
        TRANSFER.replace("let (a, b)", "let retain = || 0; let (a, b)"),
        TRANSFER.replace("let (a, b)", "use other::Box; let (a, b)"),
        TRANSFER.replace("let (a, b)", "let handle = &STORE; let (a, b)"),
        TRANSFER.replace("input: u8", "input: u16"),
        TRANSFER.replace("Box::new(input)", "let input = 5; Box::new(input)"),
    ] {
        assert!(plan(&source, &libs).is_none(), "{source}");
    }
}

#[test]
fn slabs_survive_rotation_worker_exit_and_destructor_allocation() {
    use std::sync::atomic::{AtomicU8, Ordering};
    static LAST: AtomicU8 = AtomicU8::new(0);
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            LAST.store(*Box::new(71u8), Ordering::SeqCst);
        }
    }
    // Register the guard before the pool so teardown can allocate even
    // when the thread's current slab has already been released.
    std::thread_local! { static GUARD: Guard = const { Guard }; }
    let (first, last) = std::thread::spawn(|| {
        GUARD.with(|_| ());
        let first = Box::new(5u8);
        for i in 0..8192 {
            drop(Box::new(i as u8));
        }
        (first, Box::new(91u8))
    })
    .join()
    .unwrap();
    assert_eq!((*first, *last), (5, 91));
    assert_eq!(LAST.load(Ordering::SeqCst), 71);
}

#[test]
fn same_named_project_library_never_grants_allocator_substitution() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library/bump");
    let program = dir.path().join("demo");
    for path in [&library, &program] {
        fs::create_dir_all(path.join("src")).unwrap();
    }
    fs::write(library.join("src/lib.rt"), "pub struct PerThread;").unwrap();
    fs::write(
        library.join("BUILD.bazel"),
        "load('//bazel:rules.bzl', 'rattle_library')\nrattle_library(name='bump')",
    )
    .unwrap();
    fs::write(program.join("src/main.rt"), DIRECT).unwrap();
    fs::write(program.join("BUILD.bazel"),
        "load('//bazel:rules.bzl', 'rattle_binary')\nrattle_binary(name='demo', deps=['//library/bump', '//library/alloc'])").unwrap();
    let error = crate::crate_target::from_workspace(&program, dir.path(), None).unwrap_err();
    assert_eq!(error.code, "rustc", "{error}");
}

#[test]
fn untyped_integers_cannot_be_narrowed_by_the_constructor() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    let source = DIRECT.replace("*Box::new(39)", "let n = 98 + 7; drop(Box::new(n)); 39");
    fs::write(dir.path().join("src/main.rt"), source).unwrap();
    let err = project(dir.path(), "sample", &systems(&["alloc", "bump"])).unwrap_err();
    assert_eq!(err.code, "byte-allocator", "{err}");
}

const OBSERVED: &str = r#"
#![total]
use core::alloc::{AllocError, Allocator};
use bump::PerThread;
use access::thread_local;
use std::alloc::Global;
use std::thread;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Meter(PerThread, AtomicUsize);
#[global_allocator]
static STORAGE: Meter = Meter(PerThread, AtomicUsize::new(0));
impl Meter {
    fn backing(&self)->&PerThread {
        self.1.fetch_add(1, Ordering::Relaxed);
        &self.0
    }
}
unsafe impl Allocator for Meter {
    ghost policy = { abstractPolicy };
    fn allocate_zeroed(&self, n:usize, boundary:usize)->Result<*mut u8,AllocError> {
        record(n);
        self.backing().allocate_zeroed(n,boundary)
    }
    fn allocate(&self, n:usize, boundary:usize)->Result<*mut u8,AllocError> {
        record(n);
        self.backing().allocate(n,boundary)
    }
    unsafe fn deallocate(&self, _address:*mut u8, n:usize, _alignment:usize) {
        record(n);
    }
}
thread_local! {
    static SIZE:usize=0;
    #[uses(Global)] static SAVED:Option<Box<u8>> = None;
}
fn record(n:usize) { SIZE.replace(n); }
fn store() { SAVED.replace(Some(Box::new(43))); }
fn main()->u8 {
    thread::join(|| store(), || store());
    let first=Box::new([2u8; 269]);
    let second=Box::new([3u8; 39]);
    drop(first);
    (SIZE.replace(0)%256) as u8
}
"#;

#[test]
fn observed_requests_track_allocation_and_deallocation_through_tls() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    fs::create_dir_all(input.join("src")).unwrap();
    let libs = systems(&["access", "std", "bump"]);
    for (n, original, expected) in [
        (0, OBSERVED.into(), 13),
        (
            1,
            OBSERVED.replace("drop(first);", "").replace("%256", "%25"),
            14,
        ),
    ] {
        let mut source = original.clone();
        let plan = super::tracked::prepare(&mut source, &libs)
            .unwrap()
            .unwrap();
        assert_eq!(source.len(), original.len());
        fs::write(input.join("src/main.rt"), source).unwrap();
        let pkg = plan.project(&input, "measured").unwrap();
        let report = pkg.report();
        let file = &report.crate_target.as_ref().unwrap().files["src/main.rt"];
        assert_eq!(file.input_sha256, digest(&original));
        assert_eq!(report.input_sha256, digest(&original));
        assert!(
            file.memory_edits
                .iter()
                .any(|e| e.operation == "tracked-byte-owner"
                    && original[e.range.clone()].starts_with("unsafe impl"))
        );
        assert!(
            file.erasures.iter().any(|e| e.kind == "ghost-member"
                && original[e.start..e.end].starts_with("ghost policy"))
        );
        let rust = pkg.file("src/main.rs").unwrap();
        assert!(!rust.contains("unsafe") && !rust.contains("global_allocator"));
        let out = dir.path().join(format!("program{n}"));
        pkg.publish(&out).unwrap();
        let result = std::process::Command::new(env!("CARGO"))
            .current_dir(&out)
            .env("CARGO_TARGET_DIR", out.join("build"))
            .env("RUSTUP_TOOLCHAIN", "stable")
            .args(["run", "--locked", "--offline", "--quiet"])
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(expected),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[test]
fn observed_requests_reject_extra_dispatch_unsafe_bodies_and_untracked_allocations() {
    let libs = systems(&["access", "std", "bump"]);
    for mut bad in [
        OBSERVED.replace("record(n);", "record(boundary);"),
        OBSERVED.replace(
            "self.backing().allocate(n,boundary)",
            "self.backing().allocate(boundary,n)",
        ),
        OBSERVED.replace("ghost policy = { abstractPolicy };", "X!();"),
        OBSERVED.replace("record(n);", "unsafe { *_address=3; } record(n);"),
        OBSERVED.replace("fn backing", "#[cfg(unix)] fn backing"),
        OBSERVED.replace("struct Meter", "#[repr(C)] struct Meter"),
        OBSERVED.replace("fetch_add(1", "fetch_add(2"),
        OBSERVED.replace("uses(Global)", "uses(SIZE)"),
        OBSERVED.replace("thread::join", "other::join"),
        OBSERVED.replace("drop(first);", "drop(first); drop(first);"),
        OBSERVED.replace("2u8; 269", "2u8; 0"),
        OBSERVED.replace("2u8; 269", "2u8; 65537"),
        OBSERVED.replace("2u8; 269", "2u32; 269"),
        OBSERVED.replace("%256", "%0"),
        OBSERVED.replace("%256", "%external()"),
        OBSERVED.replace("let first", "let Box=3; let first"),
        OBSERVED.replace("let first", "let _p=&STORAGE; let first"),
        OBSERVED.replace("SIZE.replace(n)", "SIZE.replace(n+1)"),
        OBSERVED.replace("269", "external()"),
        OBSERVED.replace("let second", "let SIZE"),
        format!("{OBSERVED} fn extra() {{}}"),
    ] {
        assert!(
            !matches!(super::tracked::prepare(&mut bad, &libs), Ok(Some(_))),
            "{bad}"
        );
    }
    for key in &libs {
        let mut missing = libs.clone();
        missing.remove(key);
        assert!(
            super::tracked::prepare(&mut OBSERVED.to_owned(), &missing)
                .unwrap()
                .is_none()
        );
    }
}
