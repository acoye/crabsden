#![cfg(any(target_os = "linux", target_os = "macos"))]

use crabsden::crate_target;
use std::{fs, process::Command};

#[test]
fn isolated_stream_entry_retains_failures_output_and_exit_status() {
    // All source and inputs are synthetic. No external program is executed.
    let entry = r#"
use std::os::linux;
#[unconfined]
fn main()->u8 {
    if unsafe {linux::dup2(1, 5)} != 5 {return 23}
    if unsafe {linux::close(0)} != 0 {return 24}
    if linux::read(0, &mut [0;2]) != -9 {return 25}
    if linux::write(1,b"done") != 4 {return 26}
    if linux::nanosleep(Some(&[0;16]),None) != 0 {return 27}
    if linux::getpid() != linux::gettid() {return 28}
    linux::exit_group(77)
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("main.rt");
    fs::write(&input, entry).unwrap();
    let package = crate_target::preserve_rattle(&input, "streams", None).unwrap();
    let target = package.report().crate_target.as_ref().unwrap();
    assert!(target.unix_runtime);
    assert!(
        package
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("private descriptor table"))
    );
    let out = dir.path().join("project");
    package.publish(&out).unwrap();
    let result = Command::new(env!("CARGO"))
        .current_dir(&out)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("build"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(77),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, b"done");
    let restored = crate_target::restore_rattle(&out, None, false).unwrap();
    assert_eq!(restored.file("src/main.rt"), Some(entry));
    fs::write(out.join("deps/crabsden_unix/src/lib.rs"), "// changed").unwrap();
    assert_eq!(
        crate_target::restore_rattle(&out, None, false)
            .unwrap_err()
            .code,
        "rattle-receipt"
    );

    let alt = dir.path().join("lib.rt");
    fs::write(&alt, entry).unwrap();
    assert_eq!(
        crate_target::to_rust(&alt, "library", None)
            .unwrap_err()
            .code,
        "linux-abi"
    );
}
