//! Construct a standalone Rust candidate. Resolution is performed *before*
//! flattening so an omitted import cannot silently bind a different item.
//! The normal forward validator remains authoritative for supported syntax.

mod compression;
pub(super) mod error_derive;
pub(super) mod filesystem;
mod flatten;
mod host_calls;
pub(super) mod json;
mod lookup;
pub(super) mod png;
mod rewrite;
pub(super) mod serde_derive;
pub(super) mod sha256;
pub(crate) mod unwind;
pub(super) mod zip;

use super::graph::{Context, ModuleId, root_depth};
use crate::{
    Diagnostic, Result,
    forward::{self, name},
};
use lookup::{Index, Target};
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};
use syn::{Item, Type, visit::Visit, visit_mut::VisitMut};

type Id = (ModuleId, usize);

/// Only qualified associated paths can establish an exact subject here.
/// Method syntax can involve deref and autoref and remains conservative.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum MemberOwner {
    Unknown,
    Prelude,
    Declaration(Id),
}

fn nominal(index: &Index<'_>, owner: &ModuleId, ty: &Type) -> Option<Id> {
    let Type::Path(p) = ty else { return None };
    if p.qself.is_some() {
        return None;
    }
    let parts: Vec<_> = p.path.segments.iter().map(|s| s.ident.clone()).collect();
    let found = index
        .find(
            owner,
            &parts,
            p.path.leading_colon.is_some(),
            &mut BTreeSet::new(),
        )
        .ok()?;
    let Target::Item(id) = found.target else {
        return None;
    };
    (found.path.len() == 1 && matches!(index.item(&id), Item::Struct(_) | Item::Enum(_)))
        .then_some(id)
}

// This crate-level switch belongs to the linked library alone. Keep the
// harness's own prelude and reject std-only lookups in the library visitor.
fn library_no_std(scope: &[String], attr: &syn::Attribute) -> bool {
    scope.len() == 1
        && root_depth(scope) == 1
        && matches!(&attr.meta, syn::Meta::Path(path) if path.is_ident("no_std"))
}

fn prelude_error() -> Diagnostic {
    Diagnostic::new(
        "module-prelude",
        "a linked no_std library cannot inherit standard names from the test harness",
    )
}

#[derive(Debug)]
pub(crate) struct Slice {
    pub(crate) rust: String,
    pub(crate) renamed: BTreeMap<String, String>,
    pub(crate) json: bool,
    pub(crate) json_operations: BTreeSet<String>,
    pub(super) compression: Option<super::CompressionHost>,
    pub(super) unwind: Option<super::HostBinding>,
    pub(super) shared_error: Option<super::SharedError>,
    pub(super) png: Option<super::HostBinding>,
    pub(super) zip: Option<super::HostBinding>,
    pub(super) filesystem: Option<super::HostBinding>,
    pub(crate) process: Option<crate::process::ProcessHost>,
    pub(super) cargo_context: Option<super::CargoContext>,
    pub(crate) modules: BTreeSet<ModuleId>,
    pub(super) package_glob: bool,
    pub(crate) models_error: bool,
    pub(super) error_parameter: Option<super::ErrorParameter>,
    pub(crate) sha256: bool,
    pub(crate) rustix_fs: bool,
    pub(crate) serde_omissions: Vec<super::SerdeOmission>,
    pub(super) serde_imports: serde_derive::Imports,
}

#[derive(Default)]
struct Closure {
    shared_error: Option<super::SharedError>,
    compression: bool,
    unwind: bool,
    png: bool,
    zip: bool,
    filesystem: bool,
    json: bool,
    json_operations: BTreeSet<String>,
    json_destinations: BTreeSet<Id>,
    cargo: super::CargoContext,
    process: bool,
    pending: BTreeSet<Id>,
    items: BTreeMap<Id, Item>,
    modules: BTreeSet<ModuleId>,
    members: BTreeSet<String>,
    omitted: BTreeMap<Id, BTreeSet<String>>,
    callers: BTreeMap<String, BTreeMap<ModuleId, BTreeSet<MemberOwner>>>,
    fields: BTreeMap<String, BTreeSet<ModuleId>>,
    imports: BTreeMap<String, Item>,
    error_impls: Vec<Item>,
    parameters: Vec<(Id, super::ErrorParameter)>,
    parser: Option<error_derive::Parser>,
    sha256: BTreeSet<ModuleId>,
    omitted_impls: BTreeSet<Id>,
    serde_omissions: Vec<super::SerdeOmission>,
    prelude: BTreeSet<String>,
    bindings: BTreeSet<String>,
    qualify_result: bool,
    renames: flatten::Names,
}

// A nested impl can affect dispatch even if its enclosing method is never
// called. Keep members with nested items, attributes or unexpanded syntax.
#[derive(Default)]
struct MayDeclareItems(bool);

impl Visit<'_> for MayDeclareItems {
    fn visit_item(&mut self, _: &Item) {
        self.0 = true;
    }

    fn visit_attribute(&mut self, _: &syn::Attribute) {
        self.0 = true;
    }

    fn visit_token_stream(&mut self, _: &proc_macro2::TokenStream) {
        self.0 = true;
    }
}

impl Closure {
    fn select_members(&mut self, id: &Id, item: &mut Item) {
        let Item::Impl(implementation) = item else {
            return;
        };
        // Trait members can be called implicitly (operators, Drop, etc.).
        if implementation.trait_.is_some() {
            return;
        }
        let mut omitted = BTreeSet::new();
        implementation.items.retain(|member| {
            let key = match member {
                syn::ImplItem::Fn(f) => name(&f.sig.ident),
                syn::ImplItem::Const(c) => name(&c.ident),
                _ => return true,
            };
            if self.members.contains(&key) {
                return true;
            }
            let mut declarations = MayDeclareItems::default();
            declarations.visit_impl_item(member);
            if declarations.0 {
                return true;
            }
            omitted.insert(key);
            false
        });
        if !omitted.is_empty() {
            self.omitted.insert(id.clone(), omitted);
        }
    }

    // Rust privacy disappears when modules are merged. For field and method
    // syntax without an explicit receiver type conservatively check every
    // matching retained declaration, rather than guessing type inference.
    fn check_visibility(&self, index: &Index<'_>) -> Result<()> {
        for id in self.items.keys() {
            match index.item(id) {
                Item::Struct(s) => {
                    for (n, field) in s.fields.iter().enumerate() {
                        let label = field
                            .ident
                            .as_ref()
                            .map(name)
                            .unwrap_or_else(|| n.to_string());
                        for caller in self.fields.get(&label).into_iter().flatten() {
                            // A linked library cannot name a field of a
                            // nominal type defined only in its consumer.
                            if root_depth(caller) > 0 && root_depth(&id.0) == 0 {
                                continue;
                            }
                            lookup::visible(&field.vis, &id.0, caller)?;
                        }
                    }
                }
                Item::Impl(i) if i.trait_.is_none() => {
                    let subject = nominal(index, &id.0, &i.self_ty).map(MemberOwner::Declaration);
                    for member in &i.items {
                        let (key, vis) = match member {
                            syn::ImplItem::Fn(f) => (name(&f.sig.ident), &f.vis),
                            syn::ImplItem::Const(c) => (name(&c.ident), &c.vis),
                            _ => continue,
                        };
                        for (caller, targets) in self.callers.get(&key).into_iter().flatten() {
                            if root_depth(caller) > 0
                                && root_depth(&id.0) == 0
                                && matches!(&subject,Some(MemberOwner::Declaration((scope,_))) if root_depth(scope)==0)
                            {
                                continue;
                            }
                            if let Some(subject) = &subject
                                && !targets.contains(&MemberOwner::Unknown)
                                && !targets.contains(subject)
                            {
                                continue;
                            }
                            lookup::visible(vis, &id.0, caller)?;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn retain_impls(&mut self, index: &Index<'_>) -> Result<()> {
        // An impl may be in a different module from its subject. Match the
        // resolved declaration, not just its spelling, including import aliases.
        for (module, source) in &index.graph.modules {
            for (n, item) in source.items.iter().enumerate() {
                let Item::Impl(implementation) = item else {
                    continue;
                };
                let id = (module.clone(), n);
                if self.omitted_impls.contains(&id) {
                    continue;
                }
                if self.items.contains_key(&id) {
                    // A later reference can reopen a previously sliced impl.
                    // Rewrite the original again to preserve order and scopes.
                    if self
                        .omitted
                        .get(&id)
                        .is_some_and(|names| !names.is_disjoint(&self.members))
                    {
                        self.omitted.remove(&id);
                        self.items.remove(&id);
                        self.pending.insert(id);
                    }
                    continue;
                }
                if !forward::needs_impl(item, &self.members) {
                    continue;
                }
                let Type::Path(ty) = implementation.self_ty.as_ref() else {
                    continue;
                };
                let path: Vec<_> = ty.path.segments.iter().map(|s| s.ident.clone()).collect();
                let mut trace = BTreeSet::new();
                if let Ok(found) =
                    index.find(module, &path, ty.path.leading_colon.is_some(), &mut trace)
                    && let Target::Item(subject) = found.target
                    && self.items.contains_key(&subject)
                {
                    index.enter(module, &mut self.modules)?;
                    self.modules.extend(trace);
                    self.pending.insert(id);
                }
            }
        }
        Ok(())
    }

    fn emit(mut self, index: &Index<'_>, selected: &Id) -> Result<Slice> {
        self.check_visibility(index)?;
        if !self.error_impls.is_empty() {
            error_derive::check_dispatch(index, !self.parameters.is_empty())?;
        }
        let mut serde_imports = if self.serde_omissions.is_empty() && self.parameters.is_empty() {
            serde_derive::Imports::default()
        } else {
            serde_derive::check_dispatch(index, &self)?
        };
        json::bind_parser(index, &mut self, selected, &mut serde_imports)?;
        let png = if self.png {
            serde_imports.require_png();
            Some(png::bind(index, &mut self, selected)?)
        } else {
            None
        };
        // Propagate the filesystem input across direct calls before
        // specializing their error types with explicit generic arguments.
        let filesystem = if self.filesystem {
            serde_imports.require_filesystem();
            Some(filesystem::bind(
                index,
                &mut self,
                selected,
                &mut serde_imports,
            )?)
        } else {
            None
        };
        let zip = if self.zip {
            serde_imports.require_zip();
            Some(zip::bind(index, &mut self, selected)?)
        } else {
            None
        };
        let mut names = BTreeSet::new();
        let unwind = if self.unwind {
            Some(unwind::bind(index, &mut self, selected)?)
        } else {
            None
        };
        let error_parameter = if self.parameters.is_empty() {
            if self.parser.is_some() {
                return Err(error_derive::invalid_parser());
            }
            None
        } else {
            let evidence = error_derive::specialize(index, &mut self, selected)?;
            serde_imports.require_error_dependencies(&evidence)?;
            Some(evidence)
        };
        let mut rust = String::new();
        let compression = if self.compression {
            serde_imports.require_flate2();
            Some(compression::bind(index, &mut self, selected)?)
        } else {
            None
        };
        let cargo_context = if self.cargo.fields.is_empty() {
            None
        } else {
            Some(rewrite::cargo::bind(index, &mut self, selected)?)
        };
        let sha256 = !self.sha256.is_empty();
        let rustix_fs = sha256 && sha256::check(index, &self, &mut serde_imports)?;
        for attr in &index.graph.module(&[])?.attrs {
            rust.push_str(&attr.to_token_stream().to_string());
            rust.push('\n');
        }
        for (item, invocation) in self
            .imports
            .values()
            .map(|item| (item, None))
            .chain(
                self.items
                    .iter()
                    .map(|(id, item)| (item, index.thread_local(id))),
            )
            .chain(self.error_impls.iter().map(|item| (item, None)))
        {
            for binding in forward::defined_names(item) {
                if binding == "_" {
                    continue;
                }
                // A static cannot be shadowed by a local when flattened,
                // even though it is not a valid constant pattern.
                let cannot_shadow = matches!(
                    item,
                    Item::Const(_)
                        | Item::Static(_)
                        | Item::Struct(syn::ItemStruct {
                            fields: syn::Fields::Unit,
                            ..
                        })
                );
                if self.prelude.contains(&binding)
                    || (cannot_shadow && self.bindings.contains(&binding))
                    || !names.insert(binding)
                {
                    return Err(Diagnostic::new(
                        "module-collision",
                        "flattening would merge or shadow distinct bindings",
                    ));
                }
            }
            if let Some(original) = invocation {
                let mut declaration = original.clone();
                declaration.mac.path = syn::parse_quote!(::std::thread_local);
                declaration.mac.tokens = item.to_token_stream();
                rust.push_str(&declaration.to_token_stream().to_string());
            } else {
                rust.push_str(&item.to_token_stream().to_string());
            }
            rust.push('\n');
        }
        if let Some(context) = &cargo_context {
            rust.push_str(&context.support());
        }
        if compression.is_some() {
            rust.push_str(compression::INTERFACE);
        }
        if unwind.is_some() {
            rust.push_str(unwind::INTERFACE);
        }
        if png.is_some() {
            rust.push_str(png::INTERFACE);
        }
        if zip.is_some() {
            rust.push_str(zip::INTERFACE);
        }
        if let Some(host) = &filesystem {
            rust.push_str(host.filesystem_interface());
        }
        if sha256 {
            rust.push_str(sha256::SUPPORT);
        }
        if self.json {
            json::append(&mut rust, &self)?;
            json::append_operations(index, &self, &mut rust)?;
            serde_imports.require_json_value(&self.json_operations);
        }
        let process = self
            .process
            .then(|| crate::process::lower(&mut rust))
            .transpose()?;
        Ok(Slice {
            unwind,
            shared_error: self.shared_error,
            filesystem,
            compression,
            png,
            zip,
            renamed: self
                .renames
                .iter()
                .map(|(id, fresh)| {
                    let binding = forward::defined_names(index.item(id)).remove(0);
                    (format!("{}::{binding}", super::label(&id.0)), name(fresh))
                })
                .collect(),
            json: self.json,
            json_operations: self.json_operations,
            process,
            cargo_context,
            rust,
            sha256,
            rustix_fs,
            package_glob: self.modules.iter().any(|m| index.imports_package_glob(m)),
            modules: self.modules,
            models_error: !self.error_impls.is_empty(),
            error_parameter,
            serde_omissions: self.serde_omissions,
            serde_imports,
        })
    }
}

pub(super) fn resolve(graph: &Context<'_>, module: &ModuleId, selected: &str) -> Result<Slice> {
    let source = graph.module(module)?;
    let wanted = selected.strip_prefix("r#").unwrap_or(selected);
    let mut matching = source
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| matches!(item,Item::Fn(f) if name(&f.sig.ident)==wanted));
    let (n, _) = matching.next().ok_or_else(|| {
        Diagnostic::new(
            "function-not-found",
            "no such free function in the selected module",
        )
    })?;
    if matching.next().is_some() {
        return Err(Diagnostic::new(
            "ambiguous-function",
            "multiple functions have this name in the selected module",
        ));
    }
    let index = Index::new(graph);
    if let Item::Fn(f) = &source.items[n]
        && forward::is_test(f)
    {
        if matches!(&f.vis, syn::Visibility::Restricted(v) if !v.path.is_ident("crate") && !v.path.is_ident("self"))
        {
            return Err(Diagnostic::new(
                "test-visibility",
                "the selected test's visibility cannot be retained at the root",
            ));
        }
        for attr in &f.attrs {
            if let Some(id) = attr.path().get_ident()
                && matches!(name(id).as_str(), "test" | "ignore" | "should_panic")
                && index.shadowed_attribute(module, &name(id))
            {
                return Err(Diagnostic::new(
                    "test-function",
                    "a test attribute may be shadowed in its original module",
                ));
            }
        }
    }
    let selected_id = (module.clone(), n);
    let mut closure = collect(
        graph,
        &index,
        &selected_id,
        false,
        flatten::Names::new(),
        None,
    )?;
    let source = unwind::shared::detect(&index, &closure, &selected_id)?;
    if let Some(plan) = &source {
        closure = collect(
            graph,
            &index,
            &selected_id,
            false,
            flatten::Names::new(),
            Some(&plan.cause),
        )?;
    }
    // A type alias and an unrelated prelude Result can coexist in
    // separate modules. Replay lexical resolution only on this collision,
    // so the rewrite cannot affect local generics, aliases or macros.
    let qualify = closure.prelude.contains("Result")
        && closure
            .items
            .values()
            .any(|it| matches!(it, Item::Type(t) if t.ident == "Result"))
        && !graph.modules.keys().any(|owner| index.bound(owner, "core"));
    let renames = flatten::plan(&closure, &selected_id);
    if qualify || !renames.is_empty() {
        closure = collect(
            graph,
            &index,
            &selected_id,
            qualify,
            renames,
            source.as_ref().map(|plan| &plan.cause),
        )?;
    }
    if let Some(plan) = source {
        closure.shared_error = Some(plan.apply(&index, &mut closure, &selected_id)?);
    }
    closure.emit(&index, &selected_id)
}

fn collect(
    graph: &Context<'_>,
    index: &Index<'_>,
    selected: &Id,
    qualify_result: bool,
    renames: flatten::Names,
    omitted_cause: Option<&Id>,
) -> Result<Closure> {
    let mut closure = Closure {
        renames,
        qualify_result,
        ..Closure::default()
    };
    closure.pending.insert(selected.clone());
    while !closure.pending.is_empty() {
        while let Some(id) = closure.pending.pop_first() {
            if closure.items.contains_key(&id) {
                continue;
            }
            index.enter(&id.0, &mut closure.modules)?;
            if Some(&id) == omitted_cause {
                continue;
            }
            let mut item = index.item(&id).clone();
            if &id == selected {
                closure.parser = error_derive::Parser::prepare(index, &id, &mut item)?;
            }
            closure.select_members(&id, &mut item);
            if let Some(omission) = serde_derive::prepare(index, &id.0, &mut item)? {
                let implementation = omission.implementation.is_some();
                closure.serde_omissions.push(omission);
                if implementation {
                    closure.omitted_impls.insert(id);
                    continue;
                }
            }
            let mut generated =
                error_derive::implementations(index, &id, &mut item, &mut closure.parameters)?;
            let mut visitor = rewrite::Rewriter::new(index, &id, &mut closure);
            if &id == selected {
                visitor.select_json_argument();
            }
            visitor.visit_item_mut(&mut item);
            for implementation in &mut generated {
                visitor.visit_item_mut(implementation);
            }
            visitor.finish()?;
            if let Some(replacement) = closure.renames.get(&id) {
                flatten::rename(&mut item, replacement)?;
            }
            closure.error_impls.extend(generated);
            // Carry module lint and doc attributes with each affected item.
            let attrs = match &mut item {
                Item::Fn(f) => &mut f.attrs,
                Item::Const(c) => &mut c.attrs,
                Item::Static(s) => &mut s.attrs,
                Item::Type(t) => &mut t.attrs,
                Item::Struct(s) => &mut s.attrs,
                Item::Enum(e) => &mut e.attrs,
                Item::Trait(t) => &mut t.attrs,
                Item::Impl(i) => &mut i.attrs,
                _ => {
                    return Err(Diagnostic::new(
                        "unsupported-item",
                        "unsupported declaration in module slice",
                    ));
                }
            };
            for depth in (1..=id.0.len()).rev() {
                attrs.splice(
                    ..0,
                    graph
                        .module(&id.0[..depth])?
                        .attrs
                        .iter()
                        .filter(|a| !library_no_std(&id.0[..depth], a))
                        .cloned()
                        .map(|mut attr| {
                            attr.style = syn::AttrStyle::Outer;
                            attr
                        }),
                );
            }
            closure.items.insert(id, item);
        }
        closure.retain_impls(index)?;
    }
    Ok(closure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::graph;

    fn select(text: &str) -> Result<Slice> {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("lib.rs");
        std::fs::write(&file, text).unwrap();
        let graph = graph::load_root(&file)?;
        let slice = resolve(&Context::new(&graph, None), &vec!["app".to_owned()], "run")?;
        forward::lower(&slice.rust, Some("run"), false)?;
        Ok(slice)
    }

    #[test]
    fn resolves_grouped_reexports_and_impl_subjects() {
        let slice = select(
            r#"
            mod model {
                #[derive(Clone, Copy)]
                pub struct Cell(pub i32);
                pub type Value = i32;
                pub const OFFSET: Value = 4;
                pub fn add(a: Value) -> Value { a + self::OFFSET }
                pub unsafe fn unrelated() {}
            }
            mod api { pub(crate) use super::model::{self as origin, Cell as Record}; }
            mod methods {
                use crate::model::Cell as T;
                impl T { pub(crate) fn read(&self) -> i32 { super::model::add(self.0) } }
                impl T { pub unsafe fn unrelated() {} }
            }
            mod app {
                use super::api::{Record as Row, origin::{Value, unrelated}};
                fn run(row: Row) -> Value { row.read() }
            }
        "#,
        )
        .unwrap();
        assert_eq!(slice.modules.len(), 5);
        assert!(slice.rust.contains("fn read"));
        assert!(slice.rust.contains("const OFFSET"));
        assert!(!slice.rust.contains("unrelated"));
        assert!(!slice.rust.contains("Row"));
    }

    #[test]
    fn qualified_calls_bypass_lexical_shadowing() {
        let slice = select(
            r#"
            mod util { pub(super) fn helper<T>(v:T)->T { v } }
            mod app {
                use crate::util::helper as local;
                fn run(helper: fn(i32)->i32) -> i32 {
                    let local = local::<i32>(helper(1));
                    let g=|local| local;
                    if let Some(local)=Some(g(local)) { local } else { crate::util::helper(0) }
                }
            }
        "#,
        )
        .unwrap();
        assert!(
            slice
                .rust
                .contains("crate :: helper :: < i32 > (helper (1))")
        );
        assert!(slice.rust.contains("Some (g (local))"));
    }

    #[test]
    fn macro_bodies_and_variants_follow_imports() {
        let slice = select(
            r#"
            mod model { pub enum State { Open, Closed } pub const N:usize=4; }
            mod app {
                use super::model::{State::{self,Open as Ready},N as LEN};
                fn run(s:State)->Vec<usize> {
                    assert_eq!(LEN, 4, "{expected}", expected=LEN);
                    if matches!(s, Ready) { vec![LEN;LEN] } else { vec![] }
                }
            }
        "#,
        )
        .unwrap();
        assert!(slice.rust.contains("crate :: State :: Open"));
        assert!(!slice.rust.contains("LEN"));
        assert!(slice.rust.contains("expected = crate :: N"));
    }

    #[test]
    fn keeps_aliased_type_arguments_and_extension_imports() {
        let slice = select(
            r#"
            mod model {
                pub struct Wrapper<T>(pub T);
                impl<T> Wrapper<T> {pub fn new(t:T)->Self{ Wrapper(t) }}
            }
            mod app {
                use super::model::Wrapper as W;
                use std::fmt::Write as Writer;
                fn run() -> W<String> {
                    let mut s=String::new();
                    s.write_str("ok").unwrap();
                    W::<String>::new(s)
                }
            }
        "#,
        )
        .unwrap();
        assert!(slice.rust.contains("crate :: Wrapper :: < String > :: new"));
        assert!(slice.rust.contains("use :: std :: fmt :: Write as _"));
    }

    #[test]
    fn rejects_scope_loss_and_hidden_unsupported_dependencies() {
        let cases = [
            (
                "mod a { fn f() {} } mod app {fn run(){ crate::a::f() }}",
                "module-visibility",
            ),
            (
                "mod a { pub struct S(i32); } mod app {fn run(s:crate::a::S)->i32 { s.0 }}",
                "module-visibility",
            ),
            (
                "mod a { pub struct S; impl S {fn f(&self){}} } mod app {fn run(s:crate::a::S){s.f()}}",
                "module-visibility",
            ),
            (
                "mod a { pub struct S(i32); } mod app {fn run(){ crate::a::S(2); }}",
                "module-visibility",
            ),
            (
                "mod a {pub struct T;} mod b {pub struct T;} mod app {fn run(){let _=crate::a::T;let _=crate::b::T;}}",
                "module-collision",
            ),
            (
                "mod app {use self::a as b; use self::b as a; fn run(){a()}}",
                "cyclic-import",
            ),
            ("mod app {use std::*; fn run() {}}", "glob-import"),
            (
                "mod a {pub unsafe fn f(){}} mod app {fn run(){crate::a::f()}}",
                "function-signature",
            ),
            (
                "mod a {#[cfg(unix)] pub fn f(){}} mod app {fn run(){crate::a::f()}}",
                "conditional-compilation",
            ),
            (
                "mod a {#[derive(User)] pub struct T;} mod app {fn run(_:crate::a::T){}}",
                "unsupported-derive",
            ),
            (
                "mod a {pub fn f(){foreign!()}} mod app {fn run(){crate::a::f()}}",
                "uncontrolled-macro",
            ),
            (
                "mod a {pub const WIDTH:usize=9;} mod app {fn run(WIDTH:usize) -> usize {crate::a::WIDTH + WIDTH}}",
                "module-collision",
            ),
        ];
        for (text, code) in cases {
            assert_eq!(select(text).unwrap_err().code, code, "{text}");
        }
    }
}
