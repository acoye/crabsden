//! Bulk migration for auditing an existing project, one free function at a time.
//! Each successful unit has a generated Rattle package and a compiled Rust projection.
use crate::{
    Diagnostic, Result, checks,
    package::{self, Goal, Package, io},
    project::{self, Inventory},
    to_rust,
};
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Serialize)]
pub struct Batch {
    pub schema: u32,
    pub inventory: Inventory,
    pub converted: usize,
    pub failed: usize,
    /// True for a nonempty, fully converted free-function inventory.
    /// This does not cover methods or prove the assembled crate.
    pub all_functions_converted: bool,
    pub attempts: Vec<Attempt>,
}

#[derive(Debug, Serialize)]
pub struct Attempt {
    pub input: PathBuf,
    pub function: String,
    pub output: Option<String>,
    pub goal: Option<Goal>,
    pub error: Option<Diagnostic>,
}

fn pair(
    source: &Path,
    hash: &str,
    resolution: Option<&crate::modules::Resolution>,
    name: &str,
    function: &str,
    total: bool,
) -> Result<(Package, Package)> {
    let forward = project::convert(source, name, Some(function), total, None)?;
    if forward.report().input_sha256 != hash || forward.report().resolution.as_ref() != resolution {
        return Err(Diagnostic::new(
            "changed",
            "input file or module dependencies changed after inspection",
        ));
    }
    let text = forward.file("src/lib.rt").expect("Rattle package root");
    let projection = to_rust(text, name)?;
    let checked = if let Some(harness) = &forward.report().test_harness {
        if resolution.is_none()
            || harness.function != function
            || projection.file("src/lib.rs").map(package::digest).as_ref()
                != Some(&harness.rust_sha256)
        {
            return Err(Diagnostic::new(
                "changed",
                "test selection or linked Rust projection changed",
            ));
        }
        checks::compile_test(projection, function)?
    } else {
        checks::compile(projection)?
    };
    Ok((forward, checked))
}

/// Inspect PATH and attempt a round trip for every eligible Rust free function.
/// A completed inventory may contain failures or zero candidates. Read the report.
/// This never runs an input program or invokes a Rattle build.
pub fn migrate(input: &Path, destination: &Path, total: bool) -> Result<Batch> {
    run(input, destination, total, false)
}

/// Publish the batch only if every inventoried Rust free function converts
/// and compiles. Refuse an empty inventory, mixed input or a rejected file.
pub fn require_all(input: &Path, destination: &Path, total: bool) -> Result<Batch> {
    run(input, destination, total, true)
}

fn run(input: &Path, destination: &Path, total: bool, strict: bool) -> Result<Batch> {
    let stage = package::temporary_output(destination)?;
    let inventory = project::inspect(input)?;
    let eligible = inventory.functions > 0
        && inventory.rejected_files == 0
        && inventory.functions == inventory.eligible
        && inventory.files.iter().all(|u| u.erasures.is_none());
    if strict && !eligible {
        return Err(Diagnostic::new(
            "batch-incomplete",
            format!(
                "expected exclusively Rust input with all functions eligible, found {} of {} eligible and {} rejected files. Run inspect for details",
                inventory.eligible, inventory.functions, inventory.rejected_files
            ),
        ));
    }
    let directory = input.is_dir();
    let mut attempts = vec![];
    let mut converted = 0;
    for unit in &inventory.files {
        let path = if directory {
            input.join(&unit.path)
        } else {
            input.to_owned()
        };
        for function in unit.functions.iter().filter(|f| f.eligible) {
            let name = format!("unit_{:04}", attempts.len() + 1);
            let mut attempt = Attempt {
                input: unit.path.clone(),
                function: function.name.clone(),
                output: None,
                goal: None,
                error: None,
            };
            match pair(
                &path,
                unit.input_sha256.as_deref().expect("inspected source"),
                unit.resolutions.get(&function.name),
                &name,
                &function.name,
                total,
            ) {
                Ok((forward, reverse)) => {
                    let out = stage.path().join(&name);
                    fs::create_dir(&out).map_err(io)?;
                    forward.publish(&out.join("rattle"))?;
                    reverse.publish(&out.join("rust"))?;
                    attempt.goal = Some(forward.report().goal);
                    attempt.output = Some(name);
                    converted += 1;
                }
                Err(mut error) if strict => {
                    error.message = format!(
                        "{}::{}: {}",
                        unit.path.display(),
                        function.name,
                        error.message
                    );
                    return Err(error);
                }
                Err(error) => attempt.error = Some(error),
            }
            attempts.push(attempt);
        }
    }
    let all_functions_converted = eligible && converted == inventory.functions;
    if strict && !all_functions_converted {
        return Err(Diagnostic::new("batch-incomplete", "incomplete batch"));
    }
    let report = Batch {
        all_functions_converted,
        schema: 1,
        inventory,
        converted,
        failed: attempts.len() - converted,
        attempts,
    };
    let text = serde_json::to_string_pretty(&report)
        .map_err(|e| Diagnostic::new("json", e.to_string()))?;
    fs::write(stage.path().join("batch.json"), text + "\n").map_err(io)?;
    package::publish_directory(stage, destination)?;
    Ok(report)
}
