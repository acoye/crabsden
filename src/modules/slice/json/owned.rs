//! Parse the original bytes at the original call site. A host-provided
//! callback returns the record and the real parser error independently of
//! the projected JSON tree used by any surrounding compact serializer.
use super::super::{Closure, Id, Index, error_derive, host_calls};
use super::{Result, invalid, schema};
use crate::{
    forward::name,
    modules::{ErrorParameter, label},
};
use quote::quote;
use std::collections::BTreeSet;
use syn::{Expr, FnArg, Ident, ImplItem, Item, Pat, Stmt, parse_quote, visit::Visit};
mod adapter;

const CALLBACK: &str = "__crabsden_parse_owned";

fn tree_argument(ty: &syn::Type) -> bool {
    *ty == parse_quote!(Vec<crate::CrabsdenJsonValue>)
}

fn binding(pat: &Pat) -> Result<Ident> {
    let Pat::Ident(i) = pat else {
        return Err(invalid());
    };
    let id = &i.ident;
    if i.by_ref.is_some()
        || i.mutability.is_some()
        || i.subpat.is_some()
        || matches!(name(id).as_str(), "Ok" | "Err" | "parse_owned")
    {
        return Err(invalid());
    }
    Ok(id.clone())
}

fn name_input(arg: &FnArg) -> Result<Ident> {
    let FnArg::Typed(a) = arg else {
        return Err(invalid());
    };
    binding(&a.pat)
}

// Each specialization has one parsing constructor and optionally one
// borrowed, no-argument validation method on the same nominal type.
fn methods(
    index: &Index<'_>,
    subject: &Id,
    block: &mut syn::ItemImpl,
    record: &Ident,
    error: &Ident,
    p: &mut ErrorParameter,
) -> Result<()> {
    let parameter: Ident = syn::parse_str(&p.parameter).map_err(|_| invalid())?;
    let variant: Ident = syn::parse_str(&p.variant).map_err(|_| invalid())?;
    let mut parser = None;
    let mut validator = None;
    let mut called = None;
    for member in &mut block.items {
        let ImplItem::Fn(f) = member else {
            return Err(invalid());
        };
        let key = f.sig.ident.clone();
        let mut checked = BTreeSet::new();
        let mut replacement = None;
        if f.sig == parse_quote!(fn #key(&self)->Result<(),crate::#error>) {
            if validator.replace(key.clone()).is_some()
                || !matches!(f.block.stmts.last(),Some(Stmt::Expr(e,None)) if *e==parse_quote!(Ok(())))
            {
                return Err(invalid());
            }
        } else {
            if parser.replace(key.clone()).is_some() {
                return Err(invalid());
            }
            let input = name_input(f.sig.inputs.first().ok_or_else(invalid)?)?;
            let stmts = &mut f.block.stmts;
            let mut j = stmts.len().checked_sub(2).ok_or_else(invalid)?;
            if let Stmt::Expr(Expr::Try(t), Some(_)) = &stmts[j]
                && let Expr::MethodCall(call) = &*t.expr
                && call.args.is_empty()
            {
                called = Some(call.method.clone());
                j = j.checked_sub(1).ok_or_else(invalid)?;
            }
            let Stmt::Local(local) = &stmts[j] else {
                return Err(invalid());
            };
            let Pat::Type(t) = &local.pat else {
                return Err(invalid());
            };
            let dest = binding(&t.pat)?;
            let bytes: Expr = if f.sig
                == parse_quote!(fn #key(#input: &[u8])->Result<Self,crate::#error>)
                && j == 0
            {
                parse_quote!(#input)
            } else if f.sig
                == parse_quote!(fn #key(#input: impl ::std::io::Read)->Result<Self,crate::#error>)
                && j >= 2
            {
                let Stmt::Local(buf) = &stmts[0] else {
                    return Err(invalid());
                };
                let Pat::Ident(b) = &buf.pat else {
                    return Err(invalid());
                };
                let buf = &b.ident;
                let Stmt::Expr(Expr::Try(read), Some(_)) = &stmts[1] else {
                    return Err(invalid());
                };
                let Expr::MethodCall(m) = &*read.expr else {
                    return Err(invalid());
                };
                let Expr::MethodCall(take) = &*m.receiver else {
                    return Err(invalid());
                };
                let limit = take.args.first().ok_or_else(invalid)?;
                if stmts[0] != parse_quote!(let mut #buf=Vec::new();)
                    || stmts[1] != parse_quote!(#input.take(#limit).read_to_end(&mut #buf)?;)
                    || name(buf) == name(&input)
                    || matches!(name(buf).as_str(), "Ok" | "Err")
                {
                    return Err(invalid());
                }
                // The limit is still ordinary source. Check it for hidden
                // residuals before omitting the verified read from Uses.
                let mut inspect = Control(false);
                inspect.visit_expr(limit);
                for stmt in &stmts[2..j] {
                    let Stmt::Expr(Expr::If(i), None) = stmt else {
                        return Err(invalid());
                    };
                    if i.else_branch.is_some() {
                        return Err(invalid());
                    }
                }
                if inspect.0 {
                    return Err(invalid());
                }
                checked.insert(1);
                parse_quote!(&#buf)
            } else {
                return Err(invalid());
            };
            if stmts[j] != parse_quote!(let #dest:Self=__crabsden_parse_owned(#bytes)?;)
                || !matches!(stmts.last(),Some(Stmt::Expr(e,None)) if *e==parse_quote!(Ok(#dest)))
            {
                return Err(invalid());
            }
            checked.insert(j);
            if let Some(method) = &called {
                if stmts[j + 1] != parse_quote!(#dest.#method()?;) {
                    return Err(invalid());
                }
                checked.insert(j + 1);
            }
            replacement = Some((j, dest, bytes));
        }
        error_derive::bind_record_method(index, subject, error, &parameter, f, &checked)?;
        if let Some((j, dest, bytes)) = replacement {
            f.sig.inputs.push(parse_quote!(__crabsden_parse_owned:fn(&[u8])->::core::result::Result<Self,#parameter>));
            f.block.stmts[j] = parse_quote!(let #dest:Self=__crabsden_parse_owned(#bytes).map_err(crate::#error::<#parameter>::#variant)?;);
            if let Some(method) = &called {
                f.block.stmts[j + 1] = parse_quote!(#dest.#method::<#parameter>()?;);
            }
        }
        p.functions
            .push(format!("{}::{record}::{key}", label(&subject.0)));
    }
    if validator != called || parser.is_none() {
        return Err(invalid());
    }
    // A by-value extension can beat the inherent &self validator, and
    // extension methods can also change the selected reader operation.
    struct Conflict(Option<Ident>, bool);
    impl Visit<'_> for Conflict {
        fn visit_trait_item_fn(&mut self, f: &syn::TraitItemFn) {
            self.1 |= matches!(name(&f.sig.ident).as_str(), "take" | "read_to_end")
                || self.0.as_ref() == Some(&f.sig.ident);
            syn::visit::visit_trait_item_fn(self, f);
        }
    }
    let mut conflict = Conflict(validator, false);
    for module in index.graph.modules.values() {
        for item in &module.items {
            conflict.visit_item(item);
        }
    }
    if conflict.1 {
        return Err(invalid());
    }
    Ok(())
}

struct Control(bool);
impl Visit<'_> for Control {
    fn visit_expr_try(&mut self, _: &syn::ExprTry) {
        self.0 = true;
    }
    fn visit_expr_return(&mut self, _: &syn::ExprReturn) {
        self.0 = true;
    }
    fn visit_macro(&mut self, _: &syn::Macro) {
        self.0 = true;
    }
    fn visit_item(&mut self, _: &Item) {
        self.0 = true;
    }
}

pub(in crate::modules::slice) fn specialize(
    index: &Index<'_>,
    closure: &mut Closure,
    selected: &Id,
) -> Result<ErrorParameter> {
    let [(subject, mut p)]: [(Id, ErrorParameter); 1] = std::mem::take(&mut closure.parameters)
        .try_into()
        .map_err(|_| invalid())?;
    if p.argument != "serde_json::Error"
        || !p.additional.is_empty()
        || p.omitted_from != [p.variant.clone()]
        || closure.filesystem
        || closure.compression
        || closure.png
        || closure.process
        || closure.zip
        || closure.unwind
        || closure.shared_error.is_some()
        || closure.parser.is_some()
        || !closure.cargo.fields.is_empty()
        || !closure.sha256.is_empty()
        || !closure.renames.is_empty()
        || closure.json_destinations.len() != 1
        || closure
            .json_operations
            .iter()
            .any(|op| !matches!(op.as_str(), "to_vec" | "from_slice_owned"))
    {
        return Err(invalid());
    }
    let dest = closure
        .json_destinations
        .first()
        .ok_or_else(invalid)?
        .clone();
    let Some(Item::Struct(s)) = closure.items.get(&dest) else {
        return Err(invalid());
    };
    let record = s.ident.clone();
    let Some(Item::Enum(e)) = closure.items.get(&subject) else {
        return Err(invalid());
    };
    let error = e.ident.clone();
    if !matches!(s.vis, syn::Visibility::Public(_))
        || !matches!(e.vis, syn::Visibility::Public(_))
        || dest.0 != subject.0
        || ["Ok", "Err", "Vec", "Result"]
            .iter()
            .any(|key| index.bound(&dest.0, key))
    {
        return Err(invalid());
    }
    let schemas = schema::declarations(index, closure)?;
    if schemas.len() != closure.serde_omissions.len() {
        return Err(invalid());
    }
    let known = schemas.iter().map(|(id, _, _)| name(id)).collect();
    for (_, fields, _) in schemas {
        for field in &fields.named {
            let mut ids = BTreeSet::new();
            host_calls::identifiers(&field.ty, &mut ids);
            if ids.contains("CrabsdenJsonValue") {
                return Err(invalid());
            }
            schema::decode(&field.ty, quote!(input), &known, 0).ok_or_else(invalid)?;
        }
    }
    let bridges_trees = matches!(closure.items.get(selected), Some(Item::Fn(f))
        if f.sig.inputs.iter().any(|arg| matches!(arg, FnArg::Typed(a) if tree_argument(&a.ty))));
    let mut constructor = None;
    for (id, item) in &mut closure.items {
        let mut names = BTreeSet::new();
        host_calls::identifiers(index.item(id), &mut names);
        // The bridge rebuilds the vector and nested arrays and strings.
        // It preserves their values, but may discard spare capacity. Check
        // original macro tokens as well as resolved paths in every helper.
        if bridges_trees {
            let mut resolved = BTreeSet::new();
            host_calls::identifiers(item, &mut resolved);
            if ["capacity", "spare_capacity_mut"]
                .iter()
                .any(|id| names.contains(*id) || resolved.contains(*id))
            {
                return Err(invalid());
            }
        }
        if names.iter().any(|n| {
            n == CALLBACK
                || n.starts_with("__CrabsdenCause")
                || n == "CrabsdenJsonValue"
                || n == "original"
                || n == "from_serde_json"
                || n == "to_serde_json"
        }) {
            return Err(invalid());
        }
        if let Item::Impl(i) = item {
            if i.trait_.is_some()
                || !i.generics.params.is_empty()
                || i.generics.where_clause.is_some()
                || *i.self_ty != parse_quote!(crate::#record)
                || id.0 != dest.0
                || constructor.is_some()
            {
                return Err(invalid());
            }
            methods(index, &subject, i, &record, &error, &mut p)?;
            constructor = i.items.iter().find_map(|m| match m {
                ImplItem::Fn(f) if f.sig.receiver().is_none() => Some(f.sig.ident.clone()),
                _ => None,
            });
        } else if *id != subject && names.contains(&name(&error)) {
            return Err(invalid());
        }
    }
    let constructor = constructor.ok_or_else(invalid)?;
    let parameter: Ident = syn::parse_str(&p.parameter).map_err(|_| invalid())?;
    let mut current = selected.clone();
    let mut seen = BTreeSet::new();
    loop {
        if !seen.insert(current.clone()) {
            return Err(invalid());
        }
        let Some(Item::Fn(f)) = closure.items.get_mut(&current) else {
            return Err(invalid());
        };
        if crate::forward::is_test(f) {
            return Err(invalid());
        }
        let sig = &mut f.sig;
        if current == *selected {
            if name(&sig.ident) == "parse_owned" {
                return Err(invalid());
            }
            for arg in &sig.inputs {
                name_input(arg)?;
            }
        }
        if sig.output != parse_quote!(->crate::#record)
            || sig.asyncness.is_some()
            || sig.abi.is_some()
            || sig.unsafety.is_some()
            || sig.constness.is_some()
            || !sig.generics.params.is_empty()
            || sig.generics.where_clause.is_some()
        {
            return Err(invalid());
        }
        let Some(Stmt::Expr(tail, None)) = f.block.stmts.last_mut() else {
            return Err(invalid());
        };
        let (call, next) = match tail {
            Expr::MethodCall(m)
                if m.method == "unwrap" && m.args.is_empty() && m.turbofish.is_none() =>
            {
                let Expr::Call(c) = &mut *m.receiver else {
                    return Err(invalid());
                };
                if *c.func != parse_quote!(crate::#record::#constructor) || c.args.len() != 1 {
                    return Err(invalid());
                }
                (c, None)
            }
            Expr::Call(c) => {
                let Expr::Path(path) = &*c.func else {
                    return Err(invalid());
                };
                let helper = &path.path.segments.last().ok_or_else(invalid)?.ident;
                if *c.func != parse_quote!(crate::#helper) {
                    return Err(invalid());
                }
                let next = name(helper);
                (c, Some(next))
            }
            _ => return Err(invalid()),
        };
        call.args.push(parse_quote!(__crabsden_parse_owned));
        sig.generics
            .params
            .push(parse_quote!(#parameter: ::std::error::Error + 'static));
        sig.inputs.push(parse_quote!(__crabsden_parse_owned:fn(&[u8])->::core::result::Result<crate::#record,#parameter>));
        p.functions
            .push(format!("{}::{}", label(&current.0), name(&sig.ident)));
        let Some(next) = next else { break };
        current = closure
            .items
            .iter()
            .find_map(|(id, i)| {
                matches!(i,Item::Fn(f) if name(&f.sig.ident)==next).then(|| id.clone())
            })
            .ok_or_else(invalid)?;
    }
    Ok(p)
}
