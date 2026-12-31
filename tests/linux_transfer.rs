//! Only the synthetic program below is eligible for execution. The projected
//! package and its checked Linux target must also round-trip without changes.
use crabsden::crate_target;
use std::fs;

const ENTRY: &str = r#"
use std::os::linux;
const DEFAULT_FLAGS: u32 = 0;
#[unconfined]
fn main() -> u8 {
    let mut a = [0; 8];
    let mut b = [0; 8];
    if linux::pipe(&mut a) != 0 || linux::pipe(&mut b) != 0 { return 1 }
    let source = u32::from_le_bytes([a[0], a[1], a[2], a[3]]);
    let sender = u32::from_le_bytes([a[4], a[5], a[6], a[7]]);
    let sink = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let target = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    if linux::fcntl_dupfd(source, 0, 40) != 40 { return 2 }
    if linux::fcntl_dupfd(target, 0, 41) != 41 { return 3 }
    if linux::write(sender, b"abc") != 3 { return 4 }
    if linux::tee(40, 41, 9, DEFAULT_FLAGS) != 3 { return 5 }
    let mut data = [0; 3];
    if linux::read(sink, &mut data) != 3 || data[0] != 97 || data[1] != 98 || data[2] != 99 { return 6 }
    if linux::splice(source, None, target, None, 2, 0) != 2 { return 7 }
    let mut next = [0; 3];
    if linux::read(sink, &mut next) != 2 || next[0] != 97 || next[1] != 98 { return 8 }
    if linux::read(40, &mut next) != 1 || next[0] != 99 { return 9 }
    0
}
"#;

#[test]
#[cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    ignore = "requires the stable x86_64-unknown-linux-musl target"
)]
fn copying_then_consuming_retains_the_original_order_and_target() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("main.rt");
    fs::write(&input, ENTRY).unwrap();
    let package = crate_target::preserve_rattle(&input, "transfer", None).unwrap();
    let target = package.report().crate_target.as_ref().unwrap();
    assert!(
        target
            .rust_target
            .as_deref()
            .unwrap()
            .starts_with("x86_64-unknown-linux-")
    );
    let file = &target.files["main.rt"];
    assert!(!file.linux_tcp_required);
    assert!(
        file.memory_edits
            .iter()
            .any(|e| e.operation == "linux-process-transfer")
    );
    assert!(
        package
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("Linux tee"))
    );
    assert!(
        !package
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("TCP"))
    );
    let dir = tmp.path().join("output");
    package.publish(&dir).unwrap();
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    run_synthetic(&dir);
    let restored = crate_target::restore_rattle(&dir, None, false).unwrap();
    assert_eq!(restored.file("src/main.rt"), Some(ENTRY));
    let path = dir.join("migration.json");
    let original = fs::read(&path).unwrap();
    let mut receipt: serde_json::Value = serde_json::from_slice(&original).unwrap();
    let edits = &mut receipt["crate_target"]["files"]["main.rt"]["memory_edits"];
    let marker = edits
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|e| e["operation"] == "linux-process-transfer")
        .unwrap();
    marker["operation"] = "linux-process-pipe".into();
    fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();
    assert_eq!(
        crate_target::restore_rattle(&dir, None, false)
            .unwrap_err()
            .code,
        "rattle-receipt"
    );
    fs::write(&path, original).unwrap();
    fs::write(dir.join("deps/crabsden_unix/src/transfer.rs"), "// changed").unwrap();
    assert_eq!(
        crate_target::restore_rattle(&dir, None, false)
            .unwrap_err()
            .code,
        "rattle-receipt"
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn run_synthetic(dir: &std::path::Path) {
    use std::{
        process::Command,
        time::{Duration, Instant},
    };
    let build = tempfile::tempdir().unwrap();
    let status = Command::new(env!("CARGO"))
        .current_dir(dir)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", build.path())
        .args(["build", "--locked", "--offline", "--quiet"])
        .status()
        .unwrap();
    assert!(status.success());
    let mut child = Command::new(build.path().join("debug/transfer"))
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "{status}");
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait().unwrap();
            panic!("pipe transfer timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn rejects_aliases_wrong_directions_stale_owners_offsets_and_flags() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("main.rt");
    for source in [
        ENTRY.replace("tee(40, 41", "tee(40, sender"),
        ENTRY.replace("tee(40, 41", "tee(sink, 41"),
        ENTRY.replace("tee(40, 41", "tee(sender, 41"),
        ENTRY.replace("tee(40, 41", "tee(source, sink"),
        ENTRY.replace("tee(40, 41", "tee(0, 41"),
        ENTRY.replace("tee(40, 41", "tee(40, 1"),
        ENTRY.replace("tee(40, 41", "tee(39, 41"),
        ENTRY.replace("tee(40, 41", "tee(a[0] as u32, 41"),
        ENTRY.replace("!= 40", "== 40"),
        ENTRY.replace("9, DEFAULT_FLAGS", "9, 2"),
        ENTRY.replace("9, DEFAULT_FLAGS", "9u32, DEFAULT_FLAGS"),
        ENTRY.replace("source, None", "source, Some(&mut a)"),
        ENTRY.replace("target, None", "target, Some(&mut b)"),
        ENTRY.replace("None, 2, 0", "None, 2, 1"),
        ENTRY.replace(
            "if linux::tee",
            "if unsafe { linux::close(40) } != 0 { return 10 } if linux::tee",
        ),
        ENTRY.replace(
            "if linux::splice",
            "if unsafe { linux::close(source) } != 0 { return 10 } if linux::splice",
        ),
        ENTRY.replace(
            "if linux::splice",
            "if unsafe { linux::dup2(0, 40) } != 40 { return 10 } if linux::splice",
        ),
        ENTRY.replace(
            "if linux::splice",
            "if linux::select(0) != 0 { return 10 } if linux::splice",
        ),
    ] {
        assert_ne!(source, ENTRY);
        fs::write(&input, &source).unwrap();
        let Err(err) = crate_target::to_rust(&input, "invalid", None) else {
            panic!("unexpected admission of {source}");
        };
        let expected = if source.contains("unsafe {") {
            "unsafe-runtime"
        } else {
            "linux-abi"
        };
        assert_eq!(err.code, expected, "{source}: {err}");
        if expected == "linux-abi" {
            assert!(err.message.contains("full-width descriptor decoding"));
            assert!(err.message.contains("distinct pipes"));
        }
    }
    let lib = tmp.path().join("lib.rt");
    fs::write(&lib, ENTRY).unwrap();
    assert_eq!(
        crate_target::to_rust(&lib, "invalid", None)
            .unwrap_err()
            .code,
        "linux-abi"
    );
}
