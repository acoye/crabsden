//! Resolve names in their declaring module, before removing any imports.
//! All generic arguments stay on the original path until it is rewritten.

use super::*;
use syn::{Attribute, Ident, UseTree, Visibility};

#[derive(Clone)]
pub(super) struct Import {
    pub path: Vec<Ident>,
    pub absolute: bool,
}

#[derive(Default)]
struct Scope {
    bindings: BTreeMap<String, Vec<(Id, Option<Import>)>>,
    globs: Vec<(Id, Import)>,
    // Name -> original binding scope -> effective visibility. None is
    // public. All other limits are ancestors of the importing module.
    inherited: BTreeMap<String, BTreeMap<ModuleId, Option<ModuleId>>>,
    providers: BTreeSet<ModuleId>,
    package_glob: bool,
    extension_names: BTreeSet<String>,
    macros: BTreeSet<String>,
    exported_macros: bool,
    blocker: Option<Diagnostic>,
}

pub(super) struct Index<'a> {
    pub graph: &'a Context<'a>,
    scopes: BTreeMap<ModuleId, Scope>,
    // Give each key its own declaration for visibility and dependency
    // resolution. The second field points to the original invocation.
    thread_locals: BTreeMap<Id, (Item, &'a syn::ItemMacro)>,
}

pub(super) enum Target {
    Module(ModuleId),
    Item(Id),
    Standard,
}

pub(super) struct Resolution {
    pub target: Target,
    pub path: Vec<Ident>,
    /// Number of leading module qualifiers consumed in the caller's path.
    pub removed: usize,
}

impl Scope {
    // Keep shadowed origins for the namespace and trait checks. A diamond
    // reaching one declaration takes its most permissive accessible route.
    fn inherit(&mut self, label: &str, source: &ModuleId, limit: Option<ModuleId>) {
        let routes = self.inherited.entry(label.to_owned()).or_default();
        let old = routes
            .entry(source.clone())
            .or_insert_with(|| limit.clone());
        if limit.as_ref().map(Vec::len) < old.as_ref().map(Vec::len) {
            *old = limit;
        }
    }

    fn bind(&mut self, label: String, id: &Id, import: Option<Import>) {
        self.bindings
            .entry(label)
            .or_default()
            .push((id.clone(), import));
    }

    fn import(&mut self, id: &Id, mut import: Import, tree: &UseTree) {
        let binding = match tree {
            UseTree::Path(p) => {
                import.path.push(p.ident.clone());
                return self.import(id, import, &p.tree);
            }
            UseTree::Group(group) => {
                for sub in &group.items {
                    self.import(id, import.clone(), sub);
                }
                return;
            }
            UseTree::Name(n) if n.ident == "self" => import.path.last().map(name),
            UseTree::Name(n) => {
                import.path.push(n.ident.clone());
                Some(name(&n.ident))
            }
            UseTree::Rename(r) => {
                if r.ident != "self" {
                    import.path.push(r.ident.clone());
                }
                Some(name(&r.rename))
            }
            UseTree::Glob(_) => {
                self.globs.push((id.clone(), import));
                return;
            }
        };
        if let Some(binding) = binding {
            self.bind(binding, id, Some(import));
        }
    }
}

fn visibility(item: &Item) -> Result<&Visibility> {
    Ok(match item {
        Item::Fn(f) => &f.vis,
        Item::Const(c) => &c.vis,
        Item::Static(s) => &s.vis,
        Item::Type(t) => &t.vis,
        Item::Struct(s) => &s.vis,
        Item::Enum(e) => &e.vis,
        Item::Trait(t) => &t.vis,
        Item::Mod(m) => &m.vis,
        Item::Use(u) => &u.vis,
        _ => {
            return Err(Diagnostic::new(
                "unsupported-item",
                "this dependency cannot be flattened",
            ));
        }
    })
}

fn restriction(vis: &Visibility, owner: &ModuleId) -> Result<Option<ModuleId>> {
    let scope = match vis {
        Visibility::Public(_) => return Ok(None),
        Visibility::Inherited => owner.clone(),
        Visibility::Restricted(r) => {
            let path: Vec<_> = r.path.segments.iter().map(|s| s.ident.clone()).collect();
            let (mut scope, rest) = prefix(owner, &path)?;
            scope.extend(rest.iter().map(name));
            if !owner.starts_with(&scope) {
                return Err(Diagnostic::new(
                    "module-visibility",
                    "visibility must refer to an ancestor",
                ));
            }
            scope
        }
    };
    Ok(Some(scope))
}

pub(super) fn visible(vis: &Visibility, owner: &ModuleId, from: &ModuleId) -> Result<()> {
    if restriction(vis, owner)?
        .is_none_or(|scope| from.starts_with(&scope) && root_depth(owner) == root_depth(from))
    {
        Ok(())
    } else {
        Err(Diagnostic::new(
            "module-visibility",
            "a module path crosses a private boundary",
        ))
    }
}

fn prefix<'a>(owner: &ModuleId, path: &'a [Ident]) -> Result<(ModuleId, &'a [Ident])> {
    let mut scope = owner.clone();
    let mut rest = path;
    if rest.first().is_some_and(|id| id == "crate") {
        return Ok((owner[..root_depth(owner)].to_vec(), &rest[1..]));
    }
    if rest.first().is_some_and(|id| id == "self") {
        rest = &rest[1..];
    }
    while rest.first().is_some_and(|id| id == "super") {
        if scope.len() == root_depth(owner) {
            return Err(Diagnostic::new(
                "parent-scope",
                "path ascends above the crate root",
            ));
        }
        scope.pop();
        rest = &rest[1..];
    }
    Ok((scope, rest))
}

fn check_attrs<'a>(
    attrs: impl IntoIterator<Item = &'a Attribute>,
    test_module: bool,
) -> Result<()> {
    for attr in attrs {
        let kind = attr.path().get_ident().map(name);
        match kind.as_deref() {
            Some("doc" | "allow" | "warn" | "deny" | "forbid" | "expect") => {}
            Some("cfg") if test_module && forward::test_cfg(attr) == Some(true) => {}
            Some("cfg" | "cfg_attr") => {
                return Err(Diagnostic::new(
                    "conditional-compilation",
                    "conditional module or import selection is unsupported",
                ));
            }
            _ => {
                return Err(Diagnostic::new(
                    "unsupported-attribute",
                    "a module or import attribute may change the selected program",
                ));
            }
        }
    }
    Ok(())
}

fn glob_error() -> Diagnostic {
    Diagnostic::new(
        "glob-import",
        "expected an unconditional wildcard over a known module without unresolved traits or macros",
    )
}

// An exported macro can be declared inside a function body, or generated
// by an unrelated item invocation. Do not equate complete file discovery
// with an unshadowed prelude. Only inspect syntax, never macro expansion.
struct ExportRisk(bool, &'static str);

impl Visit<'_> for ExportRisk {
    fn visit_item_macro(&mut self, m: &syn::ItemMacro) {
        if m.mac.path.is_ident("macro_rules") && m.ident.is_some() {
            self.0 |= m.ident.as_ref().is_some_and(|id| name(id) == self.1)
                && m.attrs
                    .iter()
                    .any(|a| a.path().is_ident("macro_export") || a.path().is_ident("cfg_attr"));
        } else if forward::tls::literal(m)
            && let Ok(keys) = forward::tls::keys(m)
        {
            for key in &keys {
                self.visit_item_static(key);
            }
        } else {
            self.0 = true;
        }
    }

    fn visit_attribute(&mut self, attr: &Attribute) {
        self.0 |= match attr.path().get_ident().map(name).as_deref() {
            Some(
                "doc" | "allow" | "warn" | "deny" | "forbid" | "expect" | "cfg" | "path" | "inline"
                | "cold" | "must_use" | "repr" | "unsafe" | "test" | "ignore" | "should_panic"
                | "no_mangle" | "link_section" | "deprecated" | "default" | "non_exhaustive",
            ) => false,
            Some("derive") => forward::validate::standard_derives(attr).is_none(),
            _ => true,
        };
    }
}

// A direct glob from the package's library can bring method declarations
// into scope even when their trait names never appear in the selection.
// Only account for ordinary required methods. A supertrait, associated
// item, macro, or conditional definition needs additional resolution.
fn extension_names(t: &syn::ItemTrait) -> Result<Vec<String>> {
    check_attrs(&t.attrs, false)?;
    if !t.supertraits.is_empty()
        || t.unsafety.is_some()
        || t.auto_token.is_some()
        || t.generics != syn::Generics::default()
    {
        return Err(glob_error());
    }
    t.items
        .iter()
        .map(|member| match member {
            syn::TraitItem::Fn(f) if f.default.is_none() => {
                check_attrs(&f.attrs, false)?;
                Ok(name(&f.sig.ident))
            }
            _ => Err(glob_error()),
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Namespace {
    Type,
    Value,
    Both,
    Unclassified,
}

// Standard path admission alone does not distinguish an ordinary type
// from a trait or macro. Only accept known non-extension bindings here.
fn ordinary_standard(path: &[Ident]) -> bool {
    let names = path.iter().map(name).collect::<Vec<_>>();
    if forward::validate::standard_prefix(&names) {
        return true;
    }
    if !forward::validate::standard_path(&names) {
        return false;
    }
    match names.as_slice() {
        [_, module, ty] => match module.as_str() {
            "sync" | "time" | "fs" | "path" | "ffi" | "thread" => true,
            "io" => matches!(
                ty.as_str(),
                "Error" | "ErrorKind" | "Result" | "BufReader" | "BufWriter"
            ),
            "cmp" => matches!(ty.as_str(), "min" | "max" | "Ordering"),
            "cell" => matches!(ty.as_str(), "Cell" | "RefCell" | "OnceCell"),
            "collections" => matches!(
                ty.as_str(),
                "BTreeMap" | "BTreeSet" | "HashMap" | "HashSet" | "VecDeque" | "BinaryHeap"
            ),
            "rc" => matches!(ty.as_str(), "Rc" | "Weak"),
            _ => false,
        },
        [_, module, sub, _] => module == "sync" && matches!(sub.as_str(), "atomic" | "mpsc"),
        _ => false,
    }
}

impl<'a> Index<'a> {
    pub fn new(graph: &'a Context<'a>) -> Self {
        let mut scopes = BTreeMap::new();
        let mut macro_roots = BTreeSet::new();
        let mut thread_locals = BTreeMap::new();
        for (module, source) in &graph.modules {
            let mut scope = Scope::default();
            let mut next = source.items.len();
            for (index, item) in source.items.iter().enumerate() {
                let id = (module.clone(), index);
                match item {
                    Item::Use(u) => scope.import(
                        &id,
                        Import {
                            path: vec![],
                            absolute: u.leading_colon.is_some(),
                        },
                        &u.tree,
                    ),
                    Item::Macro(m) => {
                        if m.attrs.iter().any(|a| {
                            a.path().is_ident("macro_export") || a.path().is_ident("cfg_attr")
                        }) {
                            macro_roots.insert(module[..root_depth(module)].to_vec());
                        }
                        if let Some(ident) = &m.ident
                            && m.mac.path.is_ident("macro_rules")
                        {
                            scope.macros.insert(name(ident));
                        } else if forward::tls::literal(m)
                            && let Ok(keys) = forward::tls::keys(m)
                        {
                            for key in keys {
                                let id = (module.clone(), next);
                                next += 1;
                                scope.bind(name(&key.ident), &id, None);
                                thread_locals.insert(id, (Item::Static(key), m));
                            }
                        } else {
                            scope.blocker = Some(Diagnostic::new(
                                "item-macro",
                                "an item macro may change module scope",
                            ));
                        }
                    }
                    Item::Mod(syn::ItemMod { attrs, .. })
                    | Item::ExternCrate(syn::ItemExternCrate { attrs, .. })
                        if attrs.iter().any(|a| a.path().is_ident("macro_use")) =>
                    {
                        scope.blocker = Some(Diagnostic::new(
                            "uncontrolled-macro",
                            "implicit macro imports may change module scope",
                        ));
                    }
                    _ => {
                        for binding in forward::defined_names(item) {
                            scope.bind(binding, &id, None);
                        }
                    }
                }
            }
            scopes.insert(module.clone(), scope);
        }
        let mut index = Self {
            graph,
            scopes,
            thread_locals,
        };
        // An exported macro is visible at the crate root even when it
        // was declared in a sibling of the importing module.
        for root in macro_roots {
            index
                .scopes
                .get_mut(&root)
                .expect("crate root")
                .exported_macros = true;
        }
        index.expand_globs();
        index.check_thread_locals();
        index
    }

    fn expand_globs(&mut self) {
        // Avoid enumerating the names of arbitrary external crates, enum
        // variants, or aliases whose resolution would itself depend on a glob.
        let mut budget = 65536usize;
        let mut active = BTreeSet::new();
        for module in self.graph.modules.keys() {
            self.expand(module, &mut active, &mut budget);
        }
        // Check after all scopes are complete. A value declaration cannot
        // hide a trait in the type namespace, or vice versa.
        for module in self.graph.modules.keys() {
            let scope = &self.scopes[module];
            let mut extensions = BTreeSet::new();
            let invalid = scope.inherited.iter().any(|(key, routes)| {
                routes.keys().any(|source| {
                    if root_depth(module) == 0
                        && root_depth(source) == 1
                        && let [(id, None)] = self.scopes[source].bindings[key].as_slice()
                        && let Item::Trait(t) = self.item(id)
                    {
                        if !scope.providers.contains(source)
                            || scope.bindings.contains_key(key)
                            || routes.len() != 1
                        {
                            return true;
                        }
                        let Ok(names) = extension_names(t) else {
                            return true;
                        };
                        extensions.extend(names);
                        return false;
                    }
                    let Some(imported) = self.namespace(source, key) else {
                        return true;
                    };
                    scope.bindings.contains_key(key)
                        && self.namespace(module, key).is_none_or(|local| {
                            local == Namespace::Unclassified
                                || (local != Namespace::Both && local != imported)
                        })
                })
            });
            // A second glob may have shadowed the extern-prelude name.
            if invalid
                || (scope.package_glob
                    && self
                        .graph
                        .library
                        .is_some_and(|(library, _)| self.bound(module, library)))
            {
                self.scopes.get_mut(module).unwrap().blocker = Some(glob_error());
            } else {
                self.scopes.get_mut(module).unwrap().extension_names = extensions;
            }
        }
    }

    fn namespace(&self, module: &ModuleId, key: &str) -> Option<Namespace> {
        let [(id, import)] = self.scopes[module].bindings[key].as_slice() else {
            return None;
        };
        let item = if let Some(import) = import {
            let Item::Use(u) = self.item(id) else {
                return None;
            };
            check_attrs(&u.attrs, false).ok()?;
            let found = self
                .walk(
                    module,
                    &import.path,
                    import.absolute,
                    &mut BTreeSet::new(),
                    &mut BTreeSet::new(),
                    false,
                )
                .ok()?;
            match found.target {
                Target::Module(_) => return Some(Namespace::Type),
                Target::Standard => {
                    return ordinary_standard(&found.path).then_some(Namespace::Unclassified);
                }
                Target::Item(decl) if found.path.len() == 1 => self.item(&decl),
                _ => return None,
            }
        } else {
            self.item(id)
        };
        match item {
            Item::Fn(_) | Item::Const(_) | Item::Static(_) => Some(Namespace::Value),
            Item::Type(_) | Item::Mod(_) | Item::Enum(_) => Some(Namespace::Type),
            Item::Struct(s) if matches!(s.fields, syn::Fields::Named(_)) => Some(Namespace::Type),
            Item::Struct(_) => Some(Namespace::Both),
            _ => None,
        }
    }

    fn expand(&mut self, module: &ModuleId, active: &mut BTreeSet<ModuleId>, budget: &mut usize) {
        let scope = self.scopes.get_mut(module).expect("indexed module");
        if scope.globs.is_empty() {
            return;
        }
        active.insert(module.clone());
        for (id, import) in std::mem::take(&mut scope.globs) {
            if let Err(e) = self.expand_one(&id, import, active, budget) {
                self.scopes.get_mut(module).unwrap().blocker = Some(e);
                break;
            }
        }
        active.remove(module);
    }

    fn expand_one(
        &mut self,
        id: &Id,
        import: Import,
        active: &mut BTreeSet<ModuleId>,
        budget: &mut usize,
    ) -> Result<()> {
        let owner = &id.0;
        let Item::Use(u) = self.item(id) else {
            unreachable!()
        };
        check_attrs(&u.attrs, false)?;
        if import.absolute || import.path.is_empty() || active.len() > 64 {
            return Err(glob_error());
        }
        let (mut source, rest) = prefix(owner, &import.path)?;
        let package_glob = root_depth(owner) == 0
            && rest.len() == import.path.len()
            && self.graph.library.is_some_and(|(library, _)| {
                name(&rest[0]) == library && !self.scopes[owner].bindings.contains_key(library)
            });
        let rest = if package_glob {
            source = vec![format!("::{}", name(&rest[0]))];
            &rest[1..]
        } else {
            rest
        };
        for segment in rest {
            let label = name(segment);
            let [(binding, None)] = self
                .scopes
                .get(&source)
                .and_then(|s| s.bindings.get(&label))
                .ok_or_else(glob_error)?
                .as_slice()
            else {
                return Err(glob_error());
            };
            let Item::Mod(m) = self.item(binding) else {
                return Err(glob_error());
            };
            visible(&m.vis, &source, owner)?;
            source.push(label);
        }
        if !self.scopes.contains_key(&source) || active.contains(&source) {
            return Err(glob_error());
        }
        let limit = restriction(&u.vis, owner)?;
        self.expand(&source, active, budget);
        let src = &self.scopes[&source];
        if src.exported_macros
            || !src.macros.is_empty()
            || (package_glob
                && source.len() == 1
                && self.graph.origin(&source).has_unresolved_modules())
        {
            return Err(glob_error());
        }
        let mut additions = Vec::new();
        let mut add = |key: &str, declaring: &ModuleId, bound: Option<ModuleId>| -> Result<()> {
            *budget = budget.checked_sub(1).ok_or_else(glob_error)?;
            if bound.as_ref().is_none_or(|ancestor| {
                root_depth(declaring) == root_depth(owner) && owner.starts_with(ancestor)
            }) {
                let effective = if bound.as_ref().map(Vec::len) > limit.as_ref().map(Vec::len) {
                    bound
                } else {
                    limit.clone()
                };
                additions.push((key.to_owned(), declaring.clone(), effective));
            }
            Ok(())
        };
        for (key, bindings) in &src.bindings {
            for (id, _) in bindings {
                add(
                    key,
                    &source,
                    restriction(visibility(self.item(id))?, &source)?,
                )?;
            }
        }
        for (key, routes) in &src.inherited {
            if src.bindings.contains_key(key) {
                continue;
            }
            for (declaring, bound) in routes {
                add(key, declaring, bound.clone())?;
            }
        }
        let scope = self.scopes.get_mut(owner).unwrap();
        scope.package_glob |= package_glob;
        scope.providers.insert(source);
        for (key, declaring, effective) in additions {
            scope.inherit(&key, &declaring, effective);
        }
        Ok(())
    }

    pub fn export_risk(&self, module: &ModuleId, key: &'static str) -> bool {
        let origin = self.graph.origin(module);
        let mut risk = ExportRisk(origin.has_unresolved_modules(), key);
        for source in origin.modules.values() {
            for item in &source.items {
                risk.visit_item(item);
            }
        }
        risk.0
    }

    // Resolve only after all imports, other keys and textual macros are
    // indexed. A shadowed invocation could introduce arbitrary siblings.
    fn check_thread_locals(&mut self) {
        let mut risks = BTreeMap::new();
        for ((module, _), (item, invocation)) in &self.thread_locals {
            let Item::Static(key) = item else {
                unreachable!()
            };
            let binding = name(&key.ident);
            let path = &invocation.mac.path;
            let root = &module[..root_depth(module)];
            let shadowed = if path.segments.len() == 1 {
                // An unread sibling may export a macro into the root or
                // import one into a parent through cfg_attr(macro_use).
                self.shadowed_macro(module, "thread_local")
                    || *risks
                        .entry(root_depth(module))
                        .or_insert_with(|| self.export_risk(module, "thread_local"))
            } else {
                self.bound(module, "std")
                    || self.bound(&root.to_vec(), "std")
                    || self
                        .graph
                        .library
                        .is_some_and(|(library, _)| library == "std")
            };
            if shadowed
                || self.graph.modules[root]
                    .attrs
                    .iter()
                    .any(|a| a.path().is_ident("no_std"))
                || self.scopes[module].bindings[&binding].len() != 1
                || self.local_macro(module, &binding)
            {
                self.scopes.get_mut(module).expect("indexed module").blocker =
                    Some(Diagnostic::new(
                        "item-macro",
                        "thread_local! requires an unshadowed standard macro and unique keys",
                    ));
            }
        }
    }

    pub fn thread_local(&self, id: &Id) -> Option<&syn::ItemMacro> {
        self.thread_locals.get(id).map(|(_, m)| *m)
    }

    pub fn item(&self, id: &Id) -> &Item {
        self.thread_locals
            .get(id)
            .map_or_else(|| &self.graph.modules[&id.0].items[id.1], |(item, _)| item)
    }

    pub fn bound(&self, module: &ModuleId, key: &str) -> bool {
        let scope = &self.scopes[module];
        scope.bindings.contains_key(key) || scope.inherited.contains_key(key)
    }

    // A free function occupies only the value namespace. Keep every
    // inherited, imported and ambiguous binding conservative.
    pub fn png_shadowed(&self, module: &ModuleId) -> bool {
        let scope = &self.scopes[module];
        self.local_macro(module, "png")
            || scope.inherited.contains_key("png")
            || scope.bindings.get("png").is_some_and(|items| {
                !matches!(items.as_slice(), [(id, None)] if matches!(self.item(id), Item::Fn(_)))
            })
    }

    // Rust may pick a trait's &self before png's &mut self. Reject
    // competing declarations and imports whose dispatch is unknown.
    pub fn check_png_scope(&self, module: &ModuleId, used: &mut BTreeSet<ModuleId>) -> Result<()> {
        let scope = &self.scopes[module];
        if !scope.inherited.is_empty() || scope.package_glob {
            return Err(png::invalid());
        }
        for (id, import) in scope.bindings.values().flatten() {
            let Some(import) = import else {
                if matches!(self.item(id), Item::Trait(t) if t.items.iter().any(|member|
                    matches!(member, syn::TraitItem::Fn(f)
                        if matches!(name(&f.sig.ident).as_str(), "set_color" | "set_depth" | "write_image_data"))
                        || matches!(member, syn::TraitItem::Macro(_))))
                    || matches!(self.item(id), Item::TraitAlias(_))
                {
                    return Err(png::invalid());
                }
                continue;
            };
            if import.path.first().is_some_and(|id| {
                matches!(name(id).as_str(), "std" | "core" | "alloc")
                    && (import.absolute || !self.bound(module, &name(id)))
            }) {
                continue;
            }
            let found = self
                .walk(
                    module,
                    &import.path,
                    import.absolute,
                    used,
                    &mut BTreeSet::new(),
                    false,
                )
                .map_err(|_| png::invalid())?;
            if let Target::Item(id) = found.target
                && matches!(self.item(&id), Item::Trait(_) | Item::TraitAlias(_))
            {
                return Err(png::invalid());
            }
        }
        Ok(())
    }

    // Include renamed and anonymous trait imports. Keep a dependency on
    // every module consulted to establish that no imported trait competes.
    pub(super) fn check_directory_imports(
        &self,
        owner: &ModuleId,
        used: &mut BTreeSet<ModuleId>,
        mut passive: impl FnMut(&[Ident]) -> bool,
    ) -> Result<()> {
        let scope = &self.scopes[owner];
        if scope.package_glob || !scope.inherited.is_empty() {
            return Err(filesystem::invalid());
        }
        for (_, import) in scope.bindings.values().flatten() {
            let Some(import) = import else { continue };
            if import.path.first().is_some_and(|id| {
                matches!(name(id).as_str(), "std" | "core" | "alloc")
                    && (import.absolute || !self.bound(owner, &name(id)))
            }) {
                continue;
            }
            match self.walk(
                owner,
                &import.path,
                import.absolute,
                used,
                &mut BTreeSet::new(),
                false,
            ) {
                Ok(found) => {
                    if let Target::Item(id) = found.target
                        && matches!(self.item(&id), Item::Trait(_) | Item::TraitAlias(_))
                    {
                        return Err(filesystem::invalid());
                    }
                }
                Err(_) if passive(&import.path) => {}
                Err(_) => return Err(filesystem::invalid()),
            }
        }
        Ok(())
    }

    /// Resolve a scope import that may name a namespace instead of a
    /// callable item. No dependency is retained by this dispatch check.
    pub fn known_import(&self, owner: &ModuleId, import: &Import) -> bool {
        self.walk(
            owner,
            &import.path,
            import.absolute,
            &mut BTreeSet::new(),
            &mut BTreeSet::new(),
            false,
        )
        .is_ok_and(|r| {
            if !matches!(r.target, Target::Standard) {
                return true;
            }
            let path = r.path.iter().map(name).collect::<Vec<_>>();
            forward::validate::standard_path(&path) || forward::validate::standard_prefix(&path)
        })
    }

    // A by-value or shared-reference trait method may win before
    // serde_json::Value's mutable methods. Do not lose that dispatch.
    pub fn check_json_parser_scope(
        &self,
        module: &ModuleId,
        closure: &Closure,
        imports: &mut serde_derive::Imports,
    ) -> Result<()> {
        let scope = &self.scopes[module];
        if !scope.inherited.is_empty() || scope.package_glob || !scope.globs.is_empty() {
            return Err(json::invalid());
        }
        for (id, import) in scope.bindings.values().flatten() {
            let Some(import) = import else {
                if matches!(self.item(id), Item::Trait(_) | Item::TraitAlias(_)) {
                    return Err(json::invalid());
                }
                continue;
            };
            let path: Vec<_> = import.path.iter().map(name).collect();
            let Some(root) = path.first() else {
                return Err(json::invalid());
            };
            if (!import.absolute && self.bound(module, root))
                || !(matches!(root.as_str(), "std" | "core" | "alloc")
                    || json::path(&path)
                    || (root == "serde" && imports.passive(self, closure, module, &import.path)))
            {
                return Err(json::invalid());
            }
        }
        Ok(())
    }

    pub fn imports_package_glob(&self, module: &ModuleId) -> bool {
        self.scopes[module].package_glob
    }

    pub fn core_library(&self, module: &ModuleId) -> bool {
        root_depth(module) == 1
            && self.graph.modules[&module[..1]]
                .attrs
                .iter()
                .any(|a| library_no_std(&module[..1], a))
    }

    pub fn imports_digest(&self, module: &ModuleId) -> bool {
        self.scopes[module].bindings.keys().any(|key| {
            self.derive_import(module, key).is_some_and(|import| {
                matches!(import.path.as_slice(), [root, member] if root == "sha2" && member == "Digest")
            })
        })
    }

    pub fn shadowed_macro(&self, module: &ModuleId, key: &str) -> bool {
        self.bound(module, key) || self.local_macro(module, key)
    }

    fn local_macro(&self, module: &ModuleId, key: &str) -> bool {
        (root_depth(module)..=module.len()).any(|n| self.scopes[&module[..n]].macros.contains(key))
    }

    /// Resolve only an explicit, unconditional import in the declaring scope.
    /// Derive names are macros, not ordinary paths accepted by `find`.
    pub fn derive_import(&self, module: &ModuleId, key: &str) -> Option<&Import> {
        let [(id, Some(import))] = self.scopes[module].bindings.get(key)?.as_slice() else {
            return None;
        };
        (matches!(self.item(id), Item::Use(u) if u.attrs.is_empty())
            && !self.local_macro(module, key))
        .then_some(import)
    }

    // A value function named test does not bind an attribute macro. An
    // import can, and would disappear when flattening the selected unit.
    pub fn shadowed_attribute(&self, module: &ModuleId, key: &str) -> bool {
        self.scopes[module]
            .bindings
            .get(key)
            .is_some_and(|entries| {
                entries
                    .iter()
                    .any(|(id, _)| matches!(self.item(id), Item::Use(_) | Item::ExternCrate(_)))
            })
            || self.local_macro(module, key)
    }

    pub fn enter(&self, module: &ModuleId, used: &mut BTreeSet<ModuleId>) -> Result<()> {
        let mut pending = vec![module];
        while let Some(module) = pending.pop() {
            for n in root_depth(module)..=module.len() {
                let scope = &module[..n];
                if used.contains(scope) {
                    continue;
                }
                let source = self.graph.module(scope)?;
                if n != 0 {
                    check_attrs(
                        source
                            .attrs
                            .iter()
                            .filter(|a| !super::library_no_std(scope, a)),
                        self.graph.origin(scope).harness,
                    )?;
                }
                if let Some(err) = &self.scopes[scope].blocker {
                    return Err(err.clone());
                }
                used.insert(scope.to_owned());
                pending.extend(&self.scopes[scope].providers);
            }
        }
        Ok(())
    }

    pub fn find(
        &self,
        owner: &ModuleId,
        path: &[Ident],
        absolute: bool,
        used: &mut BTreeSet<ModuleId>,
    ) -> Result<Resolution> {
        let found = self.walk(owner, path, absolute, used, &mut BTreeSet::new(), false)?;
        if matches!(found.target, Target::Standard)
            && !forward::validate::standard_path(&found.path.iter().map(name).collect::<Vec<_>>())
            && !json::path(&found.path.iter().map(name).collect::<Vec<_>>())
            && !super::compression::path(&found.path.iter().map(name).collect::<Vec<_>>())
            && !unwind::path(&found.path.iter().map(name).collect::<Vec<_>>())
            && !png::path(&found.path.iter().map(name).collect::<Vec<_>>())
            && !zip::path(&found.path.iter().map(name).collect::<Vec<_>>())
            && !filesystem::path(&found.path.iter().map(name).collect::<Vec<_>>())
            && !crate::process::path(&found.path.iter().map(name).collect::<Vec<_>>())
        {
            return Err(unresolved());
        }
        Ok(found)
    }

    fn walk(
        &self,
        owner: &ModuleId,
        path: &[Ident],
        absolute: bool,
        used: &mut BTreeSet<ModuleId>,
        stack: &mut BTreeSet<(ModuleId, String)>,
        exported: bool,
    ) -> Result<Resolution> {
        let (mut scope, mut rest) = prefix(owner, path)?;
        if absolute
            || (rest.len() == path.len()
                && path.first().is_some_and(|id| {
                    !self.bound(owner, &name(id))
                        || (path.len() > 1 && id == "png" && !self.png_shadowed(owner))
                }))
        {
            let names = path.iter().map(name).collect::<Vec<_>>();
            if root_depth(owner) == 0
                && let Some((library, _)) = self.graph.library
                && path.first().is_some_and(|id| name(id) == library)
            {
                scope = vec![format!("::{library}")];
                rest = &path[1..];
                self.enter(&scope, used)?;
            } else if forward::validate::standard_path(&names)
                || forward::validate::standard_prefix(&names)
                || json::path(&names)
                || super::compression::path(&names)
                || super::compression::prefix(&names)
                || unwind::path(&names)
                || png::path(&names)
                || png::prefix(&names)
                || zip::path(&names)
                || zip::prefix(&names)
                || filesystem::prefix(&names)
                || filesystem::path(&names)
                || crate::process::path(&names)
            {
                if self.core_library(owner) && names.first().is_some_and(|id| id == "std") {
                    return Err(prelude_error());
                }
                return Ok(Resolution {
                    target: Target::Standard,
                    path: path.to_vec(),
                    removed: 0,
                });
            } else {
                return Err(unresolved());
            }
        }
        let mut found = Resolution {
            target: Target::Module(scope),
            path: vec![],
            removed: path.len() - rest.len(),
        };
        for (i, part) in rest.iter().enumerate() {
            let removed = path.len() - rest.len() + i;
            let Target::Module(module) = &found.target else {
                found.path.push(part.clone());
                continue;
            };
            self.enter(module, used)?;
            let label = name(part);
            let public_binding = exported && i + 1 == rest.len();
            let scope = &self.scopes[module];
            let module = if !scope.bindings.contains_key(&label)
                && let Some(origins) = scope.inherited.get(&label)
            {
                if origins.len() != 1 {
                    return Err(Diagnostic::new(
                        "ambiguous-dependency",
                        "multiple wildcard imports supply a referenced name",
                    ));
                }
                let (source, limit) = origins.first_key_value().expect("wildcard origin");
                if limit.as_ref().is_some_and(|scope| {
                    public_binding
                        || root_depth(scope) != root_depth(owner)
                        || !owner.starts_with(scope)
                }) {
                    return Err(Diagnostic::new(
                        "module-visibility",
                        "a wildcard import crosses a private boundary",
                    ));
                }
                source
            } else {
                module
            };
            let bindings = self.scopes[module]
                .bindings
                .get(&label)
                .ok_or_else(unresolved)?;
            let [(id, import)] = bindings.as_slice() else {
                return Err(Diagnostic::new(
                    "ambiguous-dependency",
                    "multiple module declarations can define a referenced name",
                ));
            };
            let item = self.item(id);
            visible(visibility(item)?, module, owner)?;
            // A public re-export may name an item inside a private module.
            // Each terminal binding in its alias chain must itself be public.
            if public_binding && !matches!(visibility(item)?, Visibility::Public(_)) {
                return Err(Diagnostic::new(
                    "module-visibility",
                    "the library re-exports a non-public binding",
                ));
            }
            found = match item {
                Item::Mod(_) => {
                    let mut child = module.clone();
                    child.push(label);
                    self.enter(&child, used)?;
                    Resolution {
                        target: Target::Module(child),
                        path: vec![],
                        removed: removed + 1,
                    }
                }
                Item::Use(u) => {
                    check_attrs(&u.attrs, false)?;
                    let key = (module.clone(), label);
                    if stack.len() >= 64 || !stack.insert(key.clone()) {
                        return Err(Diagnostic::new(
                            "cyclic-import",
                            "cyclic or excessive module import chain",
                        ));
                    }
                    let import = import.as_ref().expect("indexed import");
                    let mut target = self.walk(
                        module,
                        &import.path,
                        import.absolute,
                        used,
                        stack,
                        public_binding || root_depth(module) != root_depth(owner),
                    )?;
                    target.removed = removed;
                    stack.remove(&key);
                    if let Target::Item(decl) = &target.target {
                        visible(visibility(self.item(decl))?, &decl.0, owner)?;
                    }
                    target
                }
                _ => Resolution {
                    target: Target::Item(id.clone()),
                    path: vec![part.clone()],
                    removed,
                },
            };
        }
        Ok(found)
    }

    pub fn extensions(
        &self,
        module: &ModuleId,
        member: &str,
        block_unix_import: bool,
        used: &mut BTreeSet<ModuleId>,
        imports: &mut BTreeMap<String, Item>,
    ) -> Result<()> {
        self.check_extension(module, member)?;
        let io_method = forward::validate::io_method(member);
        let unix = forward::validate::unix_member(member);
        let conflicts = |item: &Item| {
            matches!(item, Item::Trait(t) if t.items.iter().any(|m|
                matches!(m, syn::TraitItem::Fn(f) if name(&f.sig.ident) == member)))
        };
        let mut local_trait = unix && self.graph.modules[module].items.iter().any(conflicts);
        let mut unix_import = block_unix_import;
        for (id, import) in self.scopes[module].bindings.values().flatten() {
            let Some(import) = import else { continue };
            let names: Vec<_> = import.path.iter().map(name).collect();
            let direct = forward::validate::extension_methods(&names).contains(&member);
            // A re-export may have renamed both the namespace and the trait.
            // Only account for intermediate modules when a matching standard
            // trait is found. Unrelated paths can be outside the slice.
            if !direct
                && ((!io_method && !unix)
                    || import.absolute
                    || !names.first().is_some_and(|root| {
                        matches!(root.as_str(), "self" | "super" | "crate")
                            || self.bound(module, root)
                    }))
            {
                continue;
            }
            let mut candidates = BTreeSet::new();
            let found = match self.find(module, &import.path, import.absolute, &mut candidates) {
                Ok(found) => found,
                Err(error) if direct => return Err(error),
                Err(_) => continue,
            };
            if unix && let Target::Item(ref id) = found.target {
                local_trait |= conflicts(self.item(id));
            }
            if !matches!(found.target, Target::Standard) {
                continue;
            }
            let parts = found.path;
            let canonical: Vec<_> = parts.iter().map(name).collect();
            if forward::validate::extension_methods(&canonical).contains(&member) {
                unix_import |= unix;
                let Item::Use(u) = self.item(id) else {
                    unreachable!()
                };
                check_attrs(&u.attrs, false)?;
                used.extend(candidates);
                let attrs = &u.attrs;
                imports.insert(
                    canonical.join("::"),
                    syn::parse_quote!(#(#attrs)* use ::#(#parts)::* as _;),
                );
            }
        }
        // A trait that was visible through a local declaration or re-export
        // can disappear while flattening, changing the selected method.
        if unix_import && local_trait {
            return Err(Diagnostic::new(
                "ambiguous-method",
                "a local trait can change Unix extension dispatch",
            ));
        }
        Ok(())
    }

    pub fn check_extension(&self, module: &ModuleId, member: &str) -> Result<()> {
        if self.scopes[module].extension_names.contains(member) {
            return Err(Diagnostic::new(
                "glob-import",
                "a wildcard-imported library trait could change method dispatch",
            ));
        }
        Ok(())
    }
}

fn unresolved() -> Diagnostic {
    Diagnostic::new(
        "unresolved-path",
        "a module path has no local declaration or supported standard binding",
    )
}
