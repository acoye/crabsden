//! Attach one unambiguous Anneal root while retaining the entire target.
use super::{Input, Language, Package, Result, anneal, forward, io, project};
use crate::{Diagnostic, package::digest};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use syn::visit::{self, Visit};

fn selection() -> Diagnostic {
    Diagnostic::new(
        "anneal-selection",
        "expected one unambiguous top-level Anneal root in the 2024 library. Select the proved function separately if needed",
    )
}

#[derive(Default)]
struct Names(BTreeMap<String, usize>);

impl<'ast> Visit<'ast> for Names {
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        *self.0.entry(forward::name(&f.sig.ident)).or_default() += 1;
        visit::visit_item_fn(self, f);
    }
}

pub(super) fn attach(
    target: &Input,
    sources: &BTreeMap<PathBuf, String>,
    name: &str,
    explicit: Option<&Path>,
) -> Result<Option<(Package, String)>> {
    let mut dirs = BTreeSet::new();
    project::candidates(&target.base.join("proofs"), 3, &mut dirs)?;
    project::candidates(&target.base.join("anneal"), 0, &mut dirs)?;
    for folder in sources
        .keys()
        .filter_map(|path| path.parent())
        .collect::<BTreeSet<_>>()
    {
        let parent = target.base.join(folder);
        project::candidates(&parent, 0, &mut dirs)?;
        project::candidates(&parent.join("anneal"), 0, &mut dirs)?;
    }
    let chosen = explicit.map(std::path::absolute).transpose().map_err(io)?;
    if let Some(dir) = &chosen {
        if !dir.symlink_metadata().map_err(io)?.is_dir() {
            return Err(selection());
        }
        dirs.insert(dir.to_owned());
    }
    if dirs.is_empty() {
        return Ok(None);
    }
    let mut names = Names::default();
    for text in sources.values() {
        names.visit_file(&forward::parse(text)?);
    }
    let mut matched = None;
    let mut budget = 8 * 1024 * 1024usize;
    for dir in dirs {
        let text = anneal::read_file(&dir, "request.json")?;
        budget = budget.checked_sub(text.len()).ok_or_else(selection)?;
        let data: serde_json::Value = serde_json::from_str(&text).map_err(|_| selection())?;
        let roots = data
            .pointer("/scope/roots")
            .and_then(|v| v.as_array())
            .ok_or_else(selection)?;
        if roots.is_empty() {
            return Err(selection());
        }
        for entry in roots {
            let item = entry.as_str().ok_or_else(selection)?;
            let ident = item
                .rsplit("::")
                .next()
                .unwrap_or(item)
                .trim_start_matches("r#");
            let Some(&count) = names.0.get(ident) else {
                continue;
            };
            if roots.len() != 1
                || item != ident
                || count != 1
                || matched.is_some()
                || chosen.as_ref().is_some_and(|c| *c != dir)
            {
                return Err(selection());
            }
            matched = Some((dir.clone(), ident.to_owned()));
        }
    }
    let Some((dir, root)) = matched else {
        return if explicit.is_some() {
            Err(selection())
        } else {
            Ok(None)
        };
    };
    if target.binary || target.root != Path::new("src/lib.rs") || target.edition != "2024" {
        return Err(selection());
    }
    let source = &sources[&target.root];
    let file = forward::parse(source)?;
    let f = file
        .items
        .iter()
        .find_map(|item| match item {
            syn::Item::Fn(f) if f.sig.ident == root => Some(f),
            _ => None,
        })
        .ok_or_else(selection)?;
    if f.attrs
        .iter()
        .any(|a| forward::test_cfg(a).is_some() || a.path().is_ident("test"))
    {
        return Err(selection());
    }
    anneal::check_types(source)?;
    // Reuse every request, type, body, fold and evidence check from the
    // selected-function translator. Only its proof files are reused.
    let mut package = crate::to_rattle(source, name, Some(&root), true, Some(&dir))?;
    let evidence = package.report.anneal.as_ref().ok_or_else(selection)?;
    let ensures = evidence.logic.ensures();
    let mut annotated = source.clone();
    annotated.insert_str(
        f.block.brace_token.span.open().byte_range().start,
        &format!("\n    ensures {{\n{ensures}\n    }}\n"),
    );
    package.report.obligations.push("The Anneal postcondition applies to the selected root alone. The remainder of the library has separate crate-wide totality obligations.".into());
    Ok(Some((package, annotated)))
}

fn stale() -> Diagnostic {
    Diagnostic::new(
        "anneal-receipt",
        "the library, module sources, retained proof or regenerated contract differ",
    )
}

/// Restore a preserved Anneal bundle alongside the whole Rust library. Validate
/// the archive by rebuilding the forward package and its stable projection.
pub fn restore_anneal(input: &Path, name: Option<&str>) -> Result<Package> {
    let data: serde_json::Value =
        serde_json::from_str(&anneal::read_file(input, "migration.json")?).map_err(|_| stale())?;
    if data["schema"] != 1
        || data["goal"] != "contract"
        || data["anneal"]["originals_included"] != true
        || data["crate_target"]["root"] != "src/lib.rs"
    {
        return Err(stale());
    }
    let original_name = data["name"].as_str().ok_or_else(stale)?;
    let mut rust = super::preserve_rattle(input, name.unwrap_or(original_name), None)?;
    let root = anneal::read_file(input, "formal/input.rs")?;
    let request = anneal::read_file(input, "formal/anneal/request.json")?;
    let bundle = input.join("formal/anneal");
    let temp = tempfile::tempdir().map_err(io)?;
    let current = rust.report.crate_target.as_ref().ok_or_else(stale)?;
    if current.root != "src/lib.rt" {
        return Err(stale());
    }
    for path in current.files.keys() {
        let (relative, text) = if path == "src/lib.rt" {
            ("src/lib.rs", root.as_str())
        } else {
            if !super::tree::valid_path(path, Language::Rust) {
                return Err(stale());
            }
            (
                path.as_str(),
                rust.file(&format!("formal/rattle/{path}"))
                    .ok_or_else(stale)?,
            )
        };
        let dest = temp.path().join(relative);
        std::fs::create_dir_all(dest.parent().ok_or_else(stale)?).map_err(io)?;
        std::fs::write(dest, text).map_err(io)?;
    }
    let core_only = anneal::read_file(input, "BUILD.bazel")?
        .lines()
        .any(|l| l == "    deps = [],");
    let mut rebuilt = super::with_anneal(
        temp.path(),
        original_name,
        true,
        Some("2024"),
        core_only,
        Some(&bundle),
    )?
    .preserve_anneal()?;
    if data["artifacts"] != serde_json::json!(rebuilt.report.artifacts)
        || data["anneal"] != serde_json::json!(rebuilt.report.anneal)
        || rebuilt.file("formal/anneal/request.json") != Some(&request)
        || data["functions"] != serde_json::json!(rebuilt.report.functions)
    {
        return Err(stale());
    }
    for path in rust
        .report
        .artifacts
        .keys()
        .filter_map(|p| p.strip_prefix("formal/rattle/"))
    {
        if !rebuilt.report.artifacts.contains_key(path) {
            return Err(stale());
        }
    }
    let mut restored = BTreeMap::new();
    for path in rebuilt.report.artifacts.keys() {
        let body = rebuilt.file(path).ok_or_else(stale)?;
        if anneal::read_file(input, path)? != body {
            return Err(stale());
        }
        if let Some(relative) = path.strip_prefix("formal/anneal/") {
            restored.insert(format!("src/anneal/{relative}"), body.to_owned());
        } else if path != "BUILD.bazel"
            && path != "formal/input.rs"
            && rust.file(&format!("formal/rattle/{path}")) != Some(body)
        {
            return Err(stale());
        }
    }
    anneal::validate_set(
        rust.report
            .artifacts
            .keys()
            .chain(restored.keys())
            .map(String::as_str),
    )?;
    for (path, text) in restored {
        rust.add(&path, text)
    }
    rust.add("formal/input.rs", root);
    let evidence = rebuilt.report.anneal.take().ok_or_else(stale)?;
    anneal::generate_equivalence(&mut rust, &evidence.logic)?;
    rust.report.formal = Some(anneal::FormalEvidence {
        selected_unit: None,
        selected_units: vec![],
        mode: anneal::Export::RestoreAnneal,
        status: "original_sources_restored",
        logic: Some(evidence.logic),
        source_proof_sha256: Some(evidence.proof_sha256),
        original_colocated_rust_matches: Some(evidence.colocated_rust_matches),
        spec_sha256: rust.file("src/anneal/Spec.lean").map(digest),
    });
    rust.report.obligations.push("Run Anneal again for this compilation. Restoring source files and an equality proof candidate cannot establish a MIR proof.".into());
    Ok(rust)
}
