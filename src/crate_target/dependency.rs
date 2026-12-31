//! A closed graph of explicitly named local library inputs. Only the
//! generated Rust files are embedded. No original manifest or build command
//! participates in the generated Cargo workspace.
#[cfg(test)]
use super::project_unchecked;
use super::{
    Input, Loaded, SourceReport, TargetReport, project_loaded, tls_runtime, to_rust, unix,
};
use crate::{
    Diagnostic, Result, anneal, checks, forward,
    package::{Package, io, valid_name},
    reverse,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

const MAX_DEPENDENCIES: usize = 32;
const MAX_LIBRARY_BYTES: usize = 64 * 1024 * 1024;

fn invalid(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("crate-dependency", message)
}

// A directory, explicit file or hard link can refer to the same target.
// Check only a root already read by the checked module loader.
fn identity(input: &Path, target: &TargetReport) -> Result<impl Ord + use<>> {
    let path = if input.symlink_metadata().map_err(io)?.is_dir() {
        input.join(&target.root)
    } else {
        input.to_owned()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = path.symlink_metadata().map_err(io)?;
        Ok((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    path.canonicalize().map_err(io)
}

fn lockfile(edges: &BTreeMap<String, BTreeSet<String>>) -> String {
    let mut lock = String::from("version = 4\n");
    for (package, direct) in edges {
        writeln!(
            lock,
            "\n[[package]]\nname = \"{package}\"\nversion = \"0.1.0\""
        )
        .unwrap();
        if !direct.is_empty() {
            lock.push_str("dependencies = [\n");
            for dependency in direct {
                writeln!(lock, " \"{dependency}\",").unwrap();
            }
            lock.push_str("]\n");
        }
    }
    lock
}

fn add_paths(manifest: &mut String, prefix: &str, target: &TargetReport) {
    if !target.direct_dependencies.is_empty() || target.unix_runtime {
        manifest.push_str("\n[dependencies]\n");
        for name in target
            .direct_dependencies
            .iter()
            .map(String::as_str)
            .chain(target.unix_runtime.then_some(unix::NAME))
        {
            writeln!(manifest, "{name} = {{ path = \"{prefix}/{name}\" }}").unwrap();
        }
    }
}

// Use the checked direct edges for both Cargo metadata and rustc. A
// standalone projection can later become the root of a larger workspace.
pub(super) fn publish(package: &mut Package, target: &TargetReport) -> Result<()> {
    let mut edges = BTreeMap::new();
    for (name, node) in std::iter::once((&package.report.name, target)).chain(
        target
            .dependencies
            .iter()
            .map(|(name, node)| (name, node.as_ref())),
    ) {
        let direct = node
            .direct_dependencies
            .iter()
            .cloned()
            .chain(node.unix_runtime.then(|| unix::NAME.to_owned()))
            .collect();
        edges.insert(name.clone(), direct);
    }
    let mut lock = lockfile(&edges);
    if let Some(adapter) = unix::adapter(target) {
        // Ambiguous package IDs would need a version-qualified edge. No
        // migrated crate can masquerade as part of this fixed supply chain.
        let inventory = adapter
            .lock
            .parse::<toml::Value>()
            .map_err(|_| super::drift())?;
        for package in inventory
            .get("package")
            .and_then(toml::Value::as_array)
            .ok_or_else(super::drift)?
        {
            let name = package
                .get("name")
                .and_then(toml::Value::as_str)
                .ok_or_else(super::drift)?;
            if edges.contains_key(&name.replace('-', "_")) {
                return Err(invalid(
                    "a package conflicts with a locked Unix runtime dependency",
                ));
            }
        }
        let (_, packages) = adapter
            .lock
            .split_once("version = 4\n")
            .ok_or_else(super::drift)?;
        lock.push_str(packages);
        for &(path, content) in adapter.files {
            package.add(&format!("deps/crabsden_unix/{path}"), content.into());
        }
    }
    let base = package.file("Cargo.toml").ok_or_else(super::drift)?;
    let mut manifest = base
        .split_once("\n[dependencies]\n")
        .map_or(base, |(head, _)| head)
        .to_owned();
    add_paths(&mut manifest, "deps", target);
    package.add("Cargo.toml", manifest);
    package.add("Cargo.lock", lock);
    Ok(())
}

// Keep one report per library, even when several paths reach it. Resolve the
// recorded direct imports again on every compile, including harness builds.
impl TargetReport {
    pub(crate) fn library_order(&self) -> Result<Vec<&str>> {
        library_order(&self.direct_dependencies, self.dependencies.len(), |name| {
            self.dependencies
                .get(name)
                .map(|child| &child.direct_dependencies)
        })
    }
}

// Use the same dependency-first walk on input edges and on generated reports.
fn library_order<'a, D: IntoIterator<Item = &'a String>>(
    direct: D,
    total: usize,
    children: impl Fn(&str) -> Option<D>,
) -> Result<Vec<&'a str>> {
    fn visit<'a, D: IntoIterator<Item = &'a String>>(
        children: &impl Fn(&str) -> Option<D>,
        direct: D,
        visiting: &mut BTreeSet<&'a str>,
        done: &mut BTreeSet<&'a str>,
        order: &mut Vec<&'a str>,
    ) -> Result<()> {
        for child in direct {
            let name = child.as_str();
            if done.contains(name) {
                continue;
            }
            let library = children(name)
                .ok_or_else(|| invalid(format!("unknown library dependency {name}")))?;
            if !visiting.insert(name) {
                return Err(invalid(format!("cyclic dependency at {name}")));
            }
            visit(children, library, visiting, done, order)?;
            visiting.remove(name);
            done.insert(name);
            order.push(name);
        }
        Ok(())
    }
    let mut order = Vec::new();
    visit(
        &children,
        direct,
        &mut BTreeSet::new(),
        &mut BTreeSet::new(),
        &mut order,
    )?;
    if order.len() != total {
        return Err(invalid("every library must be reachable from the root"));
    }
    Ok(order)
}

fn bind(package: &Package, report: &mut TargetReport, direct: &BTreeSet<String>) -> Result<()> {
    let root = &report
        .files
        .get(&report.root)
        .ok_or_else(super::drift)?
        .output;
    for item in forward::parse(package.file(root).ok_or_else(super::drift)?)?.items {
        // A plain `extern crate dep;` or `use dep;` names the declared
        // crate itself. Reject local declarations and aliases hiding it.
        match &item {
            syn::Item::Mod(_)
            | syn::Item::Enum(_)
            | syn::Item::Struct(_)
            | syn::Item::Union(_)
            | syn::Item::Type(_)
            | syn::Item::Trait(_)
            | syn::Item::TraitAlias(_) => {}
            syn::Item::ExternCrate(ext) if ext.rename.is_some() => {}
            syn::Item::Use(import) if !matches!(import.tree, syn::UseTree::Name(_)) => {}
            _ => continue,
        }
        if let Some(name) = forward::defined_names(&item)
            .iter()
            .find(|name| direct.contains(*name))
        {
            return Err(invalid(format!("a root binding shadows dependency {name}")));
        }
    }
    report.direct_dependencies = direct.iter().cloned().collect();
    Ok(())
}

fn embed(
    files: &mut Vec<(String, String)>,
    alias: &str,
    library: &Package,
    target: &mut TargetReport,
    remaining: &mut usize,
) -> Result<()> {
    let edition = &target.edition;
    let prefix = format!("deps/{alias}");
    let mut manifest = format!(
        "[package]\nname = \"{alias}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\npublish = false\nautobins = false\nbuild = false\n\n[lints.rust]\nunsafe_code = \"forbid\"\n"
    );
    add_paths(&mut manifest, "..", target);
    files.push((format!("{prefix}/Cargo.toml"), manifest));
    for file in target.files.values_mut() {
        let source = library
            .file(&file.output)
            .ok_or_else(|| invalid("missing library projection"))?;
        *remaining = remaining
            .checked_sub(source.len())
            .ok_or_else(|| invalid("library projections exceed 64 MiB"))?;
        file.output = format!("{prefix}/{}", file.output);
        files.push((file.output.clone(), source.to_owned()));
    }
    Ok(())
}

fn direct_levels<'a>(
    direct: &'a BTreeSet<String>,
    exports: &'a BTreeMap<&str, reverse::LevelExports>,
) -> reverse::LevelImports<'a> {
    direct
        .iter()
        .map(|name| (name.as_str(), &exports[name.as_str()]))
        .collect()
}

// Unlike an ordinary per-crate shim, a TLS registry must have exactly one
// identity throughout a graph. Link it as a generated leaf library using
// the same manifest, digests and compiler checks as every source library.
fn runtime_library() -> Result<(Package, TargetReport)> {
    let text = tls_runtime::SUPPORT;
    let source = "src/lib.rs";
    let package = crate::package::rust_package(
        text,
        tls_runtime::CRATE,
        crate::Projection {
            rust: text.to_owned(),
            erasures: vec![],
        },
        Some(false),
        "2024",
    )?;
    let mut report = Input {
        base: PathBuf::new(),
        root: source.into(),
        edition: "2024".into(),
        binary: false,
    }
    .report();
    report.files.insert(
        source.into(),
        SourceReport {
            input_sha256: crate::package::digest(text),
            output: source.into(),
            generated_runtime: Some("thread-local"),
            ..SourceReport::default()
        },
    );
    Ok((package, report))
}

/// Project a Rattle target with explicitly named independent libraries.
/// Each library uses its own declared edition. The root alone can refer to
/// these dependencies, and Cargo resolves them entirely inside the output.
pub fn with_dependencies(
    input: &Path,
    name: &str,
    edition: Option<&str>,
    deps: &BTreeMap<String, PathBuf>,
) -> Result<Package> {
    let mut edges = BTreeMap::from([(name.to_owned(), deps.keys().cloned().collect())]);
    edges.extend(deps.keys().map(|key| (key.clone(), BTreeSet::new())));
    with_graph(input, name, edition, deps, &edges)
}

/// Project a closed local dependency graph. Each package, including every
/// leaf and the root, has one entry listing just its direct dependencies.
pub fn with_graph(
    input: &Path,
    name: &str,
    edition: Option<&str>,
    deps: &BTreeMap<String, PathBuf>,
    edges: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Package> {
    if deps.len() > MAX_DEPENDENCIES {
        return Err(invalid("expected at most 32 libraries"));
    }
    for alias in deps.keys() {
        valid_name(alias)?;
        if alias == name {
            return Err(invalid(
                "the target and its dependency must have distinct names",
            ));
        }
    }
    if edges.len() != deps.len() + 1
        || !edges.contains_key(name)
        || deps.keys().any(|key| !edges.contains_key(key))
    {
        return Err(invalid(
            "expected one dependency list per package including the root",
        ));
    }
    for (parent, children) in edges {
        for child in children {
            if !deps.contains_key(child) || child == parent {
                return Err(invalid(format!("invalid dependency {parent} -> {child}")));
            }
        }
    }
    if deps.is_empty() {
        return to_rust(input, name, edition);
    }
    let order = library_order(&edges[name], deps.len(), |alias| edges.get(alias))?;
    let entry = Loaded::read(input, edition)?;
    let mut shared_tls = entry.local_keys;
    let mut inputs = BTreeMap::new();
    let mut capacity = 96 * 1024 * 1024usize;
    for &alias in &order {
        let loaded = Loaded::read(&deps[alias], None).map_err(|mut error| {
            error.message = format!("dependency {alias}: {}", error.message);
            error
        })?;
        capacity = capacity
            .checked_sub(loaded.sources.values().map(String::len).sum())
            .ok_or_else(|| invalid("dependency sources exceed 96 MiB"))?;
        shared_tls |= loaded.local_keys;
        inputs.insert(alias, loaded);
    }
    let mut linked = edges.clone();
    let mut roots = BTreeSet::new();
    let mut files = Vec::new();
    let mut reports = BTreeMap::new();
    let mut obligations = Vec::new();
    let mut exports = BTreeMap::new();
    let mut remaining = MAX_LIBRARY_BYTES;
    if shared_tls {
        if linked
            .keys()
            .any(|key| key.eq_ignore_ascii_case(tls_runtime::CRATE) || key == "access")
        {
            return Err(invalid(
                "a dependency conflicts with the thread-local runtime",
            ));
        }
        for children in linked.values_mut() {
            children.insert(tls_runtime::CRATE.into());
        }
        linked.insert(tls_runtime::CRATE.into(), BTreeSet::new());
        let (runtime, mut report) = runtime_library()?;
        embed(
            &mut files,
            tls_runtime::CRATE,
            &runtime,
            &mut report,
            &mut remaining,
        )?;
        reports.insert(tls_runtime::CRATE.into(), Box::new(report));
    }
    for alias in order {
        let path = &deps[alias];
        // The final compile checks each embedded library (and its tests)
        // against its declared dependencies. Check those staged bytes once.
        let imports = direct_levels(&edges[alias], &exports);
        let (mut library, signatures) = project_loaded(
            inputs.remove(alias).ok_or_else(super::drift)?,
            alias,
            false,
            &imports,
            shared_tls,
        )
        .map_err(|mut error| {
            error.message = format!("dependency {alias}: {}", error.message);
            error
        })?;
        let mut report = library
            .report
            .crate_target
            .take()
            .ok_or_else(super::drift)?;
        if report.binary || !report.dependencies.is_empty() || library.file("src/lib.rs").is_none()
        {
            return Err(invalid(format!("{alias} must be a library")));
        }
        if !roots.insert(identity(path, &report)?) {
            return Err(invalid("a target was supplied more than once"));
        }
        bind(&library, &mut report, &linked[alias])?;
        if report.files.values().any(|f| {
            f.erasures.iter().any(|e| {
                matches!(
                    e.kind.as_str(),
                    "processor-clause"
                        | "named-marker"
                        | "named-scalar"
                        | "named-key"
                        | "named-writer"
                        | "unconditional-bound"
                        | "pin-borrow"
                        | "future-finish"
                        | "attribute:uses"
                        | "attribute:keyed_by"
                        | "derive:Drop"
                        | "level"
                        | "logic"
                        | "level-argument"
                )
            }) || f.thread_joins.is_some()
                || f.socket_imports.is_some()
                || !f.memory_edits.is_empty()
                || !f.thread_local_edits.is_empty()
                || f.stdio_adaptations.is_some()
                || f.collection_adaptations.is_some()
                || f.box_adaptations.is_some()
                || f.display_adaptations.is_some()
                || f.lane_adaptations.is_some()
                || f.environment_adaptations.is_some()
                || f.termination_adaptations.is_some()
                || f.maybe_nan_adaptations.is_some()
                || f.slot_adaptations.is_some()
                || f.dyn_trait_adaptations.is_some()
                || f.sync_adaptations.is_some()
        }) {
            obligations.extend(
                library
                    .report
                    .obligations
                    .iter()
                    .map(|message| format!("{alias}: {message}")),
            );
        }
        embed(&mut files, alias, &library, &mut report, &mut remaining)?;
        reports.insert(alias.to_owned(), Box::new(report));
        exports.insert(alias, signatures);
    }
    let imports = direct_levels(&edges[name], &exports);
    let (mut package, _) = project_loaded(entry, name, false, &imports, shared_tls)?;
    let mut target = package
        .report
        .crate_target
        .take()
        .ok_or_else(super::drift)?;
    bind(&package, &mut target, &linked[name])?;
    if !roots.insert(identity(input, &target)?) {
        return Err(invalid("a target was supplied more than once"));
    }
    target.dependencies = reports;
    package.report.obligations.extend(obligations);
    for (path, body) in files {
        package.add(&path, body);
    }
    publish(&mut package, &target)?;
    anneal::validate_set(package.report.artifacts.keys().map(String::as_str))
        .map_err(|_| invalid("conflicting or nonportable dependency paths"))?;
    package.report.crate_target = Some(target);
    package.report.obligations.push("Review each library version, erased contract and direct dependency. The generated workspace omits original build rules and any dependency outside the declared graph.".into());
    super::vector::guard(&package)?;
    super::environment::guard(&package)?;
    checks::compile(package)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::{Check, digest};
    use std::{fs, process::Command};

    fn fixture(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, body) in files {
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, body).unwrap();
        }
        dir
    }

    #[test]
    fn embedded_workspace_builds_locked_offline_without_original_manifests() {
        let main = fixture(&[
            (
                "src/main.rt",
                "mod app; fn main() { let _ = app::value(); }",
            ),
            (
                "src/app.rt",
                "pub fn value() -> u8 { zeta::plus_one(alpha::answer()) }",
            ),
        ]);
        let alpha_root = "mod child; pub fn answer() -> u8 ensures { ⊤ } { child::VALUE }";
        let alpha = fixture(&[
            ("src/lib.rt", alpha_root),
            ("src/child.rt", "pub const VALUE: u8 = 3;"),
            ("src/bin/extra.rs", "compile_error!(\"unrelated\");"),
            ("Cargo.toml", "invalid original manifest"),
            ("build.rs", "compile_error!(\"unexpected build script\");"),
        ]);
        let zeta = fixture(&[
            (
                "src/lib.rs",
                r#"#[path="parts/value.rs"] mod calc; pub use calc::plus_one;"#,
            ),
            (
                "src/parts/value.rs",
                "pub fn plus_one(v: u8) -> u8 { v + 1 }",
            ),
            ("BUILD.bazel", "    crate_edition = \"2021\",\n"),
        ]);
        let deps = BTreeMap::from([
            ("zeta".into(), zeta.path().to_owned()),
            ("alpha".into(), alpha.path().to_owned()),
        ]);
        let package = with_dependencies(main.path(), "sample", None, &deps).unwrap();
        assert!(matches!(package.report.check, Check::RustCompiled { .. }));
        let target = package.report.crate_target.as_ref().unwrap();
        assert_eq!(target.dependencies.len(), 2);
        let first = &target.dependencies["alpha"].files["src/lib.rt"];
        assert_eq!(first.input_sha256, digest(alpha_root));
        assert_eq!(first.output, "deps/alpha/src/lib.rs");
        assert_eq!(first.erasures.len(), 1);
        assert_eq!(target.dependencies["zeta"].edition, "2021");
        assert!(package.file("deps/alpha/src/child.rs").is_some());
        assert!(package.file("deps/zeta/src/parts/value.rs").is_some());
        for omitted in ["src/bin/extra.rs", "build.rs", "BUILD.bazel", "Cargo.lock"] {
            assert!(package.file(&format!("deps/alpha/{omitted}")).is_none());
        }
        let manifest = package.file("deps/alpha/Cargo.toml").unwrap();
        assert!(!manifest.contains("[workspace]") && !manifest.contains("[profile."));
        let lock = package.file("Cargo.lock").unwrap();
        assert!(lock.contains("dependencies = [\n \"alpha\",\n \"zeta\",\n]"));
        let output = tempfile::tempdir().unwrap();
        package.stage(output.path()).unwrap();
        let status = Command::new(env!("CARGO"))
            .current_dir(output.path())
            .env("CARGO_TARGET_DIR", output.path().join("target"))
            .args(["build", "--locked", "--offline"])
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        assert_eq!(
            fs::read_to_string(output.path().join("Cargo.lock")).unwrap(),
            lock
        );
    }

    #[test]
    fn rejects_shadowing_repeated_roots_and_nonlibrary_inputs() {
        let main = fixture(&[("src/lib.rt", "mod local {}")]);
        let library = fixture(&[("src/lib.rt", "pub fn value() {}")]);
        let binary = fixture(&[("src/main.rt", "fn main() {}")]);
        let ambiguous = fixture(&[("src/lib.rt", ""), ("src/main.rt", "fn main() {}")]);
        for (alias, path) in [
            ("sample", library.path()),
            ("local", library.path()),
            ("std", library.path()),
            ("../bad", library.path()),
            ("other", main.path()),
            ("ambiguous", ambiguous.path()),
            ("example", binary.path()),
        ] {
            let deps = BTreeMap::from([(alias.into(), path.to_owned())]);
            assert!(
                with_dependencies(main.path(), "sample", None, &deps).is_err(),
                "{alias}"
            );
        }
        let deps = BTreeMap::from([
            ("first".into(), library.path().to_owned()),
            ("second".into(), library.path().join("src/lib.rt")),
        ]);
        assert_eq!(
            with_dependencies(main.path(), "sample", None, &deps)
                .unwrap_err()
                .code,
            "crate-dependency"
        );
        #[cfg(unix)]
        {
            let alias = library.path().join("alias.rt");
            fs::hard_link(library.path().join("src/lib.rt"), &alias).unwrap();
            let mut repeated = deps;
            repeated.insert("second".into(), alias);
            assert_eq!(
                with_dependencies(main.path(), "sample", None, &repeated)
                    .unwrap_err()
                    .code,
                "crate-dependency"
            );
        }
    }

    #[test]
    fn every_library_must_compile_independently() {
        let main = fixture(&[("src/lib.rt", "")]);
        let other = fixture(&[("src/lib.rt", "pub fn value() -> u8 { 1 }")]);
        let dependent = fixture(&[("src/lib.rt", "pub fn f() -> u8 { other::value() }")]);
        let deps = BTreeMap::from([
            ("other".into(), other.path().to_owned()),
            ("dependent".into(), dependent.path().to_owned()),
        ]);
        let error = with_dependencies(main.path(), "sample", None, &deps).unwrap_err();
        assert_eq!(error.code, "rustc");
        assert!(error.message.contains("dependent"));
    }

    fn graph(rows: &[(&str, &[&str])]) -> BTreeMap<String, BTreeSet<String>> {
        rows.iter()
            .map(|(key, direct)| {
                (
                    key.to_string(),
                    direct.iter().map(|name| name.to_string()).collect(),
                )
            })
            .collect()
    }

    fn cargo_check(directory: &Path) -> std::process::Output {
        Command::new(env!("CARGO"))
            .current_dir(directory)
            .env("CARGO_TARGET_DIR", directory.join("target"))
            .args(["test", "--workspace", "--no-run", "--locked", "--offline"])
            .output()
            .unwrap()
    }

    #[test]
    fn diamond_links_one_shared_type_and_builds_all_harnesses_offline() {
        let input = fixture(&[
            ("src/main.rt", "fn main() { right::take(left::make()); }"),
            (
                "left/src/lib.rt",
                "pub fn make() -> shared::Item { shared::Item }
                #[test] fn check() { let _: shared::Item = make(); panic!(); }",
            ),
            ("right/src/lib.rt", "pub fn take(_: shared::Item) {}"),
            ("shared/src/lib.rt", "pub struct Item;"),
            ("shared/Cargo.toml", "invalid original manifest"),
            (
                "shared/build.rs",
                "compile_error!(\"unexpected build script\");",
            ),
        ]);
        let deps = ["left", "right", "shared"]
            .map(|name| (name.to_owned(), input.path().join(name)))
            .into();
        let edges = graph(&[
            ("driver", &["left", "right"]),
            ("left", &["shared"]),
            ("right", &["shared"]),
            ("shared", &[]),
        ]);
        let package = with_graph(input.path(), "driver", None, &deps, &edges).unwrap();
        let target = package.report.crate_target.as_ref().unwrap();
        assert_eq!(target.dependencies.len(), 3);
        assert_eq!(target.direct_dependencies, ["left", "right"]);
        assert_eq!(target.library_order().unwrap(), ["shared", "left", "right"]);
        assert!(!package.file("Cargo.toml").unwrap().contains("shared"));
        for parent in ["left", "right"] {
            let report = &target.dependencies[parent];
            assert!(report.dependencies.is_empty());
            assert_eq!(report.direct_dependencies, ["shared"]);
            let manifest = package.file(&format!("deps/{parent}/Cargo.toml")).unwrap();
            assert!(manifest.contains("shared = { path = \"../shared\" }"));
        }
        let lock = package.file("Cargo.lock").unwrap();
        assert_eq!(lock.matches("name = \"shared\"").count(), 1);
        let output = tempfile::tempdir().unwrap();
        package.stage(output.path()).unwrap();
        let build = cargo_check(output.path());
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        assert_eq!(
            fs::read_to_string(output.path().join("Cargo.lock")).unwrap(),
            lock
        );

        // A transitive crate is needed by rustc's linker, but neither a
        // normal path nor an explicit extern crate may give it to the root.
        for body in [
            "fn main() { let _ = shared::Item; }",
            "extern crate shared; fn main() { let _ = shared::Item; }",
            "fn main() {} #[test] fn bad() { let _ = shared::Item; }",
        ] {
            fs::write(input.path().join("src/main.rt"), body).unwrap();
            let error = with_graph(input.path(), "driver", None, &deps, &edges).unwrap_err();
            assert_eq!(
                error.code,
                if body.contains("#[test]") {
                    "rustc-test"
                } else {
                    "rustc"
                }
            );
            assert!(error.message.contains("shared"), "{error}");
            fs::write(output.path().join("src/main.rs"), body).unwrap();
            let rejected = cargo_check(output.path());
            assert!(!rejected.status.success());
            assert!(String::from_utf8_lossy(&rejected.stderr).contains("shared"));
        }
    }

    #[test]
    fn limits_apply_before_library_outputs_are_embedded() {
        let root = fixture(&[("src/lib.rt", "pub fn f<level u>() {}")]);
        let too_many = (0..=MAX_DEPENDENCIES)
            .map(|index| (format!("lib{index}"), root.path().to_owned()))
            .collect();
        let err = with_dependencies(root.path(), "driver", None, &too_many).unwrap_err();
        assert_eq!(err.code, "crate-dependency");
        assert!(err.message.contains("32 libraries"));

        let (mut library, _) =
            project_unchecked(root.path(), "unit", None, false, &BTreeMap::new()).unwrap();
        let mut report = library.report.crate_target.take().unwrap();
        let mut remaining = library.file("src/lib.rs").unwrap().len() - 1;
        let mut pending = Vec::new();
        let err = embed(&mut pending, "unit", &library, &mut report, &mut remaining).unwrap_err();
        assert_eq!(err.code, "crate-dependency");
        assert!(err.message.contains("64 MiB"));
        assert!(!pending.iter().any(|(path, _)| path.ends_with(".rs")));
    }

    #[test]
    fn rejects_incomplete_cyclic_unreachable_and_shadowed_graphs() {
        let input = fixture(&[
            ("src/lib.rt", ""),
            ("first/src/lib.rt", ""),
            ("second/src/lib.rt", ""),
        ]);
        let deps = ["first", "second"]
            .map(|name| (name.to_owned(), input.path().join(name)))
            .into();
        let valid = graph(&[
            ("driver", &["first"]),
            ("first", &["second"]),
            ("second", &[]),
        ]);
        let reject = |edges: &BTreeMap<String, BTreeSet<String>>| {
            let err = with_graph(input.path(), "driver", None, &deps, edges).unwrap_err();
            assert_eq!(err.code, "crate-dependency", "{err}");
        };
        for (parent, child) in [
            ("driver", "missing"),
            ("first", "driver"),
            ("first", "first"),
            ("second", "first"),
            ("extra", "first"),
        ] {
            let mut bad = valid.clone();
            bad.entry(parent.to_owned())
                .or_default()
                .insert(child.to_owned());
            reject(&bad);
        }
        let mut bad = valid.clone();
        bad.get_mut("first").unwrap().clear();
        reject(&bad);
        bad.remove("second");
        reject(&bad);
        for body in ["mod r#second {}", "mod local {} use local as second;"] {
            fs::write(input.path().join("first/src/lib.rt"), body).unwrap();
            reject(&valid);
        }
    }
}
