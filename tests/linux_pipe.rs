#![cfg(any(target_os = "linux", target_os = "macos"))]

use crabsden::crate_target;
use std::{fs, process::Command};

const ENTRY: &str = r#"
use std::os::linux;
const DUP: u32 = 0;
#[unconfined]
fn main() -> u8 {
    let mut ends = [0; 8];
    if linux::pipe(&mut ends) != 0 { return 1 }
    let rd = u32::from_le_bytes([ends[0], ends[1], ends[2], ends[3]]);
    let wr = u32::from_le_bytes([ends[4], ends[5], ends[6], ends[7]]);
    if linux::fcntl_dupfd(wr, DUP, 12) != 12 || linux::fcntl_dupfd(wr, DUP, 12) != 13 { return 2 }
    if unsafe { linux::close(wr) } != 0 { return 3 }
    if linux::write(12, b"ab") != 2 || linux::write(13, b"c") != 1 { return 4 }
    if unsafe { linux::close(12) } != 0 || unsafe { linux::close(13) } != 0 { return 5 }
    let mut bytes = [0; 4];
    if linux::read(rd, &mut bytes) != 3 || bytes[2] != 99 { return 6 }
    if linux::read(rd, &mut bytes) != 0 { return 7 }
    if unsafe { linux::close(rd) } != 0 { return 8 }
    63
}
"#;

const DIRECT: &str = r#"
use std::os::linux;
#[unconfined]
fn main() -> u8 {
    let mut ends = [0; 8];
    if linux::pipe(&mut ends) != 0 { return 1 }
    if linux::write(u32::from_le_bytes([ends[4], ends[5], ends[6], ends[7]]), b"xy") != 2 { return 2 }
    let mut bytes = [0; 2];
    if linux::read(u32::from_le_bytes([ends[0], ends[1], ends[2], ends[3]]), &mut bytes) != 2 { return 3 }
    if bytes[0] != 120 || bytes[1] != 121 { return 4 }
    64
}
"#;

#[test]
fn checked_endpoints_and_duplicates_transfer_bytes_and_restore_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("main.rt");
    for (entry, status) in [(ENTRY, 63), (DIRECT, 64)] {
        fs::write(&input, entry).unwrap();
        let package = crate_target::preserve_rattle(&input, "piped", None).unwrap();
        assert!(
            package
                .report()
                .obligations
                .iter()
                .any(|o| o.contains("Checked pipe endpoints"))
        );
        let out = dir.path().join(status.to_string());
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
            Some(status),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(result.stdout.is_empty());
        let restored = crate_target::restore_rattle(&out, None, false).unwrap();
        assert_eq!(restored.file("src/main.rt"), Some(entry));
        fs::write(out.join("deps/crabsden_unix/src/pipes.rs"), "// changed").unwrap();
        assert_eq!(
            crate_target::restore_rattle(&out, None, false)
                .unwrap_err()
                .code,
            "rattle-receipt"
        );
    }
}

#[test]
fn rejects_unknown_or_revoked_owners_and_incomplete_success_checks() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("main.rt");
    for source in [
        DIRECT.replace("[0; 8]", "[0; 7]"),
        DIRECT.replace("!= 0", "== 0"),
        DIRECT.replace(
            "if linux::pipe(&mut ends) != 0 { return 1 }",
            "linux::pipe(&mut ends);",
        ),
        DIRECT.replace("ends[7]", "ends[5]"),
        DIRECT.replace("ends[5]", "ends[8]"),
        DIRECT.replace(
            "u32::from_le_bytes([ends[4], ends[5], ends[6], ends[7]])",
            "ends[4] as u32",
        ),
        DIRECT.replace(
            "if linux::write",
            "if linux::read(0, &mut ends) != 8 { return 1 } if linux::write",
        ),
        DIRECT.replace("if linux::write", "let mut ends = [0;8]; if linux::write"),
        DIRECT.replace("fn main()", "fn helper() {} fn main()"),
        ENTRY.replace("write(12,", "write(14,"),
        ENTRY.replace("write(12,", "write(rd,"),
        ENTRY.replace("write(12,", "write(wr,"),
        ENTRY.replace(
            "if linux::write(12,",
            "let mut second = [0; 8]; if linux::pipe(&mut second) != 0 { return 9 } if linux::write(wr,",
        ),
        ENTRY.replace("DUP, 12) != 12", "DUP, 11) != 12").replace("write(12,", "write(11,"),
        ENTRY.replace("unsafe { linux::close(12) }", "unsafe { linux::close(11) }"),
        ENTRY
            .replace(
                "let wr =",
                "let another = u32::from_le_bytes([ends[4], ends[5], ends[6], ends[7]]); let wr =",
            )
            .replace("write(12,", "write(another,"),
        ENTRY.replace("read(rd,", "read(wr,"),
        ENTRY.replace("let mut bytes = [0; 4];", "let mut bytes = [0; 4]; if linux::pipe(&mut ends) != 0 { return 9 }"),
        ENTRY.replace("read(rd,", "read(12,"),
        ENTRY.replace("DUP: u32 = 0", "DUP: u32 = 1"),
        ENTRY.replace("DUP, 12) != 12", "DUP, 13) != 12"),
        ENTRY.replace("DUP, 12) != 12", "DUP, 12) == 12"),
        ENTRY.replace("close(wr)", "close(1)"),
        ENTRY.replace("close(wr)", "dup2(1, 3)"),
        ENTRY.replace("close(13)", "close(12)"),
        ENTRY.replace("let wr =", "let mut wr ="),
    ] {
        assert_ne!(source, ENTRY);
        assert_ne!(source, DIRECT);
        fs::write(&input, &source).unwrap();
        assert!(
            crate_target::to_rust(&input, "invalid", None).is_err(),
            "{source}"
        );
    }
    let lib = dir.path().join("lib.rt");
    fs::write(&lib, DIRECT).unwrap();
    assert_eq!(
        crate_target::to_rust(&lib, "invalid", None)
            .unwrap_err()
            .code,
        "linux-abi"
    );
}
