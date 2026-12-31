//! Rattle opens a trait object to reveal its concrete type. Dispatch a
//! whole operation on that type, keeping clones and drops in its body.
//! Only single-borrow functions retain their dynamic entry points. Multiple
//! borrows and producers with omitted associated types require concrete
//! callers. Downstream generic bounds that need Clone must say so explicitly.
use crate::{Diagnostic, Result, forward};
use quote::ToTokens;
use std::{collections::BTreeSet, ops::Range};
use syn::{
    FnArg, Item, ItemFn, ItemTrait, Pat, ReturnType, TraitItem, Type, TypeParamBound,
    spanned::Spanned,
    visit::{self, Visit},
};

type Edit = (Range<usize>, String);

mod guarded;
mod lending;

pub(super) fn adapt_native(rust: &mut String) -> Result<usize> {
    if rust.contains("Sync") && rust.contains("trait") && rust.contains("impl") {
        let file = forward::parse(rust)?;
        if let Some((edits, support)) = guarded::bridge(&file) {
            let count = edits.len();
            return apply(rust, edits, support, count);
        }
    }
    if rust.contains("dyn") && rust.contains("Box") && rust.contains("for") {
        let file = forward::parse(rust)?;
        if let Some((edits, extra)) = lending::bridge(&file) {
            return apply(rust, edits, extra, 1);
        }
    }
    adapt(rust)
}

fn primitive(name: &str) -> bool {
    matches!(
        name,
        "bool" | "u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16" | "i32" | "i64" | "isize"
    )
}

fn scalar(output: &ReturnType) -> bool {
    match output {
        ReturnType::Default => true,
        ReturnType::Type(_, ty) => {
            matches!(&**ty, Type::Tuple(t) if t.elems.is_empty())
                || matches!(&**ty, Type::Path(p) if p.qself.is_none() &&
                p.path.get_ident().is_some_and(|id| primitive(&forward::name(id))))
        }
    }
}

fn ordinary(sig: &syn::Signature) -> bool {
    sig.generics.params.is_empty()
        && sig.generics.where_clause.is_none()
        && sig.unsafety.is_none()
        && sig.asyncness.is_none()
        && sig.abi.is_none()
        && sig.constness.is_none()
        && sig.variadic.is_none()
}

// A single, unqualified Clone supertrait and required receiver methods only.
fn cloning(t: &ItemTrait) -> Option<Vec<usize>> {
    if !t.generics.params.is_empty()
        || t.generics.where_clause.is_some()
        || t.unsafety.is_some()
        || t.auto_token.is_some()
        || t.supertraits.len() != 1
        || t.supertraits[0] != syn::parse_quote!(Clone)
    {
        return None;
    }
    let mut sized = Vec::new();
    for member in &t.items {
        let TraitItem::Fn(f) = member else {
            return None;
        };
        let sig = &f.sig;
        let receiver = sig.receiver()?;
        if f.default.is_some()
            || !ordinary(sig)
            || sig.inputs.len() != 1
            || receiver.reference.is_none()
            || receiver.colon_token.is_some()
            || sig.ident == "clone"
        {
            return None;
        }
        if !scalar(&sig.output) {
            let ReturnType::Type(_, ty) = &sig.output else {
                return None;
            };
            if **ty != syn::parse_quote!(Self)
                && **ty != syn::parse_quote!(Vec<Self>)
                && **ty != syn::parse_quote!(Option<Self>)
            {
                return None;
            }
            sized.push(ty.span().byte_range().end);
        }
    }
    (!sized.is_empty()).then_some(sized)
}

// Only an omitted, required associated type is evidence of an invalid dyn
// use. Explicit bindings and associated types gated on Sized stay alone.
fn producer(t: &ItemTrait) -> bool {
    if t.unsafety.is_some()
        || t.auto_token.is_some()
        || !t.supertraits.is_empty()
        || t.generics.where_clause.is_some()
        || !t
            .generics
            .params
            .iter()
            .all(|p| matches!(p, syn::GenericParam::Type(x) if x.default.is_none()))
    {
        return false;
    }
    let [TraitItem::Type(ty), TraitItem::Fn(f)] = t.items.as_slice() else {
        return false;
    };
    let associated = &ty.ident;
    ty.generics.params.is_empty()
        && ty.generics.where_clause.is_none()
        && ty.default.is_none()
        && ordinary(&f.sig)
        && f.default.is_none()
        && f.sig.receiver().is_some_and(|r| r.reference.is_some())
        && f.sig.output == syn::parse_quote!(-> Self::#associated)
}

struct Plan<'a> {
    decl: &'a ItemTrait,
    factory: bool,
    opaque: bool,
    openings: BTreeSet<usize>,
    edits: Vec<Edit>,
    methods: String,
    bodies: String,
}

impl Plan<'_> {
    fn object<'a>(&self, ty: &'a Type) -> Option<(&'a syn::TypeTraitObject, bool)> {
        let Type::Reference(r) = ty else { return None };
        let Type::TraitObject(obj) = &*r.elem else {
            return None;
        };
        if obj.bounds.len() != 1 || r.lifetime.is_some() {
            return None;
        }
        let TypeParamBound::Trait(b) = &obj.bounds[0] else {
            return None;
        };
        if b.path.leading_colon.is_some()
            || b.path.segments.len() != 1
            || b.lifetimes.is_some()
            || !matches!(b.modifier, syn::TraitBoundModifier::None)
            || b.path.segments[0].ident != self.decl.ident
        {
            return None;
        }
        let count = match &b.path.segments[0].arguments {
            syn::PathArguments::None => 0,
            syn::PathArguments::AngleBracketed(args)
                if args.args.iter().all(|a| {
                    matches!(a, syn::GenericArgument::Type(Type::Path(p))
                        if p.qself.is_none() && p.path.get_ident().is_some())
                }) =>
            {
                args.args.len()
            }
            _ => return None,
        };
        (count == self.decl.generics.params.len()).then_some((obj, r.mutability.is_some()))
    }

    fn function(&mut self, f: &ItemFn) {
        let sig = &f.sig;
        if !ordinary(sig) || !scalar(&sig.output) || sig.inputs.is_empty() {
            return;
        }
        let mut args = Vec::new();
        for arg in &sig.inputs {
            let FnArg::Typed(a) = arg else { return };
            let Pat::Ident(p) = &*a.pat else { return };
            if p.by_ref.is_some()
                || p.subpat.is_some()
                || p.mutability.is_some()
                || !a.attrs.is_empty()
            {
                return;
            }
            let Some((obj, mutable)) = self.object(&a.ty) else {
                return;
            };
            args.push((&p.ident, obj, mutable));
        }
        let name = &self.decl.ident;
        for (arg, obj, mutable) in &args {
            let range = obj.span().byte_range();
            self.openings.remove(&range.start);
            if self.factory {
                self.edits
                    .push((range, format!("(impl {})", obj.bounds.to_token_stream())));
            } else if args.len() > 1 {
                // A vtable cannot accept another independently opened
                // generic. These calls require concrete borrows on both sides.
                self.edits
                    .push((range, format!("(impl {name} + ::core::clone::Clone)")));
            } else {
                let mode = if *mutable { "mut " } else { "" };
                let ret = sig.output.to_token_stream();
                let offset = f.block.brace_token.span.open().byte_range().start;
                let call = format!("__rr_dyn_call_{offset}");
                let body = format!("__rr_dyn_body_{offset}");
                self.methods
                    .push_str(&format!("fn {call}(&{mode}self) {ret};\n"));
                self.bodies.push_str(&format!(
                    "fn {call}(&{mode}self) {ret} {{ super::{body}(self) }}\n"
                ));
                self.edits.push((offset..offset, format!(
                    "{{ __rr_dyn_open::Bridge::{call}({arg}) }}\nfn {body}({arg}: &{mode}(impl {name} + ::core::clone::Clone)) {ret} "
                )));
            }
        }
    }
}

impl Visit<'_> for Plan<'_> {
    fn visit_type_trait_object(&mut self, obj: &syn::TypeTraitObject) {
        if obj.bounds.iter().any(|b| {
            matches!(b, TypeParamBound::Trait(t)
            if t.path.segments.last().is_some_and(|s| s.ident == self.decl.ident))
        }) {
            self.openings.insert(obj.span().byte_range().start);
        }
    }

    fn visit_local(&mut self, local: &syn::Local) {
        if !self.factory
            && let Pat::Type(pat) = &local.pat
            && matches!(&*pat.pat, Pat::Ident(p) if p.mutability.is_none() && p.by_ref.is_none() && p.subpat.is_none())
            && let Some((obj, mutable)) = self.object(&pat.ty)
            && let Some(init) = &local.init
            && let syn::Expr::Reference(borrow) = &*init.expr
            && matches!(&*borrow.expr, syn::Expr::Path(p) if p.qself.is_none() && p.path.get_ident().is_some())
            && borrow.mutability.is_some() == mutable
        {
            // Keep the receiver opaque so an inherent method on the
            // concrete type cannot replace the original trait method.
            let name = &self.decl.ident;
            let mode = if mutable { "mut " } else { "" };
            let bound = format!("&{mode}(impl {name} + ::core::clone::Clone)");
            let range = init.expr.span().byte_range();
            self.edits.push((
                pat.colon_token.span.byte_range().start..obj.span().byte_range().end,
                String::new(),
            ));
            self.edits.push((
                range.start..range.start,
                format!("{{ fn __rr_dyn_hide(x: {bound}) -> {bound} {{ x }} __rr_dyn_hide("),
            ));
            self.edits.push((range.end..range.end, ") }".into()));
            return;
        }
        visit::visit_local(self, local);
    }

    fn visit_trait_bound(&mut self, b: &syn::TraitBound) {
        // Restore the original Clone proof on generic and associated bounds.
        if !self.factory && b.path.is_ident(&self.decl.ident) {
            let pos = b.span().byte_range().end;
            self.edits
                .push((pos..pos, " + ::core::clone::Clone".into()));
        }
        visit::visit_trait_bound(self, b);
    }

    fn visit_item(&mut self, item: &Item) {
        self.opaque |= matches!(item, Item::Mod(_) | Item::Macro(_));
        self.opaque |= forward::defined_names(item).iter().any(|id| {
            primitive(id) || matches!(id.as_str(),"Clone" | "Vec" | "Option" | "core" | "Sized")
                || (id == &forward::name(&self.decl.ident)
                    && !matches!(item, Item::Trait(t) if t.ident.span().byte_range() == self.decl.ident.span().byte_range()))
        });
        visit::visit_item(self, item);
    }

    fn visit_type_param(&mut self, p: &syn::TypeParam) {
        self.opaque |= p.ident == self.decl.ident || p.ident == "Clone";
        visit::visit_type_param(self, p);
    }

    fn visit_ident(&mut self, id: &syn::Ident) {
        // A concrete reference may have different layout and type identity
        // from the original erased reference. Do not expose either as data.
        self.opaque |= matches!(
            forward::name(id).as_str(),
            "size_of"
                | "size_of_val"
                | "align_of"
                | "align_of_val"
                | "ptr"
                | "type_name"
                | "type_name_of_val"
                | "type_id"
                | "TypeId"
                | "Any"
        );
    }

    fn visit_type_ptr(&mut self, _: &syn::TypePtr) {
        self.opaque = true;
    }

    fn visit_use_glob(&mut self, _: &syn::UseGlob) {
        self.opaque = true;
    }
    fn visit_macro(&mut self, _: &syn::Macro) {
        self.opaque = true;
    }
    fn visit_attribute(&mut self, a: &syn::Attribute) {
        self.opaque |= matches!(
            a.path().get_ident().map(forward::name).as_deref(),
            Some("no_implicit_prelude" | "cfg" | "cfg_attr" | "macro_use")
        );
    }
}

pub(super) fn adapt(rust: &mut String) -> Result<usize> {
    if !rust.contains("dyn") || !rust.contains("trait") {
        return Ok(0);
    }
    let file = forward::parse(rust)?;
    let mut edits = Vec::new();
    let mut extra = String::new();
    let mut count = 0;
    let mut candidates = 0;
    for item in &file.items {
        let Item::Trait(decl) = item else { continue };
        let sized = cloning(decl);
        if sized.is_none() && !producer(decl) {
            continue;
        }
        // Bound the number of whole-file passes on untrusted declarations.
        candidates += 1;
        if candidates > 8 {
            return Ok(0);
        }
        let mut plan = Plan {
            decl,
            factory: sized.is_none(),
            opaque: false,
            openings: BTreeSet::new(),
            edits: vec![],
            methods: String::new(),
            bodies: String::new(),
        };
        plan.visit_file(&file);
        if plan.opaque || plan.openings.is_empty() {
            continue;
        }
        let initial = plan.openings.len();
        for other in &file.items {
            if let Item::Fn(f) = other {
                plan.function(f);
            }
        }
        if !plan.openings.is_empty() {
            continue;
        }
        if let Some(positions) = sized {
            if !extra.is_empty() || plan.methods.is_empty() {
                return Ok(0);
            }
            let name = &decl.ident;
            plan.edits.push((
                decl.supertraits[0].span().byte_range(),
                "__rr_dyn_open::Bridge".into(),
            ));
            for pos in positions {
                plan.edits
                    .push((pos..pos, " where Self: ::core::marker::Sized".into()));
            }
            // The private supertrait can only be obtained through the
            // blanket implementation, so implementors still require Clone.
            extra = format!(
                "\nmod __rr_dyn_open {{
                pub trait Bridge {{ {} }}
                impl<T: super::{name} + ::core::clone::Clone> Bridge for T {{ {} }}
            }}\n",
                plan.methods, plan.bodies
            );
        }
        count += initial;
        edits.extend(plan.edits);
    }
    if edits.is_empty() {
        return Ok(0);
    }
    apply(rust, edits, extra, count)
}

fn apply(rust: &mut String, mut edits: Vec<Edit>, extra: String, count: usize) -> Result<usize> {
    if rust.contains("__rr_dyn_") {
        return Err(Diagnostic::new(
            "dyn-trait",
            "reserved dynamic dispatch helper name",
        ));
    }
    edits.sort_by_key(|(r, _)| r.start);
    let mut result = String::new();
    let mut cursor = 0;
    for (r, replacement) in edits {
        result.push_str(
            rust.get(cursor..r.start).ok_or_else(|| {
                Diagnostic::new("dyn-trait", "overlapping dynamic dispatch edits")
            })?,
        );
        result.push_str(&replacement);
        cursor = r.end;
    }
    result.push_str(&rust[cursor..]);
    result.push_str(&extra);
    *rust = result;
    Ok(count)
}
