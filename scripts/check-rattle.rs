//! Compile an upstream checkout's examples and test programs without
//! publishing packages or running any projected code. See docs/validation.md.
use crabsden::{
    crate_target::{self, WorkspaceOptions},
    package::{Check, Package},
    project,
};
use serde::{Deserialize, Serialize};
#[path = "check-rattle/comparison.rs"]
mod comparison;
use std::{
    collections::BTreeMap,
    error::Error,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Default, Serialize, Deserialize)]
struct Summary {
    sources: usize,
    parsed: usize,
    roots: usize,
    standalone: usize,
    additional_workspace: usize,
    additional_configured: usize,
    failed: usize,
}

#[derive(Serialize, Deserialize)]
struct Attempt {
    mode: String,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    compiler: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rust_target: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    sha256: String,
    syntax_error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attempts: Vec<Attempt>,
}

impl Entry {
    fn record(&mut self, mode: &'static str, result: crabsden::Result<Package>) -> Result<bool> {
        let attempt = match result {
            Ok(package) => {
                let report = package.report();
                if report.input_sha256 != self.sha256 {
                    return Err("target source differs from inventory".into());
                }
                let Check::RustCompiled { compiler } = &report.check else {
                    return Err("projection lacks stable compiler evidence".into());
                };
                Attempt {
                    mode: mode.into(),
                    status: "rust_compiled".into(),
                    compiler: Some(compiler.clone()),
                    rust_target: report
                        .crate_target
                        .as_ref()
                        .and_then(|t| t.rust_target.clone()),
                }
            }
            Err(error) if matches!(error.code, "io" | "compiler") => return Err(error.into()),
            Err(error) => Attempt {
                mode: mode.into(),
                status: error.code.into(),
                compiler: None,
                rust_target: None,
            },
        };
        let success = attempt.compiler.is_some();
        self.attempts.push(attempt);
        Ok(success)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Report {
    source_links: bool,
    retries: BTreeMap<PathBuf, BTreeMap<String, String>>,
    totals: BTreeMap<String, Summary>,
    files: BTreeMap<PathBuf, Entry>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    comparison: Option<comparison::Comparison>,
}

impl Report {
    fn scan(&mut self, root: &Path, group: &str) -> Result<()> {
        let mut summary = Summary::default();
        for unit in project::inspect(&root.join(group))?.files {
            if unit.path.extension().is_none_or(|s| s != "rt") {
                continue;
            }
            let relative = Path::new(group).join(unit.path);
            let input = root.join(&relative);
            let item = Entry {
                sha256: unit.input_sha256.ok_or("source could not be read")?,
                syntax_error: unit.error.map(|e| e.code.into()),
                attempts: vec![],
            };
            summary.sources += 1;
            summary.parsed += usize::from(item.syntax_error.is_none());
            self.files.insert(relative.clone(), item);
            if !matches!(
                input.file_name().and_then(|s| s.to_str()),
                Some("main.rt" | "lib.rt")
            ) {
                continue;
            }
            let entry = self.files.get_mut(&relative).unwrap();
            summary.roots += 1;
            let opts = WorkspaceOptions {
                source_links: self.source_links,
            };
            if entry.record(
                "standalone",
                crate_target::to_rust(&input, "migrated", None),
            )? {
                summary.standalone += 1;
            } else if entry.record(
                "workspace",
                crate_target::from_workspace_with_options(&input, root, None, opts),
            )? {
                summary.additional_workspace += 1;
            } else if let Some(defines) = self.retries.get(&relative)
                && entry.record(
                    "configured",
                    crate_target::from_workspace_configured(&input, root, None, opts, defines),
                )?
            {
                summary.additional_configured += 1;
            } else {
                summary.failed += 1;
            }
        }
        if summary.roots == 0 {
            return Err(format!("no Rattle roots in {group}").into());
        }
        self.totals.insert(group.to_owned(), summary);
        Ok(())
    }

    fn validate_retries(&self) -> Result<()> {
        for key in self.retries.keys() {
            if self
                .files
                .get(key)
                .is_none_or(|entry| entry.attempts.is_empty())
            {
                return Err("retry requires an inventoried lib.rt or main.rt".into());
            }
        }
        Ok(())
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let root = PathBuf::from(
        args.next()
            .ok_or("expected the upstream rattle directory")?,
    );
    let mut report = Report::default();
    let mut require_all = false;
    let mut baseline = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--baseline") => {
                let file = args
                    .next()
                    .ok_or("expected an earlier check-rattle report")?;
                if baseline.is_some() {
                    return Err("only one --baseline may be supplied".into());
                }
                baseline = Some(comparison::read(Path::new(&file))?);
            }
            Some("--workspace-links") => report.source_links = true,
            Some("--require-all") => require_all = true,
            Some("--retry") => {
                let input = PathBuf::from(args.next().ok_or("expected a relative target path")?);
                let define = args.next().ok_or("expected FLAG=VALUE")?;
                let (key, value) = define
                    .to_str()
                    .and_then(|s| s.split_once('='))
                    .filter(|(k, v)| !k.is_empty() && !v.is_empty())
                    .ok_or("expected FLAG=VALUE")?;
                if report
                    .retries
                    .entry(input)
                    .or_default()
                    .insert(key.into(), value.into())
                    .is_some()
                {
                    return Err("duplicate flag for one target".into());
                }
            }
            _ => {
                return Err(
                    "expected --baseline FILE, --workspace-links, --retry PATH FLAG=VALUE or --require-all".into(),
                );
            }
        }
    }
    if let Some(old) = &baseline {
        comparison::same_options(old, &report)?;
    }
    for group in ["examples", "tests/programs"] {
        report.scan(&root, group)?;
    }
    report.validate_retries()?;
    if let Some(old) = &baseline {
        report.comparison = Some(comparison::compare(old, &report)?);
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    if report
        .comparison
        .as_ref()
        .is_some_and(comparison::Comparison::regressed)
    {
        return Err("coverage regressed against the supplied baseline".into());
    }
    if require_all && report.totals.values().any(|s| s.failed != 0) {
        return Err("some roots failed to compile".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn counts_roots_once_and_records_failures_and_syntax_separately() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let src = temp.path().join("examples/a/src");
        fs::create_dir_all(&src)?;
        fs::write(src.join("lib.rt"), "pub fn add() -> u8 { 1 }")?;
        fs::write(src.join("main.rt"), "fn main() { let x: u8 = false; }")?;
        fs::write(src.join("module.rt"), "fn (")?;
        fs::write(src.join("ignored.rs"), "fn broken(")?;
        let mut report = Report::default();
        report.scan(temp.path(), "examples")?;
        let summary = &report.totals["examples"];
        assert_eq!((summary.sources, summary.parsed, summary.roots), (3, 2, 2));
        assert_eq!(
            (
                summary.standalone,
                summary.additional_workspace,
                summary.failed
            ),
            (1, 0, 1)
        );
        assert_eq!(
            report.files[Path::new("examples/a/src/main.rt")]
                .attempts
                .len(),
            2
        );
        report
            .retries
            .insert("examples/a/src/module.rt".into(), BTreeMap::new());
        assert!(report.validate_retries().is_err());
        Ok(())
    }

    #[test]
    fn refuses_missing_or_changed_sources_and_tool_failures() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let input = temp.path().join("lib.rt");
        fs::write(&input, "fn valid() {}")?;
        let mut entry = Entry {
            sha256: "stale".into(),
            syntax_error: None,
            attempts: vec![],
        };
        let package = crate_target::to_rust(&input, "sample", None)?;
        assert!(entry.record("standalone", Ok(package)).is_err());
        assert!(
            entry
                .record(
                    "standalone",
                    Err(crabsden::Diagnostic::new("compiler", "missing"))
                )
                .is_err()
        );
        assert!(entry.attempts.is_empty());
        assert!(Report::default().scan(temp.path(), "absent").is_err());
        Ok(())
    }
}
