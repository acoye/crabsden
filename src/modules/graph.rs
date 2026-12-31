//! Read Cargo target declarations and Rust module syntax without invoking Cargo,
//! expanding macros, or evaluating configuration predicates.
use crate::{Diagnostic, Result, forward, package::io, project::read_source};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use syn::{Attribute, Item};

pub(crate) type ModuleId = Vec<String>;

// The main crate has the empty root. An imported package library starts
// with "::name", which cannot be the spelling of a Rust module identifier.
pub(super) fn root_depth(id: &[String]) -> usize {
    usize::from(id.first().is_some_and(|s| s.starts_with("::")))
}

pub(super) struct Context<'a> {
    pub main: &'a Graph,
    pub library: Option<(&'a str, &'a Graph)>,
    pub modules: BTreeMap<ModuleId, &'a Module>,
}

impl<'a> Context<'a> {
    pub fn new(main: &'a Graph, library: Option<(&'a str, &'a Graph)>) -> Self {
        let mut modules: BTreeMap<_, _> =
            main.modules.iter().map(|(id, m)| (id.clone(), m)).collect();
        if let Some((name, graph)) = library {
            for (id, m) in &graph.modules {
                let mut key = vec![format!("::{name}")];
                key.extend_from_slice(id);
                modules.insert(key, m);
            }
        }
        Self {
            main,
            library,
            modules,
        }
    }

    pub fn origin(&self, id: &[String]) -> &'a Graph {
        match self.library {
            Some((_, graph)) if root_depth(id) > 0 => graph,
            _ => self.main,
        }
    }

    pub fn module(&self, id: &[String]) -> Result<&'a Module> {
        self.origin(id).module(&id[root_depth(id)..])
    }
}

pub(crate) struct Module {
    pub(crate) file: PathBuf,
    pub(crate) items: Vec<Item>,
    pub(crate) attrs: Vec<Attribute>,
}

pub(crate) struct Graph {
    pub(crate) root: PathBuf,
    // An ordinary Cargo target may share sources with sibling directories
    // in the same package. Loose files and standalone tools stay rooted at
    // their declaring directory.
    package: Option<PathBuf>,
    pub(super) harness: bool,
    pub(crate) modules: BTreeMap<ModuleId, Module>,
    pub(crate) sources: BTreeMap<PathBuf, String>,
    failures: BTreeMap<ModuleId, Diagnostic>,
    // Inline modules share a file but cannot own its top-level declarations.
    owners: BTreeMap<PathBuf, Option<ModuleId>>,
}

const MAX_TARGETS: usize = 256;
const MAX_ENTRIES: usize = 4096;
const MAX_MODULES: usize = 4096;
const MAX_DEPTH: usize = 64;
const MAX_BYTES: usize = 32 * 1024 * 1024;

fn limit() -> Diagnostic {
    Diagnostic::new("module-limit", "source module discovery exceeded its limit")
}

fn unavailable() -> Diagnostic {
    Diagnostic::new(
        "module-source",
        "expected a unique, ordinary Rust module file",
    )
}

fn ambiguous() -> Diagnostic {
    Diagnostic::new(
        "module-ambiguous",
        "multiple possible Rust module definitions",
    )
}

fn package_root(path: &Path) -> Result<Option<&Path>> {
    for parent in path.ancestors().skip(1) {
        match fs::symlink_metadata(parent.join("Cargo.toml")) {
            Ok(_) => return Ok(Some(parent)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io(e)),
        }
    }
    Ok(None)
}

pub(crate) fn source_path(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path).map_err(io)?;
    if let Some(base) = package_root(&path)?
        && (base.is_symlink() || !exists_under(base, &path, false)?)
    {
        return Err(unavailable());
    }
    canonical_file(&path)
}

fn canonical_file(path: &Path) -> Result<PathBuf> {
    if path.extension().is_none_or(|x| x != "rs")
        || !fs::symlink_metadata(path).map_err(io)?.is_file()
    {
        return Err(unavailable());
    }
    path.canonicalize().map_err(io)
}

// Only descend through ordinary directories. In particular canonicalizing an
// unchecked #[path] first would mask symlinks and ".." in untrusted source.
fn exists_under(base: &Path, path: &Path, directory: bool) -> Result<bool> {
    let relative = path.strip_prefix(base).map_err(|_| unavailable())?;
    let mut current = base.to_owned();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(unavailable());
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.is_symlink() => {
                return Err(Diagnostic::new("symlink", "refusing a linked module path"));
            }
            Ok(meta) if current == path => {
                return Ok(if directory {
                    meta.is_dir()
                } else {
                    meta.is_file()
                });
            }
            Ok(meta) if !meta.is_dir() => return Ok(false),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(io(e)),
        }
    }
    Ok(false)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Manifest {
    package: Package,
    lib: Option<Target>,
    bin: Vec<Target>,
    test: Vec<Target>,
    example: Vec<Target>,
    bench: Vec<Target>,
    #[serde(flatten)]
    dependencies: Dependencies,
    target: BTreeMap<String, Dependencies>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Dependencies {
    dependencies: BTreeMap<String, serde::de::IgnoredAny>,
    #[serde(rename = "dev-dependencies", alias = "dev_dependencies")]
    dev: BTreeMap<String, serde::de::IgnoredAny>,
}

impl Dependencies {
    fn shadows(&self, name: &str) -> bool {
        self.dependencies
            .keys()
            .chain(self.dev.keys())
            .any(|dependency| dependency.replace('-', "_") == name)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Package {
    name: String,
    edition: Option<toml::Value>,
    build: Option<toml::Value>,
    autolib: Option<bool>,
    autobins: Option<bool>,
    autotests: Option<bool>,
    autoexamples: Option<bool>,
    autobenches: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Target {
    name: Option<String>,
    path: Option<PathBuf>,
    edition: Option<String>,
    #[serde(rename = "proc-macro", alias = "proc_macro")]
    proc_macro: bool,
    #[serde(rename = "crate-type", alias = "crate_type")]
    crate_type: Vec<String>,
}

#[derive(Default)]
pub(super) struct Targets {
    pub roots: BTreeSet<PathBuf>,
    pub scripts: BTreeSet<PathBuf>,
    pub manifest_sha256: String,
    package: Option<PathBuf>,
    build: Option<PathBuf>,
    tests: BTreeSet<PathBuf>,
    library: Option<(String, PathBuf)>,
}

impl Targets {
    pub fn package(&self, root: &Path) -> Option<&Path> {
        self.package
            .as_deref()
            .filter(|_| !self.scripts.contains(root))
    }

    pub fn test_library(&self, root: &Path) -> Option<(&str, &Path)> {
        let (name, path) = self.library.as_ref()?;
        (self.tests.contains(root) && path != root).then_some((name, path))
    }
}

/// Find potential owners, leaving actual membership to the module graph.
/// A loose file without a manifest is itself a possible crate root.
pub(super) fn candidates(path: &Path) -> Result<Targets> {
    let source = source_path(path)?;
    let Some(base) = package_root(&source)? else {
        return Ok(Targets {
            roots: BTreeSet::from([source]),
            ..Targets::default()
        });
    };
    let text = read_source(&base.join("Cargo.toml"))?;
    let manifest: Manifest = toml::from_str(&text).map_err(|_| {
        Diagnostic::new("module-manifest", "cannot parse Cargo target declarations")
    })?;
    let mut result = Targets {
        manifest_sha256: crate::package::digest(&text),
        ..Targets::default()
    };
    let mut add = |relative: &Path, test: bool| -> Result<()> {
        let path = base.join(relative);
        if relative.is_relative()
            && path.extension().is_some_and(|x| x == "rs")
            && exists_under(base, &path, false).unwrap_or(false)
        {
            if !result.roots.insert(path.clone()) {
                // A shared root does not identify a unique integration target.
                result.tests.remove(&path);
            } else if test {
                result.tests.insert(path);
            }
            if result.roots.len() > MAX_TARGETS {
                return Err(limit());
            }
        }
        Ok(())
    };
    let package = manifest.package;
    result.package = (!package.name.is_empty()).then(|| base.to_owned());
    result.build = package
        .build
        .as_ref()
        .and_then(toml::Value::as_str)
        .map(|p| base.join(p));
    if manifest.lib.is_some() || package.autolib != Some(false) {
        let lib = manifest.lib.unwrap_or_default();
        let path = lib.path.as_deref().unwrap_or(Path::new("src/lib.rs"));
        add(path, false)?;
        let name = lib.name.unwrap_or_else(|| package.name.replace('-', "_"));
        if !package.name.is_empty()
            // This edge relies on the 2018 extern prelude. Inherited
            // editions and target overrides need their own resolution.
            && matches!(package.edition.as_ref().and_then(toml::Value::as_str), Some("2018" | "2021" | "2024"))
            && lib.edition.is_none()
            && manifest.test.iter().all(|target| target.edition.is_none())
            && !lib.proc_macro
            && !lib.crate_type.iter().any(|ty| ty == "proc-macro")
            && (lib.crate_type.is_empty()
                || lib
                    .crate_type
                    .iter()
                    .any(|ty| matches!(ty.as_str(), "lib" | "rlib" | "dylib")))
            && !matches!(name.as_str(), "core" | "alloc" | "std")
            && !manifest.dependencies.shadows(&name)
            && !manifest.target.values().any(|deps| deps.shadows(&name))
            && syn::parse_str::<syn::Ident>(&name).is_ok()
        {
            result.library = Some((name, base.join(path)));
        }
    }
    for (dir, auto, targets) in [
        ("src/bin", package.autobins, manifest.bin),
        ("tests", package.autotests, manifest.test),
        ("examples", package.autoexamples, manifest.example),
        ("benches", package.autobenches, manifest.bench),
    ] {
        if targets.len() > MAX_TARGETS {
            return Err(limit());
        }
        for target in &targets {
            if let Some(path) = &target.path {
                add(path, dir == "tests")?;
            }
        }
        if auto == Some(false) && targets.iter().all(|target| target.path.is_some()) {
            continue;
        }
        let inferred = |name: &str| match targets.iter().find(|t| t.name.as_deref() == Some(name)) {
            Some(t) => t.path.is_none(),
            None => auto != Some(false),
        };
        if dir == "src/bin" && inferred(&package.name) {
            add(Path::new("src/main.rs"), false)?;
        }
        let folder = base.join(dir);
        if !exists_under(base, &folder, true).unwrap_or(false) {
            continue;
        }
        for (index, entry) in fs::read_dir(folder).map_err(io)?.enumerate() {
            if index >= MAX_ENTRIES {
                return Err(limit());
            }
            let entry = entry.map_err(io)?;
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|n| !n.starts_with('.')) else {
                continue;
            };
            let relative = Path::new(dir).join(name);
            if entry.file_type().map_err(io)?.is_dir() {
                if inferred(name) {
                    add(&relative.join("main.rs"), dir == "tests")?;
                }
            } else if name.strip_suffix(".rs").is_some_and(inferred) {
                add(&relative, dir == "tests")?;
            }
        }
    }
    if result
        .library
        .as_ref()
        .is_some_and(|(_, path)| !result.roots.contains(path))
    {
        result.library = None;
    }
    Ok(result)
}

// A standalone program can own sibling and descendant files via ordinary
// mod declarations. Inspect only possible ancestor directories, never a
// repository walk or a textual search for main in comments or nested scopes.
#[derive(Default)]
pub(super) struct Scripts(BTreeMap<PathBuf, ScriptDir>);

#[derive(Default)]
struct ScriptDir {
    entries: usize,
    bytes: usize,
    roots: Vec<PathBuf>,
}

fn standalone(items: &[Item]) -> bool {
    let mut mains = items.iter().filter_map(|item| match item {
        Item::Fn(f) if forward::name(&f.sig.ident) == "main" => Some(f),
        _ => None,
    });
    let Some(f) = mains.next() else { return false };
    mains.next().is_none()
        && f.sig.inputs.is_empty()
        && f.sig.generics == syn::Generics::default()
        && f.sig.variadic.is_none()
        && f.sig.unsafety.is_none()
        && f.sig.asyncness.is_none()
        && f.sig.constness.is_none()
        && f.sig.abi.is_none()
        && f.attrs.iter().all(|attr| {
            attr.path().get_ident().is_some_and(|id| {
                matches!(
                    forward::name(id).as_str(),
                    "allow" | "warn" | "deny" | "forbid" | "expect" | "doc"
                )
            })
        })
}

impl ScriptDir {
    fn scan(dir: &Path) -> Result<Self> {
        let mut found = Self::default();
        for entry in fs::read_dir(dir).map_err(io)? {
            found.entries += 1;
            if found.entries > MAX_ENTRIES {
                return Err(limit());
            }
            let entry = entry.map_err(io)?;
            let path = entry.path();
            if path.extension().is_none_or(|x| x != "rs")
                || entry.file_name().to_string_lossy().starts_with('.')
                || entry.file_name() == "build.rs"
                || !entry.file_type().map_err(io)?.is_file()
            {
                continue;
            }
            let Ok(source) = read_source(&path) else {
                continue;
            };
            found.bytes += source.len();
            if found.bytes > MAX_BYTES {
                return Err(limit());
            }
            if source.contains("main")
                && forward::parse(&source).is_ok_and(|f| standalone(&f.items))
            {
                found.roots.push(path);
            }
        }
        Ok(found)
    }
}

impl Scripts {
    pub fn extend(&mut self, source: &Path, targets: &mut Targets) -> Result<()> {
        let Some(base) = package_root(source)? else {
            return Ok(());
        };
        let relative = source.strip_prefix(base).map_err(|_| unavailable())?;
        // Do not turn a disabled Cargo target or an orphan in a target tree
        // into an independent script. Build scripts are never inferred.
        if ["src", "tests", "examples", "benches"]
            .iter()
            .any(|dir| relative.starts_with(dir))
            || targets
                .build
                .as_ref()
                .is_some_and(|path| exists_under(base, path, false).is_err())
        {
            return Ok(());
        }
        let mut entries = MAX_ENTRIES;
        let mut bytes = MAX_BYTES;
        for dir in source
            .ancestors()
            .skip(1)
            .take_while(|d| d.starts_with(base))
        {
            if !self.0.contains_key(dir) {
                self.0.insert(dir.to_owned(), ScriptDir::scan(dir)?);
            }
            let scan = &self.0[dir];
            entries = entries.checked_sub(scan.entries).ok_or_else(limit)?;
            bytes = bytes.checked_sub(scan.bytes).ok_or_else(limit)?;
            for root in &scan.roots {
                if targets.build.as_ref() != Some(root) && targets.roots.insert(root.clone()) {
                    targets.scripts.insert(root.clone());
                }
                if targets.roots.len() > MAX_TARGETS {
                    return Err(limit());
                }
            }
        }
        Ok(())
    }
}

impl Graph {
    pub(super) fn has_unresolved_modules(&self) -> bool {
        !self.failures.is_empty()
    }

    pub(super) fn standalone(&self) -> bool {
        self.module(&[]).is_ok_and(|root| standalone(&root.items))
    }

    pub(crate) fn locate(&self, path: &Path) -> Result<Option<ModuleId>> {
        match self.owners.get(&source_path(path)?) {
            Some(Some(id)) => Ok(Some(id.clone())),
            Some(None) => Err(ambiguous()),
            None => Ok(None),
        }
    }

    pub(crate) fn module(&self, id: &[String]) -> Result<&Module> {
        self.modules.get(id).ok_or_else(|| {
            (1..=id.len())
                .rev()
                .find_map(|n| self.failures.get(&id[..n]))
                .cloned()
                .unwrap_or_else(unavailable)
        })
    }
}

// For "mod child;" inside foo.rs Rust searches foo/, but a #[path]
// declaration in that same file is relative to the containing directory.
struct Scope {
    module: Module,
    children: PathBuf,
    overrides: PathBuf,
}

fn unconditional(attrs: &[Attribute]) -> Result<()> {
    if attrs
        .iter()
        .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
    {
        return Err(Diagnostic::new(
            "module-cfg",
            "conditional modules require configuration evaluation",
        ));
    }
    Ok(())
}

fn file_scope(
    graph: &mut Graph,
    id: &ModuleId,
    file: PathBuf,
    children: PathBuf,
    mut attrs: Vec<Attribute>,
    budget: &mut usize,
) -> Result<Scope> {
    // Two #[path] declarations may load one source under distinct names.
    // Parse the same snapshot both times and charge both ASTs to the budget.
    let source = match graph.sources.get(&file) {
        Some(source) => source.clone(),
        None => read_source(&file)?,
    };
    *budget = budget.checked_sub(source.len()).ok_or_else(limit)?;
    let parsed = forward::parse(&source)?;
    unconditional(&parsed.attrs)?;
    attrs.extend(parsed.attrs);
    graph
        .owners
        .entry(file.clone())
        .and_modify(|v| *v = None)
        .or_insert_with(|| Some(id.clone()));
    graph.sources.insert(file.clone(), source);
    let overrides = file.parent().ok_or_else(unavailable)?.to_owned();
    Ok(Scope {
        module: Module {
            file,
            items: parsed.items,
            attrs,
        },
        children,
        overrides,
    })
}

fn module_path(attrs: &[Attribute]) -> Result<Option<PathBuf>> {
    let mut paths = attrs.iter().filter(|a| a.path().is_ident("path"));
    let Some(attr) = paths.next() else {
        return Ok(None);
    };
    if paths.next().is_some() {
        return Err(ambiguous());
    }
    if let syn::Meta::NameValue(value) = &attr.meta
        && let syn::Expr::Lit(expr) = &value.value
        && let syn::Lit::Str(literal) = &expr.lit
    {
        let path = PathBuf::from(literal.value());
        if path.is_relative() && path.extension().is_some_and(|ext| ext == "rs") {
            return Ok(Some(path));
        }
    }
    Err(invalid_path())
}

fn invalid_path() -> Diagnostic {
    Diagnostic::new(
        "module-path",
        "expected a literal relative Rust source path within the source boundary",
    )
}

fn override_file(graph: &Graph, parent: &Scope, path: &Path) -> Result<PathBuf> {
    let mut directory = parent.overrides.clone();
    let mut rest = path.components().peekable();
    // Only climb from a known file's own directory. Never cancel a path
    // component against '..' as it could be missing or a symlink.
    while rest.peek() == Some(&Component::ParentDir) {
        let package = graph.package.as_deref().ok_or_else(invalid_path)?;
        if parent.module.file.parent() != Some(&parent.overrides)
            || directory == package
            || !directory.pop()
            || !directory.starts_with(package)
        {
            return Err(invalid_path());
        }
        rest.next();
    }
    for component in rest {
        match component {
            Component::Normal(part) => directory.push(part),
            Component::CurDir => (),
            _ => return Err(invalid_path()),
        }
    }
    Ok(directory)
}

fn child_scope(
    graph: &mut Graph,
    id: &ModuleId,
    parent: &Scope,
    item: &mut syn::ItemMod,
    budget: &mut usize,
) -> Result<Scope> {
    // Keep the gate on every retained item. Only an external declaration
    // with one exact positive predicate can add an owner in a test harness.
    let mut conditions = item
        .attrs
        .iter()
        .filter(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"));
    if !(graph.harness
        && item.content.is_none()
        && conditions.next().and_then(forward::test_cfg) == Some(true)
        && conditions.next().is_none())
    {
        unconditional(&item.attrs)?;
    }
    let path = module_path(&item.attrs)?;
    let name = forward::name(&item.ident);
    let children = parent.children.join(&name);
    if let Some((_, items)) = item.content.take() {
        if path.is_some() {
            return Err(Diagnostic::new(
                "module-path",
                "inline module path overrides are unsupported",
            ));
        }
        return Ok(Scope {
            module: Module {
                file: parent.module.file.clone(),
                attrs: item.attrs.clone(),
                items,
            },
            overrides: children.clone(),
            children,
        });
    }
    let base = graph
        .package
        .as_deref()
        .or_else(|| graph.root.parent())
        .ok_or_else(unavailable)?;
    let (file, children) = if let Some(path) = path {
        let file = override_file(graph, parent, &path)?;
        if !exists_under(base, &file, false)? {
            return Err(unavailable());
        }
        let directory = file.parent().ok_or_else(unavailable)?.to_owned();
        (file, directory)
    } else {
        let flat = parent.children.join(format!("{name}.rs"));
        let nested = children.join("mod.rs");
        let file = match (
            exists_under(base, &flat, false)?,
            exists_under(base, &nested, false)?,
        ) {
            (true, false) => flat,
            (false, true) => nested,
            (false, false) => return Err(unavailable()),
            (true, true) => return Err(ambiguous()),
        };
        (file, children)
    };
    let file = canonical_file(&file)?;
    if !file.starts_with(base) || (graph.package.is_some() && package_root(&file)? != Some(base)) {
        return Err(invalid_path());
    }
    if parent.module.file == file
        || (0..id.len()).any(|n| graph.modules.get(&id[..n]).is_some_and(|m| m.file == file))
    {
        return Err(Diagnostic::new(
            "module-cycle",
            "recursive source file inclusion",
        ));
    }
    let mut attrs = item.attrs.clone();
    attrs.retain(|a| !a.path().is_ident("path"));
    file_scope(graph, id, file, children, attrs, budget)
}

#[cfg(test)]
pub(crate) fn load_root(root: &Path) -> Result<Graph> {
    load(root, false, None)
}

/// Keep failures attached to their declaration. An unrelated missing module
/// should not prevent a slice, but resolving through it must never guess.
pub(super) fn load(root: &Path, harness: bool, package: Option<&Path>) -> Result<Graph> {
    let root = source_path(root)?;
    if package.is_some() && package_root(&root)? != package {
        return Err(invalid_path());
    }
    let directory = root.parent().ok_or_else(unavailable)?.to_owned();
    let mut graph = Graph {
        root: root.clone(),
        package: package.map(Path::to_owned),
        harness,
        modules: BTreeMap::new(),
        sources: BTreeMap::new(),
        failures: BTreeMap::new(),
        owners: BTreeMap::new(),
    };
    let mut budget = MAX_BYTES;
    let id = Vec::new();
    let scope = file_scope(&mut graph, &id, root, directory, vec![], &mut budget)?;
    let mut pending = vec![(id, scope)];
    let mut remaining = MAX_MODULES;
    while let Some((id, mut scope)) = pending.pop() {
        let mut items = std::mem::take(&mut scope.module.items);
        let mut declarations = BTreeMap::new();
        for item in &mut items {
            if let Item::Mod(item) = item {
                remaining = remaining.checked_sub(1).ok_or_else(limit)?;
                declarations
                    .entry(forward::name(&item.ident))
                    .and_modify(|value| *value = None)
                    .or_insert(Some(item));
            }
        }
        for (name, declaration) in declarations {
            let mut child = id.clone();
            child.push(name);
            if child.len() > MAX_DEPTH {
                return Err(limit());
            }
            let result = declaration
                .ok_or_else(ambiguous)
                .and_then(|item| child_scope(&mut graph, &child, &scope, item, &mut budget));
            match result {
                Ok(child_scope) => pending.push((child, child_scope)),
                Err(error) if error.code == "module-limit" => return Err(error),
                Err(error) => {
                    graph.failures.insert(child, error);
                }
            }
        }
        scope.module.items = items;
        graph.modules.insert(id, scope.module);
    }
    Ok(graph)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn fixture(files: &[(&str, &str)]) -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, source) in files {
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, source).unwrap();
        }
        dir
    }

    fn failure(graph: &Graph, name: &str) -> &'static str {
        graph.module(&[name.into()]).err().unwrap().code
    }

    #[test]
    fn resolves_nested_declarations_and_preserves_source_spans() {
        let dir = fixture(&[
            ("Cargo.toml", "[package]\nname = 'sample'"),
            ("src/lib.rs", "pub mod r#type;"),
            ("src/type.rs", "mod nested;"),
            ("src/type/nested/mod.rs", "pub mod inline { mod leaf; }"),
            (
                "src/type/nested/inline/leaf.rs",
                "#![allow(dead_code)]\nfn value() {}",
            ),
        ]);
        let root = dir.path().join("src/lib.rs");
        let leaf = dir.path().join("src/type/nested/inline/leaf.rs");
        assert_eq!(
            candidates(&leaf).unwrap().roots,
            BTreeSet::from([root.canonicalize().unwrap()])
        );
        let graph = load_root(&root).unwrap();
        let id = graph.locate(&leaf).unwrap().unwrap();
        assert_eq!(id, ["type", "nested", "inline", "leaf"]);
        assert_eq!(graph.sources.len(), 4);
        assert_eq!(graph.modules.len(), 5);
        let module = graph.module(&id).unwrap();
        assert_eq!(module.attrs.len(), 1);
        let Item::Fn(f) = &module.items[0] else {
            panic!("expected function")
        };
        assert_eq!(f.sig.ident.span().start().line, 2);
    }

    #[test]
    fn targets_are_bounded_by_nearest_manifest_and_auto_flags() {
        let dir = fixture(&[
            ("Cargo.toml", "[workspace]"),
            ("src/lib.rs", ""),
            (
                "member/Cargo.toml",
                "[package]\nname='app'\nautotests=false\n[lib]\npath='custom.rs'\n[[bin]]\nname='extra'\npath='tool.rs'\n[[test]]\nname='only'",
            ),
            ("member/custom.rs", ""),
            ("member/src/lib.rs", ""),
            ("member/src/main.rs", ""),
            ("member/src/bin/run/main.rs", ""),
            ("member/src/bin/extra.rs", ""),
            ("member/tests/only.rs", ""),
            ("member/tests/other.rs", ""),
            ("member/tool.rs", ""),
        ]);
        let base = dir.path().join("member").canonicalize().unwrap();
        let roots = candidates(&base.join("src/main.rs"))
            .unwrap()
            .roots
            .into_iter()
            .collect::<Vec<_>>();
        assert_eq!(
            roots,
            [
                "custom.rs",
                "src/bin/run/main.rs",
                "src/main.rs",
                "tests/only.rs",
                "tool.rs"
            ]
            .map(|p| base.join(p))
        );
    }

    #[test]
    fn path_overrides_are_relative_to_the_declaring_file() {
        let dir = fixture(&[
            ("lib.rs", "mod outer;"),
            ("outer.rs", r#"#[path="support/inner.rs"] mod renamed;"#),
            ("support/inner.rs", "mod child;"),
            ("support/child.rs", ""),
        ]);
        let graph = load_root(&dir.path().join("lib.rs")).unwrap();
        let child = graph
            .locate(&dir.path().join("support/child.rs"))
            .unwrap()
            .unwrap();
        assert_eq!(child, ["outer", "renamed", "child"]);
        assert!(graph.module(&child[..2]).unwrap().attrs.is_empty());
    }

    #[test]
    fn unresolved_branches_do_not_hide_independent_modules() {
        let dir = fixture(&[
            (
                "src/lib.rs",
                r#"
                mod ok {} mod absent; mod both; mod duplicate {} mod duplicate;
                #[cfg(test)] mod gated;
                #[cfg_attr(test, path="a.rs")] mod uncertain;
                #[path="../outside.rs"] mod escape;
                #[path=concat!("a", ".rs")] mod generated;
                #[path="lib.rs"] mod recursive;
                mod bad;
            "#,
            ),
            ("src/both.rs", ""),
            ("src/both/mod.rs", ""),
            ("src/gated.rs", ""),
            ("outside.rs", ""),
            ("src/bad.rs", "fn {"),
        ]);
        let graph = load_root(&dir.path().join("src/lib.rs")).unwrap();
        assert_eq!(graph.sources.len(), 1);
        assert!(graph.module(&["ok".into()]).is_ok());
        for (name, code) in [
            ("absent", "module-source"),
            ("both", "module-ambiguous"),
            ("duplicate", "module-ambiguous"),
            ("gated", "module-cfg"),
            ("uncertain", "module-cfg"),
            ("escape", "module-path"),
            ("generated", "module-path"),
            ("recursive", "module-cycle"),
            ("bad", "rust-syntax"),
        ] {
            assert_eq!(failure(&graph, name), code, "{name}");
        }
    }

    #[test]
    fn repeated_file_needs_qualified_selection() {
        let dir = fixture(&[
            ("lib.rs", r#"mod one; #[path="one.rs"] mod two;"#),
            ("one.rs", "fn value() {}"),
        ]);
        let graph = load_root(&dir.path().join("lib.rs")).unwrap();
        assert_eq!(
            graph.locate(&dir.path().join("one.rs")).unwrap_err().code,
            "module-ambiguous"
        );
        assert!(graph.module(&["two".into()]).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn links_cannot_supply_a_module_or_its_directory() {
        use std::os::unix::fs::symlink;
        let dir = fixture(&[
            ("Cargo.toml", "[package]\nname='sample'"),
            ("src/lib.rs", "mod nested; mod flat;"),
            ("other/mod.rs", ""),
        ]);
        let base = dir.path();
        symlink(base.join("other"), base.join("src/nested")).unwrap();
        symlink(base.join("other/mod.rs"), base.join("src/flat.rs")).unwrap();
        let graph = load_root(&base.join("src/lib.rs")).unwrap();
        for name in ["flat", "nested"] {
            assert_eq!(failure(&graph, name), "symlink");
        }
        assert!(candidates(&base.join("src/nested/mod.rs")).is_err());
        assert_eq!(graph.sources.len(), 1);
    }
}
