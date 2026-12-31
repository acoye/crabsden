//! The passive comparison and both opt-in Lean runs share a single read.
//! Only a matched snapshot is eligible for staging.
use super::{Validated, digest, is_hash, reject, validate};
use crate::{
    Result,
    anneal::native::{Layout, LeanToolchain, archive, emit_native, recheck},
    package::Package,
};
use serde::Serialize;
use std::path::Path;

/// Evidence of matching archived inputs, with no change to verification status.
/// `captured_sha256` hashes the source module Captured.lean, distinct from
/// the verifier's digest of the underlying MIR capture.
#[derive(Debug, Serialize)]
pub struct ArchiveMatch {
    pub status: &'static str,
    pub rust_function: String,
    pub receipt_sha256: String,
    pub request_sha256: String,
    pub captured_sha256: String,
    pub expected_sha256: String,
    pub spec_sha256: String,
    pub proof_sha256: String,
}

/// Rebuild one native projection and compare the Rust inventory, normalized
/// request and four Lean sources against an independently pinned receipt.
/// Supply receipt.json, Captured.lean and Expected.lean under `archive`.
/// Nothing from the archive is executed. No new proof or package is issued.
/// A digest obtained from an untrusted archive cannot establish authenticity.
pub fn compare_native(
    input: &Path,
    name: &str,
    function: &str,
    archive: &Path,
    receipt_sha256: &str,
) -> Result<ArchiveMatch> {
    Ok(matching_inputs(input, name, function, archive, receipt_sha256)?.inputs)
}

/// A Lean elaboration against a previous capture, never a fresh Anneal audit.
#[derive(Debug, Serialize)]
pub struct LeanRecheck {
    pub status: &'static str,
    pub inputs: ArchiveMatch,
    pub axioms: Vec<String>,
    pub check_sha256: String,
    pub fresh_mir_capture: bool,
    pub kernel_replay: bool,
}

/// Recompile a selected proof locally after [`compare_native`]'s checks.
/// This executes Lean code outside Anneal's sandbox. Supply a receipt pin
/// recorded independently during a trusted verification, trusted sources
/// and a trusted toolchain. The pin alone cannot establish that code is safe.
/// The result cannot upgrade a package's verification status.
pub fn recheck_native(
    input: &Path,
    name: &str,
    function: &str,
    archive: &Path,
    receipt_sha256: &str,
    tools: &LeanToolchain,
) -> Result<LeanRecheck> {
    let matched = matching_inputs(input, name, function, archive, receipt_sha256)?;
    let check_sha256 = matched.with_sources(|[captured, spec, expected, proof, check]| {
        recheck::run(tools, captured, spec, expected, proof, check)
    })?;
    Ok(LeanRecheck {
        status: "archived_lean_rechecked",
        inputs: matched.inputs,
        axioms: matched.axioms,
        check_sha256,
        fresh_mir_capture: false,
        kernel_replay: false,
    })
}

/// Local kernel replay of the matched proof export from an archived capture.
#[derive(Debug, Serialize)]
pub struct LeanReplay {
    pub status: &'static str,
    pub inputs: ArchiveMatch,
    pub check_sha256: String,
    pub axioms: Vec<String>,
    pub fresh_mir_capture: bool,
    pub kernel_replay: bool,
    pub kernel: &'static str,
    pub proof_ndjson_sha256: String,
}

/// Recheck the archived proof and replay its byte-matched export in con-ron.
/// The trusted-source, toolchain and receipt pin requirements of
/// [`recheck_native`] apply. This runs outside Anneal's sandbox and does
/// not recapture MIR or change the package's verification status.
pub fn replay_native(
    input: &Path,
    name: &str,
    function: &str,
    archive: &Path,
    receipt_sha256: &str,
    tools: &LeanToolchain,
) -> Result<LeanReplay> {
    let matched = matching_inputs(input, name, function, archive, receipt_sha256)?;
    let check_sha256 = matched
        .with_sources(|sources| recheck::replay(tools, sources, &matched.proof_ndjson_sha256))?;
    Ok(LeanReplay {
        status: "archived_kernel_replayed",
        inputs: matched.inputs,
        check_sha256,
        axioms: matched.axioms,
        fresh_mir_capture: false,
        kernel_replay: true,
        kernel: "con-ron",
        proof_ndjson_sha256: matched.proof_ndjson_sha256,
    })
}

// Only the fixed lists accepted by the receipt validator can select code.
// No archive text, identifier or path is interpolated into this module.
fn check_source(axioms: &[String]) -> Result<String> {
    let (approved, theorem) = match axioms {
        [p] if p == "propext" => ("``propext", "UnitTheorem"),
        [q, p] if q == "Quot.sound" && p == "propext" => {
            ("``Quot.sound, ``propext", "UnitTheoremV2")
        }
        _ => return Err(reject("unsupported Lean axiom set")),
    };
    Ok(include_str!("Check.lean")
        .replace("@APPROVED_AXIOMS@", approved)
        .replace("@UNIT_THEOREM@", theorem))
}

struct Matched {
    inputs: ArchiveMatch,
    captured: Vec<u8>,
    expected: Vec<u8>,
    pkg: Package,
    axioms: Vec<String>,
    proof_ndjson_sha256: String,
}

impl Matched {
    fn with_sources(&self, run: impl FnOnce([&[u8]; 5]) -> Result<()>) -> Result<String> {
        let layout = Layout::new(None);
        let source = |path: &str| {
            self.pkg
                .file(path)
                .map(str::as_bytes)
                .ok_or_else(|| reject("missing generated proof module"))
        };
        let check = check_source(&self.axioms)?;
        run([
            &self.captured,
            source(&layout.spec)?,
            &self.expected,
            source(&layout.proof)?,
            check.as_bytes(),
        ])?;
        Ok(digest(check))
    }
}

fn matching_inputs(
    input: &Path,
    name: &str,
    function: &str,
    archive: &Path,
    receipt_sha256: &str,
) -> Result<Matched> {
    if !is_hash(receipt_sha256) {
        return Err(reject(
            "expected a lowercase SHA-256 pin for the archived receipt",
        ));
    }
    let files = archive::read(archive)?;
    if digest(&files.receipt) != receipt_sha256 {
        return Err(reject(
            "archived receipt does not match the supplied SHA-256 pin",
        ));
    }
    let captured_sha256 = digest(&files.captured);
    let expected_sha256 = digest(&files.expected);
    let pkg = emit_native(input, name, function)?;
    let layout = Layout::new(None);
    let (unit, spec) = layout.selected(&pkg)?;
    let Validated {
        audit: checked,
        proof_ndjson_sha256,
    } = validate(
        &files.receipt,
        &pkg,
        &layout,
        Some((&captured_sha256, &expected_sha256)),
    )?;
    let inputs = ArchiveMatch {
        status: "archived_inputs_match",
        rust_function: unit.rust_function.clone(),
        receipt_sha256: checked.receipt_sha256,
        request_sha256: checked.request_sha256,
        captured_sha256,
        expected_sha256,
        spec_sha256: spec.to_owned(),
        proof_sha256: checked.proof_sha256,
    };
    Ok(Matched {
        inputs,
        captured: files.captured,
        expected: files.expected,
        pkg,
        axioms: checked.axioms,
        proof_ndjson_sha256,
    })
}
