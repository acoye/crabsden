#![cfg(unix)]
use crabsden::crate_target;
use std::{collections::BTreeMap, fs, process::Command};

const FINISH: &str =
    "pub fn finish(file: std::fs::File) -> std::io::Result<usize> { file.close() }";

#[test]
fn runtime_flows_only_to_the_library_that_needs_it() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("main.rt");
    let lib = dir.path().join("leaf/lib.rt");
    fs::create_dir(lib.parent().unwrap()).unwrap();
    fs::write(&lib, FINISH).unwrap();
    fs::write(
        &input,
        r#"fn main() {
        let handle = std::fs::File::create("closed").unwrap();
        assert_eq!(leaf::finish(handle).unwrap(), 0usize);
    }"#,
    )
    .unwrap();
    let deps = BTreeMap::from([("leaf".into(), lib)]);
    let package = crate_target::with_dependencies(&input, "driver", None, &deps).unwrap();
    let target = package.report().crate_target.as_ref().unwrap();
    assert!(!target.unix_runtime);
    assert!(target.dependencies["leaf"].unix_runtime);
    assert!(
        !package
            .file("Cargo.toml")
            .unwrap()
            .contains("crabsden_unix")
    );
    assert!(
        package
            .file("deps/leaf/Cargo.toml")
            .unwrap()
            .contains("../crabsden_unix")
    );
    assert_eq!(
        package
            .file("Cargo.lock")
            .unwrap()
            .matches("name = \"crabsden_unix\"")
            .count(),
        1
    );
    let output = dir.path().join("projection");
    package.publish(&output).unwrap();
    let result = Command::new(env!("CARGO"))
        .current_dir(&output)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("build"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(output.join("closed").is_file());
    assert_eq!(
        fs::read_to_string(output.join("Cargo.lock")).unwrap(),
        package.file("Cargo.lock").unwrap()
    );
}

#[test]
fn restoration_binds_the_runtime_sources_and_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("lib.rt");
    let output = dir.path().join("checked");
    fs::write(&input, FINISH).unwrap();
    let package = crate_target::preserve_rattle(&input, "checked", None).unwrap();
    package.publish(&output).unwrap();
    let restored = crate_target::restore_rattle(&output, None, false).unwrap();
    assert_eq!(restored.file("src/lib.rt"), Some(FINISH));
    for path in [
        "deps/crabsden_unix/src/lib.rs",
        "deps/crabsden_unix/Cargo.toml",
    ] {
        fs::write(output.join(path), "changed").unwrap();
        let err = crate_target::restore_rattle(&output, None, false).unwrap_err();
        assert_eq!(err.code, "rattle-receipt", "{err}");
        fs::write(output.join(path), package.file(path).unwrap()).unwrap();
    }
}

#[test]
fn a_migration_cannot_request_or_shadow_the_private_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("lib.rt");
    for (name, body) in [
        ("driver", "extern crate crabsden_unix;"),
        ("driver", "use ::r#crabsden_unix::close;"),
        ("driver", "use ::crabsden_unix::close;"),
        ("driver", "mod crabsden_unix {}"),
        ("crabsden_unix", FINISH),
    ] {
        fs::write(&input, body).unwrap();
        let err = crate_target::to_rust(&input, name, None).unwrap_err();
        assert_eq!(err.code, "unix-runtime", "{err}");
    }
    fs::write(&input, FINISH).unwrap();
    let err = crate_target::to_rust(&input, "nix", None).unwrap_err();
    assert_eq!(err.code, "crate-dependency");
}

#[test]
fn inert_mentions_do_not_activate_or_reserve_the_adapter() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("lib.rt");
    fs::write(
        &input,
        r#"// crabsden_unix
        pub fn crabsden_unix_label() -> &'static str { "crabsden_unix" }"#,
    )
    .unwrap();
    let pkg = crate_target::to_rust(&input, "labels", None).unwrap();
    assert!(!pkg.report().crate_target.as_ref().unwrap().unix_runtime);
    assert!(!pkg.file("Cargo.toml").unwrap().contains("crabsden_unix"));
}

#[test]
fn probes_preserve_raw_path_bytes_and_reject_malformed_strings() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    // macOS filesystems can reject names that are not valid UTF-8.
    let name = if cfg!(target_os = "linux") {
        std::ffi::OsStr::from_bytes(b"leaf\xfa")
    } else {
        std::ffi::OsStr::new("leaf-λ")
    };
    let path = dir.path().join(name);
    let mut bytes = path.as_os_str().as_bytes().to_vec();
    bytes.push(0);
    assert!(!crabsden_unix::probe(&bytes));
    fs::write(path, "example").unwrap();
    assert!(crabsden_unix::probe(&bytes));
    assert!(!crabsden_unix::probe(&bytes[..bytes.len() - 1]));
    bytes.push(0);
    assert!(!crabsden_unix::probe(&bytes));
}
