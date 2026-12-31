use serde_json::Value;
use std::{fs, process::Command};

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const COMPARE: &[&str] = &[
    "compare-anneal",
    "input",
    "--function",
    "part::value",
    "--archive",
    "saved",
    "--receipt-sha256",
    DIGEST,
];

fn rejection(args: &[&str]) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .current_dir(dir.path())
        .args(args)
        .output()
        .unwrap();
    assert!(!output.status.success(), "{args:?}");
    assert!(output.stdout.is_empty(), "{args:?}");
    assert!(
        fs::read_dir(dir.path()).unwrap().next().is_none(),
        "{args:?}"
    );
    serde_json::from_slice(&output.stderr).unwrap()
}

#[test]
fn comparison_requires_one_selection_archive_and_receipt() {
    for i in [2, 4, 6] {
        let mut missing = COMPARE.to_vec();
        missing.drain(i..i + 2);
        let error = rejection(&missing);
        assert_eq!(error["code"], "usage");
        assert!(error["message"].as_str().unwrap().contains(COMPARE[i]));
        let mut empty = COMPARE.to_vec();
        empty[i + 1] = "";
        assert_eq!(rejection(&empty)["code"], "usage");
        let mut duplicate = COMPARE.to_vec();
        duplicate.extend_from_slice(&COMPARE[i..i + 2]);
        assert_eq!(rejection(&duplicate)["code"], "usage");
    }
}

#[test]
fn comparison_does_not_accept_output_verification_or_conversion_options() {
    for extra in [
        &["--out", "output"][..],
        &["--name", "a", "--name", "b"],
        &["--verify-anneal"],
        &["--all-functions"],
        &["--emit-anneal"],
        &["--crate"],
        &["--total"],
        &["--anneal", "request"],
        &["--dependency", "dep=lib"],
        &["--workspace-define", "flag=on"],
        &["--use-records"],
        &["--rattle-root", "tools"],
        &["other-input"],
    ] {
        let args = [COMPARE, extra].concat();
        assert_eq!(rejection(&args)["code"], "usage", "{args:?}");
    }
}

#[test]
fn archive_flags_do_not_apply_to_other_commands() {
    for command in ["inspect", "batch", "to-rust", "to-rattle", "verify"] {
        for (flag, value) in [("--archive", "saved"), ("--receipt-sha256", DIGEST)] {
            let error = rejection(&[command, "input", flag, value]);
            assert_eq!(error["code"], "usage");
            assert!(error["message"].as_str().unwrap().contains(flag));
        }
    }
}

#[test]
fn a_qualified_selection_reaches_the_archive_reader_without_publication() {
    // Both input paths are absent. A well-formed invocation must reach the
    // library without requiring an output directory or verification tools.
    for args in [COMPARE.to_vec(), [COMPARE, &["--name", "chosen"]].concat()] {
        let error = rejection(&args);
        assert_ne!(error["code"], "usage", "{error}");
    }
}

#[test]
fn help_describes_matching_only() {
    let output = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .args(["compare-anneal", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("crabsden compare-anneal INPUT"));
    assert!(help.contains("--archive DIR --receipt-sha256 HEX"));
    assert!(help.contains("does not verify proofs"));
}
