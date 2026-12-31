//! Translate one entire crate target. Every declared module must survive a
//! round trip through the actual output layout and a stable Rust build.
mod archive;
mod bazel;
mod boxed;
mod cargo_graph;
mod contract;
pub use contract::restore_anneal;
mod dependency;
mod display;
mod dyn_traits;
mod environment;
mod fallible;
pub use dependency::{with_dependencies, with_graph};
mod forward_workspace;
pub use forward_workspace::to_rattle_workspace;
mod input;
mod lanes;
pub(crate) mod memory;
pub use memory::MemoryEdit;
mod maybe_nan;
mod restore;
mod signals;
mod slot_runtime;
mod sockets;
mod stdio;
mod sync_runtime;
pub(crate) use sync_runtime::BRAND_MODULE;
mod termination;
pub(crate) mod test_status;
use termination::DiagnosticAbort;
mod threads;
pub(crate) mod tls_runtime;
pub(crate) mod unix;
mod vector;
pub use restore::restore_rattle;
mod workspace;
pub use workspace::{
    ForeignBinding, ForeignOperation, ForeignReport, Selection, WorkspaceOptions, WorkspaceSource,
    from_workspace, from_workspace_configured, from_workspace_with_options,
};

use crate::{
    Diagnostic, Erasure, Projection, Result, anneal, checks, forward,
    package::{self, Check, Goal, Package, digest, io},
    project, reverse,
    tree::{self, Language},
};
use input::Input;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use syn::visit::{self, Visit};

#[derive(Debug, Serialize)]
pub struct TargetReport {
    pub root: String,
    pub binary: bool,
    pub edition: String,
    pub files: BTreeMap<String, SourceReport>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, Box<TargetReport>>,
    /// Names this crate can import directly. The root owns the flat package inventory.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direct_dependencies: Vec<String>,
    /// The fixed, separately checked Unix runtime is a direct dependency.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unix_runtime: bool,
    /// Actual validation target for a graph requiring Linux TCP support.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rust_target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub round_trip_compiler: Option<String>,
    /// Digest of the source Cargo manifest in a forward workspace migration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest_sha256: Option<String>,
    /// Origin of any edition or dependencies inherited from a workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_manifest_sha256: Option<String>,
    /// Digest of a dependency theorem from this invocation of verify.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theorem_sha256: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct SourceReport {
    pub input_sha256: String,
    /// Generated support is identified separately from migrated source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generated_runtime: Option<&'static str>,
    pub output: String,
    pub functions: Vec<String>,
    pub erasures: Vec<Erasure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_joins: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal_adaptations: Option<usize>,
    /// Standard Linux socket namespace imports bound to the safe Unix adapter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socket_imports: Option<usize>,
    /// Checked option calls borrowing live TcpStream values.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub borrowed_tcp_calls: Option<usize>,
    /// Requires the Linux x86-64 TCP implementation, including during validation.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub linux_tcp_required: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub memory_edits: Vec<MemoryEdit>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub thread_local_edits: Vec<std::ops::Range<usize>>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub thread_local_origins: BTreeSet<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdio_adaptations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection_adaptations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub box_adaptations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_adaptations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane_adaptations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment_adaptations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub termination_adaptations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_status_adaptations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub portable_aborts: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sigill_aborts: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maybe_nan_adaptations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot_adaptations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dyn_trait_adaptations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dyn_box_adaptations: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_adaptations: Option<usize>,
}

fn count(n: usize) -> Option<usize> {
    (n != 0).then_some(n)
}

#[derive(Default)]
struct Definitions {
    functions: Vec<String>,
    needs_rs: bool,
    no_std: bool,
}

impl<'ast> Visit<'ast> for Definitions {
    fn visit_signature(&mut self, node: &'ast syn::Signature) {
        self.functions
            .push(format!("{}@{}", node.ident, node.ident.span().start().line));
        visit::visit_signature(self, node);
    }

    fn visit_attribute(&mut self, node: &'ast syn::Attribute) {
        self.no_std |= node.path().is_ident("no_std");
        self.needs_rs |= node.path().is_ident("path") || forward::test_cfg(node) == Some(false);
    }
}

fn definitions(source: &str) -> Result<Definitions> {
    let mut defs = Definitions::default();
    defs.visit_file(&forward::parse(source)?);
    Ok(defs)
}

fn conflict() -> Diagnostic {
    Diagnostic::new(
        "crate-layout",
        "source files map to conflicting output paths",
    )
}

fn drift() -> Diagnostic {
    Diagnostic::new(
        "projection",
        "the projected module tree changed executable syntax or membership",
    )
}

impl Input {
    fn report(&self) -> TargetReport {
        TargetReport {
            root: self.root.display().to_string(),
            binary: self.binary,
            edition: self.edition.clone(),
            files: BTreeMap::new(),
            dependencies: BTreeMap::new(),
            direct_dependencies: Vec::new(),
            unix_runtime: false,
            rust_target: None,
            round_trip_compiler: None,
            manifest_sha256: None,
            workspace_manifest_sha256: None,
            theorem_sha256: None,
        }
    }

    fn output(&self, path: &Path, rt_root: bool) -> Result<String> {
        if path == self.root {
            let stem = if self.binary { "main" } else { "lib" };
            let ext = if rt_root { "rt" } else { "rs" };
            return Ok(format!("src/{stem}.{ext}"));
        }
        let parent = self.root.parent().ok_or_else(conflict)?;
        let relative = path.strip_prefix(parent).map_err(|_| conflict())?;
        Ok(format!("src/{}", relative.with_extension("rs").display()))
    }
}

impl TargetReport {
    fn finish(self, pkg: &mut Package) -> Result<()> {
        for file in self.files.values() {
            pkg.report.note_erasures(&file.erasures);
        }
        anneal::validate_set(self.files.values().map(|f| f.output.as_str()))
            .map_err(|_| conflict())?;
        pkg.report.functions = self
            .files
            .iter()
            .flat_map(|(path, file)| file.functions.iter().map(move |f| format!("{path}::{f}")))
            .collect();
        pkg.report.crate_target = Some(self);
        Ok(())
    }
}

fn build(name: &str, root: &str, input: &Input, core_only: bool) -> String {
    build_with(name, root, input, core_only, std::iter::empty())
}

fn build_with(
    name: &str,
    root: &str,
    input: &Input,
    core_only: bool,
    direct: impl Iterator<Item = String>,
) -> String {
    let rule = if input.binary {
        "rattle_binary"
    } else {
        "rattle_library"
    };
    let edition = &input.edition;
    let deps = (!core_only)
        .then(|| "\"//library/std\"".to_owned())
        .into_iter()
        .chain(direct)
        .collect::<Vec<_>>();
    let deps = format!("[{}]", deps.join(", "));
    format!(
        "load(\"//bazel:rules.bzl\", \"{rule}\")\n\n{rule}(\n    name = \"{name}\",\n    root = \"{root}\",\n    deps = {deps},\n    crate_edition = \"{edition}\",\n    const_eval = True,\n    proved = True,\n    proves_on_build = True,\n)\n"
    )
}

/// Lower one complete library or binary. Rust-dialect modules keep their file
/// layout, including literal path overrides. Only [checks::verify] checks proofs.
pub fn to_rattle(input: &Path, name: &str, total: bool, edition: Option<&str>) -> Result<Package> {
    translate(input, name, total, edition, false)
}

/// Choose the Rattle dependency set explicitly. Core-only builds omit std.
pub fn translate(
    input: &Path,
    name: &str,
    total: bool,
    edition: Option<&str>,
    core_only: bool,
) -> Result<Package> {
    with_anneal(input, name, total, edition, core_only, None)
}

/// Translate the complete target with an explicit or discovered Anneal bundle.
pub fn with_anneal(
    input: &Path,
    name: &str,
    total: bool,
    edition: Option<&str>,
    core_only: bool,
    bundle: Option<&Path>,
) -> Result<Package> {
    let target = Input::find(input, Language::Rust, edition)?;
    let sources = tree::read(&target.base, &target.root, Language::Rust)?;
    let contract = contract::attach(&target, &sources, name, bundle)?;
    let mut pkg = lower_target(
        &target,
        &sources,
        name,
        total,
        core_only,
        contract,
        std::iter::empty(),
    )?;
    let report = pkg.report.crate_target.as_ref().ok_or_else(drift)?;
    let output = &report.files[&report.root].output;
    // Resolve from disk again, this time with the destination's lookup rules.
    // In particular a renamed crate root must not create a new rival module.
    let stage = tempfile::tempdir().map_err(io)?;
    pkg.stage(stage.path())?;
    let rust = to_rust(&stage.path().join(output), name, Some(&target.edition))?;
    if rust.report.crate_target.as_ref().map(|t| t.files.len()) != Some(sources.len()) {
        return Err(drift());
    }
    for (path, text) in &sources {
        let projected = rust.file(&target.output(path, false)?).ok_or_else(drift)?;
        if forward::parse(projected)? != forward::parse(text)? {
            return Err(drift());
        }
    }
    let Check::RustCompiled { compiler } = rust.report.check else {
        return Err(drift());
    };
    pkg.report
        .crate_target
        .as_mut()
        .expect("finished")
        .round_trip_compiler = Some(compiler);
    Ok(pkg)
}

// All source bytes come from the caller's snapshot. Compilation follows
// staging, once all dependencies are present and their imports are known.
fn lower_target(
    target: &Input,
    sources: &BTreeMap<std::path::PathBuf, String>,
    name: &str,
    total: bool,
    core_only: bool,
    contract: Option<(Package, String)>,
    direct: impl Iterator<Item = String>,
) -> Result<Package> {
    let root = sources.get(&target.root).ok_or_else(drift)?;
    let total = total || contract.is_some();
    let (mut pkg, annotated) = match contract {
        Some((pkg, text)) => (pkg, Some(text)),
        None => (
            Package::new(name, if total { Goal::Total } else { Goal::Safety }, root)?,
            None,
        ),
    };
    let mut report = target.report();
    let root_defs = definitions(root)?;
    let rt_root = target.edition == "2024" && !root_defs.needs_rs;
    let standard = !core_only && !root_defs.no_std && target.edition != "2015";
    if total && !rt_root {
        return Err(Diagnostic::new(
            "totality",
            "crate-wide totality needs a 2024 root without #[path] or cfg(not(test))",
        ));
    }
    for (path, text) in sources {
        let key = path.display().to_string();
        let is_root = path == &target.root;
        let output = target.output(path, rt_root)?;
        let obligations =
            forward::validate_target_file(text, total, standard).map_err(|mut error| {
                error.message = format!("{key}: {}", error.message);
                error
            })?;
        pkg.report.obligations.extend(
            obligations
                .into_iter()
                .map(|obligation| format!("{key}: {obligation}")),
        );
        let body = if is_root && rt_root {
            let mode = if total {
                "#![total]"
            } else {
                "#![dialect(Rust)]"
            };
            let body = annotated.as_deref().unwrap_or(text);
            format!("#![targets(\"x86_64-linux\")]\n{mode}\n{body}")
        } else {
            text.clone()
        };
        pkg.add(&output, body);
        report.files.insert(
            key,
            SourceReport {
                input_sha256: digest(text),
                output,
                functions: definitions(text)?.functions,
                ..SourceReport::default()
            },
        );
    }
    report.finish(&mut pkg)?;
    pkg.add(
        "BUILD.bazel",
        build_with(
            name,
            &target.output(&target.root, rt_root)?,
            target,
            core_only,
            direct,
        ),
    );
    if total {
        if pkg.report.functions.is_empty() {
            return Err(Diagnostic::new(
                "totality",
                "expected a function in this crate",
            ));
        }
        if pkg.file("proofs/Lib.antt").is_none() {
            pkg.add("proofs/Lib.antt","mod proofs {𝓁} where\npub from Rattle.core.specs.Lemmas.Auto use auto as default_tactic\n".into());
        }
        pkg.report.obligations.push("Check termination and absence of panics throughout the crate, including calls across module boundaries.".into());
    } else {
        pkg.report.obligations.push("Safety permits panic and divergence. The Rust dialect checks overflow and aborts on panic.".into());
    }
    pkg.report.obligations.push("Review target-specific behavior, standard library coverage and dialect differences. A Rust build cannot establish a Rattle proof.".into());
    Ok(pkg)
}

/// Project all of a Rattle target, recording each file's erasures and requiring
/// a successful build of the complete result before it can be published.
pub fn to_rust(input: &Path, name: &str, edition: Option<&str>) -> Result<Package> {
    project_target(input, name, edition, false)
}

/// Permit diagnostic aborts with the host's abort signal in one native root.
/// This deliberately does not preserve the source target's SIGILL status.
pub fn to_rust_with_portable_abort(
    input: &Path,
    name: &str,
    edition: Option<&str>,
) -> Result<Package> {
    let mut loaded = Loaded::read(input, edition)?;
    loaded.diagnostic_abort = DiagnosticAbort::Portable;
    checks::compile(project_loaded(loaded, name, false, &BTreeMap::new(), false)?.0)
}

/// Retain the complete declared Rattle sources and local AnTT evidence. These
/// private files are opt-in. The Rust executable does not enforce contracts.
pub fn preserve_rattle(input: &Path, name: &str, edition: Option<&str>) -> Result<Package> {
    project_target(input, name, edition, true)
}

fn project_target(
    input: &Path,
    name: &str,
    edition: Option<&str>,
    preserve: bool,
) -> Result<Package> {
    checks::compile(project_unchecked(input, name, edition, preserve, &BTreeMap::new())?.0)
}

fn project_unchecked(
    input: &Path,
    name: &str,
    edition: Option<&str>,
    preserve: bool,
    imports: &reverse::LevelImports<'_>,
) -> Result<(Package, reverse::LevelExports)> {
    let mut loaded = Loaded::read(input, edition)?;
    if cfg!(any(target_os = "linux", target_os = "macos"))
        && loaded.target.binary
        && loaded.sources.len() == 1
        && !loaded.local_keys
        && imports.is_empty()
    {
        loaded.diagnostic_abort = DiagnosticAbort::Sigill;
    }
    project_loaded(loaded, name, preserve, imports, false)
}

// Keep one source snapshot through graph-wide runtime selection and emission.
// In particular, a worker in another package can be passed a closure which
// uses TLS without naming any keys in its own crate.
struct Loaded {
    diagnostic_abort: DiagnosticAbort,
    target: Input,
    sources: BTreeMap<PathBuf, String>,
    dialects: BTreeSet<PathBuf>,
    local_keys: bool,
}

impl Loaded {
    fn read(input: &Path, edition: Option<&str>) -> Result<Self> {
        let target = Input::find(input, Language::Rattle, edition)?;
        let (sources, dialects) =
            tree::read_with_dialects(&target.base, &target.root, Language::Rattle)?;
        let mut local_keys = false;
        for (path, text) in &sources {
            if path.extension().is_some_and(|e| e == "rt")
                && tls_runtime::prepare(text, dialects.contains(path))?.needs_registry()
            {
                local_keys = true;
                break;
            }
        }
        Ok(Self {
            diagnostic_abort: DiagnosticAbort::Reject,
            target,
            sources,
            dialects,
            local_keys,
        })
    }
}

fn project_loaded(
    loaded: Loaded,
    name: &str,
    preserve: bool,
    imports: &reverse::LevelImports<'_>,
    shared_tls: bool,
) -> Result<(Package, reverse::LevelExports)> {
    let Loaded {
        diagnostic_abort,
        target,
        sources,
        dialects,
        local_keys,
    } = loaded;
    let tls = local_keys || shared_tls;
    if name.eq_ignore_ascii_case(unix::NAME)
        || sources.iter().any(|(path, text)| {
            unix::mentions(text, path.extension().is_some_and(|ext| ext == "rt"))
        })
    {
        return Err(Diagnostic::new(
            "unix-runtime",
            "reserved Unix runtime name",
        ));
    }
    if tls
        && sources.values().any(|text| {
            text.contains("__rr_tls")
                || text.contains("__RR_STAGE")
                || text.contains(tls_runtime::CRATE)
        })
    {
        return Err(Diagnostic::new(
            "thread-local",
            "reserved thread-local runtime name",
        ));
    }
    let mut spawn = false;
    let mut sync = sync_runtime::Runtime::default();
    let mut has_plain_tls = false;
    let mut report = target.report();
    let mut root = None;
    let mut modules = Vec::new();
    let mut shared_lanes = false;
    let mut io_support = stdio::Support::default();
    let mut process = false;
    let mut fallible_storage = false;
    let mut exports = reverse::LevelExports::default();
    for (path, text) in &sources {
        let output = target.output(path, false)?;
        let is_rattle = path.extension().is_some_and(|s| s == "rt");
        let dialect = !is_rattle || dialects.contains(path);
        let (body, memory_edits) = memory::prepare(text, dialect)?;
        if memory_edits
            .iter()
            .any(|e| unix::process_operation(e.operation))
        {
            if !target.binary || sources.len() != 1 || !imports.is_empty() || tls {
                return Err(Diagnostic::new(
                    "linux-abi",
                    "the private descriptor table requires a closed, single-file native binary",
                ));
            }
            process = true;
        }
        let prepared = tls_runtime::prepare_in_graph(&body, dialect, tls)?;
        let mut projected = if is_rattle {
            if target.edition != "2024" {
                return Err(Diagnostic::new(
                    "edition",
                    "mixing 2024 .rt files with older-edition .rs files needs manual review",
                ));
            }
            if path == &target.root && !dialects.contains(path) {
                let (projection, signatures) =
                    reverse::project_with_levels(&prepared.text, imports)?;
                exports = signatures;
                projection
            } else {
                reverse::project_with_dialect(&prepared.text, dialects.contains(path))?
            }
        } else {
            forward::validate_crate_file(text, false)?;
            Projection {
                rust: text.clone(),
                erasures: vec![],
            }
        };
        let thread_local_edits = prepared.remap(&mut projected.erasures)?;
        let mut file = SourceReport {
            memory_edits,
            thread_local_edits,
            thread_local_origins: prepared.origins,
            input_sha256: digest(text),
            output: output.clone(),
            erasures: projected.erasures.clone(),
            ..SourceReport::default()
        };
        if is_rattle
            && !dialects.contains(path)
            && !projected
                .erasures
                .iter()
                .any(|e| e.kind == "attribute:dialect")
        {
            let rust = &mut projected.rust;
            file.signal_adaptations = count(signals::adapt(
                rust,
                target.binary && sources.len() == 1 && imports.is_empty() && !tls,
            )?);
            if file
                .memory_edits
                .iter()
                .any(|e| e.operation == "dyn-box-storage")
            {
                let witness = memory::dyn_box::emit(rust)?;
                if path == &target.root {
                    exports.2 = Some(witness);
                }
            } else if path == &target.root {
                file.dyn_box_adaptations = count(memory::dyn_box::client(rust, imports)?);
            }
            file.display_adaptations = count(display::adapt(rust)?);
            // Resolve native abort calls before Box extraction introduces
            // nested functions, which obscure the original binding scope.
            let mode = if path == &target.root {
                diagnostic_abort
            } else {
                DiagnosticAbort::Reject
            };
            let (stops, reports) = termination::adapt(rust, mode)?;
            file.termination_adaptations = count(stops);
            match mode {
                DiagnosticAbort::Portable => file.portable_aborts = count(reports),
                DiagnosticAbort::Sigill => file.sigill_aborts = count(reports),
                DiagnosticAbort::Reject => {}
            }
            file.box_adaptations = count(boxed::adapt(rust)?);
            file.sync_adaptations = count(sync_runtime::adapt(rust, &mut sync)?);
            file.environment_adaptations = count(environment::adapt(rust)?);
            file.stdio_adaptations = count(stdio::adapt(rust, &sources, path, &mut io_support)?);
            let (fallible, support) = fallible::prepare(rust)?;
            fallible_storage |= fallible != 0;
            file.collection_adaptations = count(fallible + vector::adapt(rust, &sources)?);
            rust.push_str(&support);
            file.thread_joins = count(if tls {
                threads::adapt_with_tls(rust)?
            } else {
                threads::adapt(rust)?
            });
            spawn |= file.thread_joins.is_some();
            file.lane_adaptations = count(lanes::adapt(rust, &mut shared_lanes)?);
            file.maybe_nan_adaptations = count(maybe_nan::adapt(rust)?);
            file.slot_adaptations = count(slot_runtime::adapt(rust)?);
            file.dyn_trait_adaptations = count(dyn_traits::adapt_native(rust)?);
            if reports != 0 {
                rust.push_str(&mode.support());
            }
        } else if is_rattle {
            file.dyn_trait_adaptations = count(dyn_traits::adapt(&mut projected.rust)?);
        }
        if is_rattle
            && target.binary
            && sources.len() == 1
            && imports.is_empty()
            && !tls
            && projected
                .erasures
                .iter()
                .any(|e| e.kind == "attribute:dialect")
        {
            file.borrowed_tcp_calls = count(sockets::borrowed::project(
                &mut projected.rust,
                &mut file.linux_tcp_required,
            )?);
        }
        if is_rattle && file.borrowed_tcp_calls.is_none() {
            file.socket_imports = count(sockets::adapt(&mut projected.rust)?);
        }
        if is_rattle {
            file.test_status_adaptations = count(test_status::adapt(&mut projected.rust)?);
        }
        if !prepared.plain.is_empty() {
            projected.rust.push('\n');
            projected.rust.push_str(&prepared.plain);
            has_plain_tls = true;
        }
        file.functions = definitions(&projected.rust)?.functions;
        report.files.insert(path.display().to_string(), file);
        if path == &target.root {
            root = Some(projected);
        } else {
            modules.push((output, projected.rust));
        }
    }
    let mut root = root.ok_or_else(drift)?;
    if imports.is_empty() && !tls && dialects.is_empty() {
        termination::adapt_tree(&mut root.rust, &mut modules, &mut report)?;
    }
    let signals = report
        .files
        .values()
        .any(|file| file.signal_adaptations.is_some());
    if spawn {
        threads::install(&mut root.rust, &sources, tls, signals)?;
    }
    if shared_tls {
        root.rust
            .push_str("\n#[allow(unused_imports)] use ::crabsden_tls as __rr_tls;\n");
    } else if local_keys {
        root.rust.push_str("\n#[allow(dead_code)] mod __rr_tls {\n");
        root.rust.push_str(tls_runtime::SUPPORT);
        root.rust.push_str("\n}\n");
    }
    let locks = report
        .files
        .values()
        .any(|file| file.sync_adaptations.is_some());
    if locks {
        sync_runtime::install(&mut root.rust, &sources, &sync)?;
    }
    let maybe_nan = report
        .files
        .values()
        .any(|file| file.maybe_nan_adaptations.is_some());
    if maybe_nan {
        maybe_nan::install(&mut root.rust, &sources)?;
    }
    let slots = report
        .files
        .values()
        .any(|file| file.slot_adaptations.is_some());
    if slots {
        slot_runtime::install(&mut root.rust, &sources)?;
    }
    if shared_lanes {
        if sources.values().any(|text| text.contains("__rr_lanes")) {
            return Err(Diagnostic::new(
                "byte-lanes",
                "reserved shared lane module name",
            ));
        }
        lanes::install(&mut root.rust)?;
    }
    let streams = report
        .files
        .values()
        .any(|file| file.stdio_adaptations.is_some());
    let probe = report.files.values().any(|file| {
        file.memory_edits
            .iter()
            .any(|e| e.operation == "linux-open-probe")
    });
    let sockets = report
        .files
        .values()
        .any(|file| file.socket_imports.is_some());
    let sigill = report
        .files
        .values()
        .any(|file| file.sigill_aborts.is_some());
    let borrowed = report
        .files
        .values()
        .any(|file| file.borrowed_tcp_calls.is_some());
    report.unix_runtime =
        io_support.unix_close || probe || signals || sockets || sigill || process || borrowed;
    if streams {
        stdio::install(&mut root.rust, io_support)?;
    }
    let mut pkg = package::rust_package(
        &sources[&target.root],
        name,
        root,
        Some(target.binary),
        &target.edition,
    )?;
    if report.unix_runtime {
        dependency::publish(&mut pkg, &report)?;
    }
    if signals {
        pkg.report.obligations.push(signals::OBLIGATION.into());
    }
    if sigill {
        pkg.report
            .obligations
            .push(termination::SIGILL_OBLIGATION.into());
    }
    if sockets {
        pkg.report.obligations.push(sockets::OBLIGATION.into());
    }
    if borrowed {
        pkg.report
            .obligations
            .push(sockets::borrowed::OBLIGATION.into());
    }
    if process {
        pkg.report
            .obligations
            .push(memory::linux_process::OBLIGATION.into());
        if unix::uses_pipes(&report) {
            pkg.report
                .obligations
                .push(memory::linux_process::PIPE_OBLIGATION.into());
        }
        if unix::uses_transfer(&report) {
            pkg.report
                .obligations
                .push(memory::linux_process::TRANSFER_OBLIGATION.into());
        }
    }
    if probe {
        pkg.report.obligations.push("The Unix file probe opens a NUL-terminated byte path for reading with O_NOCTTY, closes a successful descriptor once and ignores close errors. Review filesystem behavior and the original Linux syscall trace on the target host.".into());
    }
    if io_support.unix_close {
        pkg.report.obligations.push("Explicit file close consumes an owned Unix descriptor once through the locked nix adapter. Review platform error codes and interruption behavior. The Rust build does not verify the original I/O log.".into());
    }
    if tls {
        pkg.report.obligations.push("Thread-local values are retired by translated workers in descending stage order. Main and unwrapped host threads skip cleanup. Review allocator assumptions, late registrations, worker cancellation, panic handling and the original liveness proofs.".into());
        pkg.report.obligations.push("The native thread-local adapter assumes the standard Rattle access and std declarations. Only explicit workspace mode checks declared system dependencies and pins the access library sources.".into());
    }
    if report
        .files
        .values()
        .any(|file| file.box_adaptations.is_some())
    {
        pkg.report.obligations.push("Box::into_inner moves a standard Box through a by-value helper. Review allocation and destructor timing. Custom allocators need separate translation.".into());
    }
    if report
        .files
        .values()
        .any(|file| file.display_adaptations.is_some())
    {
        pkg.report.obligations.push("Display forwarding uses the Rust formatter directly. Review writer error handling and write boundaries. Rust does not check the erased text contracts.".into());
    }
    if locks && !sync.brand_only() {
        pkg.report.obligations.push("Lock adapters use crate-local types and recover poisoned Rust guards. Review protected invariants after unwinding, recursive acquisition, fairness, reader limits and cross-crate type identity. Rust does not check lock levels, debt or deadlock freedom.".into());
    }
    if has_plain_tls {
        pkg.report.obligations.push("Plain thread locals use explicit zero initializers and scoped shared borrows. Review thread isolation and zero-state invariants. Rust checks that the stored type needs no destructor.".into());
    }
    let memory: BTreeSet<_> = report
        .files
        .values()
        .flat_map(|file| file.memory_edits.iter().map(|edit| edit.operation))
        .collect();
    if !memory.is_empty() {
        pkg.report.obligations.push("Review removed unsafe qualifiers, caller contracts and pointer provenance assumptions. Checked slice operations panic on invalid indices or overlapping mutable borrows. Rust compilation does not establish the original proofs.".into());
    }
    if memory.contains("dyn-box-storage")
        || report
            .files
            .values()
            .any(|f| f.dyn_box_adaptations.is_some())
    {
        pkg.report.obligations.push("A native owning pointer uses a private Rust Box field and shared Deref. Review the additional boxed constructor, erased representation, trait bounds, automatic traits, lifetimes, dynamic dispatch and cleanup on panic. Rust does not check the ownership or coercion proofs.".into());
    }
    if memory.contains("linear-empty-vector") {
        pkg.report.obligations.push("Explicit linear cleanup skips the shell destructor and releases its extracted vector. Violating the empty-vector precondition aborts. Check that callers consume the owner exactly once.".into());
    }
    if memory.contains("owned-allocation") {
        pkg.report.obligations.push("A private integer owner keeps a manually released box. Consume the owner explicitly or the allocation leaks. The owner can move between threads but cannot be shared. Review allocator, layout and original ownership proofs.".into());
    }
    if memory.contains("owns-impl") {
        pkg.report.obligations.push("Owns imports and proof-only implementations are recorded as source ranges. Review the original ownership model, invariants and level constraints separately. They do not establish Send, Sync or any Rust safety property.".into());
    }
    if memory.contains("checked-auto-trait") {
        pkg.report.obligations.push("Rust checks the projected owners against each declared Send or Sync bound. Review the original sharing proof and any additional automatic traits inferred by Rust.".into());
    }
    if memory.contains("unused-pointer-slot") {
        pkg.report.obligations.push("An unused private byte pointer uses Cell<AtomicPtr<u8>> to preserve conditional Send without granting Sync. Review layout, unwind traits and downstream code before adding construction or pointer access.".into());
    }
    if memory.contains("invariant-send-brand") {
        pkg.report.obligations.push("Private phantom brands use an invariant function type inside Cell to allow transfer without sharing. Review branding, layout and any dependence on the original phantom field type.".into());
    }
    if memory.contains("shared-byte-storage") {
        pkg.report.obligations.push("A private byte uses relaxed atomic load and store around checked addition. Single-writer access relies on the opposite SeqCst flag checks and consumption after join. Review the original exclusion proof and target atomic support.".into());
    }
    if fallible_storage {
        pkg.report.obligations.push("Private fallible trees use sorted vectors. An immediately consumed fallible box uses a one-element vector. Failed reservations return the original inputs. Review allocation size, failure thresholds, ordering and performance for the new storage.".into());
    }
    if memory.contains("allocator-slot") {
        pkg.report.obligations.push("Single-value blocks use a typed vector or an inline value with an aligned arena reservation. Global resize allocates before releasing and can fail at a different memory threshold. Failure leaves the previous reservation unreleased. Arena space is reclaimed only at reset or destruction. Review representation, stack use, allocation failure and destructor order. Box allocation failure aborts.".into());
    }
    if memory.contains("block-storage") {
        pkg.report.obligations.push("Byte reservations use borrowed, noncopyable blocks. Heap allocation failure or release with the wrong size aborts. A provider can still refuse a request. Check that callers release every block once to the original allocator. A forgotten block leaks.".into());
    }
    if memory.contains("buffer-storage") {
        pkg.report.obligations.push("Owned buffers check indices, clone each element and move elements through a front-to-back iterator for destruction. Unwinding may leak a partial allocation or remaining values. Review addresses, layout, allocation limits, failure signals and ownership proofs.".into());
    }
    if memory.contains("inert-byte-span") {
        pkg.report.obligations.push("An empty pointer and length function retains its raw parameter types with no memory access. Its safety qualifier is removed. Recheck all erased ownership clauses and any function pointer use.".into());
    }
    if sync.brand_only() {
        pkg.report.obligations.push("Brand is a crate-local, copyable zero-sized token. Review cross-crate identity and the ghost members chosen at each call.".into());
    } else if sync.keyed {
        pkg.report.obligations.push("Brand and Half are zero-sized proof tokens. Review ghost counts, state identity, Model and HasKey invariants, and preservation of keys under mutation. Condition listeners allow spurious wakes and use a wrapping 32-bit notification counter.".into());
    }
    if streams {
        pkg.report.obligations.push("Standard stream adapters duplicate Unix descriptors and can encounter an extra allocation or descriptor error. Review host errno values, error mapping, buffering, signal handling and partial transfers.".into());
    }
    if io_support.sessions {
        pkg.report.obligations.push("Stream sessions project runtime I/O only. Ending a session consumes its handle and leaves the descriptor open. Review log claims, ordering, buffering and retry behavior separately.".into());
    }
    if io_support.files {
        pkg.report.obligations.push("Logged file calls use safe Unix file operations. Review file permissions, append mode, short transfers and durability. Rust does not check the erased I/O trace.".into());
    }
    if io_support.file_paths {
        pkg.report.obligations.push("File rename and removal use the host filesystem. Review path resolution, replacement behavior and durability after a directory change.".into());
    }
    if slots {
        pkg.report.obligations.push("Slot storage is crate-local and changes layout and allocation behavior. Packed array views can move elements and allocate on the heap. Overwrite, vacate and storage destruction deliberately leave values undropped. Review leaks, addresses, allocation failures and bounds or fullness preconditions, which are checked at runtime.".into());
    }
    if shared_lanes {
        pkg.report.obligations.push("Review floating-point fusion and rounding, signed zero, subnormal handling and NaN payloads on the destination target.".into());
    }
    if report
        .files
        .values()
        .any(|file| file.dyn_trait_adaptations.is_some())
    {
        pkg.report.obligations.push("Review dynamic dispatch, lifetimes, Clone bounds, concrete impl Trait arguments and destructor behavior. A repeated Self: Sync requirement can remain solely on the trait method. A private bridge for a self-indexed family checks its associated type equality on concrete implementations. Generic clients may need to restate that bound.".into());
    }
    if maybe_nan {
        pkg.report.obligations.push("MaybeNan uses a crate-local public wrapper for f32 and f64. NaN observations use canonical bits. Review rounding, subnormals and cross-crate type identity. No foreign ABI is guaranteed.".into());
    }
    if report
        .files
        .values()
        .any(|file| file.test_status_adaptations.is_some())
    {
        pkg.report.obligations.push("Rattle byte tests pass only on status zero. Their Rust test wrappers return ExitCode. Rust's shared test harness does not provide Rattle's process isolation or timeouts. Review effects and run each test separately under supervision. Compilation has not run the tests.".into());
    }
    if report
        .files
        .values()
        .any(|file| file.termination_adaptations.is_some())
    {
        pkg.report.obligations.push("Explicit user abort and violated empty-collection preconditions terminate without unwinding. Rust may deliver a different signal. Check cleanup, panic and process exit requirements.".into());
    }
    if report
        .files
        .values()
        .any(|file| file.portable_aborts.is_some())
    {
        pkg.report.obligations.push("Portable diagnostic aborts attempt one stderr write of up to 1024 bytes, then terminate without unwinding. Rust may deliver SIGABRT instead of SIGILL. Review signal status, stream locking and short or failed writes. Postconditions do not guarantee a normal return.".into());
    }
    if report
        .files
        .values()
        .any(|file| file.environment_adaptations.is_some())
    {
        pkg.report.obligations.push("Unix argument and environment adapters retain byte snapshots after first use. Review allocation, lifetime, malformed entries and externally modified environments.".into());
    }
    if report
        .files
        .values()
        .any(|file| file.lane_adaptations.is_some())
    {
        pkg.report.obligations.push("Portable vectors use scalar lane operations. Review valid slice lengths and indices, mask width, byte order, layout and performance on the destination target.".into());
    }
    if report
        .files
        .values()
        .any(|file| file.collection_adaptations.is_some())
    {
        pkg.report.obligations.push("Review allocation behavior, capacity growth and error handling. Zero filling can touch memory eagerly. A violated empty-destruction precondition or explicit out-of-memory termination aborts and may signal differently. No Rattle allocation proof carries over.".into());
    }
    if report
        .files
        .values()
        .any(|file| file.thread_joins.is_some())
    {
        pkg.report.obligations.push("Scoped joins run the first closure on a child and the second on the caller. Spawn failure aborts without an allocator retry. Joined panics can unwind, detached panics abort. Review handle lifetime, cleanup, stack sizing and platform scheduling.".into());
    }
    report.finish(&mut pkg)?;
    for (path, source) in modules {
        pkg.add(&path, source);
    }
    if preserve {
        archive::preserve(&target.base, &sources, &mut pkg)?;
    }
    Ok((pkg, exports))
}
