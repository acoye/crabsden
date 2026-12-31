//! A plain native thread local starts with all-zero bits and has no
//! destructor. Construct those values explicitly, never by reinterpreting
//! bytes. Recognize a single private declaration and direct accessors.
use super::{Edit, invalid};
use crate::{Result, forward};
use quote::quote;
use syn::{
    Expr, ForeignItemStatic, Ident, Item, Stmt, Type, UseTree, parse_quote, spanned::Spanned,
    visit::Visit,
};

struct Glob(bool);
impl Visit<'_> for Glob {
    fn visit_use_glob(&mut self, _: &syn::UseGlob) {
        self.0 = true;
    }
}

fn scalar(id: &str) -> Option<proc_macro2::TokenStream> {
    match id {
        "bool" => Some(quote!(false)),
        "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64" | "i128"
        | "isize" | "f32" | "f64" => format!("0{id}").parse().ok(),
        _ => None,
    }
}

fn atomic(tree: &UseTree, id: &Ident) -> bool {
    let mut tree = tree;
    for segment in ["std", "sync", "atomic"] {
        let UseTree::Path(p) = tree else { return false };
        if p.ident != segment {
            return false;
        }
        tree = &p.tree;
    }
    let matches = |t: &UseTree| matches!(t, UseTree::Name(n) if n.ident == *id);
    match tree {
        UseTree::Group(g) => g.items.iter().any(matches),
        _ => matches(tree),
    }
}

fn unique<'a>(file: &'a syn::File, id: &Ident) -> Option<&'a Item> {
    let wanted = forward::name(id);
    let mut found = file
        .items
        .iter()
        .filter(|item| forward::defined_names(item).contains(&wanted));
    let item = found.next()?;
    found.next().is_none().then_some(item)
}

fn zero(file: &syn::File, id: &Ident) -> Option<proc_macro2::TokenStream> {
    if let Some(value) = scalar(&id.to_string()) {
        return Some(value);
    }
    let Item::Use(import) = unique(file, id)? else {
        return None;
    };
    if !import.attrs.is_empty() || !atomic(&import.tree, id) {
        return None;
    }
    let value = match id.to_string().as_str() {
        "AtomicBool" => quote!(false),
        "AtomicU8" | "AtomicU16" | "AtomicU32" | "AtomicU64" | "AtomicUsize" | "AtomicI8"
        | "AtomicI16" | "AtomicI32" | "AtomicI64" | "AtomicIsize" => quote!(0),
        _ => return None,
    };
    Some(quote!(::std::sync::atomic::#id::new(#value)))
}

fn initializer(file: &syn::File, id: &Ident) -> Option<proc_macro2::TokenStream> {
    if let Some(value) = zero(file, id) {
        return Some(value);
    }
    let Item::Struct(record) = unique(file, id)? else {
        return None;
    };
    let syn::Fields::Named(fields) = &record.fields else {
        return None;
    };
    if record.generics != syn::Generics::default()
        || record.attrs != vec![syn::parse_quote!(#[derive(Drop)])]
        || fields.named.is_empty()
    {
        return None;
    }
    let mut values = Vec::new();
    for field in &fields.named {
        if !field.attrs.is_empty() {
            return None;
        }
        let name = field.ident.as_ref()?;
        let Type::Path(path) = &field.ty else {
            return None;
        };
        if path.qself.is_some() {
            return None;
        }
        let value = zero(file, path.path.get_ident()?)?;
        values.push(quote!(#name:#value));
    }
    Some(quote!(#id { #(#values),* }))
}

fn accessor(file: &syn::File, item: &syn::ItemFn, key: &Ident, ty: &Ident) -> Option<Edit> {
    let [Stmt::Expr(Expr::Call(call), None)] = item.block.stmts.as_slice() else {
        return None;
    };
    let Expr::Path(path) = &*call.func else {
        return None;
    };
    let reader = path.path.get_ident()?;
    let wrapper = &item.sig.ident;
    let syn::ReturnType::Type(_, output) = &item.sig.output else {
        return None;
    };
    let Type::Path(result) = &**output else {
        return None;
    };
    let out = result.path.get_ident()?;
    scalar(&out.to_string())?;
    let Item::Fn(helper) = unique(file, reader)? else {
        return None;
    };
    let syn::FnArg::Typed(arg) = helper.sig.inputs.first()? else {
        return None;
    };
    let binding = &arg.pat;
    if helper.sig != parse_quote!(fn #reader(#binding: &#ty) -> #out)
        || item.sig != parse_quote!(fn #wrapper() -> #out)
        || *item.block != parse_quote!({ #reader(unsafe { &#key }) })
    {
        return None;
    }
    Some((
        call.span().byte_range(),
        format!("__rr_plain_local.with({reader})"),
    ))
}

pub(super) fn adapt(
    file: &syn::File,
    source: &str,
    shadow: &str,
    edits: &mut Vec<Edit>,
) -> Result<String> {
    let mut found = None;
    for item in &file.items {
        if let Item::Verbatim(tokens) = item
            && let Ok(decl) = syn::parse2::<ForeignItemStatic>(tokens.clone())
            && decl.attrs.iter().any(|a| a.path().is_ident("thread_local"))
        {
            if found.is_some() {
                return Err(invalid("expected one plain thread-local declaration"));
            }
            found = Some((item, decl));
        }
    }
    let Some((item, decl)) = found else {
        return Ok(String::new());
    };
    let key = &decl.ident;
    let Type::Path(path) = &*decl.ty else {
        return Err(invalid("unsupported plain thread-local type"));
    };
    let ty = path
        .path
        .get_ident()
        .ok_or_else(|| invalid("expected a direct plain type"))?;
    let mut glob = Glob(false);
    glob.visit_file(file);
    if glob.0
        || decl != parse_quote!(#[thread_local] static #key: #ty;)
        || source.contains("__rr_plain_local")
        || file.items.iter().any(|i| {
            matches!(i, Item::Macro(_))
                || forward::defined_names(i)
                    .iter()
                    .any(|s| s == "std" || s == &forward::name(key) || scalar(s).is_some())
        })
    {
        return Err(invalid(
            "ambiguous or unsupported plain thread-local declaration",
        ));
    }
    let initial = initializer(file, ty)
        .ok_or_else(|| invalid("expected zeroable scalar or atomic fields"))?;
    edits.push((item.span().byte_range(), String::new()));
    for candidate in &file.items {
        if let Item::Fn(function) = candidate {
            edits.extend(accessor(file, function, key, ty));
        }
    }
    if edits.len() < 2
        || edits
            .iter()
            .any(|(span, _)| source[span.clone()] != shadow[span.clone()])
    {
        return Err(invalid(
            "expected direct nonescaping plain thread-local access",
        ));
    }
    // Append only generated Rust after native validation. The original key
    // remains undefined, so an unmatched reference cannot bind to host TLS.
    Ok(quote! {
        const _: () = ::std::assert!(!::std::mem::needs_drop::<#ty>());
        ::std::thread_local! {
            #[allow(non_upper_case_globals)]
            static __rr_plain_local: #ty = const { #initial };
        }
    }
    .to_string())
}
