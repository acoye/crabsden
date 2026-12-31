//! Keep a method's Sync requirement on its trait. Stable Rust rejects
//! repeating the requirement for concrete receivers which cannot be Sync.
use super::{Edit, forward, primitive};
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    GenericArgument, ImplItem, Item, ItemTrait, PathArguments, TraitItem, Type, TypeParamBound,
    parse_quote, spanned::Spanned, visit::Visit,
};

#[derive(Default)]
struct Scope {
    ambiguous: bool,
    objects: BTreeSet<String>,
    parameters: BTreeSet<String>,
    other_bounds: BTreeSet<String>,
}

impl Visit<'_> for Scope {
    fn visit_type_param(&mut self, p: &syn::TypeParam) {
        self.parameters.insert(forward::name(&p.ident));
        syn::visit::visit_type_param(self, p);
    }
    fn visit_type_trait_object(&mut self, obj: &syn::TypeTraitObject) {
        if obj.bounds.len() == 1
            && let Some(TypeParamBound::Trait(t)) = obj.bounds.first()
            && let Some(id) = t.path.get_ident()
        {
            self.objects.insert(forward::name(id));
            return;
        }
        syn::visit::visit_type_trait_object(self, obj);
    }
    fn visit_trait_bound(&mut self, bound: &syn::TraitBound) {
        if let Some(segment) = bound.path.segments.last() {
            self.other_bounds.insert(forward::name(&segment.ident));
        }
        syn::visit::visit_trait_bound(self, bound);
    }
    fn visit_item_mod(&mut self, _: &syn::ItemMod) {
        // Descendants would have access to the private helper.
        self.ambiguous = true;
    }
    fn visit_use_glob(&mut self, _: &syn::UseGlob) {
        self.ambiguous = true;
    }
    fn visit_macro(&mut self, _: &syn::Macro) {
        self.ambiguous = true;
    }
    fn visit_attribute(&mut self, a: &syn::Attribute) {
        self.ambiguous |= !a.path().is_ident("doc");
    }
}

// Replace only a methodless, self-indexed supertrait. Its blanket
// implementation checks the original equality on every concrete type.
// Keep the Sync supertrait directly visible on the object.
fn bound(decl: &ItemTrait, traits: &BTreeMap<String, &ItemTrait>) -> Option<(Edit, String)> {
    let TypeParamBound::Trait(t) = decl.supertraits.first()? else {
        return None;
    };
    let segment = t.path.segments.first()?;
    let family = &segment.ident;
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return None;
    };
    let GenericArgument::AssocType(eq) = args.args.last()? else {
        return None;
    };
    let associated = &eq.ident;
    let Type::Path(ty) = &eq.ty else { return None };
    let scalar = ty.path.get_ident()?;
    let parent = traits.get(&forward::name(family))?;
    let param = &parent.generics.type_params().next()?.ident;
    let marker = &decl.ident;
    let vis = &decl.vis;
    let parent_vis = &parent.vis;
    let mut child = decl.clone();
    child.attrs.clear();
    let mut base = (*parent).clone();
    base.attrs.clear();
    if !primitive(&forward::name(scalar))
        || child != parse_quote!(#vis trait #marker: #family<Self, #associated = #scalar> + Sync {})
        || base != parse_quote!(#parent_vis trait #family<#param> { type #associated; })
    {
        return None;
    }
    let support = quote::quote! {
        mod __rr_dyn_bound {
            pub trait Evidence {}
            impl<V> Evidence for V where V: super::#family<V, #associated = ::core::primitive::#scalar> {}
        }
    };
    Some((
        (t.span().byte_range(), "__rr_dyn_bound::Evidence".into()),
        format!("\n{support}\n"),
    ))
}

fn normalized(sig: &syn::Signature) -> syn::Signature {
    let mut sig = sig.clone();
    if let Some(clause) = &mut sig.generics.where_clause {
        clause.predicates.pop_punct();
    }
    sig
}

pub(super) fn bridge(file: &syn::File) -> Option<(Vec<Edit>, String)> {
    let mut scope = Scope::default();
    scope.visit_file(file);
    if scope.ambiguous || scope.parameters.contains("Sync") {
        return None;
    }
    let mut names = BTreeSet::new();
    let mut traits = BTreeMap::new();
    for item in &file.items {
        for name in forward::defined_names(item) {
            if name == "Sync" || primitive(&name) || !names.insert(name) {
                return None;
            }
        }
        if let Item::Trait(decl) = item {
            traits.insert(forward::name(&decl.ident), decl);
        }
    }
    let mut edits = Vec::new();
    let mut support = String::new();
    for (name, decl) in &traits {
        // A generic consumer can rely on the original inherited bound for
        // type inference. Only open a marker used through objects here.
        if scope.objects.contains(name)
            && !scope.other_bounds.contains(name)
            && let Some((edit, extra)) = bound(decl, &traits)
        {
            if !support.is_empty() {
                return None;
            }
            edits.push(edit);
            support = extra;
        }
    }
    for item in &file.items {
        let Item::Impl(i) = item else { continue };
        let Some((None, path, _)) = &i.trait_ else {
            continue;
        };
        let Some(id) = path.get_ident() else { continue };
        let name = forward::name(id);
        let Some(decl) = traits.get(&name) else {
            continue;
        };
        if scope.parameters.contains(&name) || !decl.generics.params.is_empty() {
            continue;
        }
        for member in &i.items {
            let ImplItem::Fn(method) = member else {
                continue;
            };
            let sig = &method.sig;
            let Some(clause) = &sig.generics.where_clause else {
                continue;
            };
            // Require identical signatures including the original sole
            // predicate. No weaker, additional or impl-only bounds qualify.
            if sig.generics.params.is_empty()
                && clause.predicates.len() == 1
                && clause.predicates[0] == parse_quote!(Self: Sync)
                && decl
                    .items
                    .iter()
                    .any(|m| matches!(m, TraitItem::Fn(f) if f.sig.ident == sig.ident && normalized(&f.sig) == normalized(sig)))
            {
                edits.push((clause.span().byte_range(), String::new()));
            }
        }
    }
    (!edits.is_empty()).then_some((edits, support))
}
