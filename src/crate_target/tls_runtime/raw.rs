//! Recognize the native, initially empty TLS key and its single-operation
//! accessor. Only module items and non-generic inherent methods are eligible.
use crate::{Diagnostic, Result, forward, reverse};
use quote::ToTokens;
use std::{collections::BTreeMap, ops::Range};
use syn::{
    Block, Expr, FnArg, ForeignItemStatic, Ident, ImplItem, Item, Meta, Pat, Path, Signature,
    StaticMutability, Stmt, Token, Type, UseTree, parse_quote, punctuated::Punctuated,
    spanned::Spanned,
};

type Edit = (Range<usize>, String);

struct Key {
    module: Ident,
    ty: Ident,
    declaration: ForeignItemStatic,
}

fn dependencies(attr: &syn::Attribute) -> syn::Result<Vec<Path>> {
    if matches!(attr.meta, Meta::Path(_)) {
        return Ok(Vec::new());
    }
    if !matches!(&attr.meta, Meta::List(list) if matches!(list.delimiter, syn::MacroDelimiter::Paren(_)))
    {
        return Err(syn::Error::new(
            attr.span(),
            "expected thread_local(uses(...))",
        ));
    }
    attr.parse_args_with(|input: syn::parse::ParseStream| {
        let head: Ident = input.parse()?;
        if head != "uses" {
            return Err(syn::Error::new(head.span(), "expected uses"));
        }
        let args;
        syn::parenthesized!(args in input);
        let paths =
            Punctuated::<Path, Token![,]>::parse_terminated_with(&args, Path::parse_mod_style)?;
        if paths.is_empty() {
            return Err(args.error("empty uses list"));
        }
        Ok(paths.into_iter().collect())
    })
}

fn key(declaration: ForeignItemStatic) -> Option<Key> {
    let [attr] = declaration.attrs.as_slice() else {
        return None;
    };
    if !attr.path().is_ident("thread_local")
        || !matches!(declaration.mutability, StaticMutability::None)
    {
        return None;
    }
    let Type::Path(path) = declaration.ty.as_ref() else {
        return None;
    };
    let syn::PathArguments::AngleBracketed(args) = &path.path.segments.last()?.arguments else {
        return None;
    };
    let syn::GenericArgument::Type(Type::Path(inner)) = args.args.first()? else {
        return None;
    };
    let ty = inner.path.get_ident()?.clone();
    let module = if *declaration.ty == parse_quote!(ThreadLocal<#ty>) {
        parse_quote!(thread_local)
    } else if *declaration.ty == parse_quote!(access::ThreadLocal<#ty>) {
        parse_quote!(access)
    } else {
        return None;
    };
    Some(Key {
        module,
        ty,
        declaration,
    })
}

fn glob(tree: &UseTree) -> bool {
    match tree {
        UseTree::Glob(_) => true,
        UseTree::Group(g) => g.items.iter().any(glob),
        UseTree::Path(p) => glob(&p.tree),
        _ => false,
    }
}

fn reserved(name: &str) -> bool {
    matches!(
        name,
        "std" | "access" | "thread_local" | "ThreadLocal" | "Option" | "__rr_tls"
    )
}

fn accessor(sig: &Signature, block: &Block, keys: &BTreeMap<String, Key>) -> Option<Edit> {
    // Match the whole block, including the absence of local imports and
    // bindings. Never splice a caller-supplied expression out of unsafe.
    let [Stmt::Expr(Expr::Unsafe(body), None)] = block.stmts.as_slice() else {
        return None;
    };
    let [Stmt::Expr(Expr::Call(call), None)] = body.block.stmts.as_slice() else {
        return None;
    };
    let Expr::RawAddr(addr) = call.args.first()? else {
        return None;
    };
    let Expr::Path(path) = addr.expr.as_ref() else {
        return None;
    };
    let id = path.path.get_ident()?;
    let key = keys.get(&forward::name(id))?;
    let module = &key.module;
    let ty = &key.ty;
    let FnArg::Typed(argument) = sig.inputs.first()? else {
        return None;
    };
    let Pat::Ident(binding) = argument.pat.as_ref() else {
        return None;
    };
    let value = &binding.ident;
    let function = &sig.ident;
    if forward::name(value) == forward::name(id)
        || *sig != parse_quote!(fn #function(#value: Option<#ty>) -> Option<#ty>)
    {
        return None;
    }
    let comma = call.args.trailing_punct().then(<Token![,]>::default);
    let expected: Block = parse_quote!({
        unsafe {
            #module::replace(&raw const #id, #value, #module::destroy::<#ty>,
                              #module::stage(&raw const #id) #comma)
        }
    });
    (*block == expected).then(|| (body.span().byte_range(), format!("{id}.replace({value})")))
}

pub(super) fn origins(file: &syn::File) -> impl Iterator<Item = &'static str> {
    file.items.iter().filter_map(|item| {
        let Item::Verbatim(tokens) = item else {
            return None;
        };
        let key = key(syn::parse2(tokens.clone()).ok()?)?;
        Some(if key.module == "access" {
            "access"
        } else {
            "std"
        })
    })
}

pub(super) fn adapt(source: &str) -> Result<Vec<Edit>> {
    if !source.contains("thread_local") || !source.contains("ThreadLocal") {
        return Ok(Vec::new());
    }
    let preview = reverse::preview(source)?;
    let Ok(file) = syn::parse_file(&preview) else {
        // Leave the ordinary syntax diagnostic to projection.
        return Ok(Vec::new());
    };
    let mut keys = BTreeMap::new();
    for item in &file.items {
        if let Item::Verbatim(tokens) = item {
            let Some(key) = syn::parse2(tokens.clone()).ok().and_then(key) else {
                return Ok(Vec::new());
            };
            let name = forward::name(&key.declaration.ident);
            if reserved(&name) || keys.insert(name, key).is_some() {
                return Ok(Vec::new());
            }
        }
    }
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let mut edits = Vec::new();
    let mut imported = false;
    let canonical: syn::ItemUse = parse_quote!(
        use std::thread_local::{self, ThreadLocal};
    );
    for item in &file.items {
        if let Item::Use(u) = item
            && *u == canonical
            && !imported
        {
            imported = true;
            edits.push((u.span().byte_range(), String::new()));
            continue;
        }
        if matches!(item, Item::Macro(_) | Item::ForeignMod(_))
            || matches!(item, Item::Use(u) if glob(&u.tree))
            || forward::defined_names(item)
                .iter()
                .any(|name| reserved(name) || keys.contains_key(name))
        {
            return Ok(Vec::new());
        }
        match item {
            Item::Fn(f) => edits.extend(accessor(&f.sig, &f.block, &keys)),
            Item::Impl(i) if i.trait_.is_none() && i.generics == syn::Generics::default() => {
                for member in &i.items {
                    if let ImplItem::Fn(f) = member {
                        edits.extend(accessor(&f.sig, &f.block, &keys));
                    }
                }
            }
            _ => {}
        }
    }
    for (name, key) in &keys {
        if key.module == "thread_local" && !imported {
            return Ok(Vec::new());
        }
        let attr = &key.declaration.attrs[0];
        let paths = dependencies(attr).map_err(|e| {
            Diagnostic::at(
                "thread-local-uses",
                e.to_string(),
                source,
                attr.span().byte_range().start,
            )
        })?;
        let stage = super::stage(&paths)?;
        let ty = &key.ty;
        // Evaluate dependency paths in their original module. A same-name
        // module makes the stage travel with the static through re-exports.
        let id = &key.declaration.ident;
        let vis = key.declaration.vis.to_token_stream();
        edits.push((
            attr.span().byte_range(),
            format!(
                "#[allow(non_upper_case_globals)] const __rr_stage_{name}: u64 = {stage}; \
             #[doc(hidden)] #[allow(non_snake_case)] {vis} mod {id} {{ \
             pub const __RR_STAGE: u64 = super::__rr_stage_{name}; }}"
            ),
        ));
        edits.push((
            key.declaration.ty.span().byte_range(),
            format!("crate::__rr_tls::Key<{ty}> = crate::__rr_tls::Key::new({id}::__RR_STAGE)"),
        ));
    }
    // A masked proof inside a replacement must still reach normal validation.
    if edits
        .iter()
        .any(|(range, _)| source[range.clone()] != preview[range.clone()])
    {
        return Ok(Vec::new());
    }
    edits.sort_by_key(|(range, _)| range.start);
    Ok(edits)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
        // π 🌑
        use std::thread_local::{self, ThreadLocal};
        #[thread_local(uses(sibling::OTHER, ROOT))]
        pub(crate) static CACHE: ThreadLocal<Parcel>;
        fn exchange(next: Option<Parcel>) -> Option<Parcel> {
            unsafe {
                thread_local::replace(
                    &raw const CACHE,
                    next,
                    thread_local::destroy::<Parcel>,
                    thread_local::stage(&raw const CACHE),
                )
            }
        }
    "#;

    fn apply(source: &str) -> String {
        let mut output = source.to_owned();
        for (range, value) in adapt(source).unwrap().into_iter().rev() {
            output.replace_range(range, &value);
        }
        output
    }

    #[test]
    fn exact_accessor_keeps_visibility_and_uses_order() {
        let output = apply(SAMPLE);
        let stage =
            super::super::stage(&[parse_quote!(sibling::OTHER), parse_quote!(ROOT)]).unwrap();
        assert!(output.contains(&format!("const __rr_stage_CACHE: u64 = {stage};")));
        assert!(output.contains("pub(crate) static CACHE: crate::__rr_tls::Key<Parcel> = crate::__rr_tls::Key::new(CACHE::__RR_STAGE);"));
        let file = syn::parse_file(&output).unwrap();
        let Item::Mod(module) = &file.items[1] else {
            panic!("missing stage module");
        };
        assert_eq!(module.ident, "CACHE");
        assert_eq!(module.vis, parse_quote!(pub(crate)));
        assert!(output.contains("CACHE.replace(next)"));
        assert!(!output.contains("unsafe"));
        assert!(!output.contains("thread_local"));
        reverse::project(&output).unwrap();
    }

    #[test]
    fn inherent_access_wrapper_accepts_a_proof_outside_the_edit() {
        let source = r#"
            #[thread_local]
            static ENTRIES: access::ThreadLocal<Record>;
            struct Index;
            impl Index {
                fn put(entry: Option<Record>) -> Option<Record>
                    total_if { 1 ≤ n }
                {
                    unsafe {
                        access::replace(&raw const ENTRIES, entry, access::destroy::<Record>,
                            access::stage(&raw const ENTRIES))
                    }
                }
            }
        "#;
        let output = apply(source);
        assert!(output.contains("ENTRIES.replace(entry)"));
        assert!(output.contains("total_if { 1 ≤ n }"));
        reverse::project(&output).unwrap();
        for collision in ["mod access {}", "use fake as access;", "use fake::*;"] {
            let input = format!("{source}{collision}");
            assert!(adapt(&input).unwrap().is_empty());
        }
    }

    #[test]
    fn mismatches_still_reach_unsafe_validation() {
        for (old, new) in [
            ("stage(&raw const CACHE)", "stage(&raw const OTHER)"),
            ("destroy::<Parcel>", "destroy::<Other>"),
            ("thread_local::destroy", "other::destroy"),
            ("thread_local::replace", "access::replace"),
            ("&raw const CACHE", "&raw mut CACHE"),
            ("next,", "unsafe_call(next),"),
            ("next,", "other,"),
            ("unsafe {", "unsafe { extra();"),
            ("unsafe {", "use other::CACHE; unsafe {"),
            ("unsafe {", "let CACHE = other; unsafe {"),
            ("fn exchange(", "fn exchange<thread_local>("),
            ("fn exchange(", "fn exchange<const CACHE: u8>("),
            ("next", "CACHE"),
        ] {
            let output = apply(&SAMPLE.replace(old, new));
            assert!(output.contains("unsafe"), "{new}");
            assert_eq!(
                reverse::project(&output).unwrap_err().code,
                "unsafe-runtime",
                "{new}"
            );
        }
        let output = apply(&format!("{SAMPLE} fn other() {{ unsafe {{ extra() }} }}"));
        assert!(output.contains("CACHE.replace(next)"));
        assert_eq!(
            reverse::project(&output).unwrap_err().code,
            "unsafe-runtime"
        );
    }

    #[test]
    fn declines_unknown_origins_and_opaque_scopes() {
        for collision in [
            "use other as r#std;",
            "use other::{self as thread_local};",
            "struct ThreadLocal;",
            "mod std {}",
            "use other::CACHE;",
            "use other::{sub::*};",
            "unknown!();",
            "#[thread_local] static CACHE: ThreadLocal<Parcel>;",
        ] {
            assert!(
                adapt(&format!("{SAMPLE}{collision}")).unwrap().is_empty(),
                "{collision}"
            );
        }
        for source in [
            SAMPLE.replace("std::thread_local", "other::thread_local"),
            SAMPLE.replace("use std", "#[cfg(unix)] use std"),
            SAMPLE.replace("static CACHE", "static mut CACHE"),
            format!("mod inner {{ {SAMPLE} }}"),
            format!("const TEXT: &str = r#\"{SAMPLE}\"#;"),
            format!("/* {SAMPLE} */"),
        ] {
            assert!(adapt(&source).unwrap().is_empty());
        }
    }

    #[test]
    fn rejects_non_path_dependencies() {
        for invalid in ["uses()", "uses(foo())", "uses(ROOT) extra", "other(ROOT)"] {
            let source = SAMPLE.replace("uses(sibling::OTHER, ROOT)", invalid);
            assert_eq!(adapt(&source).unwrap_err().code, "thread-local-uses");
        }
    }
}
