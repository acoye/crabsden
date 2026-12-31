#![cfg(any(target_os = "linux", target_os = "macos"))]

use crabsden::crate_target;
use std::{collections::BTreeMap, fs, path::Path, process::Command};

const SOURCE: &str = r#"
use std::os::linux as api;

pub fn unsupported_family() -> isize {
    api::socket(0, 1, 0)
}
"#;

fn run(path: &Path) {
    // All inputs to this check are our own. Family zero is rejected before
    // opening any socket, including in an offline CI environment.
    let result = Command::new(env!("CARGO"))
        .current_dir(path)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", path.parent().unwrap().join("build"))
        .args(["run", "--quiet", "--offline", "--locked"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.stdout.is_empty());
}

#[test]
fn rust_dialect_and_native_targets_restore_the_socket_adapter_and_source() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("main.rt");
    let source = format!(
        "#![dialect(Rust)]\n{SOURCE}\nfn main() {{ assert_eq!(unsupported_family(), -97); }}"
    );
    fs::write(&input, &source).unwrap();
    let pkg = crate_target::preserve_rattle(&input, "original", None).unwrap();
    let target = pkg.report().crate_target.as_ref().unwrap();
    assert!(target.unix_runtime);
    assert_eq!(target.files["main.rt"].socket_imports, Some(1));
    assert!(
        pkg.file("src/main.rs")
            .unwrap()
            .contains("use ::crabsden_unix::linux as api")
    );
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("descriptor provenance"))
    );
    let out = dir.path().join("rust");
    pkg.publish(&out).unwrap();
    run(&out);
    let restored = crate_target::restore_rattle(&out, None, false).unwrap();
    assert_eq!(restored.file("src/main.rt"), Some(source.as_str()));
    for path in [
        "deps/crabsden_unix/src/linux.rs",
        "deps/crabsden_unix/src/options.rs",
        "deps/crabsden_unix/base/src/lib.rs",
    ] {
        let bytes = pkg.file(path).unwrap();
        assert_eq!(fs::read_to_string(out.join(path)).unwrap(), bytes);
        fs::write(out.join(path), "// changed").unwrap();
        assert_eq!(
            crate_target::restore_rattle(&out, None, false)
                .unwrap_err()
                .code,
            "rattle-receipt"
        );
        fs::write(out.join(path), bytes).unwrap();
    }
}

#[test]
fn socket_library_and_file_close_share_one_locked_adapter() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("main.rt");
    let lib = dir.path().join("local/lib.rt");
    fs::create_dir(lib.parent().unwrap()).unwrap();
    fs::write(
        &root,
        r#"
        fn close_file(f: std::fs::File) -> std::io::Result<usize> { f.close() }
        fn main() { assert_eq!(local::unsupported_family(), -97); }
    "#,
    )
    .unwrap();
    fs::write(&lib, SOURCE).unwrap();
    let deps = BTreeMap::from([("local".into(), lib)]);
    let pkg = crate_target::with_dependencies(&root, "mixed", None, &deps).unwrap();
    let t = pkg.report().crate_target.as_ref().unwrap();
    assert!(t.unix_runtime && t.dependencies["local"].unix_runtime);
    assert_eq!(
        pkg.file("Cargo.lock")
            .unwrap()
            .matches("name = \"crabsden_unix\"")
            .count(),
        1
    );
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.starts_with("local: ") && o.contains("descriptor provenance"))
    );
    let out = dir.path().join("mixed");
    pkg.publish(&out).unwrap();
    run(&out);
}

#[test]
fn workspace_requires_standard_dependency_and_keeps_registry_names_reserved() {
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("packet");
    fs::create_dir_all(package.join("src")).unwrap();
    let src = package.join("src/lib.rt");
    fs::write(&src, SOURCE).unwrap();
    for conflict in ["rustix", "linux_raw_sys", "errno", "windows_sys"] {
        let err = crate_target::to_rust(&src, conflict, None).unwrap_err();
        assert_eq!(err.code, "crate-dependency", "{err}");
    }
    fs::write(
        package.join("BUILD.bazel"),
        "load(\"//bazel:rules.bzl\",\"rattle_library\")\nrattle_library(name='packet', deps=[])\n",
    )
    .unwrap();
    let err = crate_target::from_workspace(&src, dir.path(), None).unwrap_err();
    assert!(err.message.contains("declared std"), "{err}");
}
