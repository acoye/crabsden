//! Private named implementations with no observable witness representation.
mod scalar;
mod writer;
use super::{Plan, erasure};
use crate::forward::name;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use std::collections::BTreeSet;
use syn::{
    Expr, Ident, ImplItem, Item, Stmt, parse_quote,
    visit::{self, Visit},
};

/// Called only if ordinary Rust parsing failed. Peel one top-level name,
/// keeping every surviving token at its original byte offset for validation.
pub(super) fn project(
    plan: &mut Plan<'_>,
    edits: &mut Vec<(usize, usize, String)>,
) -> Option<(syn::File, String)> {
    let preview = str::from_utf8(&plan.preview).ok()?;
    let tokens = preview.parse::<TokenStream>().ok()?;
    let items = tokens.clone().into_iter().collect::<Vec<_>>();
    if items.windows(2).any(|pair| {
        matches!(pair, [TokenTree::Ident(head), TokenTree::Ident(tr)]
        if head == "impl" && (tr == "LooseOrd" || tr == "LoosePartialOrd"))
    }) {
        return scalar::project(plan, &items, edits);
    }
    for window in items.windows(7) {
        use TokenTree::{Group, Ident as Id};
        let [
            Id(start),
            Id(bound),
            Id(for_),
            Id(subject),
            Id(as_),
            Id(witness),
            Group(body),
        ] = window
        else {
            continue;
        };
        if start != "impl"
            || for_ != "for"
            || as_ != "as"
            || body.delimiter() != Delimiter::Brace
            || [bound, subject, witness]
                .iter()
                .any(|id| syn::parse2::<Ident>(TokenTree::Ident((*id).clone()).into()).is_err())
        {
            continue;
        }
        let range = subject.span().byte_range().start..as_.span().byte_range().end;
        // Don't erase proof clauses or documentation hidden in a header.
        if plan.source[range.clone()] != preview[range.clone()] {
            return None;
        }
        let mut masked = plan.preview.clone();
        for b in &mut masked[range.clone()] {
            if !matches!(*b, b'\r' | b'\n') {
                *b = b' ';
            }
        }
        let file = syn::parse_file(str::from_utf8(&masked).ok()?).ok()?;
        if !file
            .attrs
            .iter()
            .all(|a| a.path().is_ident("doc") || a.path().is_ident("total"))
        {
            return None;
        }
        if !body.stream().is_empty() {
            let whole = start.span().byte_range().start..body.span_close().byte_range().end;
            if bound != "Write"
                || plan.source[whole.clone()] != preview[whole]
                || !writer::isolated(&file, tokens, subject, witness)
            {
                return None;
            }
            plan.erasures
                .push(erasure("named-writer", range.start, range.end));
            return Some((file, format!("\nstruct {witness}({subject});\n")));
        }
        if !file.items.contains(&parse_quote!(trait #bound {}))
            || !file.items.contains(&parse_quote!(struct #subject;))
            || !file
                .items
                .contains(&parse_quote!(impl #bound for #witness {}))
        {
            return None;
        }
        // Keep the scanner's placeholder macros for normal proof validation.
        // Only the separate dispatch check sees a view without ghost members.
        for edit in plan.erasures.iter().filter(|e| e.kind == "ghost-member") {
            masked[edit.start..edit.end].fill(b' ');
        }
        let executable = syn::parse_file(str::from_utf8(&masked).ok()?).ok()?;
        // A single blanket source keeps matching linear and excludes rival
        // generic implementations whose applicability depends on inference.
        let mut generic = executable.items.iter().filter_map(|item| match item {
            Item::Impl(i) if !i.generics.params.is_empty() => Some(i),
            _ => None,
        });
        let targets = dispatchers(&executable, bound, generic.next()?)?;
        if generic.next().is_some() {
            return None;
        }
        let mut uses = Uses {
            targets,
            witness,
            positions: BTreeSet::from([witness.span().byte_range().start]),
            opaque: false,
        };
        uses.visit_file(&executable);
        if uses.opaque || uses.positions.len() < 2 || !uses.accounts_for(tokens) {
            return None;
        }
        plan.erasures
            .push(erasure("named-marker", range.start, range.end));
        return Some((file, format!("\nstruct {witness};\n")));
    }
    None
}

// Look for a single static trait method, its marker-constrained blanket
// implementation and a direct, argument-free generic dispatcher. Compare
// complete items to exclude defaults, extra bounds and type-dependent code.
fn dispatchers(file: &syn::File, bound: &Ident, i: &syn::ItemImpl) -> Option<BTreeSet<String>> {
    let (_, path, _) = i.trait_.as_ref()?;
    let tr = path.get_ident()?;
    syn::parse2::<Ident>(TokenTree::Ident(tr.clone()).into()).ok()?;
    let t = &i.generics.type_params().next()?.ident;
    let [ImplItem::Fn(f)] = i.items.as_slice() else {
        return None;
    };
    let [Stmt::Expr(Expr::Lit(value), None)] = f.block.stmts.as_slice() else {
        return None;
    };
    let method = &f.sig.ident;
    let syn::ReturnType::Type(_, out) = &f.sig.output else {
        return None;
    };
    if !matches!(&**out, syn::Type::Path(p) if p.qself.is_none() && p.path.get_ident().is_some())
        || *i != parse_quote!(impl<#t: #bound> #tr for #t { fn #method() -> #out { #value } })
        || !file
            .items
            .contains(&parse_quote!(trait #tr { fn #method() -> #out; }))
    {
        return None;
    }
    let mut names = BTreeSet::new();
    for candidate in &file.items {
        let Item::Fn(fun) = candidate else { continue };
        let Some(p) = fun.sig.generics.type_params().next() else {
            continue;
        };
        let parameter = &p.ident;
        let callee = &fun.sig.ident;
        if *candidate
            == parse_quote!(fn #callee<#parameter: #bound>() -> #out {
                <#parameter as #tr>::#method()
            })
        {
            names.insert(name(callee));
        }
    }
    Some(names)
}

struct Uses<'a> {
    targets: BTreeSet<String>,
    witness: &'a Ident,
    positions: BTreeSet<usize>,
    opaque: bool,
}

impl Uses<'_> {
    fn accounts_for(&self, tokens: TokenStream) -> bool {
        tokens.into_iter().all(|token| match token {
            TokenTree::Group(g) => self.accounts_for(g.stream()),
            TokenTree::Ident(id) if name(&id) == name(self.witness) => {
                self.positions.contains(&id.span().byte_range().start)
            }
            _ => true,
        })
    }
}

impl<'a> Visit<'a> for Uses<'_> {
    fn visit_attribute(&mut self, attr: &'a syn::Attribute) {
        self.opaque |= attr.path().is_ident("cfg") || attr.path().is_ident("cfg_attr");
    }

    fn visit_item(&mut self, item: &'a Item) {
        self.opaque |= !matches!(
            item,
            Item::Fn(_) | Item::Struct(_) | Item::Trait(_) | Item::Impl(_)
        );
        visit::visit_item(self, item);
    }

    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        self.opaque |= matches!(stmt, Stmt::Item(_));
        visit::visit_stmt(self, stmt);
    }

    fn visit_macro(&mut self, _: &'a syn::Macro) {
        self.opaque = true;
    }

    fn visit_expr_call(&mut self, call: &'a syn::ExprCall) {
        if let Expr::Path(p) = &*call.func
            && p.qself.is_none()
            && p.path.leading_colon.is_none()
            && p.path.segments.len() == 1
            && call.args.is_empty()
            && self.targets.contains(&name(&p.path.segments[0].ident))
            && let syn::PathArguments::AngleBracketed(args) = &p.path.segments[0].arguments
            && args.args.len() == 1
            && let Some(syn::GenericArgument::Type(syn::Type::Path(ty))) = args.args.first()
            && ty.qself.is_none()
            && ty.path.is_ident(self.witness)
        {
            self.positions
                .insert(ty.path.segments[0].ident.span().byte_range().start);
        }
        visit::visit_expr_call(self, call);
    }
}
