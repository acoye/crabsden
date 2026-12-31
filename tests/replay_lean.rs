use serde_json::Value;
use std::{fs, process::Command};

const REPLAY: &[&str] = &[
    "replay-lean",
    "input",
    "--function",
    "part::sum",
    "--archive",
    "saved",
    "--receipt-sha256",
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
];
const TOOLS: [&str; 3] = ["CRABSDEN_LEAN", "CRABSDEN_LEAN_LIB", "CRABSDEN_MIR_WP"];

// Keep the input, archive and every tool absent, even on a configured host.
fn refusal(args: &[&str], configure: impl FnOnce(&mut Command)) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_crabsden"));
    cmd.current_dir(dir.path()).env_clear().args(args);
    for key in TOOLS {
        cmd.env(key, dir.path().join(key));
    }
    configure(&mut cmd);
    let output = cmd.output().unwrap();
    assert!(!output.status.success(), "{args:?}");
    assert!(output.stdout.is_empty(), "{args:?}");
    assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
    serde_json::from_slice(&output.stderr).unwrap()
}

#[test]
fn replay_requires_each_trusted_path_without_disclosing_its_value() {
    for key in TOOLS {
        for value in [None, Some(""), Some("relative-tool")] {
            let err = refusal(REPLAY, |cmd| {
                cmd.env_remove(key);
                if let Some(value) = value {
                    cmd.env(key, value);
                }
            });
            assert_eq!(err["code"], "usage");
            let message = err["message"].as_str().unwrap();
            assert!(message.contains("replay-lean"));
            assert!(message.contains("trusted absolute path"));
            assert!(message.contains(key));
            assert!(!message.contains("relative-tool"));
        }
    }
}

#[test]
fn replay_requires_one_function_archive_and_pin() {
    for i in [2, 4, 6] {
        let mut missing = REPLAY.to_vec();
        missing.drain(i..i + 2);
        let mut empty = REPLAY.to_vec();
        empty[i + 1] = "";
        let duplicate = [REPLAY, &REPLAY[i..i + 2]].concat();
        for args in [missing, empty, duplicate] {
            let err = refusal(&args, |_| {});
            assert_eq!(err["code"], "usage", "{args:?}");
            assert!(err["message"].as_str().unwrap().contains(REPLAY[i]));
        }
    }
}

#[test]
fn replay_rejects_other_modes_and_output_before_tool_lookup() {
    for extra in [
        &["--out", "output"][..],
        &["--verify-anneal"],
        &["--emit-anneal"],
        &["--all-functions"],
        &["--crate"],
        &["--total"],
        &["--workspace-root", "workspace"],
        &["--dependency", "dep=lib"],
        &["--name", "a", "--name", "b"],
        &["--verified"],
    ] {
        let args = [REPLAY, extra].concat();
        let err = refusal(&args, |cmd| {
            cmd.env_remove(TOOLS[0]);
        });
        assert_eq!(err["code"], "usage", "{args:?}");
        assert!(err["message"].as_str().unwrap().contains(extra[0]));
    }
}

#[test]
fn a_named_selection_reaches_pin_validation_without_an_archive() {
    let mut args = [REPLAY, &["--name", "selected"]].concat();
    args[7] = "bad-pin";
    let err = refusal(&args, |_| {});
    assert_ne!(err["code"], "usage", "{err}");
    assert!(err["message"].as_str().unwrap().contains("SHA-256 pin"));
}

#[test]
fn help_describes_local_replay_and_its_trust_requirements() {
    let output = Command::new(env!("CARGO_BIN_EXE_crabsden"))
        .env_clear()
        .args(["replay-lean", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    for phrase in [
        "crabsden replay-lean INPUT",
        "archived MIR",
        "leanexport and con-ron executables beside CRABSDEN_LEAN",
        "proof stream hash must match the receipt exactly before con-ron --verified",
        "does not perform fresh Anneal verification",
    ] {
        assert!(help.contains(phrase), "{phrase}");
    }
}
