use crabsden::{batch, forward, project};
use std::fs;

#[test]
fn selects_error_and_atomic_names_through_intermediate_module_aliases() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        r#"
mod names {
    pub use std::{io as errors, sync::atomic as counters};
}
mod engine {
    use crate::names::{counters as cell, errors as status};
    pub fn increment(n: &cell::AtomicU32) -> status::Result<u32> {
        let old = n.fetch_add(1, cell::Ordering::Relaxed);
        if old == u32::MAX {
            return Err(status::ErrorKind::InvalidInput.into());
        }
        Ok(old)
    }
    pub fn retry(error: &status::Error) -> bool {
        matches!(error.kind(), status::ErrorKind::Interrupted)
    }
    pub fn output() { let _ = status::stdout(); }
    pub fn unsupported() { let _ = status::stdout_session(); }
}
"#,
    )
    .unwrap();
    for selected in ["increment", "retry", "output"] {
        let pkg = project::convert(
            &root,
            "example",
            Some(&format!("engine::{selected}")),
            false,
            None,
        )
        .unwrap();
        assert_eq!(
            pkg.report()
                .obligations
                .iter()
                .any(|s| s.contains("atomic orderings")),
            selected == "increment"
        );
        assert_eq!(pkg.report().resolution.as_ref().unwrap().modules.len(), 3);
    }
    let error =
        project::convert(&root, "example", Some("engine::unsupported"), false, None).unwrap_err();
    assert_eq!(error.code, "unresolved-path");
}

#[test]
fn standalone_boundaries_and_irrelevant_host_imports() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("checks.rs");
    fs::write(&file, r#"
use std::{env, io::{self, Write}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}, thread, path::Path};
use core::sync::atomic::{AtomicBool, Ordering};
fn is_ready(flag: &AtomicBool) -> bool { flag.load(Ordering::Acquire) }
fn label(path: &Path) -> bool { path.is_relative() }
fn now() -> Instant { Instant::now() }
fn failure() -> std::io::Error { std::io::ErrorKind::InvalidData.into() }
"#).unwrap();
    let stats = batch::migrate(&file, &dir.path().join("pairs"), false).unwrap();
    assert_eq!((stats.converted, stats.failed), (4, 0), "{stats:?}");
    for src in [
        "fn f() { let _ = std::io::stdin_raw(); }",
        "fn f() { let _ = std::sync::Mutex::data_ptr(0); }",
        "fn f() { let _ = std::sync::atomic::AtomicPtr::new(0); }",
        "fn f() { let _ = core::io::ErrorKind::Interrupted; }",
        "fn f() { let _ = std::fs::OpenOptions::custom_flags; }",
    ] {
        assert_eq!(
            forward::lower(src, Some("f"), false).unwrap_err().code,
            "unresolved-path"
        );
    }
}
