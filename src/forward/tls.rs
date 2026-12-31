//! Inspect only literal module-level declarations. The graph resolves each
//! key separately, retaining the initializer mode and visibility of the key.
use super::{Program, Validator, error_at, name, validate::Checked};
use crate::Result;
use syn::{
    Attribute, Expr, Item, ItemMacro, ItemStatic, Token, parse::ParseStream, spanned::Spanned,
    visit::Visit,
};

fn unbound(program: &Program<'_>, id: &str) -> bool {
    !program.bindings.contains_key(id)
        && !program.macros.contains(id)
        && !program
            .test_imports
            .as_ref()
            .is_some_and(|imports| imports.contains(id))
}

/// Only these literal paths have known declaration syntax. Name resolution
/// must separately rule out shadowing before trusting the declarations.
pub(crate) fn literal(item: &ItemMacro) -> bool {
    let path = &item.mac.path;
    item.ident.is_none()
        && (path.is_ident("thread_local")
            || (path.segments.len() == 2
                && name(&path.segments[0].ident) == "std"
                && name(&path.segments[1].ident) == "thread_local"
                && path.segments.iter().all(|s| s.arguments.is_none())))
}

pub(crate) fn keys(item: &ItemMacro) -> syn::Result<Vec<ItemStatic>> {
    check_attributes(&item.attrs)?;
    item.mac.parse_body_with(|input: ParseStream| {
        let mut keys = Vec::new();
        loop {
            let attrs = input.call(Attribute::parse_outer)?;
            check_attributes(&attrs)?;
            let key = ItemStatic {
                attrs,
                vis: input.parse()?,
                static_token: input.parse()?,
                mutability: syn::StaticMutability::None,
                ident: input.parse()?,
                colon_token: input.parse()?,
                ty: input.parse()?,
                eq_token: input.parse()?,
                expr: input.parse()?,
                semi_token: if input.is_empty() {
                    Token![;](input.span())
                } else {
                    input.parse()?
                },
            };
            // Rattle generates a sibling module for the key.
            if matches!(name(&key.ident).as_str(), "std" | "thread_local") {
                return Err(syn::Error::new(
                    key.ident.span(),
                    "reserved thread-local binding",
                ));
            }
            keys.push(key);
            if input.is_empty() {
                return Ok(keys);
            }
        }
    })
}

pub(super) fn declarations(
    program: &Program<'_>,
    item: &ItemMacro,
    standard: bool,
    index: Option<usize>,
) -> Result<Checked> {
    let path = &item.mac.path;
    let valid = if path.leading_colon.is_some() {
        !program.file.items.iter().any(|i| {
            matches!(i, Item::ExternCrate(ext)
            if ext.rename.as_ref().is_some_and(|(_, alias)| name(alias) == "std"))
        })
    } else {
        unbound(program, &name(&path.segments[0].ident))
    };
    if !standard || !literal(item) || !valid {
        return Err(error_at(
            "uncontrolled-macro",
            "thread_local! requires an unshadowed standard macro in a Rust-dialect target with std",
            program.source,
            item.span(),
        ));
    }
    let mut validator = Validator::new(program, false);
    for attr in &item.attrs {
        validator.attribute(attr);
    }
    let mut seen = std::collections::BTreeSet::new();
    for key in keys(item).map_err(|error| {
        error_at(
            "macro-syntax",
            error.to_string(),
            program.source,
            error.span(),
        )
    })? {
        let id = name(&key.ident);
        let own = index.is_some_and(|i| program.bindings.get(&id).is_some_and(|ids| ids == &[i]));
        if (!own && !unbound(program, &id)) || !seen.insert(id) {
            return Err(error_at(
                "macro-syntax",
                "thread-local key conflicts with a module binding",
                program.source,
                key.ident.span(),
            ));
        }
        for attr in &key.attrs {
            validator.attribute(attr);
        }
        validator.visit_visibility(&key.vis);
        validator.visit_type(&key.ty);
        match *key.expr {
            // Only the macro's outer initializer has this extra form.
            Expr::Const(init) => validator.visit_expr_const(&init),
            init => validator.visit_expr(&init),
        }
    }
    let mut checked = validator.finish()?;
    checked.needs_std = true;
    checked.obligations.insert("Review thread-local initialization, destructor dependencies and non-panicking drops against Rattle's thread-local rules.".into());
    Ok(checked)
}

fn check_attributes(attrs: &[Attribute]) -> syn::Result<()> {
    for attr in attrs {
        if !["allow", "warn", "deny", "forbid", "doc"]
            .iter()
            .any(|id| attr.path().is_ident(id))
        {
            return Err(syn::Error::new(
                attr.span(),
                "unsupported thread-local attribute",
            ));
        }
    }
    Ok(())
}
