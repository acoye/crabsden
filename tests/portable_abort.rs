//! Run only synthetic probes. The Unix signal check disables core files
//! in its own subprocess before starting the generated standalone binary.
use crabsden::{crate_target, package::Goal};
use std::{fs, process::Command};

fn fixture(source: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/main.rt"), source).unwrap();
    dir
}

#[test]
fn opt_in_records_signal_difference_and_preserves_a_diverging_call() {
    let dir = fixture(
        r#"fn reject(reason: &str) -> ! { ::core::panicking::abort(reason) }
        fn main() -> u8 ensures { result ≡ 39 } { reject("invalid route") }"#,
    );
    let hooks = fixture(
        r#"fn main() {
            std::panic::set_hook(Box::new(|_| {}));
            core::panicking::abort("invalid route")
        }"#,
    );
    let strict = crate_target::to_rust(hooks.path(), "sample", None).unwrap_err();
    assert_eq!(strict.code, "termination");
    assert!(strict.message.contains("SIGILL"));
    let package = crate_target::to_rust_with_portable_abort(dir.path(), "sample", None).unwrap();
    let report = package.report();
    let target = report.crate_target.as_ref().unwrap();
    assert_eq!(target.files[&target.root].portable_aborts, Some(1));
    assert!(report.erasures.iter().any(|e| e.kind == "ensures"));
    assert!(report.obligations.iter().any(|o| o.contains("SIGABRT")));
    let source = package.file("src/main.rs").unwrap();
    assert!(source.contains("-> ! { crate::__rr_panic::abort(reason) }"));
    assert!(source.contains("::std::process::abort()"));
    assert!(!source.contains("panic!") && !source.contains("process::exit"));
    let output = dir.path().join("rust");
    package.publish(&output).unwrap();
    let forward = crate_target::to_rattle(&output, "sample", false, None).unwrap();
    assert_eq!(forward.report().goal, Goal::Safety);
    assert!(
        forward
            .report()
            .crate_target
            .as_ref()
            .unwrap()
            .round_trip_compiler
            .is_some()
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn closed_binary_delivers_sigill_with_exact_stderr_and_locked_runtime() {
    use std::os::unix::process::ExitStatusExt;
    let source = r#"fn fail(why: &str) -> ! { ::core::panicking::abort_at(why, b"record\xff") }
        fn main() -> u8 ensures { result ≡ 39 } { fail("unexpected end") }"#;
    let dir = fixture(source);
    let pkg = crate_target::preserve_rattle(dir.path(), "diagnostic", None).unwrap();
    let target = pkg.report().crate_target.as_ref().unwrap();
    assert!(target.unix_runtime);
    let entry = &target.files[&target.root];
    assert_eq!(entry.sigill_aborts, Some(1));
    assert_eq!(entry.portable_aborts, None);
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("default SIGILL disposition"))
    );
    assert!(
        pkg.file("src/main.rs")
            .unwrap()
            .contains("::crabsden_unix::raise_sigill()")
    );
    let out = dir.path().join("rust");
    pkg.publish(&out).unwrap();
    let build = dir.path().join("build");
    let status = Command::new(env!("CARGO"))
        .current_dir(&out)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", &build)
        .args(["build", "--quiet", "--offline", "--locked"])
        .status()
        .unwrap();
    assert!(status.success());
    let run = Command::new("/bin/sh")
        .env_clear()
        .current_dir(dir.path())
        .args(["-c", r#"ulimit -c 0 || exit 99; exec "$1""#, "probe"])
        .arg(build.join("debug/diagnostic"))
        .output()
        .unwrap();
    assert_eq!(run.status.signal(), Some(4));
    assert!(run.stdout.is_empty());
    assert_eq!(run.stderr, b"panicked at record\xff:\nunexpected end\n");
    let restored = crate_target::restore_rattle(&out, None, false).unwrap();
    assert_eq!(restored.file("src/main.rt"), Some(source));
    fs::write(out.join("deps/crabsden_unix/src/lib.rs"), "// modified").unwrap();
    assert_eq!(
        crate_target::restore_rattle(&out, None, false)
            .unwrap_err()
            .code,
        "rattle-receipt"
    );
}

#[test]
fn sigill_rejects_libraries_external_bindings_and_signals() {
    for prelude in [
        "use std::panic::set_hook as install;",
        "use std::signal::Signal;",
        "fn external() { std::thread::spawn(|| ()); }",
        "fn hidden() { let install = std::panic::set_hook; }",
        "fn helper() { let _ = 1u32.to_string(); }",
        "fn redirect(call: fn()) { call(); }",
        "fn external() {} fn redirect(external: fn()) { external(); }",
    ] {
        let dir = fixture(&format!(
            r#"{prelude} fn main() {{ core::panicking::abort("bad") }}"#
        ));
        assert!(crate_target::to_rust(dir.path(), "unsafe_scope", None).is_err());
    }
    let lib = tempfile::tempdir().unwrap();
    let path = lib.path().join("lib.rt");
    fs::write(
        &path,
        r#"pub fn fail() -> ! { core::panicking::abort("bad") }"#,
    )
    .unwrap();
    assert_eq!(
        crate_target::to_rust(&path, "library", None)
            .unwrap_err()
            .code,
        "termination"
    );
    let app = fixture(r#"fn main() { core::panicking::abort("bad") }"#);
    fs::write(&path, "pub fn helper() {}").unwrap();
    let deps = std::collections::BTreeMap::from([("shared".into(), path)]);
    assert_eq!(
        crate_target::with_dependencies(app.path(), "app", None, &deps)
            .unwrap_err()
            .code,
        "termination"
    );
}

#[test]
fn writes_raw_bounded_diagnostics_to_stderr_only() {
    let dir = fixture(
        r#"fn main() {
            let message = std::env::args().nth(1).unwrap();
            if message.is_empty() { core::panicking::abort_at("bad", b"key\xff") }
            core::panicking::abort(&message)
        }"#,
    );
    let package = crate_target::to_rust_with_portable_abort(dir.path(), "probe", None).unwrap();
    let source = package.file("src/main.rs").unwrap();
    assert_eq!(source.matches("::std::process::abort()").count(), 1);
    let probe = source.replace("::std::process::abort()", "::std::process::exit(63)");
    assert!(!probe.contains("process::abort"));
    fs::write(dir.path().join("probe.rs"), probe).unwrap();
    let build = Command::new("rustc")
        .current_dir(dir.path())
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env_remove("RUSTC_BOOTSTRAP")
        .args(["--edition=2024", "--forbid=unsafe_code", "probe.rs"])
        .status()
        .unwrap();
    assert!(build.success());
    let run = |arg: &str| {
        let out = Command::new(dir.path().join("probe"))
            .arg(arg)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(63));
        assert!(out.stdout.is_empty());
        out.stderr
    };
    assert_eq!(run("line\n{}"), b"panicked: line\n{}\n");
    assert_eq!(run(""), b"panicked at key\xff:\nbad\n");
    let long = format!("{}π", "a".repeat(1013));
    assert_eq!(run(&long), &format!("panicked: {long}").as_bytes()[..1024]);
}

#[test]
fn refuses_ambiguous_names_invalid_calls_and_incompatible_modes() {
    let local = fixture(
        r#"mod core { pub mod panicking { pub fn abort(_: &str) {} } }
        fn main() { core::panicking::abort("local") }"#,
    );
    let package = crate_target::to_rust_with_portable_abort(local.path(), "local", None).unwrap();
    assert!(!package.file("src/main.rs").unwrap().contains("__rr_panic"));
    for source in [
        "fn main() { core::panicking::abort(42) }",
        "fn main() { core::panicking::abort() }",
        "fn main() { core::panicking::abort_at(\"bad\", 123) }",
        "fn main() { core::panicking::abort::<u8>(\"bad\") }",
        "fn __rr_panic() {} fn main() { core::panicking::abort(\"bad\") }",
        "#![dialect(Rust)] fn main() { core::panicking::abort(\"bad\") }",
        "fn main() { unsafe { core::panicking::abort(\"bad\") } }",
    ] {
        let dir = fixture(source);
        assert!(crate_target::to_rust_with_portable_abort(dir.path(), "bad", None).is_err());
    }
    for args in [
        &["to-rust"][..],
        &["verify", "--crate"],
        &["to-rust", "--crate", "--preserve-rattle"],
        &["to-rust", "--crate", "--workspace-root", "."],
        &["to-rust", "--crate", "--dependency", "dep=."],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_crabsden"))
            .args(args)
            .arg(local.path())
            .args(["--portable-abort", "--out", "unused"])
            .current_dir(local.path())
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("usage"));
    }
}
