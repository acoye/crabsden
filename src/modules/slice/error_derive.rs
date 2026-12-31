//! Translate a declarative subset of thiserror 2 without loading procedural
//! code. Generate in the declaring module so ordinary resolution checks the
//! original field paths, generated conversions and formatting expressions.
use super::{BTreeSet, Diagnostic, Id, Index, Item, ModuleId, Result, Target, name};
use crate::modules::ErrorParameter;
mod parameter;
pub(super) use parameter::bind_record_method;
pub(in crate::modules) use parameter::check_manifest;
pub(super) use parameter::clone_enum;
pub(super) use parameter::parser::{Parser, invalid_parser};
pub(super) use parameter::specialize;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{
    Attribute, Fields, Ident, LitStr, Meta, Path, Token, Type, punctuated::Punctuated, visit::Visit,
};

fn unsupported() -> Diagnostic {
    Diagnostic::new(
        "unsupported-derive",
        "expected a concrete thiserror 2 type with literal field formatting or a transparent error wrapper",
    )
}

// thiserror's formatting and source adapters use method syntax. An inherent
// method of the same name can take precedence, even in a nested impl that
// the slice would otherwise drop. The explicit trait calls below bypass it.
pub(super) fn check_dispatch(index: &Index<'_>, parameterized: bool) -> Result<()> {
    struct Adapters {
        parameterized: bool,
        conflict: bool,
    }
    impl Adapters {
        fn inspect(&mut self, sig: &syn::Signature) {
            let key = name(&sig.ident);
            self.conflict |= matches!(key.as_str(), "as_display" | "as_dyn_error")
                || (self.parameterized
                    && matches!(key.as_str(), "ok_or" | "ok_or_else" | "map_err"));
        }
    }
    impl<'ast> Visit<'ast> for Adapters {
        fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
            self.inspect(&f.sig);
            syn::visit::visit_impl_item_fn(self, f);
        }
        fn visit_trait_item_fn(&mut self, f: &'ast syn::TraitItemFn) {
            self.conflict |=
                self.parameterized && matches!(name(&f.sig.ident).as_str(), "read_exact" | "seek");
            self.inspect(&f.sig);
            syn::visit::visit_trait_item_fn(self, f);
        }
    }
    let mut adapters = Adapters {
        parameterized,
        conflict: false,
    };
    for module in index.graph.modules.values() {
        for item in &module.items {
            adapters.visit_item(item);
            if adapters.conflict {
                return Err(Diagnostic::new(
                    "unsupported-derive",
                    "a local declaration may shadow a formatting, source or result adapter",
                ));
            }
        }
    }
    Ok(())
}

fn prepare(index: &Index<'_>, owner: &ModuleId, item: &mut Item) -> Result<bool> {
    let (attrs, generics) = match item {
        Item::Enum(en) => (&mut en.attrs, &en.generics),
        Item::Struct(st) => (&mut st.attrs, &st.generics),
        _ => return Ok(false),
    };
    let mut matched = false;
    for attr in attrs {
        if !attr.path().is_ident("derive") {
            continue;
        }
        let Ok(paths) = attr.parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)
        else {
            continue;
        };
        if !paths
            .iter()
            .any(|p| *p == syn::parse_quote!(thiserror::Error))
        {
            continue;
        }
        if matched
            || index.bound(owner, "thiserror")
            || ["derive", "error", "from", "source", "backtrace"]
                .iter()
                .any(|key| index.shadowed_attribute(owner, key))
            || !generics.params.is_empty()
            || generics.where_clause.is_some()
        {
            return Err(unsupported());
        }
        matched = true;
        let remaining: Vec<_> = paths
            .iter()
            .filter(|p| **p != syn::parse_quote!(thiserror::Error))
            .collect();
        if remaining.len() + 1 != paths.len() || !remaining.iter().any(|p| p.is_ident("Debug")) {
            return Err(unsupported());
        }
        // The regular visitor checks all remaining derives in the original scope.
        *attr = syn::parse_quote!(#[derive(#(#remaining),*)]);
    }
    Ok(matched)
}

#[derive(Ord, PartialOrd, PartialEq, Eq)]
enum Cause {
    Io,
    Local(Id),
    Shared(Id),
    Parameter(String),
}

enum Kind {
    Scalar,
    Error(Cause),
    Data,
    Display,
}

// Only retain a Display implementation whose trait and subject both resolve
// in its own scope. Closure::retain_impls will independently visit its body.
fn displays(index: &Index<'_>, subject: &Id) -> bool {
    let resolve = |owner: &ModuleId, path: &Path| {
        if path.segments.iter().any(|s| !s.arguments.is_none()) {
            return None;
        }
        let parts: Vec<_> = path.segments.iter().map(|s| s.ident.clone()).collect();
        index
            .find(
                owner,
                &parts,
                path.leading_colon.is_some(),
                &mut BTreeSet::new(),
            )
            .ok()
    };
    let mut found = false;
    for (owner, module) in &index.graph.modules {
        for item in &module.items {
            let Item::Impl(i) = item else { continue };
            let Some((None, path, _)) = &i.trait_ else {
                continue;
            };
            let Type::Path(ty) = i.self_ty.as_ref() else {
                continue;
            };
            if ty.qself.is_some()
                || !i.generics.params.is_empty()
                || i.generics.where_clause.is_some()
            {
                continue;
            }
            if resolve(owner, path).is_some_and(|r| matches!(r.target, Target::Standard)
                && matches!(r.path.as_slice(), [root, module, item] if (root == "core" || root == "std") && module == "fmt" && item == "Display"))
                && resolve(owner, &ty.path).is_some_and(|r| r.path.len() == 1 && matches!(r.target, Target::Item(ref id) if id == subject))
            {
                if found { return false; }
                found = true;
            }
        }
    }
    found
}

// Resolve aliases before comparing conversion subjects. In particular,
// thiserror treats Option, smart pointers and backtraces specially. Do not
// infer their behavior from a final path segment or a custom type alias.
fn classify(index: &Index<'_>, owner: &ModuleId, ty: &Type) -> Result<Kind> {
    if *ty == syn::parse_quote!(&'static str) && !index.bound(owner, "str") {
        return Ok(Kind::Scalar);
    }
    let Type::Path(p) = ty else {
        return Err(unsupported());
    };
    if p.qself.is_some()
        || p.path
            .segments
            .iter()
            .rev()
            .skip(1)
            .any(|s| !s.arguments.is_none())
    {
        return Err(unsupported());
    }
    if let Some(id) = p.path.get_ident()
        && !index.bound(owner, &name(id))
        && matches!(
            id.to_string().as_str(),
            "bool"
                | "char"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "String"
        )
    {
        return Ok(Kind::Scalar);
    }
    // A concrete Vec of local data may be retained as context or debug
    // output. It cannot itself supply a source or a From conversion.
    if p.path.segments.len() == 1
        && p.path.leading_colon.is_none()
        && p.path.segments[0].ident == "Vec"
        && !index.bound(owner, "Vec")
        && let syn::PathArguments::AngleBracketed(args) = &p.path.segments[0].arguments
        && args.args.len() == 1
        && let syn::GenericArgument::Type(inner) = &args.args[0]
        && matches!(
            classify(index, owner, inner)?,
            Kind::Scalar | Kind::Data | Kind::Display
        )
    {
        return Ok(Kind::Data);
    }
    let parts: Vec<_> = p.path.segments.iter().map(|s| s.ident.clone()).collect();
    if !index.bound(owner, &name(&parts[0]))
        && matches!(parts.as_slice(),
            [root, module, error] if root == "zip" && module == "result" && error == "ZipError"
        )
    {
        return Err(Diagnostic::new(
            "unsupported-derive",
            "zip::result::ZipError requires its original archive dependency and error conversions",
        ));
    }
    if !index.bound(owner, &name(&parts[0]))
        && matches!(parts.as_slice(),
            [root, error] if root == "png" && error == "DecodingError"
        )
    {
        return Err(Diagnostic::new(
            "unsupported-derive",
            "png::DecodingError requires its original image dependency and error conversions",
        ));
    }
    if parts.last().is_some_and(|id| name(id) == "Backtrace") {
        return Err(unsupported());
    }
    let found = index
        .find(
            owner,
            &parts,
            p.path.leading_colon.is_some(),
            &mut BTreeSet::new(),
        )
        .map_err(|e| {
            if p.path
                .segments
                .last()
                .is_some_and(|s| !s.arguments.is_none())
            {
                unsupported()
            } else {
                e
            }
        })?;
    if let Some(segment) = p.path.segments.last()
        && !segment.arguments.is_none()
    {
        if matches!(found.target, Target::Standard)
            && matches!(found.path.as_slice(), [root, module, ty] if root == "std" && module == "sync" && ty == "Arc")
            && let syn::PathArguments::AngleBracketed(args) = &segment.arguments
            && args.args.len() == 1
            && let syn::GenericArgument::Type(Type::Path(inner)) = &args.args[0]
            && inner.path.segments.iter().all(|s| s.arguments.is_none())
            && let Kind::Error(Cause::Local(id)) =
                classify(index, owner, &Type::Path(inner.clone()))?
        {
            return Ok(Kind::Error(Cause::Shared(id)));
        }
        return Err(unsupported());
    }
    match found.target {
        Target::Standard
            if found
                .path
                .iter()
                .map(name)
                .eq(["std", "io", "Error"].map(String::from)) =>
        {
            Ok(Kind::Error(Cause::Io))
        }
        Target::Item(id) if found.path.len() == 1 => {
            let mut item = index.item(&id).clone();
            if prepare(index, &id.0, &mut item)? {
                Ok(Kind::Error(Cause::Local(id)))
            } else if matches!(item, Item::Enum(_) | Item::Struct(_)) {
                Ok(if displays(index, &id) {
                    Kind::Display
                } else {
                    Kind::Data
                })
            } else {
                Err(unsupported())
            }
        }
        _ => Err(unsupported()),
    }
}

enum Message {
    Transparent,
    Literal(LitStr),
}

fn message(attrs: &mut Vec<Attribute>) -> Result<Message> {
    let i = attrs
        .iter()
        .position(|a| a.path().is_ident("error"))
        .ok_or_else(unsupported)?;
    let attr = attrs.remove(i);
    if attrs.iter().any(|a| a.path().is_ident("error"))
        || !matches!(&attr.meta, Meta::List(list) if matches!(list.delimiter, syn::MacroDelimiter::Paren(_)))
    {
        return Err(unsupported());
    }
    if attr
        .parse_args::<Ident>()
        .is_ok_and(|id| id == "transparent")
    {
        return Ok(Message::Transparent);
    }
    attr.parse_args::<LitStr>()
        .map(Message::Literal)
        .map_err(|_| unsupported())
}

struct Binding {
    label: String,
    value: Ident,
    kind: Kind,
}

// Rewrite exact field references to explicit arguments. Never let a literal
// capture a module name, a generated local, or an arbitrary expression.
fn format(literal: &LitStr, fields: &[Binding]) -> Result<TokenStream> {
    let text = literal.value();
    let mut rest = text.as_str();
    let mut template = String::new();
    let mut arguments = Vec::new();
    while let Some(i) = rest.find(['{', '}']) {
        template.push_str(&rest[..i]);
        let (part, tail) = rest[i..]
            .strip_prefix('{')
            .and_then(|s| s.split_once('}'))
            .ok_or_else(unsupported)?;
        let debug = part.strip_suffix(":?");
        let label = debug.unwrap_or(part);
        let field = fields
            .iter()
            .find(|f| f.label == label)
            .ok_or_else(unsupported)?;
        if arguments.contains(&&field.value)
            || (debug.is_none() && matches!(field.kind, Kind::Data))
        {
            return Err(unsupported());
        }
        template.push_str(if debug.is_some() { "{:?}" } else { "{}" });
        arguments.push(&field.value);
        rest = tail;
    }
    if arguments.is_empty() {
        return Ok(quote!(::core::fmt::Write::write_str(__output, #literal)));
    }
    template.push_str(rest);
    Ok(quote!(::core::fmt::Write::write_fmt(
        __output,
        ::core::format_args!(#template, #(#arguments),*)
    )))
}

#[derive(Default)]
struct Model {
    display: Vec<TokenStream>,
    sources: Vec<TokenStream>,
    conversions: Vec<TokenStream>,
    converted: BTreeSet<Cause>,
    parameters: BTreeSet<String>,
    omit_foreign_from: bool,
}

impl Model {
    fn variant(
        &mut self,
        index: &Index<'_>,
        owner: &ModuleId,
        ty: &Ident,
        prefix: TokenStream,
        msg: Message,
        fields: &mut Fields,
    ) -> Result<()> {
        let count = fields.len();
        let transparent = matches!(msg, Message::Transparent);
        if (transparent || matches!(fields, Fields::Unnamed(_))) && count != 1 {
            return Err(unsupported());
        }
        let mut bindings = Vec::new();
        let mut patterns = Vec::new();
        let mut source = None;
        let mut conversion = None;
        for (i, field) in fields.iter_mut().enumerate() {
            let value = format_ident!("__field_{}", i);
            if index.bound(owner, &value.to_string()) {
                return Err(unsupported());
            }
            let label = match &field.ident {
                Some(id) => {
                    patterns.push(quote!(#id: #value));
                    name(id)
                }
                None => {
                    patterns.push(quote!(#value));
                    i.to_string()
                }
            };
            let (from, explicit) = match field.attrs.as_slice() {
                [] => (false, false),
                [a] if matches!(a.meta, Meta::Path(_)) && a.path().is_ident("from") => {
                    (true, false)
                }
                [a] if matches!(a.meta, Meta::Path(_)) && a.path().is_ident("source") => {
                    (false, true)
                }
                _ => return Err(unsupported()),
            };
            field.attrs.clear();
            let field_ty = &field.ty;
            let kind = if let Type::Path(path) = field_ty
                && path.qself.is_none()
                && let Some(id) = path.path.get_ident()
                && self.parameters.contains(&name(id))
            {
                Kind::Error(Cause::Parameter(name(id)))
            } else {
                classify(index, owner, field_ty)?
            };
            if transparent || from || explicit || label == "source" {
                if source.is_some() || (transparent && explicit) || !matches!(kind, Kind::Error(_))
                {
                    return Err(unsupported());
                }
                source = Some(value.clone());
            }
            if from {
                if count != 1 {
                    return Err(unsupported());
                }
                if !(self.omit_foreign_from && matches!(kind, Kind::Error(Cause::Parameter(_)))) {
                    conversion = Some(field_ty.clone());
                }
            }
            bindings.push(Binding { label, value, kind });
        }
        let pattern = match fields {
            Fields::Unit => prefix,
            Fields::Unnamed(_) => quote!(#prefix(#(#patterns),*)),
            Fields::Named(_) => quote!(#prefix { #(#patterns),* }),
        };
        let display = match msg {
            Message::Transparent => {
                let value = &bindings[0].value;
                quote!(::core::fmt::Display::fmt(#value, __output))
            }
            Message::Literal(literal) => format(&literal, &bindings)?,
        };
        self.display.push(quote!(#pattern => #display));
        if let Some(value) = source {
            let result = if transparent {
                quote!(::std::error::Error::source(#value))
            } else {
                quote!(::core::option::Option::Some(#value))
            };
            self.sources.push(quote!(#pattern => #result));
        }
        if let Some(field_ty) = conversion {
            let Some(Binding {
                kind: Kind::Error(cause),
                value,
                ..
            }) = bindings.pop()
            else {
                return Err(unsupported());
            };
            if !self.converted.insert(cause) {
                return Err(unsupported());
            }
            self.conversions.push(quote!(
                impl ::core::convert::From<#field_ty> for #ty {
                    fn from(#value: #field_ty) -> Self { #pattern }
                }
            ));
        }
        Ok(())
    }
}

pub(super) fn implementations(
    index: &Index<'_>,
    id: &Id,
    item: &mut Item,
    parameters: &mut Vec<(Id, ErrorParameter)>,
) -> Result<Vec<Item>> {
    let owner = &id.0;
    if !prepare(index, owner, item)? {
        return Ok(Vec::new());
    }
    if index.bound(owner, "__output") {
        return Err(unsupported());
    }
    let mut model = Model::default();
    let name = match item {
        Item::Enum(en) if !en.variants.is_empty() => {
            if let Some(evidence) = parameter::prepare(index, id, en, parameters)? {
                model.omit_foreign_from = !evidence.omitted_from.is_empty();
                model
                    .parameters
                    .extend(en.generics.type_params().map(|p| name(&p.ident)));
                parameters.push((id.clone(), evidence));
            }
            for variant in &mut en.variants {
                if variant.discriminant.is_some() {
                    return Err(unsupported());
                }
                let id = &variant.ident;
                model.variant(
                    index,
                    owner,
                    &en.ident,
                    quote!(Self::#id),
                    message(&mut variant.attrs)?,
                    &mut variant.fields,
                )?;
            }
            &en.ident
        }
        Item::Struct(st) => {
            let id = &st.ident;
            model.variant(
                index,
                owner,
                &st.ident,
                quote!(#id),
                message(&mut st.attrs)?,
                &mut st.fields,
            )?;
            &st.ident
        }
        _ => return Err(unsupported()),
    };
    let Model {
        display,
        sources,
        conversions,
        ..
    } = model;
    let source_method = if sources.is_empty() {
        quote!()
    } else {
        let fallback =
            (sources.len() != display.len()).then(|| quote!(_ => ::core::option::Option::None));
        quote!(
            fn source(&self) -> ::core::option::Option<&(dyn ::std::error::Error + 'static)> {
                match self { #(#sources,)* #fallback }
            }
        )
    };
    let mut file: syn::File = syn::parse2(quote!(
        impl ::core::fmt::Display for #name {
            fn fmt(&self, __output: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                match self { #(#display),* }
            }
        }
        impl ::std::error::Error for #name { #source_method }
        #(#conversions)*
    ))
    .map_err(|_| unsupported())?;
    if let Some((subject, evidence)) = parameters.last()
        && subject == id
    {
        parameter::implementations(&mut file.items, evidence)?;
    }
    Ok(file.items)
}
