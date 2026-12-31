//! The file-local pass cannot see through a module declaration or a glob.
//! For a closed native tree, prove absence of a competing binding in *all*
//! scopes, including both test configurations, before changing any calls.
use super::{ABORT, invalid, name, transparent};
use crate::{Result, crate_target::TargetReport, forward};
use std::{collections::BTreeSet, ops::Range};
use syn::{
    Item, Stmt, UseTree, parse_quote,
    spanned::Spanned,
    visit::{self, Visit},
};

#[derive(Default)]
struct Scope {
    blocked: bool,
    nested: bool,
    has_module: bool,
    definitions: BTreeSet<String>,
    imports: BTreeSet<String>,
    calls: Vec<Range<usize>>,
}

impl Visit<'_> for Scope {
    fn visit_item(&mut self, item: &Item) {
        self.blocked |= matches!(
            item,
            Item::ExternCrate(_) | Item::ForeignMod(_) | Item::Verbatim(_)
        ) || forward::defined_names(item)
            .iter()
            .any(|id| id == "std" || id == "abort");
        if let Item::Use(u) = item {
            self.imports.extend(forward::defined_names(item));
            // Only a lexical parent whose declarations are in this same
            // snapshot may contribute unnamed bindings.
            if self.nested
                && u.leading_colon.is_none()
                && matches!(&u.tree,UseTree::Path(p) if p.ident=="super" && matches!(&*p.tree,UseTree::Glob(_)))
            {
                for attr in &u.attrs {
                    self.visit_attribute(attr);
                }
                return;
            }
        }
        visit::visit_item(self, item);
    }

    fn visit_item_mod(&mut self, m: &syn::ItemMod) {
        self.has_module = true;
        let parent = self.nested;
        self.nested = true;
        visit::visit_item_mod(self, m);
        self.nested = parent;
    }

    fn visit_use_glob(&mut self, _: &syn::UseGlob) {
        self.blocked = true;
    }

    fn visit_attribute(&mut self, attr: &syn::Attribute) {
        self.blocked |= !(attr.path().is_ident("doc")
            || forward::test_cfg(attr).is_some()
            || *attr == parse_quote!(#[test]));
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        self.blocked |= matches!(stmt, Stmt::Item(_));
        visit::visit_stmt(self, stmt);
    }

    fn visit_item_macro(&mut self, m: &syn::ItemMacro) {
        let Some(id) = &m.ident else {
            self.blocked = true;
            return;
        };
        for attr in &m.attrs {
            self.visit_attribute(attr);
        }
        self.blocked |= !m.mac.path.is_ident("macro_rules")
            || !transparent(m.mac.tokens.clone())
            || matches!(
                name(id).as_str(),
                "include" | "include_bytes" | "include_str" | "abort" | "std"
            )
            || !self.definitions.insert(name(id));
    }

    fn visit_macro(&mut self, mac: &syn::Macro) {
        self.blocked |= !mac
            .path
            .get_ident()
            .is_some_and(|id| self.definitions.contains(&name(id)))
            || !transparent(mac.tokens.clone());
    }

    fn visit_expr_call(&mut self, call: &syn::ExprCall) {
        if call.args.is_empty() && call.attrs.is_empty() {
            if *call.func == parse_quote!(abort) {
                self.calls.push(call.func.span().byte_range());
                return;
            }
            if *call.func == parse_quote!(::std::process::abort) {
                return;
            }
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_ident(&mut self, id: &syn::Ident) {
        // Includes raw names, generic parameters, closure inputs, destructuring
        // patterns, bindings in match arms and bare references as values.
        self.blocked |= name(id) == "abort";
    }
}

pub(in crate::crate_target) fn adapt_tree(
    root: &mut String,
    modules: &mut [(String, String)],
    report: &mut TargetReport,
) -> Result<()> {
    if !(root.contains("abort") || modules.iter().any(|(_, text)| text.contains("abort")))
        || report.files.iter().any(|(file, source)| {
            !file.ends_with(".rt")
                || source
                    .erasures
                    .iter()
                    .any(|e| e.kind == "attribute:dialect")
        })
    {
        return Ok(());
    }
    // Loaded already resolved every out-of-line module. Analyze their
    // projected Rust before any crate-wide support modules are installed.
    let root_path = report.files[&report.root].output.clone();
    let mut scope = Scope::default();
    let mut plans = Vec::new();
    for (path, text) in std::iter::once((&root_path, root))
        .chain(modules.iter_mut().map(|(path, text)| (&*path, text)))
    {
        scope.nested = path != &root_path;
        scope.visit_file(&forward::parse(text)?);
        if scope.blocked {
            return Ok(());
        }
        plans.push((path, text, std::mem::take(&mut scope.calls)));
    }
    if !scope.has_module || !scope.definitions.is_disjoint(&scope.imports) {
        return Ok(());
    }
    for (path, text, mut calls) in plans {
        if calls.is_empty() {
            continue;
        }
        let file = report
            .files
            .values_mut()
            .find(|f| f.output == *path)
            .ok_or_else(|| invalid("missing module for termination calls"))?;
        let count = file.termination_adaptations.unwrap_or_default() + calls.len();
        if count > 1024 {
            return Err(invalid("too many termination adaptations"));
        }
        calls.sort_unstable_by_key(|range| range.start);
        for range in calls.into_iter().rev() {
            if text.get(range.clone()) != Some("abort") {
                return Err(invalid("invalid span for prelude abort"));
            }
            text.replace_range(range, ABORT);
        }
        file.termination_adaptations = Some(count);
    }
    Ok(())
}
