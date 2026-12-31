//! Restoration is an equality check and a fresh generation, never a proof
//! replay. No Bazel code, verdict or generated build artifact is imported.
use super::{Input, Language, archive, build, preserve_rattle};
use crate::{
    Diagnostic, Result, anneal,
    package::{Check, Goal, Package, digest, io},
    tree,
};
use serde::Deserialize;
use std::{collections::BTreeMap, fs, path::Path};

#[derive(Deserialize)]
struct Receipt {
    schema: u32,
    name: String,
    goal: String,
    formal: Formal,
    crate_target: Target,
    artifacts: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Formal {
    mode: String,
    status: String,
}

#[derive(Deserialize)]
struct Target {
    root: String,
    edition: String,
    files: BTreeMap<String, Source>,
}

#[derive(Deserialize)]
struct Source {
    input_sha256: String,
    output: String,
    #[serde(default)]
    linux_tcp_required: bool,
    #[serde(default)]
    test_status_adaptations: Option<usize>,
    // Older and unmodified sources omit the empty list. Always obtain
    // adapter selection and edit coordinates from regeneration.
    #[serde(default)]
    memory_edits: Vec<RecordedEdit>,
}

#[derive(Deserialize)]
struct RecordedEdit {
    range: std::ops::Range<usize>,
    operation: String,
}

fn stale() -> Diagnostic {
    Diagnostic::new(
        "rattle-receipt",
        "missing or changed Rattle archive, target or Rust projection",
    )
}

fn write(stage: &Path, path: &str, text: &str) -> Result<()> {
    let path = stage.join(path);
    fs::create_dir_all(path.parent().ok_or_else(stale)?).map_err(io)?;
    fs::write(path, text).map_err(io)
}

/// Rebuild a target after [super::preserve_rattle]. Match every local artifact
/// to an independently regenerated stable-Rust projection. Neither the original
/// build settings nor the proof status can be inferred from this receipt.
pub fn restore_rattle(input: &Path, name: Option<&str>, core_only: bool) -> Result<Package> {
    let receipt: Receipt =
        serde_json::from_str(&anneal::read_file(input, "migration.json")?).map_err(|_| stale())?;
    let target = &receipt.crate_target;
    if receipt.schema != 1
        || receipt.goal != "rust"
        || receipt.formal.mode != "preserve_rattle"
        || receipt.formal.status != "retained_only"
        || name.is_some_and(|s| s != receipt.name)
        || target.files.len() > 4097
        || !target.files.contains_key(&target.root)
        || !matches!(
            target.root.as_str(),
            "src/lib.rt"
                | "src/lib.rs"
                | "src/main.rt"
                | "src/main.rs"
                | "lib.rt"
                | "lib.rs"
                | "main.rt"
                | "main.rs"
        )
    {
        return Err(stale());
    }
    // An editable receipt may name neither ambient files nor a new build.
    // Validate the whole namespace before creating anything in the stage.
    anneal::validate_set(target.files.keys().map(String::as_str)).map_err(|_| stale())?;
    let folder = Path::new(&target.root).parent().ok_or_else(stale)?;
    let stage = tempfile::tempdir().map_err(io)?;
    let mut budget = 32 * 1024 * 1024usize;
    let mut originals = BTreeMap::new();
    for (path, record) in &target.files {
        if !tree::valid_path(path, Language::Rattle) || !Path::new(path).starts_with(folder) {
            return Err(stale());
        }
        let archived = format!("formal/rattle/{path}");
        let text = anneal::read_file(input, &archived)?;
        budget = budget.checked_sub(text.len()).ok_or_else(stale)?;
        if digest(&text) != record.input_sha256 {
            return Err(stale());
        }
        write(stage.path(), path, &text)?;
        let dest =
            Path::new("src").join(Path::new(path).strip_prefix(folder).map_err(|_| stale())?);
        originals.insert(dest.display().to_string(), text);
    }
    let proof = archive::retained(input)?;
    for (path, text) in &proof {
        write(stage.path(), path, text)?;
    }
    let entry = stage.path().join(&target.root);
    let restored = Input::find(&entry, Language::Rattle, Some(&target.edition))?;
    let name = &receipt.name;
    let mut regenerated = preserve_rattle(&entry, name, Some(&target.edition))?;
    let mut report = regenerated.report.crate_target.take().ok_or_else(stale)?;
    if regenerated.report.artifacts != receipt.artifacts || report.files.len() != target.files.len()
    {
        return Err(stale());
    }
    let actual = Input::find(input, Language::Rust, Some(&target.edition))?;
    if actual.binary != restored.binary {
        return Err(stale());
    }
    let current = tree::read(&actual.base, &actual.root, Language::Rust)?;
    if current.len() != target.files.len() {
        return Err(stale());
    }
    for (path, source) in &mut report.files {
        let expected = target.files.get(path).ok_or_else(stale)?;
        if source.output != expected.output
            || source.input_sha256 != expected.input_sha256
            || source.linux_tcp_required != expected.linux_tcp_required
            || source.test_status_adaptations != expected.test_status_adaptations
            || source
                .memory_edits
                .iter()
                .map(|e| (&e.range, e.operation))
                .ne(expected
                    .memory_edits
                    .iter()
                    .map(|e| (&e.range, e.operation.as_str())))
            || current.get(Path::new(&source.output)).map(String::as_str)
                != regenerated.file(&source.output)
        {
            return Err(stale());
        }
        source.output = Path::new("src")
            .join(Path::new(path).strip_prefix(folder).map_err(|_| stale())?)
            .display()
            .to_string();
    }
    for path in ["Cargo.toml", "Cargo.lock"].into_iter().chain(
        regenerated
            .report
            .artifacts
            .keys()
            .filter(|path| path.starts_with("deps/"))
            .map(String::as_str),
    ) {
        if regenerated.file(path) != Some(anneal::read_file(input, path)?.as_str()) {
            return Err(stale());
        }
    }
    let Check::RustCompiled { compiler } = regenerated.report.check else {
        return Err(stale());
    };
    report.round_trip_compiler = Some(compiler);
    let root = &report.files[&report.root].output;
    let mut result = Package::new(name, Goal::Restored, &originals[root])?;
    result.add("BUILD.bazel", build(name, root, &restored, core_only));
    for (path, text) in originals.into_iter().chain(proof) {
        result.add(&path, text);
    }
    report.finish(&mut result)?;
    result.report.obligations.push("Recovered local module and proof sources from an unchanged Rust projection. The editable receipt does not authenticate authorship. Check the regenerated Bazel settings and dependencies and run the original proofs again.".into());
    Ok(result)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
#[test]
fn restore_rechecks_linux_tcp_marker_against_the_archived_source() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("main.rt");
    let output = temp.path().join("saved");
    fs::write(&input, "fn main() {}").unwrap();
    preserve_rattle(&input, "sample", None)
        .unwrap()
        .publish(&output)
        .unwrap();
    let path = output.join("migration.json");
    let mut receipt: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    receipt["crate_target"]["files"]["main.rt"]["linux_tcp_required"] = true.into();
    fs::write(path, serde_json::to_vec(&receipt).unwrap()).unwrap();
    assert_eq!(
        restore_rattle(&output, None, false).unwrap_err().code,
        "rattle-receipt"
    );
}
