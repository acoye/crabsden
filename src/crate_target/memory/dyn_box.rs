//! A closed native box protocol. Check allocation transfer, pointer and table
//! pairing, shared borrowing, drop and release together. No raw representation
//! or manual destructor survives projection.
use super::{Edit, binding, edit, local};
use crate::{
    Diagnostic, Result,
    forward::{self, name},
    reverse,
};
use std::collections::BTreeSet;
use syn::{
    Expr, GenericArgument, Ident, ImplItem, Item, ItemFn, ItemImpl, ItemStruct, Pat, PathArguments,
    Stmt, Type, UseTree, parse_quote, spanned::Spanned, visit::Visit,
};

fn distinct(ids: &[&Ident]) -> bool {
    let mut seen = BTreeSet::new();
    ids.iter().all(|id| {
        let n = name(id);
        syn::parse_str::<Ident>(&id.to_string()).is_ok()
            && !matches!(
                n.as_str(),
                "std"
                    | "Box"
                    | "Sized"
                    | "Drop"
                    | "Owns"
                    | "PhantomData"
                    | "NonNull"
                    | "object"
                    | "Table"
                    | "RefDyn"
                    | "DynDrop"
                    | "FromSized"
                    | "DerefUnsized"
                    | "deallocate_bytes"
                    | "u8"
                    | "__rr_boxed"
            )
            && seen.insert(n)
    })
}

pub(super) fn import(tree: &UseTree, prefix: &str, required: &mut BTreeSet<&str>) -> bool {
    match tree {
        UseTree::Group(g) => g.items.iter().all(|t| import(t, prefix, required)),
        UseTree::Path(p) => {
            let path = format!("{prefix}{}::", p.ident);
            required
                .iter()
                .any(|id| id.starts_with(&path) || *id == path.trim_end_matches("::"))
                && import(&p.tree, &path, required)
        }
        UseTree::Name(n) if n.ident == "self" => required.remove(prefix.trim_end_matches("::")),
        UseTree::Name(n) => required.remove(format!("{prefix}{}", n.ident).as_str()),
        _ => false,
    }
}

fn doc(attr: &syn::Attribute) -> bool {
    attr.path().is_ident("doc")
        && matches!(&attr.meta, syn::Meta::NameValue(pair)
            if matches!(&pair.value, Expr::Lit(x) if matches!(x.lit, syn::Lit::Str(_))))
}

// Require an actual definition in the original source for each masked macro.
// The normal projection will validate the grammar site and record its range.
fn proof(source: &str, member: &ImplItem, expected: &str) -> Option<()> {
    let text = source.get(member.span().byte_range())?;
    let (key, body) = text.split_once('=')?;
    let body = body
        .trim()
        .strip_suffix(';')?
        .trim_end()
        .strip_prefix('{')?
        .strip_suffix('}')?;
    (key.split_whitespace().eq(["ghost", expected]) && !body.trim().is_empty()).then_some(())
}

struct Protocol<'a> {
    shell: &'a ItemStruct,
    layout: &'a ItemStruct,
    api: &'a ItemImpl,
    model: &'a ItemImpl,
    coercion: &'a ItemImpl,
    borrow: &'a ItemImpl,
    release: &'a ItemImpl,
    pack: &'a ItemFn,
    view: &'a ItemFn,
}

// Require exactly one declaration for each role, in any source order.
fn protocol(file: &syn::File) -> Option<Protocol<'_>> {
    let mut required = BTreeSet::from([
        "std::alloc::deallocate_bytes",
        "std::marker::Owns",
        "std::marker::PhantomData",
        "std::object",
        "std::object::DynDrop",
        "std::object::FromSized",
        "std::object::RefDyn",
        "std::object::Table",
        "std::ops::DerefUnsized",
        "std::ptr::NonNull",
    ]);
    let (mut shell, mut layout) = (None, None);
    let (mut api, mut model, mut coercion, mut borrow, mut release) =
        (None, None, None, None, None);
    let (mut pack, mut view) = (None, None);
    for item in &file.items {
        let duplicate = match item {
            Item::Use(u)
                if u.attrs.is_empty()
                    && u.leading_colon.is_none()
                    && matches!(u.vis, syn::Visibility::Inherited)
                    && import(&u.tree, "", &mut required) =>
            {
                false
            }
            Item::Struct(s) if matches!(s.fields, syn::Fields::Unnamed(_)) => {
                shell.replace(s).is_some()
            }
            Item::Struct(s) => layout.replace(s).is_some(),
            Item::Impl(i) => match &i.trait_ {
                None => api.replace(i),
                Some((None, p, _)) if p.is_ident("Owns") => model.replace(i),
                Some((None, p, _)) if p.is_ident("Drop") => release.replace(i),
                Some((None, p, _)) if p.segments.first()?.ident == "FromSized" => {
                    coercion.replace(i)
                }
                Some((None, p, _)) if p.segments.first()?.ident == "DerefUnsized" => {
                    borrow.replace(i)
                }
                _ => return None,
            }
            .is_some(),
            Item::Fn(f) if f.sig.inputs.len() == 2 => pack.replace(f).is_some(),
            Item::Fn(f) => view.replace(f).is_some(),
            _ => return None,
        };
        if duplicate {
            return None;
        }
    }
    if file.shebang.is_some()
        || !required.is_empty()
        || !file
            .attrs
            .iter()
            .all(|a| doc(a) || *a == parse_quote!(#![total]))
        || !layout?.attrs.iter().all(doc)
    {
        return None;
    }
    Some(Protocol {
        shell: shell?,
        layout: layout?,
        api: api?,
        model: model?,
        coercion: coercion?,
        borrow: borrow?,
        release: release?,
        pack: pack?,
        view: view?,
    })
}

pub(super) fn adapt(source: &str, preview: &str, file: &syn::File) -> Option<Vec<Edit>> {
    if !source.contains("dyn_form") {
        return None;
    }
    let Protocol {
        shell,
        layout,
        api,
        model,
        coercion,
        borrow,
        release,
        pack,
        view,
    } = protocol(file)?;
    let wrapper = &shell.ident;
    let erased = &layout.ident;
    let ty = &shell.generics.type_params().next()?.ident;
    let bounds = &layout.generics.type_params().next()?.ident;
    let [ImplItem::Fn(make)] = api.items.as_slice() else {
        return None;
    };
    let ctor = &make.sig.ident;
    let arg = binding(make.sig.inputs.first()?)?;
    let pack_fn = &pack.sig.ident;
    let view_fn = &view.sig.ident;
    if !distinct(&[wrapper, erased, ty, bounds, pack_fn, view_fn])
        || !distinct(&[wrapper, ty, arg])
        || !distinct(&[ctor])
        || *shell
            != parse_quote! {
                #[derive(Drop)]
                #[dyn_form(#erased)]
                pub struct #wrapper<#ty>(Box<#ty>);
            }
        || *api
            != parse_quote! {
                impl<#ty> #wrapper<#ty> {
                    pub fn #ctor(#arg: #ty) -> #wrapper<#ty> {
                        #wrapper(Box::new(#arg))
                    }
                }
            }
    {
        return None;
    }
    let mut fields = layout.fields.iter();
    let data = fields.next()?.ident.as_ref()?;
    let table = fields.next()?.ident.as_ref()?;
    let marker = fields.next()?.ident.as_ref()?;
    let mut raw = layout.clone();
    raw.attrs.clear();
    if !distinct(&[data, table, marker, erased, bounds])
        || raw
            != parse_quote! {
                pub struct #erased<#bounds> {
                    #data: NonNull<u8>, #table: NonNull<()>, #marker: PhantomData<#bounds>,
                }
            }
        || *model
            != parse_quote! {
                unsafe impl<#bounds> Owns for #erased<#bounds> { X!(); X!(); X!(); }
            }
    {
        return None;
    }
    for (m, key) in model.items.iter().zip(["Value", "decode", "definition"]) {
        proof(source, m, key)?;
    }
    let [_, _, law, ImplItem::Fn(convert)] = coercion.items.as_slice() else {
        return None;
    };
    proof(source, law, "coerces")?;
    let src = binding(convert.sig.inputs.first()?)?;
    let vtable = binding(convert.sig.inputs.get(1)?)?;
    let life = &borrow.generics.lifetimes().next()?.lifetime;
    if !distinct(&[src, vtable, pack_fn])
        || matches!(life.ident.to_string().as_str(), "static" | "_")
        || *coercion
            != parse_quote! {
                impl<#ty, #bounds> FromSized<#wrapper<#ty>> for #erased<#bounds> {
                    type Value = #ty;
                    type Bounds = #bounds;
                    X!();
                    fn from_sized(#src: #wrapper<#ty>, #vtable: Table<#ty, #bounds>) -> #erased<#bounds> {
                        #pack_fn(#src.0, #vtable)
                    }
                }
            }
        || *borrow
            != parse_quote! {
                impl<#life, #bounds> DerefUnsized<#life> for #erased<#bounds> {
                    type Ref = RefDyn<#life, #bounds>;
                    fn deref(&#life self) -> RefDyn<#life, #bounds> { #view_fn(self) }
                }
            }
    {
        return None;
    }
    let payload = binding(pack.sig.inputs.first()?)?;
    let meta = binding(pack.sig.inputs.get(1)?)?;
    let slot = local(pack.block.stmts.first()?)?;
    let receiver = binding(view.sig.inputs.first()?)?;
    if !distinct(&[payload, meta, slot, erased])
        || slot != data
        || *pack
            != parse_quote! {
                fn #pack_fn<#ty, #bounds>(#payload: Box<#ty>, #meta: Table<#ty, #bounds>) -> #erased<#bounds> {
                    let #data = unsafe { NonNull::new_unchecked(Box::into_raw_linear(#payload) as *mut u8) };
                    #erased { #data, #table: #meta.into_raw(), #marker: PhantomData }
                }
            }
        || *view
            != parse_quote! {
                fn #view_fn<#bounds>(#receiver: &#erased<#bounds>) -> RefDyn<'_, #bounds> {
                    unsafe { RefDyn::from_parts(#receiver.#data, #receiver.#table) }
                }
            }
        || *release
            != parse_quote! {
                impl<#bounds: DynDrop> Drop for #erased<#bounds> {
                    fn drop(&mut self) {
                        let #erased { #data, #table, .. } = *self;
                        unsafe {
                            object::drop_hidden::<#bounds>(#data, #table);
                            deallocate_bytes(#data.as_ptr(), object::size_of_hidden(#table), object::align_of_hidden(#table));
                        }
                    }
                }
            }
    {
        return None;
    }
    let [ImplItem::Fn(drop)] = release.items.as_slice() else {
        return None;
    };
    // Only the four checked proof definitions and destructor contracts may
    // have been masked. In particular no erased argument can supply a pointer.
    let clauses = drop.sig.span().byte_range().end..drop.block.span().byte_range().start;
    let test = format!("fn check() {} {{}}", source.get(clauses.clone())?);
    if reverse::project(&test)
        .ok()?
        .erasures
        .iter()
        .any(|e| !matches!(e.kind.as_str(), "total_if" | "panics_only_if"))
    {
        return None;
    }
    let mut last = 0;
    let mut allowed: Vec<_> = model
        .items
        .iter()
        .chain([law])
        .map(|m| m.span().byte_range())
        .chain([clauses])
        .collect();
    allowed.sort_by_key(|r| r.start);
    for range in allowed {
        if source.get(last..range.start)? != preview.get(last..range.start)? {
            return None;
        }
        last = range.end;
    }
    if source.get(last..)? != preview.get(last..)? {
        return None;
    }

    // Keep all proof coordinates intact through the common grammar checks.
    // The second pass below replaces the entire checked representation.
    Some(vec![
        edit(&shell.attrs[1], "dyn-box-storage", String::new()),
        edit(&model.unsafety?, "dyn-box-model", String::new()),
        edit(&pack.block, "dyn-box-transfer", "{}".into()),
        edit(&view.block, "dyn-box-borrow", "{}".into()),
        edit(&drop.block, "dyn-box-release", "{}".into()),
    ])
}

pub(crate) struct Export {
    wrapper: String,
    dynamic: String,
    ctor: String,
}

pub(crate) fn emit(rust: &mut String) -> Result<Export> {
    let mut file = forward::parse(rust)?;
    let Protocol {
        shell, layout, api, ..
    } = protocol(&file).ok_or_else(super::super::drift)?;
    let [ImplItem::Fn(make)] = api.items.as_slice() else {
        return Err(super::super::drift());
    };
    let dynamic = &layout.ident;
    let ty = &layout
        .generics
        .type_params()
        .next()
        .ok_or_else(super::super::drift)?
        .ident;
    let export = Export {
        wrapper: name(&shell.ident),
        dynamic: dynamic.to_string(),
        ctor: name(&make.sig.ident),
    };
    // Only the dynamic form can dereference. The sized constructor, type
    // identity and private field remain intact. Coercion happens at the
    // caller where Rust can check both the concrete type and object bounds.
    file.items = vec![
        Item::Struct(shell.clone()),
        Item::Impl(api.clone()),
        parse_quote!(pub struct #dynamic<#ty: ?Sized>(Box<#ty>);),
        parse_quote! {
            impl<#ty: ?Sized> #dynamic<#ty> {
                pub fn __rr_boxed(value: Box<#ty>) -> Self { Self(value) }
            }
        },
        parse_quote! {
            impl<#ty: ?Sized> ::std::ops::Deref for #dynamic<#ty> {
                type Target = #ty;
                fn deref(&self) -> &#ty { &self.0 }
            }
        },
    ];
    *rust = prettyplease::unparse(&file);
    Ok(export)
}

// Resolve only explicit direct imports in the client root. A block-local
// item, macro or generic can hide the imported type, so skip such functions.
#[derive(Default)]
struct Opaque(bool);
impl Visit<'_> for Opaque {
    fn visit_item(&mut self, _: &Item) {
        self.0 = true;
    }
    fn visit_macro(&mut self, _: &syn::Macro) {
        self.0 = true;
    }
}

type Rewrite = (std::ops::Range<usize>, String);

fn construction(stmt: &Stmt, id: &Ident, ctor: &str, dynamic: &str) -> Option<[Rewrite; 4]> {
    let Stmt::Local(local) = stmt else {
        return None;
    };
    let Pat::Type(pat) = &local.pat else {
        return None;
    };
    let Type::Path(target) = &*pat.ty else {
        return None;
    };
    let segment = target.path.segments.first()?;
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return None;
    };
    let GenericArgument::Type(Type::TraitObject(obj)) = args.args.first()? else {
        return None;
    };
    if target.qself.is_some()
        || target.path.leading_colon.is_some()
        || target.path.segments.len() != 1
        || segment.ident != *id
        || args.args.len() != 1
        || obj.dyn_token.is_none()
    {
        return None;
    }
    let init = local.init.as_ref()?;
    let Expr::Call(call) = &*init.expr else {
        return None;
    };
    let Expr::Path(path) = &*call.func else {
        return None;
    };
    let method = &path.path.segments.last()?.ident;
    if name(method) != ctor
        || *call.func != parse_quote!(#id::#method)
        || call.args.len() != 1
        || !call.attrs.is_empty()
        || init.diverge.is_some()
    {
        return None;
    }
    let open = call.paren_token.span.open().byte_range().end;
    let close = call.paren_token.span.close().byte_range().start;
    Some([
        (segment.ident.span().byte_range(), dynamic.to_owned()),
        (
            call.func.span().byte_range(),
            format!("{dynamic}::__rr_boxed"),
        ),
        (open..open, "::std::boxed::Box::new(".into()),
        (close..close, ")".into()),
    ])
}

pub(crate) fn client(rust: &mut String, imports: &reverse::LevelImports<'_>) -> Result<usize> {
    if !imports.values().any(|e| e.2.is_some()) {
        return Ok(0);
    }
    if rust.contains("__rr_boxed") {
        return Err(Diagnostic::new("dyn-box", "reserved box constructor name"));
    }
    let file = forward::parse(rust)?;
    if file.items.iter().any(|item| {
        matches!(item, Item::Macro(_) | Item::ExternCrate(_))
            || matches!(item, Item::Use(u) if super::markers::glob(&u.tree))
    }) {
        return Ok(0);
    }
    let mut names = Vec::new();
    for item in &file.items {
        let Item::Use(u) = item else { continue };
        let UseTree::Path(path) = &u.tree else {
            continue;
        };
        let Some(export) = imports
            .get(name(&path.ident).as_str())
            .and_then(|e| e.2.as_ref())
        else {
            continue;
        };
        let (original, id) = match &*path.tree {
            UseTree::Name(n) => (&n.ident, &n.ident),
            UseTree::Rename(r) => (&r.ident, &r.rename),
            _ => continue,
        };
        // The workspace resolver has already rejected root bindings
        // shadowing a direct dependency.
        if !u.attrs.is_empty()
            || name(original) != export.wrapper
            || file
                .items
                .iter()
                .flat_map(forward::defined_names)
                .filter(|n| n == &name(id))
                .count()
                != 1
        {
            continue;
        }
        let dynamic = format!("::{}::{}", path.ident, export.dynamic);
        names.push((id, &export.ctor, dynamic));
    }
    let mut changes = Vec::new();
    for item in &file.items {
        let Item::Fn(f) = item else { continue };
        let mut opaque = Opaque::default();
        opaque.visit_block(&f.block);
        if opaque.0 || !f.sig.generics.params.is_empty() {
            continue;
        }
        for stmt in &f.block.stmts {
            for (id, ctor, dynamic) in &names {
                if let Some(edits) = construction(stmt, id, ctor, dynamic) {
                    changes.push(edits);
                }
            }
        }
    }
    let count = changes.len();
    for (range, value) in changes.into_iter().flatten().rev() {
        // Keep a type annotation's colon distinct from an absolute path.
        if value.starts_with("::") && rust[..range.start].ends_with(':') {
            rust.replace_range(range, &format!(" {value}"));
        } else {
            rust.replace_range(range, &value);
        }
    }
    Ok(count)
}
