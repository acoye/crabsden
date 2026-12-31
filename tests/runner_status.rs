//! Only the synthetic tests below are built and run by this integration test.
use crabsden::crate_target;
use std::{fs, process::Command};

const SOURCE: &str = r#"
/// Exact byte status ✓
#[test]
fn success() -> u8 { 0 }
#[cfg(test)]
mod nested {
    #[test]
    fn failure() -> u8 ensures { result ≡ 7 } {
        if true { return 7; }
        0
    }

    #[test]
    #[ignore]
    fn skipped() -> u8 { 255 }

    #[test]
    fn unit() {}
}
pub fn ordinary() -> u8 { 42 }
"#;

#[test]
fn statuses_drive_the_rust_harness_and_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("src");
    fs::create_dir(&input).unwrap();
    fs::write(input.join("lib.rt"), SOURCE).unwrap();
    let package = crate_target::preserve_rattle(dir.path(), "runner", None).unwrap();
    let target = package.report().crate_target.as_ref().unwrap();
    assert_eq!(target.files["src/lib.rt"].test_status_adaptations, Some(3));
    let rust = package.file("src/lib.rs").unwrap();
    assert!(rust.contains("fn ordinary() -> u8 { 42 }"));
    assert!(rust.contains("fn unit() {}"));
    let output = dir.path().join("output");
    package.publish(&output).unwrap();
    let harness = dir
        .path()
        .join("harness")
        .with_extension(std::env::consts::EXE_EXTENSION);
    let status = Command::new("rustc")
        .args(["--edition=2024", "--test"])
        .arg(output.join("src/lib.rs"))
        .arg("-o")
        .arg(&harness)
        .status()
        .unwrap();
    assert!(status.success());
    for (name, passes, message) in [
        ("success", true, "1 passed"),
        ("nested::failure", false, "1 failed"),
        ("nested::skipped", true, "1 ignored"),
        ("nested::unit", true, "1 passed"),
    ] {
        let run = Command::new(&harness)
            .args(["--exact", name])
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&run.stdout);
        assert_eq!(run.status.success(), passes, "{name}: {log}");
        assert!(log.contains(message), "{name}: {log}");
    }

    let restored = crate_target::restore_rattle(&output, None, false).unwrap();
    assert_eq!(restored.file("src/lib.rt"), Some(SOURCE));
    let path = output.join("migration.json");
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    json["crate_target"]["files"]["src/lib.rt"]["test_status_adaptations"] = 2.into();
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(
        crate_target::restore_rattle(&output, None, false)
            .unwrap_err()
            .code,
        "rattle-receipt"
    );
}

#[test]
fn ambiguous_byte_signatures_stop() {
    for case in [
        "#[should_panic] #[test] fn panic_expected() -> u8 { 0 }",
        "type u8 = bool; #[test] fn shadowed() -> u8 { true }",
        "#[test] fn parameter(value: u8) -> u8 { value }",
        "#[test] fn generic<T>() -> u8 { 0 }",
        "#[test] #[test] fn twice() -> u8 { 0 }",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lib.rt");
        fs::write(&file, case).unwrap();
        assert_eq!(
            crate_target::to_rust(&file, "reject", None)
                .unwrap_err()
                .code,
            "test-status",
            "{case}"
        );
    }
}
