//! Rattle's prelude Drop bound permits ordinary cleanup. Rust already
//! drops values at scope exit. Requiring Rust's explicit destructor trait
//! instead would exclude types such as closures, tuples and integers.
use super::{Erasure, Result, erasure, fail};
use crate::forward;
use syn::{
    Attribute, Block, File, Item, Stmt, Token, TraitBoundModifier, TypeParamBound, UseTree,
    punctuated::Punctuated,
    spanned::Spanned,
    visit::{self, Visit},
};

pub(super) fn erase(source: &str, file: &File, edits: &mut Vec<Erasure>) -> Result<()> {
    if !source.contains("Drop") && !source.contains("Unconditional") {
        return Ok(());
    }
    let mut names = MarkerNames::default();
    if source.contains("Unconditional") {
        names.visit_file(file);
    }
    edits.sort_unstable_by_key(|e| e.start);
    let mut lower = Lower {
        prior: edits,
        edits: Vec::new(),
        unsupported: None,
        generic_shadow: None,
        marker: source.contains("Unconditional") && !names.opaque,
    };
    lower.module(&file.attrs, &file.items);
    if let Some(offset) = lower.unsupported {
        return Err(fail(
            source,
            "drop-bound",
            "expected one unambiguous plain Drop capability and a representable remaining bound",
            offset,
        ));
    }
    edits.extend(lower.edits);
    Ok(())
}

fn glob(tree: &UseTree) -> bool {
    match tree {
        UseTree::Path(p) => glob(&p.tree),
        UseTree::Group(g) => g.items.iter().any(glob),
        UseTree::Glob(_) => true,
        _ => false,
    }
}

// A plain macro_rules declaration binds a macro name only. Invoking it in
// item position can still supply a trait and must block erasure.
fn macro_definition(m: &syn::ItemMacro) -> bool {
    m.ident.is_some()
        && m.mac.path.is_ident("macro_rules")
        && m.attrs
            .iter()
            .all(|attr| attr.path().is_ident("cfg") || attr.path().is_ident("doc"))
}

// Consider all declarations, even those appearing after the bound. Leave
// ambiguous scopes alone rather than guessing what a glob or macro introduces.
fn shadows(item: &Item) -> bool {
    match item {
        Item::Macro(m) => !macro_definition(m),
        Item::Use(import) if glob(&import.tree) => true,
        Item::Fn(_) | Item::Const(_) | Item::Static(_) => false,
        _ => forward::defined_names(item)
            .iter()
            .any(|name| name == "Drop"),
    }
}

type Bounds = Punctuated<TypeParamBound, Token![+]>;

// Check the callable as well as the marker. A local trait spelled Fn or
// an imported Unconditional need not have the prelude's semantics.
#[derive(Default)]
struct MarkerNames {
    opaque: bool,
}

fn reserved(name: &str) -> bool {
    matches!(name, "core" | "Unconditional" | "Fn" | "FnMut" | "FnOnce")
}

impl Visit<'_> for MarkerNames {
    fn visit_stmt(&mut self, stmt: &Stmt) {
        // A statement macro cannot introduce names outside its block.
        // Lower::visit_block already excludes every such block, including
        // its nested items. Keep module-level invocations opaque.
        if !matches!(stmt, Stmt::Macro(_)) {
            visit::visit_stmt(self, stmt);
        }
    }

    fn visit_macro(&mut self, _: &syn::Macro) {
        self.opaque = true;
    }

    fn visit_item(&mut self, item: &Item) {
        if matches!(item, Item::Macro(m) if macro_definition(m)) {
            return;
        }
        self.opaque |= matches!(item, Item::Verbatim(_))
            || matches!(item, Item::Use(u) if glob(&u.tree))
            || forward::defined_names(item).iter().any(|id| reserved(id));
        visit::visit_item(self, item);
    }

    fn visit_generic_param(&mut self, param: &syn::GenericParam) {
        let id = match param {
            syn::GenericParam::Type(p) => &p.ident,
            syn::GenericParam::Const(p) => &p.ident,
            syn::GenericParam::Lifetime(_) => return,
        };
        self.opaque |= reserved(&forward::name(id));
        visit::visit_generic_param(self, param);
    }

    fn visit_attribute(&mut self, attr: &Attribute) {
        self.opaque |= attr.path().get_ident().is_some_and(|id| {
            matches!(
                forward::name(id).as_str(),
                "cfg_attr" | "macro_use" | "no_implicit_prelude"
            )
        });
    }
}

fn ordinary(bound: &syn::TraitBound) -> bool {
    bound.paren_token.is_none()
        && bound.lifetimes.is_none()
        && matches!(bound.modifier, TraitBoundModifier::None)
}

// Keep the first bound intact, including argument and return types. Each
// omitted suffix owns the '+' immediately before it, independent of order.
fn callable_marker(bounds: &Bounds) -> Option<Erasure> {
    if !(2..=3).contains(&bounds.len()) || bounds.trailing_punct() {
        return None;
    }
    let TypeParamBound::Trait(call) = &bounds[0] else {
        return None;
    };
    if !ordinary(call) || call.path.leading_colon.is_some() || call.path.segments.len() != 1 {
        return None;
    }
    let segment = &call.path.segments[0];
    if !matches!(
        forward::name(&segment.ident).as_str(),
        "Fn" | "FnMut" | "FnOnce"
    ) || !matches!(segment.arguments, syn::PathArguments::Parenthesized(_))
    {
        return None;
    }
    let index = if bounds.len() == 2 || bounds[2] == syn::parse_quote!(Drop) {
        1
    } else if bounds[1] == syn::parse_quote!(Drop) {
        2
    } else {
        return None;
    };
    let marker = &bounds[index];
    if *marker != syn::parse_quote!(Unconditional)
        && *marker != syn::parse_quote!(core::marker::Unconditional)
    {
        return None;
    }
    let plus = bounds.pairs().nth(index - 1)?.punct().copied()?;
    Some(erasure(
        "unconditional-bound",
        plus.span.byte_range().start,
        marker.span().byte_range().end,
    ))
}

// Removing an entire predicate could also erase an associated-type
// projection or a higher-ranked binder. Accept only a plain name here.
fn drop_only(predicate: &syn::WherePredicate) -> bool {
    let syn::WherePredicate::Type(ty) = predicate else {
        return false;
    };
    ty.lifetimes.is_none()
        && matches!(&ty.bounded_ty, syn::Type::Path(p) if p.qself.is_none() && p.path.get_ident().is_some())
        && ty.bounds.len() == 1
        && !ty.bounds.trailing_punct()
        && matches!(ty.bounds.first(), Some(TypeParamBound::Trait(t)) if ordinary(t) && t.path.is_ident("Drop"))
}

struct Lower<'a> {
    prior: &'a [Erasure],
    edits: Vec<Erasure>,
    unsupported: Option<usize>,
    generic_shadow: Option<usize>,
    marker: bool,
}

impl Lower<'_> {
    fn module(&mut self, attrs: &[Attribute], items: &[Item]) {
        if attrs
            .iter()
            .any(|a| a.path().is_ident("dialect") || a.path().is_ident("no_implicit_prelude"))
        {
            return;
        }
        let shadowed = items.iter().any(shadows);
        for item in items {
            // Inline modules resolve their own names. A parent binding must
            // be imported to be visible inside a child.
            if !shadowed || matches!(item, Item::Mod(_)) {
                self.visit_item(item);
            }
        }
    }

    fn bounds(&mut self, bounds: &Bounds, colon: Option<Token![:]>, needs_trait: bool) {
        let mut previous = None;
        let mut found = false;
        for pair in bounds.pairs() {
            let next = pair.punct().map(|p| p.span.byte_range());
            if let TypeParamBound::Trait(bound) = pair.value()
                && bound.path.is_ident("Drop")
            {
                let mut span = bound.span().byte_range();
                let remaining_trait = bounds.iter().any(
                    |other| matches!(other, TypeParamBound::Trait(t) if !t.path.is_ident("Drop")),
                );
                if found
                    || !ordinary(bound)
                    || bounds.trailing_punct()
                    || (needs_trait && !remaining_trait)
                {
                    self.unsupported = Some(span.start);
                    return;
                }
                found = true;
                if let Some(start) = previous {
                    span.start = start;
                } else if let Some(after) = &next {
                    span.end = after.end;
                } else if let Some(colon) = colon {
                    span.start = colon.span.byte_range().start;
                } else {
                    self.unsupported = Some(span.start);
                    return;
                }
                self.edits.push(erasure("drop-bound", span.start, span.end));
            }
            previous = next.map(|p| p.start);
        }
    }
}

impl Visit<'_> for Lower<'_> {
    fn visit_item(&mut self, node: &Item) {
        let parent_shadow = self.generic_shadow.take();
        let before = self.edits.len();
        visit::visit_item(self, node);
        if self.edits.len() != before
            && let Some(offset) = self.generic_shadow
        {
            self.unsupported = Some(offset);
        }
        self.generic_shadow = parent_shadow;
    }

    fn visit_item_impl(&mut self, node: &syn::ItemImpl) {
        // A whole model or field-only Drop impl already includes its header.
        let start = node.impl_token.span.byte_range().start;
        let i = self.prior.partition_point(|edit| edit.start <= start);
        if i == 0 || self.prior[i - 1].end <= start {
            visit::visit_item_impl(self, node);
        }
    }

    fn visit_item_mod(&mut self, node: &syn::ItemMod) {
        if let Some((_, nested)) = &node.content {
            self.module(&node.attrs, nested);
        }
    }

    fn visit_block(&mut self, node: &Block) {
        if !node.stmts.iter().any(|s| match s {
            Stmt::Item(i) => shadows(i),
            Stmt::Macro(_) => true,
            _ => false,
        }) {
            visit::visit_block(self, node);
        }
    }

    fn visit_type_impl_trait(&mut self, node: &syn::TypeImplTrait) {
        self.bounds(&node.bounds, None, true);
        visit::visit_type_impl_trait(self, node);
    }

    fn visit_type_trait_object(&mut self, node: &syn::TypeTraitObject) {
        self.bounds(&node.bounds, None, true);
        visit::visit_type_trait_object(self, node);
    }

    fn visit_item_trait(&mut self, node: &syn::ItemTrait) {
        self.bounds(&node.supertraits, node.colon_token, false);
        visit::visit_item_trait(self, node);
    }

    fn visit_type_param(&mut self, node: &syn::TypeParam) {
        if forward::name(&node.ident) == "Drop" {
            self.generic_shadow = Some(node.ident.span().byte_range().start);
        }
        if self.marker
            && let Some(edit) = callable_marker(&node.bounds)
        {
            self.edits.push(edit);
        }
        self.bounds(&node.bounds, node.colon_token, false);
        visit::visit_type_param(self, node);
    }

    fn visit_trait_item_type(&mut self, node: &syn::TraitItemType) {
        self.bounds(&node.bounds, node.colon_token, false);
        visit::visit_trait_item_type(self, node);
    }

    fn visit_predicate_type(&mut self, node: &syn::PredicateType) {
        self.bounds(&node.bounds, None, false);
        visit::visit_predicate_type(self, node);
    }

    fn visit_where_clause(&mut self, clause: &syn::WhereClause) {
        let all_removed = clause.predicates.iter().all(drop_only);
        let constrained: std::collections::BTreeSet<_> = clause.predicates.iter().filter_map(|p| {
            if let syn::WherePredicate::Type(ty) = p
                && ty.lifetimes.is_none()
                && let syn::Type::Path(parent) = &ty.bounded_ty
                && parent.qself.is_none()
                && ty.bounds.iter().any(|b| matches!(b, TypeParamBound::Trait(t) if ordinary(t) && !t.path.is_ident("Drop")))
            {
                parent.path.get_ident().map(forward::name)
            } else {
                None
            }
        }).collect();
        for (index, pair) in clause.predicates.pairs().enumerate() {
            let predicate = pair.value();
            // Preserve the projection and its colon. Rust still resolves
            // the associated type, even with no remaining predicate bound.
            if let syn::WherePredicate::Type(ty) = predicate
                && ty.lifetimes.is_none()
                && let syn::Type::Path(path) = &ty.bounded_ty
                && path.qself.is_none()
                && path.path.leading_colon.is_none()
                && path.path.segments.len() == 2
                && path.path.segments.iter().all(|s| s.arguments.is_none())
                && constrained.contains(&forward::name(&path.path.segments[0].ident))
                && ty.bounds.len() == 1
                && !ty.bounds.trailing_punct()
                && ty.bounds[0] == syn::parse_quote!(Drop)
            {
                let span = ty.bounds[0].span().byte_range();
                self.edits.push(erasure("drop-bound", span.start, span.end));
                continue;
            }
            if !drop_only(predicate) {
                self.visit_where_predicate(predicate);
                continue;
            }
            let mut range = predicate.span().byte_range();
            if all_removed && index == 0 {
                range.start = clause.where_token.span.byte_range().start;
            }
            if let Some(comma) = pair.punct() {
                range.end = comma.span.byte_range().end;
            }
            self.edits
                .push(erasure("drop-bound", range.start, range.end));
        }
    }
}
