use serde_json::Value;
use std::{fs, process::Command};

const RECHECK: &[&str] = &[
    "recheck-lean",
    "input",
    "--function",
    "unit::score",
    "--archive",
    "saved",
    "--receipt-sha256",
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
];
const TOOLS: [&str; 3] = ["CRABSDEN_LEAN", "CRABSDEN_LEAN_LIB", "CRABSDEN_MIR_WP"];

fn refusal(args: &[&str], invalid_tool: Option<(&str, Option<&str>)>) -> String {
    let dir = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_crabsden"));
    command.current_dir(dir.path()).args(args);
    // Never inherit a real checker or library from the test environment.
    for key in TOOLS {
        command.env(key, dir.path().join(key));
    }
    if let Some((key, value)) = invalid_tool {
        command.env_remove(key);
        if let Some(value) = value {
            command.env(key, value);
        }
    }
    let output = command.output().unwrap();
    assert!(!output.status.success(), "{args:?}");
    assert!(output.stdout.is_empty(), "{args:?}");
    assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["code"], "usage", "{args:?} {error}");
    error["message"].as_str().unwrap().to_owned()
}

#[test]
fn each_tool_requires_an_explicit_trusted_absolute_path() {
    for key in TOOLS {
        for value in [None, Some(""), Some("relative-private-path")] {
            let message = refusal(RECHECK, Some((key, value)));
            assert!(message.contains("recheck-lean"));
            assert!(message.contains("trusted absolute path"));
            assert!(message.contains(key));
            assert!(!message.contains("relative-private-path"));
        }
    }
    let named = [RECHECK, &["--name", "chosen"]].concat();
    assert!(refusal(&named, Some((TOOLS[2], None))).contains(TOOLS[2]));
}

#[test]
fn recheck_requires_exactly_one_selection_archive_and_pin() {
    for i in [2, 4, 6] {
        let mut missing = RECHECK.to_vec();
        missing.drain(i..i + 2);
        assert!(refusal(&missing, None).contains(RECHECK[i]));
        let mut empty = RECHECK.to_vec();
        empty[i + 1] = "";
        assert!(refusal(&empty, None).contains(RECHECK[i]));
        let mut duplicate = RECHECK.to_vec();
        duplicate.extend_from_slice(&RECHECK[i..i + 2]);
        assert!(refusal(&duplicate, None).contains("duplicate"));
    }
}

#[test]
fn recheck_rejects_publication_and_other_modes_before_tool_lookup() {
    for extra in [
        &["--out", "output"][..],
        &["--verify-anneal"],
        &["--emit-anneal"],
        &["--restore-anneal"],
        &["--use-records"],
        &["--all-functions"],
        &["--total"],
        &["--crate"],
        &["--workspace-root", "workspace"],
        &["--dependency", "lib=dep"],
        &["--rattle-root", "tools"],
        &["--name", "first", "--name", "second"],
    ] {
        let args = [RECHECK, extra].concat();
        let message = refusal(&args, Some((TOOLS[0], None)));
        assert!(message.contains(extra[0]), "{args:?} {message}");
    }
}

#[test]
fn help_warns_about_lean_execution_and_replay_limits() {
    let output = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .args(["recheck-lean", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("crabsden recheck-lean INPUT"));
    assert!(help.contains("executes Lean source code"));
    assert!(help.contains("independently trusted"));
    assert!(help.contains("does not recapture MIR, replay con-ron or publish"));
    for key in TOOLS {
        assert!(help.contains(key));
    }
}
