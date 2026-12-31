//! Synthetic archive consistency. Only the opt-in Lean test executes our
//! original model and claim fixtures. The receipt is never live evidence.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use super::{digest, tests::sample};
use crate::anneal::compare_native;
use serde_json::{Value, json};
use std::fs;
use tempfile::TempDir;

struct Fixture {
    input: TempDir,
    archive: TempDir,
    record: Value,
}

impl Fixture {
    fn new(loop_body: bool) -> Self {
        let (package, record) = sample(loop_body);
        let input = tempfile::tempdir().unwrap();
        let archive = tempfile::tempdir().unwrap();
        fs::create_dir(input.path().join("src")).unwrap();
        fs::write(
            input.path().join("src/lib.rt"),
            package.file("formal/rattle/src/lib.rt").unwrap(),
        )
        .unwrap();
        fs::write(archive.path().join("Captured.lean"), "program").unwrap();
        fs::write(archive.path().join("Expected.lean"), "expected").unwrap();
        Self {
            input,
            archive,
            record,
        }
    }

    fn receipt(&self, bytes: &str) -> String {
        fs::write(self.archive.path().join("receipt.json"), bytes).unwrap();
        digest(bytes)
    }

    fn compare(&self, pin: &str) -> crate::Result<Value> {
        let result = compare_native(
            self.input.path(),
            "echo_audit",
            self.record["selected"][0]["path"].as_str().unwrap(),
            self.archive.path(),
            pin,
        )?;
        Ok(serde_json::to_value(result).unwrap())
    }
}

#[test]
fn comparison_reports_a_match_only_for_the_pinned_raw_receipt() {
    let f = Fixture::new(false);
    let pin = f.receipt(&format!("{:#}\n", f.record));
    let report = f.compare(&pin).unwrap();
    assert_eq!(report["status"], "archived_inputs_match");
    assert_eq!(report["rust_function"], "echo_byte");
    assert_eq!(report["receipt_sha256"], pin);
    assert_eq!(report["captured_sha256"], digest("program"));
    assert_eq!(report["expected_sha256"], digest("expected"));
    assert_eq!(report["request_sha256"], f.record["request_sha256"]);
    assert_eq!(
        report["spec_sha256"],
        f.record["audit"]["moduleIdentities"]["Spec"]["sourceSha256"]
    );
    assert_eq!(
        report["proof_sha256"],
        f.record["audit"]["sources"][1]["sourceSha256"]
    );
    assert!(report.get("verified").is_none());
    assert!(report.get("proof_ndjson_sha256").is_none());
    assert!(!report.to_string().contains("runner-only"));

    for bad in [
        pin.to_uppercase(),
        pin[..63].to_owned(),
        digest("unrelated"),
    ] {
        assert!(f.compare(&bad).is_err(), "{bad}");
    }
    // Whitespace alone changes the pin even with the same parsed receipt.
    let compact = f.receipt(&f.record.to_string());
    assert!(f.compare(&pin).is_err());
    assert_eq!(f.compare(&compact).unwrap()["receipt_sha256"], compact);
}

#[test]
fn binds_both_lean_files_the_archive_inventory_and_generated_rust() {
    let f = Fixture::new(false);
    let pin = f.receipt(&f.record.to_string());
    for name in ["Captured.lean", "Expected.lean"] {
        let path = f.archive.path().join(name);
        let original = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("{original}\n")).unwrap();
        assert!(f.compare(&pin).is_err(), "{name}");
        fs::write(path, original).unwrap();
    }
    // Unrelated siblings neither disqualify an archive nor substitute for
    // an absent required file, even if they contain identical bytes.
    fs::write(f.archive.path().join("other.lean"), "expected").unwrap();
    f.compare(&pin).unwrap();
    let expected = f.archive.path().join("Expected.lean");
    fs::remove_file(&expected).unwrap();
    assert!(f.compare(&pin).is_err());
    fs::write(expected, "expected").unwrap();

    // Keep the selected body and its contract. Even an unselected sibling
    // changes the projection against which the receipt must be checked.
    let path = f.input.path().join("src/lib.rt");
    let source = fs::read_to_string(&path).unwrap();
    fs::write(path, format!("{source}\npub fn sibling() -> u8 {{ 4 }}")).unwrap();
    let changed = crate::anneal::emit_native(f.input.path(), "echo_audit", "echo_byte").unwrap();
    assert_ne!(
        f.record["sources"][0]["sha256"],
        digest(changed.file("src/lib.rs").unwrap())
    );
    assert!(f.compare(&pin).is_err());
}

#[test]
fn repinning_cannot_substitute_a_wrong_response_or_skip_the_audit() {
    let f = Fixture::new(true);
    let raw = f.record.to_string();
    assert_eq!(
        f.compare(&f.receipt(&raw)).unwrap()["rust_function"],
        "double_it"
    );
    for (field, bad) in [
        ("/status", json!("proof_failed")),
        ("/selected/0/path", json!("echo_byte")),
        ("/sources/0/sha256", json!(digest("other Rust"))),
        ("/audit/replay", json!(false)),
        (
            "/audit/bindings/captureSha256",
            json!(digest("other capture")),
        ),
        (
            "/audit/sources/3/sourceSha256",
            json!(digest("other expected")),
        ),
    ] {
        let mut changed = f.record.clone();
        *changed.pointer_mut(field).unwrap() = bad;
        let pin = f.receipt(&changed.to_string());
        assert!(f.compare(&pin).is_err(), "{field}");
    }
    // An ordinary last-key-wins decoder would accept this response.
    let ambiguous = raw.replace(r#""replay":true"#, r#""replay":false,"replay":true"#);
    assert_ne!(ambiguous, raw);
    assert!(f.compare(&f.receipt(&ambiguous)).is_err());
}

fn tools(root: &std::path::Path) -> crate::anneal::LeanToolchain {
    crate::anneal::LeanToolchain {
        lean: root.join("missing"),
        trusted: root.to_owned(),
        mir_wp: root.to_owned(),
    }
}

impl Fixture {
    fn replay(
        &self,
        pin: &str,
        tools: &crate::anneal::LeanToolchain,
    ) -> crate::Result<super::LeanReplay> {
        super::replay_native(
            self.input.path(),
            "echo_audit",
            self.record["selected"][0]["path"].as_str().unwrap(),
            self.archive.path(),
            pin,
            tools,
        )
    }

    fn recheck(
        &self,
        pin: &str,
        tools: &crate::anneal::LeanToolchain,
    ) -> crate::Result<crate::anneal::LeanRecheck> {
        crate::anneal::recheck_native(
            self.input.path(),
            "echo_audit",
            self.record["selected"][0]["path"].as_str().unwrap(),
            self.archive.path(),
            pin,
            tools,
        )
    }
}

#[test]
fn both_lean_modes_reject_changed_inputs_before_invocation_and_never_fall_back() {
    for profile_two in [false, true] {
        let f = Fixture::new(profile_two);
        let tools = tools(f.input.path());
        let pin = f.receipt(&f.record.to_string());
        f.compare(&pin).unwrap();
        assert_eq!(f.recheck(&pin, &tools).unwrap_err().code, "lean-recheck");
        assert_eq!(f.replay(&pin, &tools).unwrap_err().code, "lean-recheck");
        for bad in [pin.to_uppercase(), digest("other")] {
            let err = f.recheck(&bad, &tools).unwrap_err();
            assert_eq!(err.code, "ANN001");
            assert_eq!(f.replay(&bad, &tools).unwrap_err(), err);
        }
        fs::write(f.archive.path().join("Expected.lean"), "changed").unwrap();
        let err = f.recheck(&pin, &tools).unwrap_err();
        assert_eq!(err, f.compare(&pin).unwrap_err());
        assert_eq!(err, f.replay(&pin, &tools).unwrap_err());
        assert_eq!(err.code, "ANN001");
    }
}

#[test]
fn replay_requires_an_unambiguous_lowercase_export_digest_even_when_repinned() {
    let f = Fixture::new(false);
    let tools = tools(f.input.path());
    let raw = f.record.to_string();
    let field = format!(r#""proofNdjsonSha256":"{}""#, digest("ndjson"));
    for replacement in [
        format!(
            r#""proofNdjsonSha256":"{}""#,
            digest("ndjson").to_uppercase()
        ),
        format!(r#""proofNdjsonSha256":null,{field}"#),
    ] {
        let changed = raw.replace(&field, &replacement);
        assert_ne!(changed, raw);
        let pin = f.receipt(&changed);
        let err = f.replay(&pin, &tools).unwrap_err();
        assert_eq!(err.code, "ANN001");
        assert_eq!(err, f.compare(&pin).unwrap_err());
    }
}

#[test]
#[ignore = "requires CRABSDEN_LEAN and Anneal Trusted and MirWp libraries"]
fn recheck_elaborates_the_pinned_program_and_rejects_a_matching_but_false_receipt() {
    let path = |name| std::path::PathBuf::from(std::env::var_os(name).unwrap());
    let tools = crate::anneal::LeanToolchain {
        lean: path("CRABSDEN_LEAN"),
        trusted: path("CRABSDEN_LEAN_LIB"),
        mir_wp: path("CRABSDEN_MIR_WP"),
    };
    let mut f = Fixture::new(false);
    let model = include_str!("../../../../tests/anneal_lean/Captured.lean");
    let expected = include_str!("../../../../tests/anneal_lean/Expected.lean");
    fs::write(f.archive.path().join("Expected.lean"), expected).unwrap();
    f.record["audit"]["sources"][3]["sourceSha256"] = json!(digest(expected));
    for name in ["echo_byte", "unrelated"] {
        let captured = model.replace("a::b::code", name);
        fs::write(f.archive.path().join("Captured.lean"), &captured).unwrap();
        let hash = json!(digest(&captured));
        f.record["audit"]["moduleIdentities"]["Captured"]["sourceSha256"] = hash.clone();
        f.record["audit"]["sources"][4]["sourceSha256"] = hash;
        let pin = f.receipt(&f.record.to_string());
        let comparison = f.compare(&pin).unwrap();
        let result = f.recheck(&pin, &tools);
        if name == "echo_byte" {
            let report = serde_json::to_value(result.unwrap()).unwrap();
            assert_eq!(report["status"], "archived_lean_rechecked");
            assert_eq!(report["inputs"], comparison);
            assert_eq!(report["axioms"], json!(["propext"]));
            assert_eq!(report["fresh_mir_capture"], false);
            assert_eq!(report["kernel_replay"], false);
            assert!(report.get("proof_ndjson_sha256").is_none());
            assert!(report.get("verified").is_none());
        } else {
            let err = result.unwrap_err();
            assert_eq!(err.code, "lean-recheck");
            assert!(err.message.contains("Proof"), "{err}");
        }
    }
}
