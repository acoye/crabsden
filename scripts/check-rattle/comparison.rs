//! Compare like-for-like inventory entries. Totals alone could hide a loss
//! behind a gain or a newly required configuration.
use super::{Entry, Report, Result, project};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Default, Debug, Serialize)]
pub(super) struct Comparison {
    gained: Vec<PathBuf>,
    lost: Vec<PathBuf>,
    harder: Vec<PathBuf>,
    easier: Vec<PathBuf>,
    syntax_gained: Vec<PathBuf>,
    syntax_lost: Vec<PathBuf>,
}

impl Comparison {
    pub(super) fn regressed(&self) -> bool {
        !(self.lost.is_empty() && self.harder.is_empty() && self.syntax_lost.is_empty())
    }
}

pub(super) fn read(file: &Path) -> Result<Report> {
    let source = project::read_source(file)?;
    let report: Report = serde_json::from_str(&source)?;
    report.validate_retries()?;
    Ok(report)
}

pub(super) fn same_options(old: &Report, current: &Report) -> Result<()> {
    if old.source_links != current.source_links || old.retries != current.retries {
        return Err("baseline has different source-link or retry settings".into());
    }
    Ok(())
}

// The old file is data, never a set of paths to open, flags to apply or
// totals to trust. Recompute the first successful mode from its attempts.
fn outcome<'a>(
    path: &Path,
    entry: &'a Entry,
    configured: bool,
) -> Result<Option<(usize, &'a str)>> {
    if entry.sha256.len() != 64 || !entry.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("expected a SHA-256 source digest".into());
    }
    if !matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some("lib.rt" | "main.rt")
    ) {
        return if entry.attempts.is_empty() {
            Ok(None)
        } else {
            Err("non-root has compiler attempts".into())
        };
    }
    let modes = ["standalone", "workspace", "configured"];
    let limit = if configured { 3 } else { 2 };
    let n = entry.attempts.len();
    if n == 0 || n > limit {
        return Err("unexpected compiler attempt count".into());
    }
    for (index, attempt) in entry.attempts.iter().enumerate() {
        let success = attempt.status == "rust_compiled";
        if attempt.mode != modes[index]
            || attempt.status.is_empty()
            || success != attempt.compiler.is_some()
            || attempt
                .rust_target
                .as_deref()
                .is_some_and(|t| !success || t.trim().is_empty())
            || success && index + 1 != n
        {
            return Err("inconsistent compiler evidence".into());
        }
        if let Some(version) = &attempt.compiler {
            if version.trim().is_empty() {
                return Err("missing compiler identity".into());
            }
            return Ok(Some((index, version)));
        }
    }
    if n != limit {
        return Err("baseline is missing a required retry".into());
    }
    Ok(None)
}

pub(super) fn compare(old: &Report, current: &Report) -> Result<Comparison> {
    same_options(old, current)?;
    if old.files.len() != current.files.len() || current.files.is_empty() {
        return Err("baseline source set differs".into());
    }
    let mut changes = Comparison::default();
    let mut compiler = None;
    for (path, new) in &current.files {
        let prior = old.files.get(path).ok_or("baseline source set differs")?;
        if prior.sha256 != new.sha256 {
            return Err(format!("baseline digest differs for {}", path.display()).into());
        }
        match (&prior.syntax_error, &new.syntax_error) {
            (Some(_), None) => changes.syntax_gained.push(path.clone()),
            (None, Some(_)) => changes.syntax_lost.push(path.clone()),
            _ => {}
        }
        let configured = current.retries.contains_key(path);
        let before = outcome(path, prior, configured)?;
        let after = outcome(path, new, configured)?;
        if before.is_some()
            && after.is_some()
            && prior.attempts.last().and_then(|a| a.rust_target.as_deref())
                != new.attempts.last().and_then(|a| a.rust_target.as_deref())
        {
            return Err(format!("Rust targets differ for {}", path.display()).into());
        }
        for (_, version) in [before, after].into_iter().flatten() {
            if compiler
                .replace(version)
                .is_some_and(|last| version != last)
            {
                return Err("compiler identities differ across the two inventories".into());
            }
        }
        match (before, after) {
            (Some(_), None) => changes.lost.push(path.clone()),
            (None, Some(_)) => changes.gained.push(path.clone()),
            (Some((a, _)), Some((b, _))) if a < b => changes.harder.push(path.clone()),
            (Some((a, _)), Some((b, _))) if a > b => changes.easier.push(path.clone()),
            _ => {}
        }
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Attempt;

    fn sample(success: Option<usize>) -> Report {
        let mut report = Report::default();
        let mut attempts = vec![];
        for (i, mode) in ["standalone", "workspace"].into_iter().enumerate() {
            let passed = success == Some(i);
            attempts.push(Attempt {
                mode: mode.into(),
                status: if passed { "rust_compiled" } else { "rustc" }.into(),
                compiler: passed.then(|| "rustc test".into()),
                rust_target: None,
            });
            if passed {
                break;
            }
        }
        report.files.insert(
            "demo/src/lib.rt".into(),
            Entry {
                sha256: "f".repeat(64),
                syntax_error: None,
                attempts,
            },
        );
        report
    }

    #[test]
    fn a_changed_target_cannot_hide_behind_the_same_compiler() {
        let previous = sample(Some(0));
        let mut current = sample(Some(0));
        current.files.values_mut().next().unwrap().attempts[0].rust_target =
            Some("x86_64-unknown-linux-musl".into());
        assert!(compare(&previous, &current).is_err());
        assert!(compare(&current, &current).is_ok());
        let mut failed = sample(None);
        failed.files.values_mut().next().unwrap().attempts[0].rust_target =
            Some("x86_64-unknown-linux-musl".into());
        assert!(compare(&previous, &failed).is_err());
    }

    #[test]
    fn gains_cannot_hide_a_lost_root_or_a_new_dependency_on_workspace_mode() {
        let mut old = sample(None);
        let mut new = sample(Some(0));
        let other = PathBuf::from("src/main.rt");
        old.files
            .insert(other.clone(), sample(Some(1)).files.pop_first().unwrap().1);
        new.files
            .insert(other.clone(), sample(None).files.pop_first().unwrap().1);
        let changes = compare(&old, &new).unwrap();
        assert_eq!(changes.gained.len(), 1);
        assert_eq!(changes.lost, [other]);
        assert!(changes.regressed());
        let direct = sample(Some(0));
        let linked = sample(Some(1));
        assert!(compare(&direct, &linked).unwrap().regressed());
        assert!(!compare(&linked, &direct).unwrap().regressed());
    }

    #[test]
    fn rejects_drift_corrupt_evidence_and_syntax_losses() {
        let reference = sample(Some(0));
        let mut candidate = sample(Some(0));
        fn file(r: &mut Report) -> &mut Entry {
            r.files.values_mut().next().unwrap()
        }
        file(&mut candidate).syntax_error = Some("syntax".into());
        assert!(compare(&reference, &candidate).unwrap().regressed());
        for mutation in 0..7 {
            let mut r = sample(Some(0));
            match mutation {
                0 => r.source_links = true,
                1 => {
                    r.retries
                        .insert("demo/src/lib.rt".into(), Default::default());
                }
                2 => file(&mut r).sha256 = "9".repeat(64),
                3 => file(&mut r).attempts[0].compiler = Some("other".into()),
                4 => file(&mut r).attempts.clear(),
                5 => file(&mut r).attempts[0].compiler = None,
                _ => r.files.clear(),
            }
            assert!(compare(&r, &reference).is_err());
        }
    }
}
