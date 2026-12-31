//! Resolve only explicit standard slot paths. The ordinary representation
//! works for arbitrary occupancy but cannot expose a contiguous slice of T.
use crate::{Diagnostic, Result, forward};
use std::{collections::BTreeMap, ops::Range, path::PathBuf};
use syn::{
    Expr, Item, Type, UseTree,
    spanned::Spanned,
    visit::{self, Visit},
};

type Edit = (Range<usize>, String);

pub(super) fn install(root: &mut String, sources: &BTreeMap<PathBuf, String>) -> Result<()> {
    if sources.values().any(|text| text.contains("__rr_slot")) {
        return Err(Diagnostic::new("slot", "reserved slot support module name"));
    }
    root.push('\n');
    root.push_str(include_str!("slot_runtime/support.rs"));
    Ok(())
}

#[derive(Default)]
struct Scan {
    blocked: bool,
    slot_bindings: usize,
    edits: Vec<Edit>,
}

fn standard(id: &syn::Ident) -> bool {
    forward::name(id) == "std"
}

// Packed rewrites require both bindings literally at module scope. In
// particular, "Slots as Slot" does not name a single cell.
fn packed_import(item: &Item) -> bool {
    let Item::Use(u) = item else { return false };
    if !slot_import(u) {
        return false;
    }
    let UseTree::Path(p) = &u.tree else {
        return false;
    };
    let UseTree::Path(slot) = &*p.tree else {
        return false;
    };
    let UseTree::Group(g) = &*slot.tree else {
        return false;
    };
    ["self", "Slot"].iter().all(|n| {
        g.items
            .iter()
            .any(|t| matches!(t, UseTree::Name(name) if name.ident == *n))
    })
}

fn slot_import(item: &syn::ItemUse) -> bool {
    item.attrs.is_empty()
        && matches!(&item.tree, UseTree::Path(p)
        if standard(&p.ident) && match &*p.tree {
            UseTree::Name(n) => n.ident == "slot",
            UseTree::Rename(n) => n.ident == "slot",
            UseTree::Path(n) => n.ident == "slot",
            _ => false,
        })
}

impl Visit<'_> for Scan {
    fn visit_item(&mut self, item: &Item) {
        for name in forward::defined_names(item) {
            match name.as_str() {
                "std" => self.blocked = true,
                "Slot" | "slot" => self.slot_bindings += 1,
                _ => {}
            }
        }
        self.blocked |= matches!(item, Item::Macro(_));
        visit::visit_item(self, item);
    }

    fn visit_use_glob(&mut self, _: &syn::UseGlob) {
        self.blocked = true;
    }

    fn visit_type_param(&mut self, p: &syn::TypeParam) {
        self.blocked |= standard(&p.ident);
        if p.ident == "slot" || p.ident == "Slot" {
            self.slot_bindings += 1;
        }
        visit::visit_type_param(self, p);
    }

    fn visit_attribute(&mut self, attr: &syn::Attribute) {
        self.blocked |=
            attr.path().is_ident("no_implicit_prelude") || attr.path().is_ident("cfg_attr");
    }

    fn visit_item_use(&mut self, item: &syn::ItemUse) {
        if slot_import(item)
            && let UseTree::Path(p) = &item.tree
        {
            let from = item.leading_colon.map_or(p.ident.span(), |c| c.spans[0]);
            self.edits.push((
                from.byte_range().start..p.ident.span().byte_range().end,
                "crate::__rr_slot".into(),
            ));
        }
        visit::visit_item_use(self, item);
    }

    fn visit_path(&mut self, path: &syn::Path) {
        if path.segments.len() >= 3
            && standard(&path.segments[0].ident)
            && path.segments[0].arguments.is_none()
            && path.segments[1].ident == "slot"
            && path.segments[1].arguments.is_none()
        {
            let first = &path.segments[0].ident;
            let from = path.leading_colon.map_or(first.span(), |c| c.spans[0]);
            self.edits.push((
                from.byte_range().start..first.span().byte_range().end,
                "crate::__rr_slot".into(),
            ));
        }
        visit::visit_path(self, path);
    }
}

pub(super) fn adapt(rust: &mut String) -> Result<usize> {
    if !rust.contains("slot") {
        return Ok(0);
    }
    let file = forward::parse(rust)?;
    let mut scan = Scan::default();
    scan.visit_file(&file);
    if scan.blocked || scan.edits.is_empty() {
        return Ok(0);
    }
    if scan.slot_bindings == 2 && file.items.iter().any(packed_import) {
        packed_fields(&file, &mut scan.edits);
    }
    scan.edits.sort_unstable_by_key(|(span, _)| span.start);
    let mut out = String::new();
    let mut offset = 0;
    for (span, replacement) in &scan.edits {
        out.push_str(
            rust.get(offset..span.start)
                .ok_or_else(|| Diagnostic::new("slot", "overlapping slot edits"))?,
        );
        out.push_str(replacement);
        offset = span.end;
    }
    out.push_str(&rust[offset..]);
    *rust = out;
    Ok(scan.edits.len())
}

// Only private named fields and their direct inherent methods are eligible.
// An arbitrary &[Slot<T>] cannot become &[T] by a safe cast. Unsupported
// operations on a packed field must still pass the ordinary rustc gate.
fn packed_fields(file: &syn::File, edits: &mut Vec<Edit>) {
    for item in &file.items {
        let Item::Struct(owner) = item else { continue };
        for field in &owner.fields {
            let (Some(name), syn::Visibility::Inherited, Type::Array(array)) =
                (&field.ident, &field.vis, &field.ty)
            else {
                continue;
            };
            let Type::Path(ty) = &*array.elem else {
                continue;
            };
            if ty.qself.is_some() || ty.path.leading_colon.is_some() || ty.path.segments.len() != 1
            {
                continue;
            }
            let segment = &ty.path.segments[0];
            let syn::PathArguments::AngleBracketed(args) = &segment.arguments else {
                continue;
            };
            let Some(syn::GenericArgument::Type(element)) = args.args.first() else {
                continue;
            };
            if segment.ident != "Slot" || args.args.len() != 1 {
                continue;
            }
            let mut field = PackedField {
                owner: &owner.ident,
                name,
                view: false,
                edits: vec![],
            };
            for item in &file.items {
                if let Item::Impl(i) = item
                    && i.trait_.is_none()
                    && let Type::Path(p) = &*i.self_ty
                    && p.qself.is_none()
                    && p.path.leading_colon.is_none()
                    && p.path.segments.len() == 1
                    && p.path.segments[0].ident == owner.ident
                {
                    field.visit_item_impl(i);
                }
            }
            if field.view {
                let len = &array.len;
                edits.push((
                    array.span().byte_range(),
                    quote::quote!(crate::__rr_slot::Packed<#element, { #len }>).to_string(),
                ));
                edits.extend(field.edits);
            }
        }
    }
}

struct PackedField<'a> {
    owner: &'a syn::Ident,
    name: &'a syn::Ident,
    view: bool,
    edits: Vec<Edit>,
}

impl PackedField<'_> {
    fn is_field(&self, expr: &Expr) -> bool {
        matches!(expr,Expr::Field(f) if matches!(&f.member, syn::Member::Named(n) if n==self.name)
            && matches!(&*f.base,Expr::Path(p) if p.path.is_ident("self")))
    }
}

fn slot_call(call: &syn::ExprCall, name: &str) -> bool {
    matches!(&*call.func,Expr::Path(p) if p.qself.is_none() && p.path.leading_colon.is_none()
        && p.path.segments.len()==2 && p.path.segments[0].ident=="slot" && p.path.segments[1].ident==name
        && p.path.segments.iter().all(|s|s.arguments.is_none()))
}

impl Visit<'_> for PackedField<'_> {
    // A nested item can have a different Self and separate imports.
    fn visit_item(&mut self, _: &Item) {}

    fn visit_expr_struct(&mut self, expr: &syn::ExprStruct) {
        if expr.path.is_ident("Self") || expr.path.is_ident(self.owner) {
            for field in &expr.fields {
                if matches!(&field.member,syn::Member::Named(n) if n==self.name)
                    && let Expr::Call(c) = &field.expr
                    && c.args.is_empty()
                    && slot_call(c, "empty_array")
                {
                    self.edits.push((
                        c.span().byte_range(),
                        "crate::__rr_slot::Packed::new()".into(),
                    ));
                }
            }
        }
        visit::visit_expr_struct(self, expr);
    }

    fn visit_expr_method_call(&mut self, call: &syn::ExprMethodCall) {
        if (call.method == "put" || call.method == "take")
            && let Expr::Index(index) = &*call.receiver
            && self.is_field(&index.expr)
        {
            self.edits.push((
                index.bracket_token.span.open().byte_range(),
                ".__rr_slot_entry(".into(),
            ));
            self.edits
                .push((index.bracket_token.span.close().byte_range(), ")".into()));
        }
        visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_call(&mut self, call: &syn::ExprCall) {
        if slot_call(call, "values")
            && call.args.len() == 1
            && let Expr::Reference(r) = &call.args[0]
            && r.mutability.is_none()
            && let Expr::Index(index) = &*r.expr
            && self.is_field(&index.expr)
            && let Expr::Range(range) = &*index.index
            && range.start.is_none()
            && matches!(range.limits, syn::RangeLimits::HalfOpen(_))
            && range.end.is_some()
        {
            self.view = true;
            let base = &index.expr;
            let end = &range.end;
            self.edits.push((
                call.span().byte_range(),
                quote::quote!(#base.__rr_slot_prefix(#end)).to_string(),
            ));
        }
        visit::visit_expr_call(self, call);
    }
}
