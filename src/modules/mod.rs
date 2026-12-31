//! Resolve one Rust source unit through its enclosing crate's module graph.
//! The graph is scoped to one inspection. Publication re-reads the inputs.
mod graph;
mod slice;

pub use crate::process::ProcessHost;
pub(crate) use slice::unwind;
pub(crate) use slice::zip::contract as zip_contract;

use crate::{Diagnostic, Result, forward, package::digest};
use graph::{Context, Graph, ModuleId, root_depth};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
};
use syn::parse::Parser;

/// Source-relative names and fingerprints. The entry file's own hash also
/// remains in the migration report for compatibility with single-file tools.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Resolution {
    /// Native descriptors, open flags and OS errors supplied by the caller.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filesystem_host: Option<HostBinding>,
    /// External stream operations and their explicit calling convention.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compression_host: Option<CompressionHost>,
    /// Catch Rust unwinds at the original callback boundary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unwind_host: Option<HostBinding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared_error: Option<SharedError>,
    /// PNG encoder protocol with an explicit checked Rust companion.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub png_host: Option<HostBinding>,
    /// Archive operations retaining borrowed raw and decoded entries.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zip_host: Option<HostBinding>,
    /// Another reviewed dependency enables flate2 defaults in addition
    /// to the zlib-rs backend selected by zip's deflate feature.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub zip_flate2_defaults: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub png_backend: Option<PngBackend>,
    /// Digest of the portable owned JSON data model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json_adapter: Option<String>,
    /// Checked conversions on the owned tree, with errors contained at the call site.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub json_operations: BTreeSet<String>,
    /// External command operations that a caller must supply in Rattle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_host: Option<ProcessHost>,
    /// Original Cargo build inputs supplied explicitly by the caller.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cargo_context: Option<CargoContext>,
    pub selected: String,
    /// Qualified source identity to generated name for colliding helpers.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub renamed: BTreeMap<String, String>,
    pub modules: Vec<String>,
    pub sources: BTreeMap<PathBuf, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub serde_omissions: Vec<SerdeOmission>,
    /// SHA-256 of the fixed compatibility source before selection and formatting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256_adapter: Option<String>,
    /// Specialize both the selected function and this enum with the original
    /// payload type to recover the concrete error API.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_parameter: Option<ErrorParameter>,
}

pub type CompressionHost = HostBinding;

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SharedError {
    pub argument: String,
    pub parameter: String,
    pub variants: BTreeSet<String>,
    pub declarations: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PngBackend {
    MinizOxide,
    ZlibRs,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct HostBinding {
    pub functions: BTreeSet<String>,
    pub operations: BTreeSet<String>,
    pub interface_sha256: String,
    pub rust_backend_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_scenario: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ErrorParameter {
    /// The selected parser takes a final callback for serde_json::from_slice.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub json_from_slice: bool,
    pub type_path: String,
    pub variant: String,
    pub parameter: String,
    pub argument: String,
    pub package_version: String,
    /// Further payloads, in the order of the generated type arguments.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub additional: Vec<ErrorPayload>,
    /// Variant constructors replacing unreachable, overlapping From impls.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub omitted_from: Vec<String>,
    /// Source paths of the free functions taking these same type arguments.
    pub functions: Vec<String>,
    /// Local error enum forwarding the parameterized source, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrapper: Option<String>,
    /// Extra payloads on the enclosing enum, after the inner type arguments.
    /// Their overlapping From impls are omitted in favor of variant constructors.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub wrapper_payloads: Vec<ErrorPayload>,
    /// Subset of functions taking the additional wrapper arguments.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub wrapper_functions: Vec<String>,
    /// Ordered type arguments on related declarations in an error classifier.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub related: Vec<ErrorBinding>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ErrorBinding {
    pub path: String,
    pub arguments: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub payloads: Vec<ErrorPayload>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub omitted_from: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ErrorPayload {
    pub variant: String,
    pub parameter: String,
    pub argument: String,
    pub package_version: String,
}

/// Serialization is outside the selected function. All ranges refer to the
/// original file in `Resolution::sources` and use half-open UTF-8 byte offsets.
/// An implementation entry spans the entire omitted impl, with no attribute edits.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SerdeOmission {
    pub type_path: String,
    pub source: PathBuf,
    pub start: usize,
    pub end: usize,
    pub item_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implementation: Option<String>,
    pub derives: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub derive_aliases: Vec<String>,
    pub attributes: Vec<AttributeEdit>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AttributeEdit {
    pub start: usize,
    pub end: usize,
    pub original: String,
    pub sha256: String,
    /// Retained syntax before formatting, or None for a full omission.
    pub replacement: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct CargoContext {
    /// Context field to Cargo variable name. Never stores the value.
    pub fields: BTreeMap<String, String>,
    pub functions: BTreeSet<String>,
    /// A selected test exported as a callable scenario, without registration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_scenario: Option<String>,
}

pub(crate) fn cargo_variable(mac: &syn::Macro) -> Option<String> {
    if !mac.path.is_ident("env") {
        return None;
    }
    let variable = mac.parse_body::<syn::LitStr>().ok()?;
    let key = variable.value();
    (variable.suffix().is_empty()
        && (key == "CARGO_MANIFEST_DIR"
            || key.strip_prefix("CARGO_BIN_EXE_").is_some_and(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            })))
    .then_some(key)
}

impl CargoContext {
    fn check_target(&self, targets: &graph::Targets, root: &Path, base: &Path) -> Result<()> {
        let invalid = || {
            Diagnostic::new(
                "cargo-context",
                "expected a Cargo target and a verified build variable for that target",
            )
        };
        if targets.package(root) != Some(base) || !targets.roots.contains(root) {
            return Err(invalid());
        }
        let text = crate::project::read_source(&base.join("Cargo.toml"))?;
        if digest(&text) != targets.manifest_sha256 {
            return Err(invalid());
        }
        let manifest = toml::from_str::<toml::Value>(&text).map_err(|_| invalid())?;
        let package = manifest.get("package").ok_or_else(invalid)?;
        if !matches!(
            package.get("edition").and_then(toml::Value::as_str),
            Some("2018" | "2021" | "2024")
        ) {
            return Err(invalid());
        }
        // Only a conventional integration test building an inferred binary
        // can request its path. Custom target declarations need their own
        // resolution rules. Never inspect a built executable.
        if let Some(key) = self.fields.get("binary") {
            let package_name = package
                .get("name")
                .and_then(toml::Value::as_str)
                .ok_or_else(invalid)?;
            let binary = key.strip_prefix("CARGO_BIN_EXE_").ok_or_else(invalid)?;
            let candidates = [
                base.join(format!("src/bin/{binary}.rs")),
                base.join(format!("src/bin/{binary}/main.rs")),
            ];
            let count = candidates
                .iter()
                .filter(|path| targets.roots.contains(*path))
                .count()
                + usize::from(
                    binary == package_name && targets.roots.contains(&base.join("src/main.rs")),
                );
            if count != 1
                || root.parent() != Some(base.join("tests").as_path())
                || ["test", "bin", "bench", "example"]
                    .iter()
                    .any(|k| manifest.get(k).is_some())
                || ["autobins", "autotests"]
                    .iter()
                    .any(|k| package.get(k).and_then(toml::Value::as_bool) == Some(false))
                || manifest
                    .get("lib")
                    .and_then(|lib| lib.get("path"))
                    .is_some()
            {
                return Err(invalid());
            }
        }
        Ok(())
    }
}

pub(crate) struct Selection {
    pub rust: String,
    pub models_error: bool,
    pub thread_locals: bool,
    pub source: PathBuf,
    pub name: String,
    pub evidence: Resolution,
}

#[derive(Default)]
pub(crate) struct Session {
    graphs: BTreeMap<(PathBuf, bool), Result<Rc<Graph>>>,
    scripts: graph::Scripts,
}

fn label(path: &[String]) -> String {
    if root_depth(path) > 0 {
        return path.join("::");
    }
    std::iter::once("crate")
        .chain(path.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join("::")
}

fn source_root(root: &Path) -> Result<&Path> {
    root.ancestors()
        .skip(1)
        .find(|p| p.join("Cargo.toml").is_file())
        .or_else(|| root.parent())
        .ok_or_else(|| Diagnostic::new("module-root", "no parent for crate root"))
}

fn select(
    graph: &Context<'_>,
    module: &ModuleId,
    name: &str,
    targets: &graph::Targets,
) -> Result<Selection> {
    let input = graph.module(module)?;
    let result = slice::resolve(graph, module, name)?;
    // Include intermediate modules, since a re-export or declaration may be
    // essential even when it contributes no executable item to the selection.
    let mut ids = BTreeSet::<ModuleId>::new();
    for path in result.modules.iter().chain(std::iter::once(module)) {
        for n in root_depth(path)..=path.len() {
            ids.insert(path[..n].to_vec());
        }
    }
    let base = source_root(&graph.main.root)?;
    let mut png_backend = None;
    let mut zip_flate2_defaults = false;
    let mut sources = BTreeMap::new();
    if result.models_error
        || !result.serde_omissions.is_empty()
        || result.sha256
        || result.json
        || result.compression.is_some()
        || result.png.is_some()
        || result.zip.is_some()
        || result.filesystem.is_some()
    {
        let text = crate::project::read_source(&base.join("Cargo.toml"))?;
        let manifest = toml::from_str::<toml::Value>(&text)
            .map_err(|_| Diagnostic::new("module-manifest", "cannot read modeled dependencies"))?;
        if !result.serde_omissions.is_empty() {
            slice::serde_derive::check_manifest(base, &manifest, &result.serde_omissions)?;
        }
        if result.json
            || result.compression.is_some()
            || result.filesystem.is_some()
            || result.png.is_some()
            || result.zip.is_some()
        {
            let invalid = || {
                if result.zip.is_some() {
                    return slice::zip::invalid();
                }
                if result.png.is_some() {
                    return slice::png::invalid();
                }
                if result.filesystem.is_some() {
                    return slice::filesystem::invalid();
                }
                if result.compression.is_some() {
                    Diagnostic::new(
                        "compression-host",
                        "expected a standalone Rust 2018 or newer package with a reviewed flate2 dependency",
                    )
                } else {
                    slice::json::invalid()
                }
            };
            slice::error_derive::check_manifest(base, &manifest).map_err(|_| invalid())?;
            if !matches!(
                manifest
                    .get("package")
                    .and_then(|p| p.get("edition"))
                    .and_then(toml::Value::as_str),
                Some("2018" | "2021" | "2024")
            ) {
                return Err(invalid());
            }
        }
        if result.error_parameter.is_some() {
            slice::error_derive::check_manifest(base, &manifest)?;
        }
        if result.sha256 || !result.serde_imports.is_empty() {
            // Both checks and the evidence must use one snapshot.
            let lock = crate::project::read_source(&base.join("Cargo.lock")).map_err(|_| {
                Diagnostic::new(
                    if result.sha256 {
                        "digest-dependency"
                    } else {
                        "unsupported-derive"
                    },
                    "the selected dependency requires a readable Cargo.lock",
                )
            })?;
            if result.sha256 {
                slice::sha256::check_manifest(base, &manifest, result.rustix_fs, &lock)?;
            }
            result.serde_imports.check(base, &manifest, &lock)?;
            if result.zip.is_some() {
                zip_flate2_defaults = manifest
                    .get("dependencies")
                    .is_some_and(|deps| deps.get("flate2").is_some() || deps.get("png").is_some());
            }
            if result.png.is_some() {
                png_backend = Some(slice::png::backend(&manifest, &lock)?);
            }
            sources.insert(PathBuf::from("Cargo.lock"), digest(lock));
        }
        if result.models_error
            && (manifest
                .get("dependencies")
                .and_then(|d| d.get("thiserror"))
                .and_then(toml::Value::as_str)
                != Some("2")
                || !matches!(
                    manifest
                        .get("package")
                        .and_then(|p| p.get("edition"))
                        .and_then(toml::Value::as_str),
                    Some("2018" | "2021" | "2024")
                )
                || manifest.get("patch").is_some()
                || manifest.get("replace").is_some()
                || manifest
                    .get("dev-dependencies")
                    .and_then(|d| d.get("thiserror"))
                    .is_some()
                || manifest
                    .get("target")
                    .and_then(toml::Value::as_table)
                    .is_some_and(|targets| {
                        targets.values().any(|t| {
                            t.get("dependencies")
                                .and_then(|d| d.get("thiserror"))
                                .is_some()
                        })
                    }))
        {
            return Err(Diagnostic::new(
                "unsupported-derive",
                "requires a direct, unpatched thiserror = \"2\" dependency",
            ));
        }
        sources.insert(PathBuf::from("Cargo.toml"), digest(&text));
    }
    // Proving an unqualified thread_local! is standard requires inspecting
    // every sibling for exported macros. Hash even those sources that
    // contribute no declarations to the selected unit.
    let mut inspected_roots = BTreeSet::new();
    for path in &ids {
        if graph.module(path)?.items.iter().any(|item| {
            matches!(item,
            syn::Item::Macro(m) if m.mac.path.is_ident("thread_local"))
        }) {
            inspected_roots.insert(root_depth(path));
        }
    }
    if let Some(context) = &result.cargo_context {
        context.check_target(targets, &graph.main.root, base)?;
        inspected_roots.insert(0);
    }
    let mut used_package = result.package_glob || result.cargo_context.is_some();
    for path in graph
        .modules
        .keys()
        .filter(|id| ids.contains(*id) || inspected_roots.contains(&root_depth(id)))
    {
        let file = &graph.module(path)?.file;
        if graph
            .origin(path)
            .root
            .parent()
            .is_some_and(|p| !file.starts_with(p))
        {
            used_package = true;
        }
        let relative = file
            .strip_prefix(base)
            .map_err(|_| Diagnostic::new("module-boundary", "dependency outside source tree"))?;
        let source = graph
            .origin(path)
            .sources
            .get(file)
            .ok_or_else(|| Diagnostic::new("module-source", "missing module source"))?;
        sources
            .entry(relative.to_owned())
            .or_insert_with(|| digest(source));
        if graph.origin(path).root != graph.main.root
            && graph.main.sources.get(file).is_some_and(|s| s != source)
        {
            return Err(Diagnostic::new(
                "changed",
                "different snapshots of a shared source file",
            ));
        }
    }
    if used_package
        && sources
            .insert(PathBuf::from("Cargo.toml"), targets.manifest_sha256.clone())
            .is_some_and(|hash| hash != targets.manifest_sha256)
    {
        return Err(Diagnostic::new(
            "changed",
            "different snapshots of the package manifest",
        ));
    }
    let parsed = forward::parse(&result.rust)?;
    let formatted = prettyplease::unparse(&parsed);
    // Keep only formatting changes that round-trip without changing syntax.
    let rust = if forward::parse(&formatted).is_ok_and(|after| after == parsed) {
        formatted
    } else {
        result.rust
    };
    Ok(Selection {
        rust,
        models_error: result.models_error,
        thread_locals: parsed
            .items
            .iter()
            .any(|i| matches!(i, syn::Item::Macro(m) if forward::tls::literal(m))),
        source: input.file.clone(),
        name: name.to_string(),
        evidence: Resolution {
            json_adapter: result.json.then(|| {
                if result.json_operations.contains("serialize_argument") {
                    digest(slice::json::SERIALIZE)
                } else {
                    digest(slice::json::SUPPORT)
                }
            }),
            json_operations: result.json_operations,
            compression_host: result.compression,
            unwind_host: result.unwind,
            shared_error: result.shared_error,
            png_host: result.png,
            zip_host: result.zip,
            zip_flate2_defaults,
            png_backend,
            process_host: result.process,
            cargo_context: result.cargo_context,
            filesystem_host: result.filesystem,
            selected: format!("{}::{name}", label(module)),
            renamed: result.renamed,
            modules: ids.iter().map(|id| label(id)).collect(),
            sources,
            serde_omissions: result.serde_omissions,
            sha256_adapter: result.sha256.then(|| digest(slice::sha256::SUPPORT)),
            error_parameter: result.error_parameter,
        },
    })
}

/// A module retry can add declarations to a file's scope. It must not be
/// used to bypass a rejection of the function's own syntax or attributes.
pub(crate) fn can_resolve(error: &Diagnostic) -> bool {
    matches!(
        error.code,
        "unresolved-path"
            | "unresolved-macro"
            | "item-macro"
            | "test-context"
            | "unresolved-method"
            | "ambiguous-method"
            | "cyclic-import"
            | "parent-scope"
            | "glob-import"
            | "unsupported-item"
            | "unsupported-derive"
            | "ambiguous-dependency"
    )
}

// A child can define a different item with the same name as a crate-root
// binding. Never let the file-only path treat those as interchangeable.
pub(crate) fn needs_root(path: &Path, source: &str) -> bool {
    source.contains("crate") && !is_root(path).unwrap_or(false)
}

fn is_root(path: &Path) -> Result<bool> {
    let file = graph::source_path(path)?;
    Ok(graph::candidates(path)?.roots.contains(&file))
}

impl Session {
    fn load(&mut self, targets: &graph::Targets, root: &Path, harness: bool) -> Result<Rc<Graph>> {
        self.graphs
            .entry((root.to_owned(), harness))
            .or_insert_with(|| graph::load(root, harness, targets.package(root)).map(Rc::new))
            .clone()
    }

    pub(crate) fn resolve(
        &mut self,
        path: &Path,
        selector: &str,
        source: &str,
        harness: bool,
    ) -> Result<Selection> {
        // A graph built for a different file in the same inventory may be
        // cached. Never let it silently change the original selection or
        // remove an attribute such as #[test] between the two passes.
        let file = graph::source_path(path)?;
        let mut targets = graph::candidates(path)?;
        self.scripts.extend(&file, &mut targets)?;
        let is_test = |items: &[syn::Item], name: &str| {
            items.iter().any(|i| {
                matches!(i, syn::Item::Fn(f)
                if forward::name(&f.sig.ident) == name && forward::is_test(f))
            })
        };
        let checked =
            |session: &mut Self, root: &Path, module: &ModuleId, name: &str, harness: bool| {
                let graph = session.load(&targets, root, harness)?;
                let standalone = targets.scripts.contains(root);
                if standalone && !graph.standalone() {
                    return Err(Diagnostic::new(
                        "changed",
                        "standalone program entry point changed",
                    ));
                }
                if graph.sources.get(&file).map(String::as_str) != Some(source)
                    || is_test(&graph.module(module)?.items, name) != harness
                {
                    return Err(Diagnostic::new(
                        "changed",
                        "input differs from the module graph snapshot",
                    ));
                }
                // Library files never become extra owners of test functions.
                // Only index the second crate if this target could refer to it.
                let library = targets
                    .test_library(root)
                    .filter(|(name, _)| graph.sources.values().any(|text| text.contains(name)))
                    .and_then(|(name, path)| {
                        session.load(&targets, path, false).ok().map(|g| (name, g))
                    });
                let context = Context::new(
                    &graph,
                    library.as_ref().map(|(name, g)| (*name, g.as_ref())),
                );
                let mut selected = select(&context, module, name, &targets)?;
                if standalone {
                    if selected.models_error
                        || !selected.evidence.serde_omissions.is_empty()
                        || selected.evidence.json_adapter.is_some()
                        || selected.evidence.png_host.is_some()
                        || selected.evidence.zip_host.is_some()
                        || selected.evidence.sha256_adapter.is_some()
                    {
                        return Err(Diagnostic::new(
                            "unsupported-derive",
                            "a standalone program cannot inherit Cargo dependencies",
                        ));
                    }
                    selected
                        .evidence
                        .sources
                        .insert(PathBuf::from("Cargo.toml"), targets.manifest_sha256.clone());
                }
                Ok(selected)
            };
        let invalid = || {
            Diagnostic::new(
                "module-selector",
                "supply a Rust module path and a function name",
            )
        };
        if selector.contains("::") {
            let parsed = syn::Path::parse_mod_style
                .parse_str(selector)
                .map_err(|_| invalid())?;
            if parsed.leading_colon.is_some() {
                return Err(invalid());
            }
            let mut parts: Vec<_> = parsed
                .segments
                .iter()
                .map(|s| forward::name(&s.ident))
                .collect();
            let name = parts.pop().ok_or_else(invalid)?;
            if !targets.roots.contains(&file) {
                return Err(Diagnostic::new(
                    "module-root",
                    "start a qualified selection at a declared crate root",
                ));
            }
            if parts.first().is_some_and(|s| s == "crate") {
                parts.remove(0);
            }
            // A qualified request has no file-level test preflight. Open
            // a gated module only to select a built-in test inside it.
            let harness = match self.load(&targets, &file, false)?.module(&parts) {
                Ok(module) => is_test(&module.items, &name),
                Err(error) if error.code == "module-cfg" => {
                    if !is_test(
                        &self.load(&targets, &file, true)?.module(&parts)?.items,
                        &name,
                    ) {
                        return Err(error);
                    }
                    true
                }
                Err(error) => return Err(error),
            };
            return checked(self, &file, &parts, &name, harness);
        }
        let name = selector.strip_prefix("r#").unwrap_or(selector);
        let mut matching = None;
        let mut failure = None;
        for root in &targets.roots {
            match self
                .load(&targets, root, harness)
                .and_then(|g| g.locate(path))
            {
                Ok(Some(module)) => {
                    if matching.replace((root, module)).is_some() {
                        return Err(Diagnostic::new(
                            "module-ambiguous",
                            "multiple crate roots contain this source. Select a qualified function from one crate root",
                        ));
                    }
                }
                Ok(None) => (),
                Err(error) if matches!(error.code, "module-ambiguous" | "module-limit") => {
                    return Err(error);
                }
                Err(error) => failure = Some(error),
            }
        }
        let (root, module) = matching.ok_or_else(|| {
            failure.unwrap_or_else(|| {
                Diagnostic::new("module-unlinked", "no crate root declares this source file")
            })
        })?;
        checked(self, root, &module, name, harness)
    }
}
