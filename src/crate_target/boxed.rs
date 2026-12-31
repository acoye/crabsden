//! Native Box::into_inner moves even a Box of a Copy value. Dereferencing the
//! original expression directly would let the caller keep that allocation.
use crate::{
    Diagnostic, Result,
    forward::{self, name},
};
use quote::ToTokens;
use std::{collections::BTreeMap, ops::Range};
use syn::{
    Expr, Generics, Item, Stmt, UseTree,
    spanned::Spanned,
    visit::{self, Visit},
};

#[derive(Clone, Copy, PartialEq)]
enum Origin {
    Root,
    Std,
    Boxed,
    Box,
    Other,
}

impl Origin {
    fn child(self, id: &str) -> Self {
        match (self, id) {
            (Self::Root, "std") => Self::Std,
            (Self::Std, "boxed") => Self::Boxed,
            (Self::Boxed, "Box") => Self::Box,
            _ => Self::Other,
        }
    }
}

#[derive(Default)]
struct Scope {
    names: BTreeMap<String, Origin>,
    opaque: bool,
}

impl Scope {
    fn bind(&mut self, id: String, origin: Origin) {
        self.names
            .entry(id)
            .and_modify(|o| *o = Origin::Other)
            .or_insert(origin);
    }

    fn import(&mut self, tree: &UseTree, origin: Origin, parent: Option<&syn::Ident>) {
        match tree {
            UseTree::Group(g) => {
                for tree in &g.items {
                    self.import(tree, origin, parent);
                }
            }
            UseTree::Path(p) => self.import(&p.tree, origin.child(&name(&p.ident)), Some(&p.ident)),
            UseTree::Glob(_) => self.opaque = true,
            _ => {
                let (id, alias) = match tree {
                    UseTree::Name(n) => (&n.ident, None),
                    UseTree::Rename(r) => (&r.ident, Some(&r.rename)),
                    _ => return,
                };
                if id == "self" {
                    self.bind(name(alias.or(parent).unwrap_or(id)), origin);
                } else {
                    self.bind(name(alias.unwrap_or(id)), origin.child(&name(id)));
                }
            }
        }
    }
}

#[derive(Default)]
struct Calls {
    scopes: Vec<Scope>,
    edits: Vec<(Range<usize>, String)>,
}

impl Calls {
    fn resolve(&self, id: &str) -> Origin {
        for scope in self.scopes.iter().rev() {
            if scope.opaque {
                return Origin::Other;
            }
            if let Some(origin) = scope.names.get(id) {
                return *origin;
            }
        }
        match id {
            "Box" => Origin::Box,
            "std" => Origin::Std,
            _ => Origin::Other,
        }
    }

    fn enter<'a>(&mut self, items: impl Iterator<Item = &'a Item> + Clone, opaque: bool) {
        let mut scope = Scope {
            opaque,
            ..Scope::default()
        };
        let mut std_visible = self.resolve("std") == Origin::Std;
        for item in items.clone() {
            scope.opaque |= matches!(
                item,
                Item::Macro(_) | Item::Verbatim(_) | Item::ForeignMod(_)
            );
            for id in forward::defined_names(item) {
                std_visible &= id != "std";
                if !matches!(item, Item::Use(_)) {
                    scope.bind(id, Origin::Other);
                }
            }
        }
        for item in items {
            if let Item::Use(u) = item {
                let origin = if u.attrs.is_empty() && (u.leading_colon.is_some() || std_visible) {
                    Origin::Root
                } else {
                    Origin::Other
                };
                scope.import(&u.tree, origin, None);
            }
        }
        self.scopes.push(scope);
    }

    fn generics(&mut self, params: &Generics, visit: impl FnOnce(&mut Self)) {
        let mut scope = Scope::default();
        for p in params.type_params() {
            scope.bind(name(&p.ident), Origin::Other);
        }
        self.scopes.push(scope);
        visit(self);
        self.scopes.pop();
    }

    fn record(&mut self, call: &syn::ExprCall) {
        let Expr::Path(p) = &*call.func else { return };
        let path = &p.path;
        if p.qself.is_some()
            || !p.attrs.is_empty()
            || call.args.len() != 1
            || path.segments.len() < 2
            || path.segments.len() > 4
            || !path
                .segments
                .last()
                .is_some_and(|s| s.ident == "into_inner" && s.arguments.is_none())
        {
            return;
        }
        let mut ty = path.clone();
        ty.segments.pop();
        ty.segments.pop_punct();
        let last = ty.segments.last_mut().unwrap();
        let args = match &last.arguments {
            syn::PathArguments::None => String::new(),
            syn::PathArguments::AngleBracketed(a)
                if a.args.len() == 1
                    && matches!(a.args.first(), Some(syn::GenericArgument::Type(_))) =>
            {
                a.to_token_stream().to_string()
            }
            _ => return,
        };
        last.arguments = syn::PathArguments::None;
        let mut origin = Origin::Root;
        for (i, segment) in ty.segments.iter().enumerate() {
            if !segment.arguments.is_none() {
                return;
            }
            let id = name(&segment.ident);
            origin = if i == 0 && ty.leading_colon.is_none() {
                self.resolve(&id)
            } else {
                origin.child(&id)
            };
        }
        if origin != Origin::Box {
            return;
        }
        // Keep the original type path live, including an explicit alias. The
        // assignment asks rustc to verify its identity with the standard Box.
        // Leave the argument at the call site for ?, return and borrows.
        let ty = ty.to_token_stream();
        self.edits.push((
            path.span().byte_range(),
            format!(
                "({{ fn __rr_unbox<__RrItem>(__rr_box: {ty}<__RrItem>) -> __RrItem {{ \
             let __rr_box: ::std::boxed::Box<__RrItem> = __rr_box; *__rr_box \
             }} __rr_unbox{args} }})"
            ),
        ));
    }
}

fn disabled(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        ["no_std", "no_implicit_prelude", "cfg_attr"]
            .iter()
            .any(|id| a.path().is_ident(id))
    })
}

impl<'a> Visit<'a> for Calls {
    fn visit_item_mod(&mut self, module: &'a syn::ItemMod) {
        if let Some((_, items)) = &module.content
            && !disabled(&module.attrs)
        {
            let outer = std::mem::take(&mut self.scopes);
            self.enter(items.iter(), false);
            visit::visit_item_mod(self, module);
            self.scopes = outer;
        }
    }

    fn visit_block(&mut self, block: &'a syn::Block) {
        let opaque = block.stmts.iter().any(|s| matches!(s, Stmt::Macro(_)));
        self.enter(
            block.stmts.iter().filter_map(|s| match s {
                Stmt::Item(item) => Some(item),
                _ => None,
            }),
            opaque,
        );
        visit::visit_block(self, block);
        self.scopes.pop();
    }

    fn visit_item(&mut self, item: &'a Item) {
        let params = match item {
            Item::Fn(f) => &f.sig.generics,
            Item::Impl(i) => &i.generics,
            Item::Trait(t) => &t.generics,
            Item::Struct(t) => &t.generics,
            Item::Type(t) => &t.generics,
            Item::Enum(t) => &t.generics,
            Item::Union(t) => &t.generics,
            Item::Const(t) => &t.generics,
            _ => return visit::visit_item(self, item),
        };
        self.generics(params, |this| visit::visit_item(this, item));
    }

    fn visit_impl_item_fn(&mut self, f: &'a syn::ImplItemFn) {
        self.generics(&f.sig.generics, |this| visit::visit_impl_item_fn(this, f));
    }

    fn visit_trait_item_fn(&mut self, f: &'a syn::TraitItemFn) {
        self.generics(&f.sig.generics, |this| visit::visit_trait_item_fn(this, f));
    }

    fn visit_expr_call(&mut self, call: &'a syn::ExprCall) {
        self.record(call);
        visit::visit_expr_call(self, call);
    }
}

pub(super) fn adapt(rust: &mut String) -> Result<usize> {
    if !rust.contains("into_inner") {
        return Ok(0);
    }
    let file = forward::parse(rust)?;
    if disabled(&file.attrs) {
        return Ok(0);
    }
    let mut calls = Calls::default();
    calls.enter(file.items.iter(), false);
    calls.visit_file(&file);
    let count = calls.edits.len();
    if count == 0 {
        return Ok(0);
    }
    if count > 1024 {
        return Err(Diagnostic::new(
            "boxed",
            "too many Box adapters in one source file",
        ));
    }
    let mut output = String::new();
    let mut previous = 0;
    calls.edits.sort_by_key(|(range, _)| range.start);
    for (range, replacement) in calls.edits {
        output.push_str(
            rust.get(previous..range.start)
                .ok_or_else(|| Diagnostic::new("boxed", "overlapping Box adaptations"))?,
        );
        output.push_str(&replacement);
        previous = range.end;
    }
    output.push_str(&rust[previous..]);
    *rust = output;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_scopes_and_nonstandard_allocations_are_not_rewritten() {
        for input in [
            "use other::Box; fn f(){Box::into_inner(b);}",
            "mod std {} fn f(){std::boxed::Box::into_inner(b);}",
            "use other::*; fn f(){Box::into_inner(b);}",
            "fn f<Box>() { Box::into_inner(b); }",
            "struct C; impl<Box> C { fn f(){Box::into_inner(b);} }",
            "fn f(){Box::into_inner(b); type Box = Local;}",
            "fn f(){install!(); Box::into_inner(b);}",
            "fn f(){let f = Box::into_inner; f(b);}",
            "fn f(){Box::<Item, Arena>::into_inner(b);}",
            "fn f(){Box::try_new_in(x, a); Box::new_in(y, a); Box::into_raw(y);}",
            "fn f(){let s = \"Box::into_inner(b)\"; trace!(Box::into_inner(b));}",
            "use std::boxed::Box as B; mod nested { fn f(){B::into_inner(b);} }",
            "#[cfg(unix)] use std::boxed::Box as B; fn f(){B::into_inner(b);}",
        ] {
            let mut rust = input.to_owned();
            assert_eq!(adapt(&mut rust).unwrap(), 0, "{input}");
            assert_eq!(rust, input);
        }
    }

    #[test]
    fn lexical_bindings_and_absolute_paths_are_independent() {
        let mut rust = r#"
            use std::boxed::{Box as Heap, self as mem};
            fn f() {
                Heap::into_inner(b);
                { use other::Heap; Heap::into_inner(c); }
                { mod std {} ::std::boxed::Box::into_inner(d); }
                mem::Box::into_inner(e);
            }
        "#
        .to_owned();
        assert_eq!(adapt(&mut rust).unwrap(), 3);
        assert!(rust.contains("Heap::into_inner(c)"));
        assert_eq!(adapt(&mut rust).unwrap(), 0);
        forward::parse(&rust).unwrap();
    }
}
