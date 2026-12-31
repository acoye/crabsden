//! Resolve a closed set of ordinary Rattle targets under an explicit trust
//! boundary. All reads start at the supplied root. A BUILD label is data,
//! never a path passed directly to Cargo, Bazel or a process.
use super::{bazel, input, with_graph};
use crate::{
    Diagnostic, Result, anneal,
    package::{Package, digest, io, valid_name},
    tree,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

mod bump;
mod config;
mod foreign;
pub use config::Selection;
pub use foreign::{Binding as ForeignBinding, ForeignReport, Operation as ForeignOperation};

const MAX_TARGETS: usize = 33; // one target and up to 32 libraries
const MAX_BYTES: usize = 96 * 1024 * 1024;

#[derive(Debug, Serialize)]
pub struct WorkspaceSource {
    pub label: String,
    pub build_sha256: String,
    /// Matched foreign definitions and original source ranges, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreign: Option<ForeignReport>,
    pub system_crates: BTreeSet<String>,
    /// Generated test inputs and expected outputs excluded from the runtime.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub omitted_fixtures: BTreeSet<String>,
    /// Logical module paths mapped to their regular source files, relative to the workspace.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub source_links: BTreeMap<String, String>,
    /// Recorded defaults, alias destinations and selection file digests.
    #[serde(skip_serializing_if = "Selection::empty")]
    pub selection: Selection,
}

/// Options for loading a Rattle workspace. No links are accepted by default.
#[derive(Clone, Copy, Debug, Default)]
pub struct WorkspaceOptions {
    /// Allow one in-workspace relative link at named modules and dependency libraries.
    pub source_links: bool,
}

fn invalid(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("crate-workspace", message)
}

fn path(package: &str, file: &str) -> Result<String> {
    let relative = if package.is_empty() {
        file.to_owned()
    } else {
        format!("{package}/{file}")
    };
    anneal::validate_set(std::iter::once(relative.as_str()))
        .map_err(|_| invalid("expected a portable workspace-relative path"))?;
    Ok(relative)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Label {
    package: String,
    target: String,
}

impl Label {
    fn parse(value: &str) -> Result<Self> {
        let local = value
            .strip_prefix("//")
            .ok_or_else(|| invalid("expected a local absolute Bazel dependency label"))?;
        let (package, target) = local
            .split_once(':')
            .unwrap_or_else(|| (local, local.rsplit('/').next().unwrap_or_default()));
        if package.is_empty() || target.is_empty() {
            return Err(invalid("empty package or dependency name"));
        }
        path(package, "BUILD.bazel")?;
        Ok(Self {
            package: package.into(),
            target: target.into(),
        })
    }

    fn resolve(&self, dependency: bazel::Dependency) -> Result<Self> {
        let (child, parent) = match dependency {
            bazel::Dependency::Literal(label) if label.starts_with(':') => {
                let target = &label[1..];
                valid_name(target)?;
                return Ok(Self {
                    package: self.package.clone(),
                    target: target.into(),
                });
            }
            bazel::Dependency::Literal(label) => return Self::parse(&label),
            bazel::Dependency::Portable { child, parent } => (child, parent),
        };
        // At the temporary workspace root package_name() is empty. The first
        // component in a direct dependency is then "deps", with no leading slash.
        let base = if let Some(parent) = parent {
            let suffix = format!("deps/{parent}");
            if self.package == suffix {
                ""
            } else {
                self.package
                    .strip_suffix(&format!("/{suffix}"))
                    .ok_or_else(|| invalid("portable dependency outside its generated package"))?
            }
        } else {
            &self.package
        };
        Ok(Self {
            package: path(base, &format!("deps/{child}"))?,
            target: child,
        })
    }

    fn system(&self) -> bool {
        matches!(self.target.as_str(), "core" | "std" | "alloc")
            && self.package == format!("library/{}", self.target)
    }

    fn display(&self) -> String {
        format!("//{}:{}", self.package, self.target)
    }
}

struct RootFile {
    file: String,
    dependency: bool,
}

fn root_file(
    workspace: &Path,
    package: &str,
    requested: Option<&str>,
    dependency_options: Option<WorkspaceOptions>,
) -> Result<RootFile> {
    let dependency = dependency_options.is_some();
    let mut found = None;
    for file in ["src/lib.rt", "src/lib.rs", "src/main.rt", "src/main.rs"] {
        if requested.is_some_and(|req| req != file) || (dependency && file.starts_with("src/main."))
        {
            continue;
        }
        let name = path(package, file)?;
        let candidate = if dependency_options.is_some_and(|options| options.source_links) {
            tree::probe_dependency(workspace, &name)?
        } else {
            anneal::open(workspace, &name).map_err(io)?
        };
        if let Some(handle) = candidate {
            if !handle.metadata().map_err(io)?.is_file() || found.is_some() {
                return Err(invalid("ambiguous or non-regular workspace target root"));
            }
            found = Some(RootFile {
                file: file.to_owned(),
                dependency,
            });
        }
    }
    found.ok_or_else(|| invalid("workspace package has no matching conventional source root"))
}

struct Snapshot {
    tracked: Option<bump::tracked::Plan>,
    registry: config::Registry,
    options: WorkspaceOptions,
    dir: tempfile::TempDir,
    edges: BTreeMap<String, BTreeSet<String>>,
    sources: BTreeMap<String, WorkspaceSource>,
    labels: BTreeMap<String, Label>,
    remaining: usize,
}

impl Snapshot {
    fn write(&mut self, output: &Path, text: &str) -> Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(text.len())
            .ok_or_else(|| invalid("workspace snapshot exceeds 96 MiB"))?;
        fs::create_dir_all(output.parent().expect("private staging directory")).map_err(io)?;
        fs::write(output, text).map_err(io)
    }

    fn record(&mut self, name: &str, label: &Label, binary_parent: Option<&Label>) -> Result<bool> {
        valid_name(name)?;
        if let Some(previous) = self.labels.get(name) {
            if previous != label {
                return Err(invalid(format!(
                    "different packages export the same crate {name}"
                )));
            }
            return Ok(false);
        }
        if self.labels.len() >= MAX_TARGETS {
            return Err(invalid("workspace exceeds 32 dependencies"));
        }
        // A selected binary may use its own package's library. Both have
        // distinct conventional roots. A second library, a spelling variant
        // or a library pretending to be the binary remains ambiguous.
        if self.labels.values().any(|other| {
            other.package.eq_ignore_ascii_case(&label.package)
                && !(Some(other) == binary_parent
                    && other.package == label.package
                    && other.target != label.target)
        }) {
            return Err(invalid(
                "multiple or conflicting targets in a workspace package",
            ));
        }
        self.labels.insert(name.to_owned(), label.clone());
        Ok(true)
    }

    fn collect(
        &mut self,
        workspace: &Path,
        label: &Label,
        rule: bazel::Rule,
        build: &str,
        root: &RootFile,
        name: &str,
    ) -> Result<Vec<Label>> {
        let file = root.file.as_str();
        if rule.root.as_deref().is_some_and(|r| r != file) || rule.name != label.target {
            return Err(invalid("BUILD target does not match the selected source"));
        }
        let mut system_crates = BTreeSet::new();
        let mut selection = Selection::default();
        if let Some(constraint) = &rule.compatibility {
            self.registry
                .compatible(workspace, constraint, &mut selection)?;
        }
        if let Some(binding) = rule.processor {
            self.registry
                .processor(workspace, &binding, &mut selection)?;
        }
        let mut children = BTreeSet::new();
        let mut pending = Vec::new();
        for dep in rule.deps {
            let child = label.resolve(dep)?;
            if child.system()
                || (!root.dependency
                    && file == "src/main.rt"
                    && self
                        .registry
                        .bump_library(workspace, &child, &mut selection)?)
                || self
                    .registry
                    .tls_library(workspace, &child, &mut selection)?
            {
                if !system_crates.insert(child.target) {
                    return Err(invalid("duplicate standard library dependency"));
                }
                continue;
            }
            if !children.insert(child.target.clone()) {
                return Err(invalid("duplicate direct dependency name"));
            }
            valid_name(&child.target)?;
            let child = self.registry.resolve(workspace, child, &mut selection)?;
            let binary_parent = file.starts_with("src/main.").then_some(label);
            if self.record(&child.target, &child, binary_parent)? {
                pending.push(child);
            }
        }
        self.edges.insert(name.into(), children);
        let relative = path(&label.package, file)?;
        let mut source_links = BTreeMap::new();
        let mut foreign = None;
        let tree = tree::read_workspace(
            workspace,
            Path::new(&relative),
            root.dependency,
            self.options.source_links.then_some(&mut source_links),
            |text| {
                if system_crates.contains("bump") && text.contains("unsafe") {
                    if root.dependency
                        || !rule.c_sources.is_empty()
                        || file != "src/main.rt"
                        || rule.edition.as_deref().is_some_and(|e| e != "2024")
                        || !self.edges[name].is_empty()
                        || self.tracked.is_some()
                    {
                        return Err(invalid(
                            "a tracked allocator requires an isolated native binary",
                        ));
                    }
                    self.tracked = bump::tracked::prepare(text, &system_crates)?;
                }
                if file.ends_with(".rt") && rule.edition.as_deref().is_none_or(|e| e == "2024") {
                    foreign = foreign::prepare(
                        text,
                        workspace,
                        &label.package,
                        &rule.c_sources,
                        &mut self.remaining,
                        !root.dependency
                            && file == "src/lib.rt"
                            && system_crates.is_empty()
                            && self.edges[name].is_empty(),
                    )?;
                } else if !rule.c_sources.is_empty() {
                    return Err(Diagnostic::new(
                        "crate-foreign",
                        "foreign definitions require a native 2024 root",
                    ));
                }
                Ok(())
            },
        )?;
        self.sources.insert(
            name.into(),
            WorkspaceSource {
                label: label.display(),
                build_sha256: digest(build),
                foreign,
                system_crates,
                omitted_fixtures: rule.omitted_fixtures,
                source_links,
                selection,
            },
        );

        // Load modules relative to the workspace root with no-follow opens.
        // Reopening a nested package as a new root could follow a replaced parent.
        let dest = self.dir.path().join(name);
        for (src, bytes) in tree {
            let suffix = src
                .strip_prefix(&label.package)
                .map_err(|_| invalid("a module escaped its workspace package"))?;
            self.write(&dest.join(suffix), &bytes)?;
        }
        if let Some(edition) = rule.edition {
            if !matches!(edition.as_str(), "2015" | "2018" | "2021" | "2024") {
                return Err(invalid("unsupported Rattle workspace edition"));
            }
            self.write(
                &dest.join("BUILD.bazel"),
                &format!("crate_edition = \"{edition}\",\n"),
            )?;
        }
        Ok(pending)
    }
}

/// Resolve literal and generated BUILD dependencies beneath an explicitly supplied Rattle
/// workspace. The generated tree contains only declared Rust sources and
/// generated Cargo metadata. No incoming build machinery is executed.
pub fn from_workspace(input: &Path, workspace: &Path, name: Option<&str>) -> Result<Package> {
    from_workspace_with_options(input, workspace, name, WorkspaceOptions::default())
}

/// Project a closed Rattle graph using a specific policy for named modules.
pub fn from_workspace_with_options(
    input: &Path,
    workspace: &Path,
    name: Option<&str>,
    options: WorkspaceOptions,
) -> Result<Package> {
    from_workspace_configured(input, workspace, name, options, &BTreeMap::new())
}

/// Use explicit choice values in a closed workspace. Unknown and out-of-range
/// settings fail without publishing a package. Ambient flags are never read.
pub fn from_workspace_configured(
    input: &Path,
    workspace: &Path,
    name: Option<&str>,
    options: WorkspaceOptions,
    defines: &BTreeMap<String, String>,
) -> Result<Package> {
    let workspace = std::path::absolute(workspace).map_err(io)?;
    let input = std::path::absolute(input).map_err(io)?;
    let relative = input
        .strip_prefix(&workspace)
        .map_err(|_| invalid("target must be inside the specified workspace"))?;
    let (parent, requested) = if relative.extension().is_some_and(|e| e == "rt" || e == "rs") {
        let base = relative
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| invalid("expected a conventional workspace source file"))?;
        (
            base,
            relative.strip_prefix(base).ok().and_then(Path::to_str),
        )
    } else {
        (relative, None)
    };
    let folder = parent
        .to_str()
        .ok_or_else(|| invalid("nonportable workspace label"))?;
    let mut registry = config::Registry::with_defines(defines)?;
    let build = registry.build(&workspace, folder)?;
    let file = root_file(&workspace, folder, requested, None)?;
    let rule = bazel::select(&build, None, file.file.starts_with("src/main."))?;
    let root = Label {
        package: folder.into(),
        target: rule.name.clone(),
    };
    let name = name.unwrap_or(&root.target);
    let mut graph = Snapshot {
        tracked: None,
        registry,
        options,
        dir: tempfile::tempdir().map_err(io)?,
        sources: BTreeMap::new(),
        labels: BTreeMap::new(),
        edges: BTreeMap::new(),
        remaining: MAX_BYTES,
    };
    graph.record(name, &root, None)?;
    let mut pending = graph.collect(&workspace, &root, rule, &build, &file, name)?;
    let mut deps = BTreeMap::new();
    while let Some(label) = pending.pop() {
        let build = graph.registry.build(&workspace, &label.package)?;
        let rule = bazel::select(&build, Some(&label.target), false)?;
        let file = root_file(
            &workspace,
            &label.package,
            rule.root.as_deref(),
            Some(options),
        )?;
        let children = graph
            .collect(&workspace, &label, rule, &build, &file, &label.target)
            .map_err(|mut err| {
                err.message = format!("{}: {}", label.display(), err.message);
                err
            })?;
        deps.insert(label.target.clone(), graph.dir.path().join(label.target));
        pending.extend(children);
    }
    graph.registry.check_defines()?;
    foreign::check_symbols(graph.sources.values().filter_map(|s| s.foreign.as_ref()))?;
    let input = graph.dir.path().join(name);
    let system = &graph.sources[name].system_crates;
    let mut pkg = if system.contains("bump") {
        if !deps.is_empty() || graph.sources[name].foreign.is_some() {
            return Err(invalid("the byte allocator requires a closed binary"));
        }
        if let Some(plan) = graph.tracked {
            plan.project(&input, name)?
        } else {
            bump::project(&input, name, system)?
        }
    } else {
        with_graph(&input, name, None, &deps, &graph.edges)?
    };
    let main = pkg.report.crate_target.as_mut().ok_or_else(super::drift)?;
    for (alias, source) in &graph.sources {
        let target = if alias == name {
            &mut *main
        } else {
            main.dependencies.get_mut(alias).ok_or_else(super::drift)?
        };
        if let Some(adapted) = &source.foreign {
            let file = target
                .files
                .get_mut(&target.root)
                .ok_or_else(super::drift)?;
            if file.input_sha256 != adapted.prepared_sha256 {
                return Err(super::drift());
            }
            file.input_sha256.clone_from(&adapted.original_sha256);
            file.erasures
                .extend(adapted.replaced.iter().map(|range| crate::Erasure {
                    kind: "foreign-definition".into(),
                    start: range.start,
                    end: range.end,
                }));
            file.erasures.sort_by_key(|e| e.start);
            if alias == name {
                pkg.report.input_sha256.clone_from(&adapted.original_sha256);
                pkg.report.erasures.clone_from(&file.erasures);
            }
            if adapted
                .bindings
                .iter()
                .any(|b| matches!(b.definition, ForeignOperation::HostCallback))
            {
                pkg.report.obligations.push(format!("{alias} requires a caller-supplied implementation of CrabsdenHost. Specialize the generated functions and any opaque type alias with the same host. Review callback identity, side effects, termination, unwinding and associated type identity. No foreign symbol was linked. ABI, layout and totality guarantees do not transfer."));
            } else {
                pkg.report.obligations.push(format!("{alias} replaces foreign definitions with safe Rust. Review source hashes, length and nonzero-divisor preconditions, integer width, network byte order, concrete String identity and cleanup. No C code was built or linked. Foreign axioms and ABI evidence do not transfer."));
            }
        }
        if super::unix::uses_process(target) && !source.system_crates.contains("std") {
            return Err(invalid(format!(
                "{}: process projection requires the declared std system dependency",
                source.label
            )));
        }
        if target
            .files
            .values()
            .any(|file| file.socket_imports.is_some() || file.borrowed_tcp_calls.is_some())
            && !source.system_crates.contains("std")
        {
            return Err(invalid(format!(
                "{}: socket projection requires the declared std system dependency",
                source.label
            )));
        }
        for origin in target
            .files
            .values()
            .flat_map(|file| file.thread_local_origins.iter().copied())
        {
            if !source.system_crates.contains(origin) {
                return Err(invalid(format!(
                    "{}: thread-local projection requires the declared {origin} system dependency",
                    source.label
                )));
            }
        }
    }
    pkg.report.workspace = graph.sources;
    if pkg
        .report
        .workspace
        .values()
        .any(|source| !source.omitted_fixtures.is_empty())
    {
        pkg.report.obligations.push("Fixture commands were not run. Supply independent test input and expected output for the recorded fixture names.".into());
    }
    if pkg
        .report
        .workspace
        .values()
        .any(|source| source.selection.reference_processor.is_some())
    {
        pkg.report.obligations.push("An explicit workspace choice selects a processor-specific Rattle build. The generated Rust uses only reference bodies. A processor-specific verdict does not certify these implementations.".into());
    }
    if pkg
        .report
        .workspace
        .values()
        .any(|source| !source.selection.empty())
    {
        pkg.report.obligations.push("Workspace selection uses declared defaults and explicit choices only. Compare the recorded overrides, processor files and aliases with the intended build.".into());
    }
    if pkg
        .report
        .workspace
        .values()
        .any(|source| !source.source_links.is_empty())
    {
        pkg.report.obligations.push("Linked source modules were materialized as regular files. Check each recorded source path and its redistribution terms before sharing.".into());
    }
    pkg.report.obligations.push("The workspace graph comes from literal BUILD labels and supported package-relative labels. Rust supplies its own system libraries. Review the runtime, platform and proof assumptions separately.".into());
    Ok(pkg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library(dir: &Path, name: &str, dependency: &str, body: &str) {
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/lib.rt"), body).unwrap();
        fs::write(dir.join("BUILD.bazel"), format!(
            "load('//bazel:rules.bzl', 'rattle_library')\nrattle_library(name='{name}', deps=[{dependency}])"
        )).unwrap();
    }

    #[test]
    fn portable_packages_resolve_from_the_root_and_a_nested_mount() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("tools/engine");
        library(
            &base,
            "engine",
            &bazel::portable_label("mid", None),
            "pub fn read() -> u8 { mid::number() }",
        );
        library(
            &base.join("deps/mid"),
            "mid",
            &bazel::portable_label("leaf", Some("mid")),
            "pub fn number() -> u8 { leaf::value() }",
        );
        library(
            &base.join("deps/leaf"),
            "leaf",
            "",
            "pub fn value() -> u8 { 18 }",
        );
        for (workspace, prefix) in [(&*base, ""), (dir.path(), "tools/engine/")] {
            let pkg = from_workspace(&base, workspace, None).unwrap();
            let sources = &pkg.report().workspace;
            assert_eq!(sources["leaf"].label, format!("//{prefix}deps/leaf:leaf"));
            assert_eq!(sources["mid"].label, format!("//{prefix}deps/mid:mid"));
        }
    }

    #[test]
    fn explicitly_selected_binary_can_import_its_own_packages_library() {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("cli");
        library(&package, "palette", "", "pub fn red() -> u8 { 4 }");
        let binary = package.join("src/main.rt");
        fs::write(&binary, "fn main() -> u8 { palette::red() }").unwrap();
        let build = r#"load("//bazel:rules.bzl", "rattle_library", "rattle_binary")
rattle_library(name="palette")
rattle_binary(name="paint", deps=[":palette"])"#;
        let manifest = package.join("BUILD.bazel");
        for label in [":palette", "//cli:palette"] {
            let source = build.replace(":palette", label);
            fs::write(&manifest, &source).unwrap();
            let pkg = from_workspace(&binary, dir.path(), Some("runner")).unwrap();
            let graph = &pkg.report().workspace;
            assert_eq!(graph.len(), 2);
            assert_eq!(graph["runner"].label, "//cli:paint");
            assert_eq!(graph["palette"].label, "//cli:palette");
            assert_eq!(graph["runner"].build_sha256, digest(&source));
            assert_eq!(graph["palette"].build_sha256, digest(&source));
            assert!(pkg.file("deps/palette/src/lib.rs").is_some());
            assert!(from_workspace(&package, dir.path(), None).is_err());
        }
        for label in [
            ":missing",
            ":",
            ":../palette",
            ":paint",
            "//CLI:palette",
            ":palette\",\":palette",
        ] {
            fs::write(&manifest, build.replace(":palette", label)).unwrap();
            assert!(
                from_workspace(&binary, dir.path(), None).is_err(),
                "{label}"
            );
        }
        for source in [
            build.replace(":palette", ":palette\",\":ink"),
            build.replace("name=\"palette\"", "name=\"palette\",deps=[\":ink\"]"),
        ] {
            fs::write(&manifest, format!("{source}\nrattle_library(name='ink')")).unwrap();
            assert!(from_workspace(&binary, dir.path(), None).is_err());
        }
        fs::write(&manifest, build).unwrap();
        fs::write(package.join("src/lib.rs"), "").unwrap();
        assert!(from_workspace(&binary, dir.path(), None).is_err());
    }

    #[test]
    fn suffix_must_match_complete_directory_components() {
        for package in [
            "",
            "mid",
            "deps/other",
            "olddeps/mid",
            "deps/mid/src",
            "../deps/mid",
        ] {
            let label = Label {
                package: package.into(),
                target: "mid".into(),
            };
            let edge = bazel::Dependency::Portable {
                child: "leaf".into(),
                parent: Some("mid".into()),
            };
            assert!(label.resolve(edge).is_err(), "{package}");
        }
    }
}
