//! An existing Arc error can cross a callback boundary unchanged. Accept a
//! single local error family whose shared cause is never inspected or built.
//! Keep the concrete cause in the caller, including its original Error impl.
use super::*;
use crate::modules::{SharedError, label};
use syn::{Fields, Generics, Ident, PathArguments, visit_mut};

const PARAM: &str = "__CrabsdenSharedCause";

pub(in crate::modules::slice) struct Plan {
    pub(in crate::modules::slice) cause: Id,
    outer: Id,
    variants: BTreeSet<String>,
}

fn modeled(closure: &Closure, name: &Ident) -> bool {
    closure.error_impls.iter().any(|item| matches!(item, Item::Impl(i)
        if matches!(&*i.self_ty,Type::Path(p) if p.qself.is_none() && p.path.leading_colon.is_none()
            && p.path.segments.len()==2 && p.path.segments[0].ident=="crate" && p.path.segments[1].ident==*name)
            && i.trait_.as_ref().is_some_and(|(_,path,_)|*path==parse_quote!(::std::error::Error))))
}

fn shared(ty: &Type) -> Option<&Ident> {
    let Type::Path(p) = ty else { return None };
    let PathArguments::AngleBracketed(args) = &p.path.segments.last()?.arguments else {
        return None;
    };
    let syn::GenericArgument::Type(Type::Path(inner)) = args.args.first()? else {
        return None;
    };
    let id = &inner.path.segments.last()?.ident;
    (*ty == parse_quote!(::std::sync::Arc<crate::#id>)).then_some(id)
}

pub(in crate::modules::slice) fn detect(
    index: &Index<'_>,
    closure: &Closure,
    selected: &Id,
) -> Result<Option<Plan>> {
    // Outside an unwind adapter, restrict this extra pass to generic
    // carriers of nested errors beyond the direct conversion profile.
    let nested = closure.parameters.len() > 2
        && matches!(&closure.items[selected],
        Item::Fn(f) if f.sig.generics.type_params().next().is_some());
    if (!closure.unwind && !nested) || closure.parameters.is_empty() || index.graph.main.harness {
        return Ok(None);
    }
    let mut plan: Option<Plan> = None;
    for (id, item) in &closure.items {
        let Item::Enum(en) = item else { continue };
        if !modeled(closure, &en.ident) || !en.generics.params.is_empty() {
            continue;
        }
        let Item::Enum(original) = index.item(id) else {
            return Err(invalid());
        };
        for (v, old) in en.variants.iter().zip(&original.variants) {
            let Fields::Unnamed(fields) = &v.fields else {
                continue;
            };
            let Some(inner) = fields.unnamed.first().and_then(|f| shared(&f.ty)) else {
                continue;
            };
            if fields.unnamed.len() != 1
                || !old
                    .fields
                    .iter()
                    .next()
                    .is_some_and(|f| f.attrs.len() == 1 && f.attrs[0] == parse_quote!(#[source]))
            {
                return Err(invalid());
            }
            let mut candidates = closure
                .items
                .iter()
                .filter(|(_, it)| matches!(it, Item::Enum(e) if e.ident==*inner));
            let (cause, _) = candidates.next().ok_or_else(invalid)?;
            if candidates.next().is_some() || !modeled(closure, inner) || cause == id {
                return Err(invalid());
            }
            let p = plan.get_or_insert_with(|| Plan {
                cause: cause.clone(),
                outer: id.clone(),
                variants: BTreeSet::new(),
            });
            if p.cause != *cause || p.outer != *id {
                return Err(invalid());
            }
            p.variants.insert(name(&v.ident));
        }
    }
    Ok(plan)
}

fn mentions(node: &impl quote::ToTokens, names: &BTreeSet<String>) -> bool {
    let mut identifiers = BTreeSet::new();
    host_calls::identifiers(node, &mut identifiers);
    !identifiers.is_disjoint(names)
}

struct Guard<'a> {
    outer: &'a Ident,
    variants: &'a BTreeSet<String>,
    invalid: bool,
}

impl Visit<'_> for Guard<'_> {
    fn visit_ident(&mut self, id: &Ident) {
        self.invalid |= self.variants.contains(&name(id))
            || matches!(
                name(id).as_str(),
                "source" | "downcast" | "downcast_ref" | "downcast_mut"
            );
    }
    fn visit_macro(&mut self, mac: &syn::Macro) {
        let mut names = BTreeSet::new();
        host_calls::identifiers(mac, &mut names);
        self.invalid |= names.iter().any(|id| {
            matches!(
                id.as_str(),
                "source" | "downcast" | "downcast_ref" | "downcast_mut"
            )
        });
        if names.is_disjoint(self.variants) {
            return;
        }
        let outer = self.outer;
        let Ok(value) = mac.parse_body_with(|input: syn::parse::ParseStream| {
            let value: Expr = input.parse()?;
            let _: syn::Token![,] = input.parse()?;
            let pat = syn::Pat::parse_single(input)?;
            let _ = input.parse::<Option<syn::Token![,]>>()?;
            Ok((value, pat))
        }) else {
            self.invalid = true;
            return;
        };
        self.invalid |= !mac.path.is_ident("matches")
            || !self.variants.iter().any(|variant| {
                syn::parse_str::<Ident>(variant)
                    .is_ok_and(|v| value.1 == parse_quote!(Err(crate::#outer::#v(_))))
            });
        self.visit_expr(&value.0);
    }
}

struct Apply<'a> {
    names: &'a BTreeSet<String>,
    param: &'a Ident,
    invalid: bool,
}
fn carrier(p: &syn::TypePath, names: &BTreeSet<String>) -> bool {
    p.qself.is_none()
        && p.path.leading_colon.is_none()
        && p.path.segments.len() == 2
        && p.path.segments[0].ident == "crate"
        && names.contains(&name(&p.path.segments[1].ident))
}

// Only resolved type paths can add a generic argument. A value binding or
// method with the same spelling must not change a declaration's signature.
fn carries(item: &Item, names: &BTreeSet<String>) -> bool {
    struct Types<'a>(&'a BTreeSet<String>, bool);
    impl Visit<'_> for Types<'_> {
        fn visit_type_path(&mut self, ty: &syn::TypePath) {
            self.1 |= carrier(ty, self.0);
            syn::visit::visit_type_path(self, ty);
        }
    }
    let mut types = Types(names, false);
    match item {
        Item::Fn(f) => types.visit_signature(&f.sig),
        Item::Type(t) => types.visit_type(&t.ty),
        Item::Struct(t) => types.visit_fields(&t.fields),
        Item::Impl(i) => types.visit_type(&i.self_ty),
        _ => {}
    }
    types.1
}

impl VisitMut for Apply<'_> {
    fn visit_type_path_mut(&mut self, p: &mut syn::TypePath) {
        visit_mut::visit_type_path_mut(self, p);
        if carrier(p, self.names) {
            let param = self.param;
            match &mut p.path.segments[1].arguments {
                a @ PathArguments::None => {
                    *a = PathArguments::AngleBracketed(parse_quote!(<#param>))
                }
                PathArguments::AngleBracketed(a) => a.args.push(parse_quote!(#param)),
                _ => self.invalid = true,
            }
        }
    }
}

fn declare(generics: &mut Generics, param: &Ident) -> Result<()> {
    if generics
        .params
        .iter()
        .any(|p| matches!(p,syn::GenericParam::Type(t) if t.default.is_some()))
    {
        return Err(invalid());
    }
    generics
        .params
        .push(parse_quote!(#param: ::std::error::Error + Send + Sync + 'static));
    Ok(())
}

impl Plan {
    pub(in crate::modules::slice) fn apply(
        self,
        index: &Index<'_>,
        closure: &mut Closure,
        selected: &Id,
    ) -> Result<SharedError> {
        if !closure.parameters.is_empty() || !closure.renames.is_empty() {
            return Err(invalid());
        }
        let Item::Enum(inner) = index.item(&self.cause) else {
            return Err(invalid());
        };
        let Item::Enum(en) = closure.items.get_mut(&self.outer).ok_or_else(invalid)? else {
            return Err(invalid());
        };
        let outer = en.ident.clone();
        let param = Ident::new(PARAM, proc_macro2::Span::call_site());
        let mut evidence = SharedError {
            argument: format!("{}::{}", label(&self.cause.0), inner.ident),
            parameter: PARAM.into(),
            variants: self.variants.clone(),
            declarations: BTreeSet::new(),
        };
        for v in &mut en.variants {
            if self.variants.contains(&name(&v.ident)) {
                let f = v.fields.iter_mut().next().ok_or_else(invalid)?;
                if shared(&f.ty) != Some(&inner.ident) {
                    return Err(invalid());
                }
                f.ty = parse_quote!(::std::sync::Arc<#param>);
            }
        }
        let mut clone = false;
        for attr in &mut en.attrs {
            if *attr == parse_quote!(#[derive(Clone, Debug)])
                || *attr == parse_quote!(#[derive(Debug, Clone)])
            {
                clone = true;
                *attr = parse_quote!(#[derive(Debug)]);
            } else if !attr.path().is_ident("doc") {
                return Err(invalid());
            }
        }
        if !clone
            || index.bound(&self.outer.0, "__value")
            || index.shadowed_macro(&self.outer.0, "Clone")
        {
            return Err(invalid());
        }
        closure.prelude.extend(["Send".into(), "Sync".into()]);
        let mut guard = Guard {
            outer: &outer,
            variants: &self.variants,
            invalid: false,
        };
        let original = BTreeSet::from([name(&inner.ident)]);
        for (id, item) in &closure.items {
            if index.bound(&id.0, PARAM)
                || mentions(index.item(id), &BTreeSet::from([PARAM.into()]))
                || mentions(item, &original)
            {
                return Err(invalid());
            }
            if id != &self.outer {
                guard.visit_item(item);
            }
        }
        if guard.invalid
            || closure
                .error_impls
                .iter()
                .any(|item| mentions(item, &original))
        {
            return Err(invalid());
        }
        // Compute all nominal carriers, including alias and struct chains.
        let mut names = BTreeSet::from([name(&outer)]);
        loop {
            let size = names.len();
            for item in closure.items.values() {
                let key = match item {
                    Item::Type(t) if carries(item, &names) => &t.ident,
                    Item::Struct(t) if carries(item, &names) => &t.ident,
                    _ => continue,
                };
                names.insert(name(key));
            }
            if names.len() == size {
                break;
            }
        }
        let mut rewrite = Apply {
            names: &names,
            param: &param,
            invalid: false,
        };
        for (id, item) in &mut closure.items {
            let dependent = carries(item, &names);
            let (key, generics) = match item {
                Item::Enum(e) if *id == self.outer => (&e.ident, &mut e.generics),
                Item::Struct(s) if names.contains(&name(&s.ident)) => (&s.ident, &mut s.generics),
                Item::Type(t) if names.contains(&name(&t.ident)) => (&t.ident, &mut t.generics),
                Item::Fn(f) if dependent => (&f.sig.ident, &mut f.sig.generics),
                Item::Impl(i) if i.trait_.is_none() && dependent => {
                    declare(&mut i.generics, &param)?;
                    rewrite.visit_item_impl_mut(i);
                    continue;
                }
                _ if mentions(item, &names) => return Err(invalid()),
                _ => continue,
            };
            declare(generics, &param)?;
            evidence
                .declarations
                .insert(format!("{}::{}", label(&id.0), key));
            rewrite.visit_item_mut(item);
        }
        for item in &mut closure.error_impls {
            if let Item::Impl(i) = item
                && *i.self_ty == parse_quote!(crate::#outer)
            {
                declare(&mut i.generics, &param)?;
                rewrite.visit_item_impl_mut(i);
            } else if mentions(item, &names) {
                return Err(invalid());
            }
        }
        if rewrite.invalid || !carries(&closure.items[selected], &names) {
            return Err(invalid());
        }
        let Item::Enum(en) = &closure.items[&self.outer] else {
            return Err(invalid());
        };
        closure.error_impls.push(error_derive::clone_enum(en)?);
        Ok(evidence)
    }
}
