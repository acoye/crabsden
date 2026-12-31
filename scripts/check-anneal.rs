//! Reproduce the pinned native proof selections without publishing packages
//! or running projected code. Only --verify-anneal invokes the live verifier.
use crabsden::{
    anneal::{self, Export, NativeToolchain},
    package::{Check, Goal, Package},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    path::{Path, PathBuf},
};

const BASELINE: &str = include_str!("check-anneal.json");
const LABELS: [&str; 15] = [
    "max",
    "total",
    "double",
    "bottom",
    "inherits",
    "keep",
    "at_most",
    "keep_twice",
    "small",
    "latter",
    "forward",
    "keep_count",
    "from_byte",
    "is_small",
    "half",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    label: String,
    package: String,
    name: String,
    rattle_function: String,
    rust_function: String,
    postcondition: String,
    mir_profile: u8,
    input_sha256: String,
    artifacts: BTreeMap<String, String>,
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn inventory(json: &str) -> Result<[Pin; LABELS.len()], &'static str> {
    let invalid = "invalid embedded proof inventory";
    let pins: [Pin; LABELS.len()] = serde_json::from_str(json).map_err(|_| invalid)?;
    let mut selections = BTreeSet::new();
    for (pin, label) in pins.iter().zip(LABELS) {
        if pin.label != label
            || !selections.insert((&pin.package, &pin.rattle_function))
            || pin.package.split('/').any(|part| {
                part.is_empty()
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            })
            || !is_sha256(&pin.input_sha256)
            || !pin.artifacts.values().all(|hash| is_sha256(hash))
            || ["request.json", "anneal/Spec.lean", "anneal/Proof.lean"]
                .iter()
                .any(|path| !pin.artifacts.contains_key(*path))
            || !matches!(pin.mir_profile, 1 | 2)
        {
            return Err(invalid);
        }
    }
    Ok(pins)
}

#[derive(Serialize)]
struct Selection<'a> {
    label: &'a str,
    postcondition: &'static str,
    mir_profile: u8,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    audit: Option<Replay>,
}

#[derive(Serialize)]
struct Replay {
    receipt_sha256: String,
    replayed_declarations: u64,
}

fn inspect<'a>(pin: &'a Pin, pkg: &Package, live: bool) -> Result<Selection<'a>, &'static str> {
    let report = pkg.report();
    if report.goal != Goal::Rust
        || !matches!(&report.check, Check::RustCompiled { compiler } if !compiler.is_empty())
    {
        return Err("missing Rust compiler evidence");
    }
    // The pinned inventory includes the original sources, archived proofs,
    // generated Rust, request.json, and both Lean modules. Verification only
    // adds report metadata. Rehash actual bytes as well as checking the map.
    if report.name != pin.name
        || report.input_sha256 != pin.input_sha256
        || report.artifacts != pin.artifacts
        || pin.artifacts.iter().any(|(path, hash)| {
            pkg.file(path)
                .is_none_or(|text| format!("{:x}", Sha256::digest(text)) != *hash)
        })
    {
        return Err("pinned input or artifact mismatch");
    }
    let formal = report.formal.as_ref().ok_or("missing formal evidence")?;
    let unit = formal
        .selected_unit
        .as_ref()
        .ok_or("missing selected unit")?;
    if formal.mode != Export::EmitAnneal
        || !formal.selected_units.is_empty()
        || formal.spec_sha256.as_ref() != pin.artifacts.get("anneal/Spec.lean")
        || unit.rattle_function != pin.rattle_function
        || unit.rust_function != pin.rust_function
        || unit.postcondition != pin.postcondition
        || unit.mir_profile != pin.mir_profile
        || unit.target != "x86_64-unknown-linux-gnu"
    {
        return Err("wrong native proof selection");
    }
    // verify_native already validates the full receipt. Its request digest
    // binds Anneal's normalized request, distinct from the pinned file hash.
    let audit = match (live, formal.status, &unit.audit) {
        (false, "proof_generated_unverified", None) => None,
        (true, "selected_unit_verified", Some(audit))
            if audit.kernels_passed == ["con-ron"]
                && audit.replayed_declarations > 0
                && is_sha256(&audit.receipt_sha256)
                && Some(&audit.proof_sha256) == pin.artifacts.get("anneal/Proof.lean") =>
        {
            Some(Replay {
                receipt_sha256: audit.receipt_sha256.clone(),
                replayed_declarations: audit.replayed_declarations,
            })
        }
        _ => return Err("proof status or audit mismatch"),
    };
    Ok(Selection {
        label: &pin.label,
        postcondition: unit.postcondition,
        mir_profile: unit.mir_profile,
        status: formal.status,
        audit,
    })
}

fn arguments(mut args: impl Iterator<Item = OsString>) -> Result<(PathBuf, bool), &'static str> {
    let usage = "expected <RATTLE_ROOT> [--verify-anneal]";
    let root = args
        .next()
        .filter(|s| !s.is_empty() && !s.as_encoded_bytes().starts_with(b"-"))
        .ok_or(usage)?;
    let live = match (args.next(), args.next()) {
        (None, None) => false,
        (Some(flag), None) if flag == "--verify-anneal" => true,
        _ => return Err(usage),
    };
    Ok((root.into(), live))
}

fn toolchain() -> Result<NativeToolchain, &'static str> {
    let missing = "live verification requires absolute ANNEAL_CLI, ANNEAL_CAPTURE, ANNEAL_SYSROOT and ANNEAL_LEAN";
    let trusted = |key| {
        env::var_os(key)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or(missing)
    };
    Ok(NativeToolchain {
        cli: trusted("ANNEAL_CLI")?,
        capture: trusted("ANNEAL_CAPTURE")?,
        sysroot: trusted("ANNEAL_SYSROOT")?,
        lean: trusted("ANNEAL_LEAN")?,
    })
}

fn check<'a>(
    root: &Path,
    pins: &'a [Pin; LABELS.len()],
    tools: Option<&NativeToolchain>,
) -> Result<Vec<Selection<'a>>, String> {
    let mut rows = Vec::new();
    for pin in pins {
        let path = root.join(&pin.package);
        let pkg = if let Some(tools) = tools {
            anneal::verify_native(&path, &pin.name, &pin.rattle_function, tools)
        } else {
            anneal::emit_native(&path, &pin.name, &pin.rattle_function)
        }
        .map_err(|e| format!("{} failed ({})", pin.label, e.code))?;
        rows.push(
            inspect(pin, &pkg, tools.is_some())
                .map_err(|reason| format!("{} failed ({reason})", pin.label))?,
        );
    }
    Ok(rows)
}

fn main() -> Result<(), String> {
    let (root, live) = arguments(env::args_os().skip(1))?;
    let pins = inventory(BASELINE)?;
    // Finish the entire generation pass before launching any verifier.
    let mut rows = check(&root, &pins, None)?;
    if live {
        rows = check(&root, &pins, Some(&toolchain()?))?;
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&rows).map_err(|_| "report encoding failed")?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_a_single_trailing_flag_requests_live_verification() {
        let parse = |tokens: &[&str]| arguments(tokens.iter().map(OsString::from));
        assert_eq!(parse(&["root"]), Ok(("root".into(), false)));
        assert_eq!(
            parse(&["root", "--verify-anneal"]),
            Ok(("root".into(), true))
        );
        for bad in [
            &[][..],
            &[""],
            &["--verify-anneal"],
            &["--verify-anneal", "root"],
            &["root", "--baseline"],
            &["root", "elsewhere"],
            &["root", "--verify-anneal", "--verify-anneal"],
        ] {
            assert!(parse(bad).is_err());
        }
    }

    #[test]
    fn baseline_must_cover_the_full_fixed_inventory() {
        let pins = inventory(BASELINE).unwrap();
        let duplicates = BASELINE.replace("\"at_most\"", "\"keep\"");
        let escaped = BASELINE.replace(&pins[0].package, "../other");
        let short_hash = BASELINE.replace(&pins[0].input_sha256, "abc");
        let missing = BASELINE.replace("request.json", "other.json");
        for bad in ["[]", "{", &duplicates, &escaped, &short_hash, &missing] {
            assert!(inventory(bad).is_err());
        }
    }

    #[test]
    fn compare_actual_generation_and_refuse_a_downgrade_or_drift() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("src")).unwrap();
        fs::write(
            temp.path().join("src/lib.rt"),
            "#[total] pub fn fixed() -> u8 ensures { result ≡ 23 } { 23 }",
        )
        .unwrap();
        let pkg = anneal::emit_native(temp.path(), "sample", "fixed").unwrap();
        let report = pkg.report();
        let mut pin = Pin {
            label: "fixture".into(),
            package: "private".into(),
            name: "sample".into(),
            rattle_function: "fixed".into(),
            rust_function: "fixed".into(),
            postcondition: "constant_u8".into(),
            mir_profile: 1,
            input_sha256: report.input_sha256.clone(),
            artifacts: report.artifacts.clone(),
        };
        let row = inspect(&pin, &pkg, false).unwrap();
        assert_eq!(
            serde_json::to_value(row).unwrap(),
            serde_json::json!({
                "label": "fixture", "postcondition": "constant_u8", "mir_profile": 1,
                "status": "proof_generated_unverified"
            })
        );
        assert!(inspect(&pin, &pkg, true).is_err());
        for path in [
            "request.json",
            "anneal/Proof.lean",
            "anneal/Spec.lean",
            "src/lib.rs",
            "formal/rattle/src/lib.rt",
        ] {
            let hash = pin.artifacts.insert(path.into(), "0".repeat(64)).unwrap();
            assert!(inspect(&pin, &pkg, false).is_err());
            pin.artifacts.insert(path.into(), hash);
        }
        pin.rust_function = "other".into();
        assert!(inspect(&pin, &pkg, false).is_err());
        pin.rust_function = "fixed".into();
        pin.input_sha256 = "0".repeat(64);
        assert!(inspect(&pin, &pkg, false).is_err());
    }

    #[test]
    fn absent_inputs_fail_without_disclosing_the_directory() {
        let root = tempfile::tempdir().unwrap();
        let pins = inventory(BASELINE).unwrap();
        let Err(message) = check(root.path(), &pins, None) else {
            panic!("accepted an empty input directory");
        };
        assert!(message.starts_with("max failed ("));
        assert!(!message.contains('/'));
    }
}
