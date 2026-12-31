//! Constructors and fresh zero-filled vectors can appear in crates with
//! named imports. Check the final graph for competing extension methods.
use super::{Bindings, Edit, MAX_EDITS, forward, invalid, storage};
use crate::{Result, package::Package, reverse};
use std::{collections::BTreeMap, path::PathBuf};
use syn::{
    Expr, FnArg, GenericParam, Ident, Item, Pat, Stmt, Type, parse_quote,
    spanned::Spanned,
    visit::{self, Visit},
};

#[derive(Default)]
struct Names {
    zeroable: usize,
    shadowed: bool,
    ambiguous: bool,
    checked: bool,
}

impl Visit<'_> for Names {
    fn visit_ident(&mut self, id: &Ident) {
        let name = forward::name(id);
        self.zeroable += usize::from(name == "Zeroable");
        self.shadowed |= name.starts_with("__rr_checked_");
    }

    fn visit_item(&mut self, item: &Item) {
        self.shadowed |= forward::defined_names(item).iter().any(|name| {
            matches!(name.as_str(), "std" | "Copy" | "eprintln" | "assert")
                || storage::reserved(name)
        });
        self.ambiguous |= matches!(item, Item::Macro(_) | Item::Verbatim(_));
        visit::visit_item(self, item);
    }

    fn visit_trait_item(&mut self, item: &syn::TraitItem) {
        self.ambiguous |= match item {
            syn::TraitItem::Fn(f) => matches!(
                forward::name(&f.sig.ident).as_str(),
                "extend_zeroed" | "zeroed"
            ),
            syn::TraitItem::Macro(_) | syn::TraitItem::Verbatim(_) => true,
            _ => false,
        };
        visit::visit_trait_item(self, item);
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        self.shadowed |=
            matches!(stmt, Stmt::Item(_)) || matches!(stmt, Stmt::Macro(m) if !diagnostic(m));
        if let Stmt::Local(local) = stmt
            && let Pat::Ident(name) = &local.pat
            && name.ident == "__rr_checked_count"
        {
            self.checked = true;
        }
        visit::visit_stmt(self, stmt);
    }

    fn visit_item_fn(&mut self, f: &syn::ItemFn) {
        self.checked |= f.sig.ident == "__rr_checked_zeroed";
        visit::visit_item_fn(self, f);
    }
}

pub(super) fn diagnostic(stmt: &syn::StmtMacro) -> bool {
    stmt.attrs.is_empty()
        && stmt.semi_token.is_some()
        && (stmt.mac.path.is_ident("assert") || stmt.mac.path.is_ident("eprintln"))
}

fn ambiguous(file: &syn::File) -> bool {
    let mut names = Names::default();
    names.visit_file(file);
    names.ambiguous
}

// Each package is translated before its dependencies have been linked.
// Recheck the staged bytes, never the input paths. An opaque provider in
// even a transitive package may have been re-exported by a direct dependency.
pub(in crate::crate_target) fn guard(package: &Package) -> Result<()> {
    let files = package
        .report()
        .artifacts
        .keys()
        .filter(|path| path.ends_with(".rs"))
        .filter_map(|path| package.file(path));
    let mut checked = false;
    for source in files.clone().filter(|s| s.contains("__rr_checked_")) {
        let mut names = Names::default();
        names.visit_file(&forward::parse(source)?);
        checked |= names.checked;
    }
    if checked {
        for source in files {
            if ambiguous(&forward::parse(source)?) {
                return Err(invalid(
                    "cannot rule out a competing zeroed or extend_zeroed method in the dependency graph",
                ));
            }
        }
    }
    Ok(())
}

// The seal is in a nested private module. Even code in the surrounding
// source module cannot name it to add a user-provided implementation.
fn primitive_bound() -> String {
    let mut result = String::from(
        "mod __rr_checked_storage {
        mod seal { pub trait Supported {} }
        pub(super) trait Zeroable: seal::Supported + ::std::marker::Copy { const ZERO: Self; }\n",
    );
    for &ty in storage::PRIMITIVES {
        let zero = storage::zero(ty);
        result.push_str(&format!(
            "impl seal::Supported for ::std::primitive::{ty} {{}}
             impl Zeroable for ::std::primitive::{ty} {{ const ZERO: Self = {zero}; }}\n"
        ));
    }
    result.push('}');
    result
}

struct Fresh<'a> {
    local: &'a Ident,
    count: &'a Ident,
    call: &'a Stmt,
}

impl<'a> Fresh<'a> {
    fn inspect(sig: &'a syn::Signature, body: &'a syn::Block) -> Option<Self> {
        let [
            first @ Stmt::Local(let_stmt),
            call @ Stmt::Expr(Expr::MethodCall(m), Some(_)),
            ..,
        ] = body.stmts.as_slice()
        else {
            return None;
        };
        let Pat::Ident(binding) = &let_stmt.pat else {
            return None;
        };
        let local = &binding.ident;
        let Expr::Path(arg) = m.args.first()? else {
            return None;
        };
        let count = arg.path.get_ident()?;
        if !sig.inputs.iter().any(|a| {
            matches!(a, FnArg::Typed(a)
            if a.attrs.is_empty() && *a.ty == parse_quote!(usize)
            && matches!(&*a.pat, Pat::Ident(id) if id.ident == *count
                && id.subpat.is_none() && id.by_ref.is_none() && id.mutability.is_none()))
        }) || *first != parse_quote!(let mut #local = Vec::new();)
            || *call != parse_quote!(#local.extend_zeroed(#count);)
        {
            return None;
        }
        let mut names = Bindings::default();
        names.visit_signature(sig);
        names.visit_block(body);
        if [local, count]
            .iter()
            .any(|id| names.0.get(&forward::name(id)) != Some(&1))
        {
            return None;
        }
        Some(Self { local, count, call })
    }

    fn fill(&self, zero: &str) -> Edit {
        let Self { local, count, .. } = self;
        (self.call.span().byte_range(), format!("{{
            let __rr_checked_count = {count};
            if let ::std::result::Result::Err(_) = ::std::vec::Vec::try_reserve_exact(&mut {local}, __rr_checked_count) {{
                ::std::process::abort();
            }}
            ::std::vec::Vec::resize(&mut {local}, __rr_checked_count, {zero});
        }}"))
    }
}

fn generic(f: &syn::ItemFn) -> Option<[Edit; 2]> {
    let GenericParam::Type(param) = f.sig.generics.params.first()? else {
        return None;
    };
    let ty = &param.ident;
    let name = forward::name(ty);
    if storage::reserved(&name) || matches!(name.as_str(), "Zeroable" | "Copy" | "std") {
        return None;
    }
    let fresh = Fresh::inspect(&f.sig, &f.block)?;
    let (function, count, local) = (&f.sig.ident, fresh.count, fresh.local);
    // Exact, private shape only. A public generic contract is not equivalent
    // to the private, sealed subset supported by this projection.
    if *f
        != parse_quote!(fn #function<#ty: Zeroable + Copy>(#count: usize) -> Vec<#ty> {
            let mut #local = Vec::new();
            #local.extend_zeroed(#count);
            #local
        })
    {
        return None;
    }
    Some([
        (
            param.bounds.first()?.span().byte_range(),
            "self::__rr_checked_storage::Zeroable".into(),
        ),
        fresh.fill(&format!(
            "<{ty} as self::__rr_checked_storage::Zeroable>::ZERO"
        )),
    ])
}

fn field(file: &syn::File, imp: &syn::ItemImpl, method: &syn::ImplItemFn) -> Option<Edit> {
    if imp.trait_.is_some()
        || imp
            .generics
            .params
            .iter()
            .any(|p| !matches!(p, GenericParam::Lifetime(_)))
        || !method.sig.generics.params.is_empty()
        || method
            .sig
            .inputs
            .iter()
            .any(|arg| matches!(arg, FnArg::Receiver(_)))
    {
        return None;
    }
    let Type::Path(owner) = &*imp.self_ty else {
        return None;
    };
    if owner.qself.is_some() || owner.path.leading_colon.is_some() || owner.path.segments.len() != 1
    {
        return None;
    }
    let id = &owner.path.segments.first()?.ident;
    let fresh = Fresh::inspect(&method.sig, &method.block)?;
    let Stmt::Expr(Expr::Struct(init), None) = method.block.stmts.last()? else {
        return None;
    };
    if !(init.path.is_ident(id) || init.path.is_ident("Self"))
        || !init.fields.iter().any(|f| {
            f.colon_token.is_none()
                && f.attrs.is_empty()
                && matches!(&f.member, syn::Member::Named(n) if n == fresh.local)
        })
    {
        return None;
    }
    let field = file.items.iter().find_map(|i| match i {
        Item::Struct(s) if s.ident == *id => s
            .fields
            .iter()
            .find(|f| f.ident.as_ref() == Some(fresh.local)),
        _ => None,
    })?;
    let Type::Path(path) = &field.ty else {
        return None;
    };
    if path.qself.is_some() || path.path.leading_colon.is_some() || path.path.segments.len() != 1 {
        return None;
    }
    let segment = path.path.segments.first()?;
    let syn::PathArguments::AngleBracketed(args) = &segment.arguments else {
        return None;
    };
    if segment.ident != "Vec" || args.args.len() != 1 {
        return None;
    }
    let syn::GenericArgument::Type(Type::Path(t)) = args.args.first()? else {
        return None;
    };
    let ty = forward::name(t.path.get_ident()?);
    if t.qself.is_some() || !storage::PRIMITIVES.contains(&ty.as_str()) {
        return None;
    }
    let zero = storage::zero(&ty);
    let literal = if ty == "bool" {
        zero.into()
    } else {
        format!("{zero}{ty}")
    };
    Some(fresh.fill(&literal))
}

// A named import can bring a trait into scope. Collect only primitive
// constructors in this path. The graph guard rechecks trait definitions in
// all generated dependencies before the result can be compiled or published.
struct Constructors<'a>(&'a mut Vec<Edit>);

impl Visit<'_> for Constructors<'_> {
    fn visit_expr_call(&mut self, call: &syn::ExprCall) {
        if self.0.len() > MAX_EDITS {
            return;
        }
        if let Some(edit) = storage::allocate(call, true) {
            self.0.push(edit);
        }
        visit::visit_expr_call(self, call);
    }
}

pub(super) fn collect(
    file: &syn::File,
    sources: &BTreeMap<PathBuf, String>,
    constructors: bool,
) -> Vec<Edit> {
    let mut names = Names::default();
    names.visit_file(file);
    if names.ambiguous || names.shadowed {
        return vec![];
    }
    let import = file
        .items
        .iter()
        .find(|item| matches!(item, Item::Use(u) if *u == parse_quote!(use std::vec::Zeroable;)));
    let mut edits = Vec::new();
    for item in &file.items {
        match item {
            Item::Fn(f) => {
                if names.zeroable == 2
                    && let Some(import) = import
                    && let Some(helper) = generic(f)
                {
                    edits.push((import.span().byte_range(), primitive_bound()));
                    edits.extend(helper);
                } else if constructors && f.sig.generics.params.is_empty() {
                    Constructors(&mut edits).visit_block(&f.block);
                }
            }
            Item::Impl(imp) => {
                for member in &imp.items {
                    if let syn::ImplItem::Fn(method) = member
                        && let Some(edit) = field(file, imp, method)
                    {
                        edits.push(edit);
                        if edits.len() > MAX_EDITS {
                            return edits;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if edits.is_empty() {
        return edits;
    }
    if sources.len() > 64 || sources.values().map(String::len).sum::<usize>() > 2 * 1024 * 1024 {
        return vec![];
    }
    for (path, text) in sources {
        let parsed = if path.extension().is_some_and(|s| s == "rt") {
            reverse::module_syntax(text, false)
        } else {
            forward::parse(text)
        };
        if parsed.as_ref().map_or(true, ambiguous) {
            return vec![];
        }
    }
    edits
}
