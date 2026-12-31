//! Promote a reviewed to-rattle or batch candidate to a verified library.
//! Rebuild from source. Never execute files from the review directory.
use crabsden::{
    Diagnostic, Result,
    checks::{self, Toolchain},
    package::Package,
    project, to_rust,
};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct Identity {
    name: String,
    goal: String,
    anneal: Option<ReviewEvidence>,
}

#[derive(Deserialize)]
struct ReviewEvidence {
    originals_included: bool,
}

fn rebuild(input: &Path, function: &str, review: &Path, proof: Option<&Path>) -> Result<Package> {
    let report = project::read_source(&review.join("migration.json"))?;
    let identity: Identity = serde_json::from_str(&report)
        .map_err(|_| Diagnostic::new("review", "invalid review report"))?;
    let candidate = project::convert(
        input,
        &identity.name,
        Some(function),
        identity.goal != "safety",
        proof,
    )?;
    let candidate = if identity.anneal.is_some_and(|e| e.originals_included) {
        candidate.preserve_anneal()?
    } else {
        candidate
    };
    let expected = serde_json::to_string_pretty(candidate.report())
        .map_err(|error| Diagnostic::new("report", error.to_string()))?;
    if report != expected + "\n" {
        return Err(Diagnostic::new(
            "drift",
            "regenerated package differs from the review report",
        ));
    }
    for path in candidate.report().artifacts.keys() {
        let reviewed = project::read_source(&review.join(path))?;
        if candidate.file(path) != Some(reviewed.as_str()) {
            return Err(Diagnostic::new(
                "drift",
                format!("reviewed file differs from regeneration: {path}"),
            ));
        }
    }
    let source = candidate.file("src/lib.rt").expect("generated source");
    checks::compile(to_rust(source, &identity.name)?)?;
    Ok(candidate)
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let mut proof = None;
    let mut cache = None;
    let mut records = false;
    let mut positional = vec![];
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--anneal") if proof.is_none() => {
                proof = Some(PathBuf::from(
                    args.next().ok_or("missing Anneal directory")?,
                ))
            }
            Some("--repository-cache") if cache.is_none() => {
                cache = Some(PathBuf::from(args.next().ok_or("missing cache directory")?))
            }
            Some("--use-records") if !records => records = true,
            Some(flag) if flag.starts_with('-') => return Err("unknown or repeated option".into()),
            _ => positional.push(arg),
        }
    }
    let [source, function, review, upstream, out] = positional.as_slice() else {
        return Err("usage: migrate SOURCE FUNCTION REVIEW_DIR RATTLE_ROOT NEW_DIR [--anneal DIR] [--repository-cache DIR] [--use-records]".into());
    };
    if std::fs::symlink_metadata(out).is_ok() {
        return Err("choose a new output directory".into());
    }
    let candidate = rebuild(
        Path::new(source),
        function.to_str().ok_or("invalid function")?,
        Path::new(review),
        proof.as_deref(),
    )?;
    let verified = checks::verify(
        candidate,
        &Toolchain {
            root: upstream.into(),
            repository_cache: cache,
            use_records: records,
        },
    )?;
    verified.publish(Path::new(out))?;
    println!("{}", serde_json::to_string_pretty(verified.report())?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn refuses_drift_in_transitive_sources_even_if_emitted_rust_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib.rs");
        let helper = dir.path().join("helper.rs");
        let preview = dir.path().join("preview");
        fs::write(&root, "mod helper; fn read() -> u16 { helper::value() }").unwrap();
        let source = "pub fn value() -> u16 { 3 }";
        fs::write(&helper, source).unwrap();
        project::convert(&root, "sample", Some("read"), false, None)
            .unwrap()
            .publish(&preview)
            .unwrap();
        let check = || rebuild(&root, "read", &preview, None);
        assert!(check().is_ok());
        fs::write(&helper, format!("// changed\n{source}")).unwrap();
        assert_eq!(check().unwrap_err().code, "drift");
    }

    #[test]
    fn refuses_edits_to_inputs_or_reviewed_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("input.rs");
        let preview = dir.path().join("preview");
        let original = "fn stable()->u16{23}";
        fs::write(&source, original).unwrap();
        project::convert(&source, "sample", Some("stable"), false, None)
            .unwrap()
            .publish(&preview)
            .unwrap();
        let check = || rebuild(&source, "stable", &preview, None);
        assert!(check().is_ok());
        fs::write(&source, original.replace("23", "24")).unwrap();
        assert_eq!(check().unwrap_err().code, "drift");
        fs::write(&source, original).unwrap();
        fs::write(preview.join("BUILD.bazel"), "unreviewed changes").unwrap();
        assert_eq!(check().unwrap_err().code, "drift");
    }
}
