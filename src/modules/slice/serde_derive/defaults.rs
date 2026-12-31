//! A scalar default or field alias only affects the omitted deserializer.
//! Keep the original attribute and its precise range beside the derive.
use super::*;
use syn::{Expr, FieldsNamed, Lit, MetaNameValue, ReturnType, Stmt};

fn string(meta: &MetaNameValue) -> Result<String> {
    if let Expr::Lit(l) = &meta.value
        && l.attrs.is_empty()
        && let Lit::Str(s) = &l.lit
        && s.suffix().is_empty()
        && !s.value().is_empty()
    {
        return Ok(s.value());
    }
    Err(unsupported())
}

// Never follow a hook through another module, a renamed import, a generic
// declaration or a computed expression. Only a literal Boolean is reviewed.
fn flag(index: &Index<'_>, owner: &ModuleId, meta: &MetaNameValue) -> Result<()> {
    let id = syn::parse_str::<syn::Ident>(&string(meta)?).map_err(|_| unsupported())?;
    let found = index
        .find(
            owner,
            std::slice::from_ref(&id),
            false,
            &mut BTreeSet::new(),
        )
        .map_err(|_| unsupported())?;
    if let Target::Item(key) = found.target
        && key.0 == *owner
        && found.path.len() == 1
        && let Item::Fn(f) = index.item(&key)
        && f.sig.ident == id
        && f.attrs.is_empty()
        && f.sig.inputs.is_empty()
        && f.sig.generics == syn::Generics::default()
        && f.sig.asyncness.is_none()
        && f.sig.unsafety.is_none()
        && f.sig.variadic.is_none()
        && f.sig.abi.is_none()
        && matches!(&f.sig.output, ReturnType::Type(_, ty) if **ty == syn::parse_quote!(bool))
        && matches!(&f.block.stmts[..], [Stmt::Expr(Expr::Lit(l), None)]
            if l.attrs.is_empty() && matches!(l.lit, Lit::Bool(_)))
    {
        return Ok(());
    }
    Err(unsupported())
}

fn scalar(index: &Index<'_>, owner: &ModuleId, ty: &Type) -> Option<String> {
    let Type::Path(p) = ty else { return None };
    let id = name(p.path.get_ident()?);
    (p.qself.is_none()
        && !index.bound(owner, &id)
        && matches!(
            id.as_str(),
            "bool"
                | "char"
                | "f32"
                | "f64"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
        ))
    .then_some(id)
}

pub(super) fn omit(
    index: &Index<'_>,
    owner: &ModuleId,
    fields: &mut FieldsNamed,
    text: &str,
    evidence: &mut SerdeOmission,
) -> Result<()> {
    let mut keys = fields
        .named
        .iter()
        .filter_map(|f| f.ident.as_ref().map(name))
        .collect::<BTreeSet<_>>();
    for field in &mut fields.named {
        let Some(n) = field.attrs.iter().position(|a| a.path().is_ident("serde")) else {
            continue;
        };
        let attr = &field.attrs[n];
        if !parenthesized(attr)
            || field.attrs[n + 1..]
                .iter()
                .any(|a| a.path().is_ident("serde"))
        {
            return Err(unsupported());
        }
        let ty = scalar(index, owner, &field.ty).ok_or_else(unsupported)?;
        let options = attr
            .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            .map_err(|_| unsupported())?;
        let mut default = false;
        let mut alias = false;
        for option in &options {
            match option {
                Meta::Path(p) if p.is_ident("default") && !default => default = true,
                Meta::NameValue(meta)
                    if meta.path.is_ident("default") && !default && ty == "bool" =>
                {
                    flag(index, owner, meta)?;
                    default = true;
                }
                Meta::NameValue(meta)
                    if meta.path.is_ident("alias") && !alias && keys.insert(string(meta)?) =>
                {
                    alias = true
                }
                _ => return Err(unsupported()),
            }
        }
        if !default {
            return Err(unsupported());
        }
        let range = attr.span().byte_range();
        let original = text.get(range.clone()).ok_or_else(unsupported)?;
        evidence.attributes.push(AttributeEdit {
            start: range.start,
            end: range.end,
            original: original.to_owned(),
            sha256: digest(original),
            replacement: None,
        });
        field.attrs.remove(n);
    }
    Ok(())
}
