//! Snapshot a complete, explicitly declared module tree. Never enumerate the
//! source directory or expand a macro to discover additional files.
use crate::{Diagnostic, Result, forward, reverse};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use syn::{Attribute, Item, visit::Visit};

mod links;

#[cfg(test)]
mod tests;

const MAX_FILE: usize = 8 * 1024 * 1024;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_MODULES: usize = 4096;
const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Language {
    Rust,
    Rattle,
}

fn limit() -> Diagnostic {
    Diagnostic::new("module-limit", "source module discovery exceeded its limit")
}

fn ambiguous() -> Diagnostic {
    Diagnostic::new("module-ambiguous", "multiple possible module definitions")
}

fn bad_path() -> Diagnostic {
    Diagnostic::new(
        "module-path",
        "expected a literal, portable relative source path inside the module directory",
    )
}

fn conditional() -> Diagnostic {
    Diagnostic::new(
        "module-cfg",
        "conditional module discovery requires an explicit configuration",
    )
}

fn gated(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path()
            .get_ident()
            .is_some_and(|id| matches!(forward::name(id).as_str(), "cfg" | "cfg_attr"))
            && forward::test_cfg(a).is_none()
    })
}

fn module_path(attrs: &[Attribute]) -> Result<Option<PathBuf>> {
    let mut paths = attrs.iter().filter(|a| {
        a.path()
            .get_ident()
            .is_some_and(|id| forward::name(id) == "path")
    });
    let Some(attr) = paths.next() else {
        return Ok(None);
    };
    if paths.next().is_some() {
        return Err(ambiguous());
    }
    if attr.path().is_ident("path")
        && matches!(attr.style, syn::AttrStyle::Outer)
        && let syn::Meta::NameValue(value) = &attr.meta
        && let syn::Expr::Lit(expr) = &value.value
        && let syn::Lit::Str(literal) = &expr.lit
        && literal.suffix().is_empty()
        && valid_path(&literal.value(), Language::Rust)
    {
        return Ok(Some(PathBuf::from(literal.value())));
    }
    Err(bad_path())
}

// Block-local declarations have different lookup rules. Do not silently
// return an incomplete tree if a function or constant uses one.
#[derive(Default)]
struct LocalModule(bool);

impl<'ast> Visit<'ast> for LocalModule {
    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        if node.content.is_none() {
            self.0 = true;
        } else {
            syn::visit::visit_item_mod(self, node);
        }
    }
}

enum Location {
    // User-selected root or #[path]. Never follow explicit source links.
    Explicit(PathBuf),
    // Like Explicit, but a conventional library root from a resolved label.
    Dependency(PathBuf),
    // foo.rs, foo/mod.rs and (in Rattle) foo.rt all own the directory foo/.
    Named(PathBuf),
}

struct Scope<'a> {
    children: &'a Path,
    // At file scope, #[path] is relative to the containing file even in foo.rs.
    overrides: Option<&'a Path>,
    depth: usize,
    gated: bool,
    rust_dialect: bool,
}

struct Pending {
    location: Location,
    depth: usize,
    rust_dialect: bool,
}

// Only called on .rt syntax after the attribute validator has accepted
// #![dialect(Rust)]. A .rs file's implicit choice ends at the file boundary.
fn picks_rust(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| a.path().is_ident("dialect"))
}

fn declarations(
    items: &[Item],
    scope: Scope<'_>,
    remaining: &mut usize,
    pending: &mut Vec<Pending>,
) -> Result<()> {
    let mut names = BTreeSet::new();
    for item in items {
        let Item::Mod(module) = item else {
            let mut local = LocalModule::default();
            local.visit_item(item);
            if local.0 {
                return Err(Diagnostic::new(
                    "module-scope",
                    "out-of-line modules in blocks are unsupported",
                ));
            }
            continue;
        };
        *remaining = remaining.checked_sub(1).ok_or_else(limit)?;
        let depth = scope.depth + 1;
        if depth > MAX_DEPTH {
            return Err(limit());
        }
        let name = forward::name(&module.ident);
        // Bound each component before copying a long inline prefix into
        // many pending declarations. The eventual full paths are checked too.
        if name.len() > 255 {
            return Err(bad_path());
        }
        if !names.insert(name.clone()) {
            return Err(ambiguous());
        }
        let path = module_path(&module.attrs)?;
        let gated = scope.gated || gated(&module.attrs);
        let children = scope.children.join(name);
        if let Some((_, items)) = &module.content {
            if path.is_some() {
                return Err(bad_path());
            }
            declarations(
                items,
                Scope {
                    children: &children,
                    overrides: scope.overrides.map(|_| children.as_path()),
                    depth,
                    gated,
                    rust_dialect: scope.rust_dialect
                        || (scope.overrides.is_none() && picks_rust(&module.attrs)),
                },
                remaining,
                pending,
            )?;
        } else {
            if gated {
                return Err(conditional());
            }
            let location = match path {
                Some(path) => Location::Explicit(scope.overrides.ok_or_else(bad_path)?.join(path)),
                None => Location::Named(children),
            };
            pending.push(Pending {
                location,
                depth,
                rust_dialect: scope.rust_dialect,
            });
        }
    }
    Ok(())
}

struct Source {
    path: PathBuf,
    file: File,
    children: PathBuf,
}

impl Location {
    fn resolve(
        self,
        base: &Path,
        language: Language,
        links: Option<&mut BTreeMap<String, String>>,
    ) -> Result<Source> {
        let mut links = links.filter(|_| !matches!(self, Self::Explicit(_)));
        let mut found = None;
        let mut candidate = |path: PathBuf, children: &Path| -> Result<()> {
            let name = path.to_str().ok_or_else(bad_path)?;
            if !valid_path(name, language) {
                return Err(bad_path());
            }
            if let Some(file) = links::open(base, name, links.as_deref_mut())? {
                if found.is_some() {
                    return Err(ambiguous());
                }
                found = Some(Source {
                    path,
                    file,
                    children: children.to_owned(),
                });
            }
            Ok(())
        };
        let requested = match &self {
            Self::Explicit(path) | Self::Dependency(path) => {
                candidate(path.clone(), path.parent().ok_or_else(bad_path)?)?;
                path
            }
            Self::Named(dir) => {
                if language == Language::Rattle {
                    candidate(dir.with_extension("rt"), dir)?;
                }
                candidate(dir.with_extension("rs"), dir)?;
                candidate(dir.join("mod.rs"), dir)?;
                dir
            }
        };
        found.ok_or_else(|| {
            Diagnostic::new(
                "module-source",
                format!("missing module source for {}", requested.display()),
            )
        })
    }
}

fn snapshot(file: File, remaining: &mut usize) -> Result<String> {
    let metadata = file.metadata().map_err(crate::package::io)?;
    if !metadata.is_file() {
        return Err(Diagnostic::new(
            "module-source",
            "expected a regular source file",
        ));
    }
    let bytes = MAX_FILE.min(*remaining);
    if metadata.len() > bytes as u64 {
        return Err(limit());
    }
    let mut text = String::new();
    file.take(bytes as u64 + 1)
        .read_to_string(&mut text)
        .map_err(crate::package::io)?;
    if text.len() > bytes {
        return Err(limit());
    }
    *remaining -= text.len();
    Ok(text)
}

enum Step {
    Enter(Pending, bool),
    Leave(PathBuf),
}

fn discover(
    source: &str,
    path: &Path,
    children: &Path,
    depth: usize,
    inherited: bool,
    remaining: &mut usize,
) -> Result<(bool, Vec<Pending>)> {
    let is_rattle = path.extension().is_some_and(|ext| ext == "rt");
    let parsed = if is_rattle {
        reverse::module_syntax(source, inherited)?
    } else {
        forward::parse(source)?
    };
    module_path(&parsed.attrs)?;
    if gated(&parsed.attrs) {
        return Err(conditional());
    }
    let mut pending = Vec::new();
    let rust_dialect = is_rattle && (inherited || picks_rust(&parsed.attrs));
    declarations(
        &parsed.items,
        Scope {
            children,
            overrides: path.parent().filter(|_| !is_rattle),
            depth,
            gated: false,
            rust_dialect,
        },
        remaining,
        &mut pending,
    )?;
    Ok((rust_dialect, pending))
}

/// Read only source files reached from one package-relative root. Keep the
/// original UTF-8 bytes even when discovering modules in projected syntax.
pub(crate) fn read(
    base: &Path,
    root: &Path,
    language: Language,
) -> Result<BTreeMap<PathBuf, String>> {
    read_with_dialects(base, root, language).map(|(files, _)| files)
}

/// The second result identifies .rt files whose entire contents are in
/// Rust dialect, including files that inherit it from an inline ancestor.
pub(crate) fn read_with_dialects(
    base: &Path,
    root: &Path,
    language: Language,
) -> Result<(BTreeMap<PathBuf, String>, BTreeSet<PathBuf>)> {
    read_tree(
        base,
        Location::Explicit(root.to_owned()),
        language,
        None,
        |_| Ok(()),
    )
}

/// Probe with the same bounded link resolver used to load a dependency.
/// Only links actually read into the snapshot enter its provenance record.
pub(crate) fn probe_dependency(base: &Path, name: &str) -> Result<Option<File>> {
    links::open(base, name, Some(&mut BTreeMap::new()))
}

pub(crate) fn read_workspace(
    base: &Path,
    root: &Path,
    dependency: bool,
    links: Option<&mut BTreeMap<String, String>>,
    prepare_root: impl FnMut(&mut String) -> Result<()>,
) -> Result<BTreeMap<PathBuf, String>> {
    let root = if dependency {
        Location::Dependency(root.to_owned())
    } else {
        Location::Explicit(root.to_owned())
    };
    read_tree(base, root, Language::Rattle, links, prepare_root).map(|(files, _)| files)
}

fn read_tree(
    base: &Path,
    root: Location,
    language: Language,
    mut links: Option<&mut BTreeMap<String, String>>,
    mut prepare_root: impl FnMut(&mut String) -> Result<()>,
) -> Result<(BTreeMap<PathBuf, String>, BTreeSet<PathBuf>)> {
    let mut files = BTreeMap::new();
    let mut dialects = BTreeSet::new();
    let mut active = BTreeSet::new();
    let mut remaining = MAX_MODULES;
    let mut bytes = MAX_BYTES;
    let root = Pending {
        location: root,
        depth: 0,
        rust_dialect: false,
    };
    let mut stack = vec![Step::Enter(root, false)];
    while let Some(step) = stack.pop() {
        let (module, below_path) = match step {
            Step::Leave(path) => {
                active.remove(&path);
                continue;
            }
            Step::Enter(module, below_path) => (module, below_path),
        };
        let Source {
            path,
            file,
            children,
        } = module
            .location
            .resolve(base, language, links.as_deref_mut())?;
        if !active.insert(path.clone()) {
            return Err(Diagnostic::new(
                "module-cycle",
                "recursive source file inclusion",
            ));
        }
        if files.contains_key(&path) {
            return Err(ambiguous());
        }
        if below_path && path.extension().is_some_and(|ext| ext == "rt") {
            return Err(Diagnostic::new(
                "module-path",
                "a #[path] subtree cannot contain .rt files",
            ));
        }
        let here = |mut error: Diagnostic| {
            error.message = format!("{}: {}", path.display(), error.message);
            error
        };
        let mut source = snapshot(file, &mut bytes).map_err(here)?;
        if module.depth == 0 {
            let original_size = source.len();
            prepare_root(&mut source).map_err(here)?;
            if source.len() > MAX_FILE {
                return Err(limit());
            }
            bytes = bytes
                .checked_sub(source.len().saturating_sub(original_size))
                .ok_or_else(limit)?;
        }
        let (rust_dialect, pending) = discover(
            &source,
            &path,
            &children,
            module.depth,
            module.rust_dialect,
            &mut remaining,
        )
        .map_err(here)?;
        if rust_dialect {
            dialects.insert(path.clone());
        }
        files.insert(path.clone(), source);
        stack.push(Step::Leave(path));
        stack.extend(pending.into_iter().rev().map(|child| {
            let under_override = below_path || matches!(child.location, Location::Explicit(_));
            Step::Enter(child, under_override)
        }));
    }
    crate::anneal::validate_set(
        files
            .keys()
            .map(|path| path.to_str().expect("validated ASCII"))
            .chain(links.iter().flat_map(|m| m.values().map(String::as_str))),
    )
    .map_err(|_| ambiguous())?;
    Ok((files, dialects))
}

pub(crate) fn valid_path(path: &str, language: Language) -> bool {
    (path.ends_with(".rs") || language == Language::Rattle && path.ends_with(".rt"))
        && crate::anneal::validate_set(std::iter::once(path)).is_ok()
}
