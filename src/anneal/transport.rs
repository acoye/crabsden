//! Package-level inverse translation. Executable compilation is still a
//! separate step. No source receipt can upgrade the new package's check.
use super::{
    Domain, Logic,
    bundle::{optional_file, read_file},
    domain, inverse, lean, reject, safe_identifier,
};
use crate::{
    Diagnostic, Result,
    package::{Package, digest},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;
use syn::spanned::Spanned;

/// Choose the treatment of non-executable source explicitly.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Export {
    PreserveRattle,
    RestoreAnneal,
    EmitAnneal,
}

#[derive(Debug, Serialize)]
pub struct FormalEvidence {
    pub mode: Export,
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_unit: Option<super::SelectedUnit>,
    /// Complete free-function selection, in canonical Rattle path order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub selected_units: Vec<super::ProofJob>,
    pub logic: Option<Logic>,
    pub source_proof_sha256: Option<String>,
    pub original_colocated_rust_matches: Option<bool>,
    pub spec_sha256: Option<String>,
}

/// Project a Rattle package and carry its proof material beside the Rust source.
pub fn project_rattle(input: &Path, name: &str, mode: Export) -> Result<Package> {
    let source = read_file(input, "src/lib.rt")?;
    let mut pkg = crate::to_rust(&source, name)?;
    if pkg.file("src/lib.rs").is_none() {
        return Err(reject("formal export requires a library package"));
    }
    let mut formal = match mode {
        Export::PreserveRattle => FormalEvidence {
            selected_unit: None,
            selected_units: vec![],
            mode,
            status: "retained_only",
            logic: None,
            source_proof_sha256: None,
            original_colocated_rust_matches: None,
            spec_sha256: None,
        },
        Export::RestoreAnneal => restore(input, &source, &mut pkg)?,
        Export::EmitAnneal => synthesize(input, &source, &mut pkg)?,
    };
    if let Some(spec) = pkg.file("src/anneal/Spec.lean") {
        formal.spec_sha256 = Some(digest(spec));
    }
    pkg.report.formal = Some(formal);
    pkg.add("formal/rattle/src/lib.rt", source);
    for path in [
        "specs/Lib.antt",
        "proofs/Lib.antt",
        "proofs/Invariants.antt",
    ] {
        if let Some(text) = optional_file(input, path)? {
            let key = format!("formal/rattle/{path}");
            match pkg.file(&key) {
                Some(used) if used != text => return Err(drift()),
                None if mode == Export::RestoreAnneal => return Err(drift()),
                None => pkg.add(&key, text),
                _ => (),
            }
        } else if pkg.file(&format!("formal/rattle/{path}")).is_some() {
            return Err(drift());
        }
    }
    pkg.report.obligations.push("Retained Rattle material is source evidence. Stable Rust enforces no erased clause. Recheck the original specification, proof and compilation before relying on them.".into());
    Ok(pkg)
}

fn drift() -> Diagnostic {
    Diagnostic::new(
        "formal-drift",
        "the original evidence or the Rattle package differs from the regenerated contract",
    )
}

fn restore(dir: &Path, source: &str, pkg: &mut Package) -> Result<FormalEvidence> {
    let report: Value =
        serde_json::from_str(&read_file(dir, "migration.json")?).map_err(|_| drift())?;
    if report["schema"] != 1
        || report["goal"] != "contract"
        || report["anneal"]["originals_included"] != true
    {
        return Err(reject(
            "restoration requires a package created with --preserve-anneal",
        ));
    }
    let name = report["name"].as_str().ok_or_else(drift)?;
    let root = report["anneal"]["logic"]["root"]
        .as_str()
        .ok_or_else(drift)?;
    let original = read_file(dir, "formal/input.rs")?;
    // Validate the entire chain from the package root before reading any
    // authored inputs. The inner bundle loader also pins its own directory.
    let request = read_file(dir, "formal/anneal/request.json")?;
    let bundle = dir.join("formal/anneal");
    let mut regenerated =
        crate::to_rattle(&original, name, Some(root), true, Some(&bundle))?.preserve_anneal()?;
    if regenerated.file("src/lib.rt") != Some(source)
        || regenerated.file("formal/anneal/request.json") != Some(request.as_str())
        || report["artifacts"] != json!(regenerated.report().artifacts)
        || report["anneal"] != json!(regenerated.report().anneal)
        || report["functions"] != json!(regenerated.report().functions)
    {
        return Err(drift());
    }
    // Only paths produced by the trusted emitter are read or published.
    // A changed theorem or an altered invariant must stop restoration.
    for path in regenerated.report().artifacts.keys() {
        let text = regenerated.file(path).ok_or_else(drift)?;
        if read_file(dir, path)? != text {
            return Err(drift());
        }
        if let Some(relative) = path.strip_prefix("formal/anneal/") {
            pkg.add(&format!("src/anneal/{relative}"), text.to_owned());
        } else if path.ends_with(".antt") {
            pkg.add(&format!("formal/rattle/{path}"), text.to_owned());
        }
    }
    pkg.add("formal/input.rs", original);
    let evidence = regenerated.report.anneal.take().ok_or_else(drift)?;
    super::equivalence::generate(pkg, &evidence.logic)?;
    pkg.report.obligations.push("Restored the original request and authored sources. The proof has not been replayed for the projected Rust. Re-capture the compilation before claiming equivalence.".into());
    Ok(FormalEvidence {
        selected_unit: None,
        selected_units: vec![],
        mode: Export::RestoreAnneal,
        status: "original_sources_restored",
        logic: Some(evidence.logic),
        source_proof_sha256: Some(evidence.proof_sha256),
        original_colocated_rust_matches: Some(evidence.colocated_rust_matches),
        spec_sha256: Some(evidence.spec_sha256),
    })
}

// Keep byte offsets stable while parsing the Rust headers and attributes.
// Only the primary, total, top-level function may own the one postcondition.
fn binding(source: &str, pkg: &Package) -> Result<(String, Domain)> {
    let mut clause = None;
    let mut targets = 0;
    for erasure in &pkg.report().erasures {
        match erasure.kind.as_str() {
            "attribute:targets" => targets += 1,
            "attribute:total" => (),
            "ensures" if clause.is_none() => clause = Some(erasure),
            _ => {
                return Err(reject(
                    "cannot translate additional clauses, proof statements or dialect changes. Use --preserve-rattle to retain the source",
                ));
            }
        }
    }
    let Some(clause) = clause.filter(|_| targets == 1) else {
        return Err(reject(
            "expected one x86_64-linux target and one ensures clause",
        ));
    };
    let mut masked = source.as_bytes().to_vec();
    masked[clause.start..clause.end].fill(b' ');
    let preview = std::str::from_utf8(&masked).map_err(|_| drift())?;
    let file = crate::forward::parse(preview)?;
    let total =
        |a: &syn::Attribute| a.path().is_ident("total") && matches!(a.meta, syn::Meta::Path(_));
    let all = file.attrs.iter().any(total);
    let mut owner = None;
    for item in &file.items {
        if let syn::Item::Fn(f) = item {
            if !all && !f.attrs.iter().any(total) {
                return Err(reject("Anneal synthesis requires total free functions"));
            }
            if f.sig.span().byte_range().end <= clause.start
                && clause.end <= f.block.brace_token.span.open().byte_range().start
            {
                owner = Some(f);
            }
        }
    }
    let function =
        owner.ok_or_else(|| reject("expected an ensures clause on a top-level function"))?;
    let root = function.sig.ident.to_string();
    if !safe_identifier(&root) {
        return Err(reject("unsupported function identifier"));
    }
    let domain = domain(function)?;
    let arguments = match &domain {
        Domain::Scalars(names) => names.join(" "),
        Domain::Bytes(bytes) => format!("{bytes}.now"),
    };
    let expected = format!("specs.post {arguments} result");
    let body = source[clause.start..clause.end]
        .strip_prefix("ensures")
        .and_then(|s| s.trim().strip_prefix('{'))
        .and_then(|s| s.strip_suffix('}'))
        .ok_or_else(|| reject("unsupported ensures form"))?;
    if !body.split_whitespace().eq(expected.split_whitespace()) {
        return Err(reject(
            "expected specs.post with the input arguments in declaration order followed by result",
        ));
    }
    let executable = pkg.file("src/lib.rs").ok_or_else(drift)?;
    super::check_types(executable)?;
    crate::forward::lower(executable, Some(&root), true)?;
    Ok((root, domain))
}

fn synthesize(dir: &Path, source: &str, pkg: &mut Package) -> Result<FormalEvidence> {
    let (root, domain) = binding(source, pkg)?;
    let specs = read_file(dir, "specs/Lib.antt")?;
    let spec = inverse::synthesize(&specs, &domain)?;
    let relation = lean::read(&spec, &domain)?;
    let request = json!({
        "schema_version":1,
        "compilation":{"source_root":".","crate_root":"lib.rs","crate_name":pkg.report().name,
            "source_files":["lib.rs"],"edition":"2024","target":"x86_64-unknown-linux-gnu"},
        "scope":{"kind":"selected_unit","roots":[root]},
        "proof":{"source_root":".","sources":[
            {"module":"Spec","path":"Spec.lean","role":"specification"},
            {"module":"Proof","path":"Proof.lean","role":"proof"}
        ]}
    });
    pkg.add("formal/rattle/specs/Lib.antt", specs);
    pkg.add("src/anneal/Spec.lean", spec);
    pkg.add(
        "src/anneal/lib.rs",
        pkg.file("src/lib.rs").ok_or_else(drift)?.to_owned(),
    );
    pkg.add("src/anneal/request.template.json", format!("{request:#}\n"));
    pkg.report.obligations.push("Unproved Anneal specification. Review the query, caller memory, body zero and target assumptions. Write Proof.lean and complete the request template before verifying with Anneal.".into());
    Ok(FormalEvidence {
        selected_unit: None,
        selected_units: vec![],
        mode: Export::EmitAnneal,
        status: "specification_only",
        logic: Some(Logic::new(root, domain, relation)),
        source_proof_sha256: None,
        original_colocated_rust_matches: None,
        spec_sha256: None,
    })
}
