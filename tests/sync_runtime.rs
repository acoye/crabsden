use crabsden::crate_target;
use std::{fs, path::Path, process::Command};

fn write(dir: &Path, file: &str, body: &str) {
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src").join(file), body).unwrap();
}

#[test]
fn direct_guards_release_and_recover_after_unwind() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "locks.rt",
        r#"
use ::std::sync::{Arc, Mutex as Cell, MutexGuard, Leveled, RwLock, TryLockError};
fn require(ok: bool) { if !ok { std::process::exit(1); } }
fn interrupt() -> ! { panic!("deliberate unwind") }
pub fn run() {
    let cell = Arc::new(Cell::new(1));
    let mut held: MutexGuard<'_, i32> = cell.lock();
    *held += 2;
    require(matches!(cell.try_lock(), Err(TryLockError::WouldBlock)));
    held.unlock();
    require(*cell.try_lock().unwrap() == 3);
    let read = RwLock::new(5);
    {
        let first = read.read();
        let other: std::sync::RwLockReadGuard<'_, i32> = read.try_read().unwrap();
        require(*first == *other && read.try_write().is_err());
    }
    let failure = std::panic::catch_unwind(|| {
        let mut a = cell.lock();
        let mut b = read.write();
        *a = 9;
        *b = 10;
        interrupt()
    });
    require(failure.is_err());
    require(*cell.try_lock().unwrap() == 9);
    require(*read.try_read().unwrap() == 10);
    *read.write() += *cell.lock();
    require(read.into_inner() == 19);
    let mut marker: Cell<i32, Leveled> = Cell::with_level(1);
    *marker.get_mut() += 1;
    let rw: RwLock<i32, Leveled> = RwLock::with_level(2);
    *rw.write() += *marker.lock();
    require(*rw.read() == 4);
}
"#,
    );
    write(
        dir.path(),
        "main.rt",
        "mod locks; fn main() { locks::run(); }",
    );
    let pkg = crate_target::to_rust(dir.path(), "locks_test", None).unwrap();
    let report = pkg.report();
    let files = &report.crate_target.as_ref().unwrap().files;
    assert_eq!(files["src/main.rt"].sync_adaptations, None);
    assert_eq!(files["src/locks.rt"].sync_adaptations, Some(6));
    assert!(report.obligations.iter().any(|o| o.contains("deadlock")));
    let out = dir.path().join("out");
    pkg.publish(&out).unwrap();
    let bin = dir.path().join("demo");
    assert!(
        Command::new("rustc")
            .args(["--edition=2024", "--forbid=unsafe_code"])
            .arg(out.join("src/main.rs"))
            .arg("-o")
            .arg(&bin)
            .status()
            .unwrap()
            .success()
    );
    let run = Command::new(bin).output().unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn preserves_custom_and_rust_dialect_locks() {
    for source in [
        "mod std {pub mod sync {pub struct Mutex;}} use std::sync::Mutex;",
        "mod alt {pub mod sync {pub struct Mutex;}} fn f(){use crate::alt as std; let _ = std::sync::Mutex;}",
        "#![dialect(Rust)] use std::sync::Mutex; fn f() { let _n = *Mutex::new(4).lock().unwrap(); }",
        "struct Mutex; impl Mutex { fn lock(&self) {} } fn f() { Mutex.lock(); }",
    ] {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "lib.rt", source);
        let pkg = crate_target::to_rust(dir.path(), "locks_test", None).unwrap();
        assert!(!pkg.file("src/lib.rs").unwrap().contains("__rr_sync"));
    }
}

#[test]
fn rejects_ambiguous_names_and_wrong_guard_usage() {
    for (source, code) in [
        ("mod __rr_sync {} use std::sync::Mutex;", "sync-runtime"),
        ("use std::sync::{self, RwLock};", "sync-runtime"),
        ("use std::sync::Mutex; use std::fmt::*;", "sync-runtime"),
        (
            "fn f() { let lock = std::sync::Mutex::new(1); let g = lock.lock(); g.unlock(); g.unlock(); }",
            "rustc",
        ),
        (
            "fn f() { let _: std::sync::Mutex<u8> = std::sync::Mutex::with_level(0); }",
            "rustc",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "lib.rt", source);
        let err = crate_target::to_rust(dir.path(), "locks_test", None).unwrap_err();
        assert_eq!(err.code, code, "{source}");
    }
}
