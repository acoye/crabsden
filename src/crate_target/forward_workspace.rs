//! Lower one closed Cargo dependency graph, then rediscover the staged BUILD
//! files independently. Never infer successful linkage from an isolated file.
use super::{Input, bazel, cargo_graph, drift, from_workspace, lower_target};
use crate::{
    Result, anneal, forward,
    package::{Check, Package, io},
};
use std::path::Path;

fn lower(
    name: &str,
    node: &cargo_graph::Node,
    library: bool,
    total: bool,
    core_only: bool,
) -> Result<Package> {
    let input = Input {
        // lower_target consumes a snapshot, without filesystem lookups.
        base: Default::default(),
        root: if node.binary {
            "src/main.rs"
        } else {
            "src/lib.rs"
        }
        .into(),
        binary: node.binary,
        edition: node.edition.clone(),
    };
    let direct = node
        .deps
        .iter()
        .map(|child| bazel::portable_label(child, library.then_some(name)));
    let mut pkg = lower_target(&input, &node.sources, name, total, core_only, None, direct)
        .map_err(|mut err| {
            err.message = format!("{name}: {}", err.message);
            err
        })?;
    let target = pkg.report.crate_target.as_mut().ok_or_else(drift)?;
    target.direct_dependencies = node.deps.iter().cloned().collect();
    target.manifest_sha256 = Some(node.manifest_sha256.clone());
    target.workspace_manifest_sha256 = node.workspace_manifest_sha256.clone();
    Ok(pkg)
}

fn check_round_trip(pkg: &mut Package, graph: &cargo_graph::Graph) -> Result<()> {
    let stage = tempfile::tempdir().map_err(io)?;
    let dir = stage.path().join("candidate");
    pkg.stage(&dir)?;
    let rust = from_workspace(&dir, stage.path(), None)?;
    let Check::RustCompiled { compiler } = &rust.report.check else {
        return Err(drift());
    };
    let target = rust.report.crate_target.as_ref().ok_or_else(drift)?;
    if rust.report.name != graph.root || target.dependencies.len() + 1 != graph.nodes.len() {
        return Err(drift());
    }
    for (name, node) in &graph.nodes {
        let (actual, prefix) = if name == &graph.root {
            (target, String::new())
        } else {
            (
                target.dependencies.get(name).ok_or_else(drift)?.as_ref(),
                format!("deps/{name}/"),
            )
        };
        if actual.binary != node.binary
            || actual.edition != node.edition
            || actual.files.len() != node.sources.len()
            || !actual.direct_dependencies.iter().eq(node.deps.iter())
        {
            return Err(drift());
        }
        for (path, text) in &node.sources {
            let path = format!("{prefix}{}", path.display());
            let projected = rust.file(&path).ok_or_else(drift)?;
            if forward::parse(projected)? != forward::parse(text)? {
                return Err(drift());
            }
        }
    }
    let report = pkg.report.crate_target.as_mut().ok_or_else(drift)?;
    report.round_trip_compiler = Some(compiler.clone());
    for library in report.dependencies.values_mut() {
        library.round_trip_compiler = Some(compiler.clone());
    }
    Ok(())
}

/// Translate a Cargo target and its local path dependencies inside an explicit
/// workspace. The generated Rattle tree can be staged under any package name
/// in a Rattle checkout. Only [crate::checks::verify] checks its proofs.
pub fn to_rattle_workspace(
    input: &Path,
    workspace: &Path,
    name: Option<&str>,
    total: bool,
    core_only: bool,
) -> Result<Package> {
    let graph = cargo_graph::discover(input, workspace, name)?;
    let mut pkg = lower(
        &graph.root,
        &graph.nodes[&graph.root],
        false,
        total,
        core_only,
    )?;
    let mut target = pkg.report.crate_target.take().ok_or_else(drift)?;
    for (name, node) in &graph.nodes {
        if name == &graph.root {
            continue;
        }
        let mut library = lower(name, node, true, total, core_only)?;
        let mut report = library.report.crate_target.take().ok_or_else(drift)?;
        for path in library.report.artifacts.keys() {
            pkg.add(
                &format!("deps/{name}/{path}"),
                library.file(path).ok_or_else(drift)?.to_owned(),
            );
        }
        for file in report.files.values_mut() {
            file.output = format!("deps/{name}/{}", file.output);
        }
        pkg.report.obligations.extend(
            library
                .report
                .obligations
                .into_iter()
                .map(|message| format!("{name}: {message}")),
        );
        target.dependencies.insert(name.clone(), Box::new(report));
    }
    anneal::validate_set(pkg.report.artifacts.keys().map(String::as_str))?;
    pkg.report.crate_target = Some(target);
    pkg.report.obligations.push("Review the selected Cargo packages, editions and direct path dependencies. Build settings, package metadata and unrelated workspace members are outside the translation.".into());
    check_round_trip(&mut pkg, &graph)?;
    Ok(pkg)
}
