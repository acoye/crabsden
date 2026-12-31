//! Type-level dependency annotations. A type's `uses` contributes to the
//! ordering proof for thread locals. The actual thread-local declarations
//! and their runtime stages are outside this projection. A `keyed_by` type
//! may rely on a trait witness. Keep its explicit bound and every Rust
//! method call. Rattle named impl declarations have no Rust syntax here.
use proc_macro2::Span;
use std::collections::HashSet;
use syn::{
    Attribute, Generics, MacroDelimiter, Meta, Path, Token, TraitBoundModifier, Type,
    TypeParamBound, WherePredicate, punctuated::Punctuated,
};

pub(super) fn validate(
    attrs: &[Attribute],
    generics: &Generics,
) -> Result<(), (Span, &'static str)> {
    let mut keys = None;
    let mut seen = HashSet::new();
    let unbounded = attrs.iter().any(|a| a.path().is_ident("derive_where"));
    let mut drop_seen = false;
    for attr in attrs {
        if unbounded && (attr.path().is_ident("derive") || attr.path().is_ident("derive_where")) {
            if let Ok(derives) =
                attr.parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)
                && derives.iter().any(|p| p.is_ident("Drop"))
                && std::mem::replace(&mut drop_seen, true)
            {
                return Err((attr.pound_token.spans[0], "duplicate Drop derive"));
            }
            continue;
        }
        let keyed = attr.path().is_ident("keyed_by");
        if !keyed && !attr.path().is_ident("uses") {
            continue;
        }
        let span = attr.pound_token.spans[0];
        let malformed = (
            span,
            "expected a nonempty list of distinct paths in parentheses",
        );
        let Meta::List(list) = &attr.meta else {
            return Err(malformed);
        };
        if !matches!(list.delimiter, MacroDelimiter::Paren(_)) {
            return Err(malformed);
        }
        let paths = list
            .parse_args_with(|input: syn::parse::ParseStream<'_>| {
                Punctuated::<Path, Token![,]>::parse_terminated_with(input, Path::parse_mod_style)
            })
            .map_err(|_| malformed)?;
        if paths.is_empty() {
            return Err(malformed);
        }
        for path in paths {
            if !plain_path(&path) || !seen.insert((keyed, path.clone())) {
                return Err(malformed);
            }
            if keyed
                && !keys
                    .get_or_insert_with(|| required_traits(generics))
                    .contains(&path)
            {
                return Err((
                    span,
                    "keyed_by must name a retained, required trait bound on a type parameter",
                ));
            }
        }
    }
    Ok(())
}

fn plain_path(path: &Path) -> bool {
    if path.leading_colon.is_some() {
        return false;
    }
    let mut parents = true;
    for (i, segment) in path.segments.iter().enumerate() {
        match segment.ident.to_string().as_str() {
            "super" if parents => continue,
            "self" | "crate" if i == 0 => (),
            "Self" | "self" | "super" | "crate" => return false,
            name if name.starts_with("r#") => return false,
            _ => {
                if i + 1 == path.segments.len() {
                    return true;
                }
            }
        }
        parents = false;
    }
    false
}

fn required_traits(generics: &Generics) -> HashSet<Path> {
    let mut keys = HashSet::new();
    let mut parameters = HashSet::new();
    let mut record = |bound: &TypeParamBound| {
        if let TypeParamBound::Trait(bound) = bound
            && matches!(bound.modifier, TraitBoundModifier::None)
            && bound.lifetimes.is_none()
            && !bound.path.is_ident("Drop")
        {
            // A key names the trait itself, even for a bound such as K: Policy<T>.
            let mut path = bound.path.clone();
            if let Some(last) = path.segments.last_mut() {
                last.arguments = syn::PathArguments::None;
                keys.insert(path);
            }
        }
    };
    for param in generics.type_params().filter(|p| p.attrs.is_empty()) {
        parameters.insert(&param.ident);
        param.bounds.iter().for_each(&mut record);
    }
    if let Some(clause) = &generics.where_clause {
        for predicate in &clause.predicates {
            if let WherePredicate::Type(ty) = predicate
                && ty.lifetimes.is_none()
                && let Type::Path(path) = &ty.bounded_ty
                && path.qself.is_none()
                && path
                    .path
                    .get_ident()
                    .is_some_and(|id| parameters.contains(id))
            {
                ty.bounds.iter().for_each(&mut record);
            }
        }
    }
    keys
}
