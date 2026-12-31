use super::{Guard, Site, erasure, external_macro, fail};
use crate::{Diagnostic, Erasure, Result};
use proc_macro2::{Span, TokenStream, TokenTree};
use quote::ToTokens;
use std::collections::{HashMap, HashSet};
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{
    Abi, AttrStyle, Attribute, Expr, ExprClosure, ExprUnsafe, File, ForeignItem, ImplItem,
    ImplItemFn, Item, ItemFn, ItemForeignMod, ItemImpl, ItemMod, ItemTrait, LitStr, Meta, Path,
    Signature, StmtMacro, Token, TraitItem, TraitItemFn, Type, Visibility,
};

pub(super) fn validate(
    source: &str,
    file: &File,
    guards: &[Guard],
    erased_syntax: &[Erasure],
    drops: &super::model::FieldDrops,
) -> Result<Vec<Erasure>> {
    let mut validator = Validator {
        source,
        guards: guards.iter().map(|guard| (guard.site, guard)).collect(),
        erased_syntax,
        public_invariants: file
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Struct(s)
                    if matches!(s.vis, Visibility::Public(_))
                        && s.attrs.iter().any(|a| a.path().is_ident("keyed_by")) =>
                {
                    Some(&s.fields)
                }
                _ => None,
            })
            .flatten()
            .filter_map(|field| field.ident.as_ref().map(|id| start(id.span())))
            .collect(),
        drops,
        seen: HashSet::new(),
        sites: HashMap::new(),
        erasures: Vec::new(),
        error: None,
    };
    validator.allow_attributes(&file.attrs, AttrSite::File);
    validator.visit_file(file);
    if let Some(error) = validator.error {
        return Err(error);
    }
    for guard in guards {
        if !validator.seen.contains(&guard.site) {
            return Err(fail(
                source,
                "proof-position",
                "proof syntax was found outside its supported grammar position",
                guard.offset,
            ));
        }
    }
    Ok(validator.erasures)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AttrSite {
    File,
    Module,
    Data,
    Static,
    UnitVariant,
    Item,
}

struct Validator<'a> {
    public_invariants: HashSet<usize>,
    source: &'a str,
    guards: HashMap<Site, &'a Guard>,
    erased_syntax: &'a [Erasure],
    drops: &'a super::model::FieldDrops,
    seen: HashSet<Site>,
    sites: HashMap<usize, AttrSite>,
    erasures: Vec<Erasure>,
    error: Option<Diagnostic>,
}

impl Validator<'_> {
    fn reject(&mut self, code: &'static str, message: impl Into<String>, span: Span) {
        if self.error.is_none() {
            self.error = Some(fail(self.source, code, message, start(span)));
        }
    }

    fn allow_attributes(&mut self, attrs: &[Attribute], site: AttrSite) {
        for attr in attrs {
            let at = start(attr.pound_token.spans[0]);
            let location = if site == AttrSite::Module && matches!(attr.style, AttrStyle::Outer) {
                AttrSite::Item
            } else {
                site
            };
            self.sites.insert(at, location);
        }
    }

    fn observe(&mut self, site: Site, executable: &[&dyn ToTokens]) {
        if let Some(guard) = self.guards.get(&site) {
            self.seen.insert(site);
            if !guard.ghost_names.is_empty()
                && let Some(span) = executable.iter().find_map(|node| {
                    named_token(
                        node.to_token_stream(),
                        &guard.ghost_names,
                        self.erased_syntax,
                    )
                })
            {
                self.reject(
                    "ghost-runtime-use",
                    "a ghost parameter is mentioned in executable Rust syntax",
                    span,
                );
            }
        }
    }

    fn check_attribute(&mut self, attr: &Attribute) {
        let span = attr.pound_token.spans[0];
        let offset = start(span);
        let location = self.sites.get(&offset).copied();
        let inner = matches!(attr.style, AttrStyle::Inner(_));
        let name = bare_name(attr.path());
        let shape = match name.as_deref() {
            Some("global_allocator")
                if location == Some(AttrSite::Static)
                    && !inner
                    && matches!(attr.meta, Meta::Path(_)) =>
            {
                return;
            }
            Some("default")
                if location == Some(AttrSite::UnitVariant)
                    && !inner
                    && matches!(attr.meta, Meta::Path(_)) =>
            {
                return;
            }
            Some("derive" | "derive_where") if location == Some(AttrSite::Data) && !inner => {
                if let Err(message) = self.data_derives(attr) {
                    self.reject("unsupported-attribute", message, span);
                }
                return;
            }
            // visit_item checks these lists against the enclosing declaration.
            Some("uses" | "keyed_by") => location == Some(AttrSite::Data) && !inner,
            Some("dyn_form") => {
                self.reject(
                    "unsupported-attribute",
                    "dyn_form requires explicit translation of unsizing and dynamic dispatch",
                    span,
                );
                return;
            }
            Some("targets") => {
                inner
                    && location == Some(AttrSite::File)
                    && one_arg::<LitStr>(attr)
                        .is_some_and(|target| target.value() == "x86_64-linux")
            }
            Some("dialect") => {
                inner
                    && matches!(location, Some(AttrSite::File | AttrSite::Module))
                    && one_arg::<syn::Ident>(attr).is_some_and(|dialect| dialect == "Rust")
            }
            Some("total" | "never_panics") if inner => {
                location == Some(AttrSite::File)
                    && (matches!(attr.meta, Meta::Path(_))
                        || (name.as_deref() == Some("total")
                            && one_arg::<syn::Ident>(attr).is_some_and(|arg| arg == "derives")))
            }
            Some("total" | "never_panics" | "partial" | "unconfined") => {
                matches!(
                    location,
                    Some(AttrSite::Item | AttrSite::Data | AttrSite::Static)
                ) && !inner
                    && matches!(attr.meta, Meta::Path(_))
            }
            _ => {
                if let Err(message) = stable_meta(&attr.meta) {
                    self.reject("unsupported-attribute", message, span);
                }
                return;
            }
        };

        if shape {
            self.erasures.push(erasure(
                format!("attribute:{}", name.expect("known proof attribute")),
                offset,
                attr.bracket_token.span.close().byte_range().end,
            ));
        } else {
            self.reject(
                "proof-attribute",
                "unsupported placement or arguments for a Rattle attribute",
                span,
            );
        }
    }

    fn import(&mut self, mac: &syn::Macro, attrs: &[Attribute]) {
        if let Some(name) = mac.path.get_ident() {
            let site = Site::GhostUse(start(name.span()));
            if self.guards.contains_key(&site) {
                if !attrs.is_empty() {
                    self.reject(
                        "ghost-import",
                        "an AnTT import cannot carry attributes",
                        name.span(),
                    );
                }
                self.seen.insert(site);
            }
        }
    }

    fn member(&mut self, site: Site, attrs: &[Attribute]) {
        if self.guards.contains_key(&site) {
            for attr in attrs {
                let span = attr.pound_token.spans[0];
                if !attr.path().is_ident("doc") || !matches!(attr.style, AttrStyle::Outer) {
                    self.reject(
                        "ghost-member",
                        "a ghost member may carry only documentation",
                        span,
                    );
                    return;
                }
                self.erasures.push(erasure(
                    "ghost-doc",
                    start(span),
                    attr.bracket_token.span.close().byte_range().end,
                ));
            }
            self.seen.insert(site);
        }
    }

    // Rattle's built-in Drop derive opts into ordinary field destruction.
    // Rust already does that. An explicit destructor remains executable.
    fn data_derives(&mut self, attr: &Attribute) -> std::result::Result<(), &'static str> {
        let paths = attr
            .parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)
            .map_err(|_| "invalid derive attribute")?;
        // derive_where adds no bounds on type parameters. Ordinary Rust
        // field cleanup already meets that condition, unlike other derives.
        if attr.path().is_ident("derive_where")
            && !(matches!(&attr.meta, Meta::List(list) if matches!(list.delimiter, syn::MacroDelimiter::Paren(_)))
                && paths.len() == 1
                && paths[0].is_ident("Drop"))
        {
            return Err("only derive_where(Drop) has an automatic Rust translation");
        }
        let mut drop = None;
        for pair in paths.pairs() {
            let path = pair.value();
            if path.is_ident("Drop") && drop.is_none() {
                let span = path.segments[0].ident.span();
                let end = pair
                    .punct()
                    .map_or(span, |comma| comma.span)
                    .byte_range()
                    .end;
                drop = Some((start(span), end));
            } else if !stable_derive(path) {
                return Err("unsupported or duplicate Rattle derive");
            }
        }
        if let Some((mut from, mut to)) = drop {
            if paths.len() == 1 {
                from = start(attr.pound_token.spans[0]);
                to = attr.bracket_token.span.close().byte_range().end;
            }
            self.erasures.push(erasure("derive:Drop", from, to));
        }
        Ok(())
    }
}

impl<'ast> Visit<'ast> for Validator<'_> {
    fn visit_attribute(&mut self, node: &'ast Attribute) {
        self.check_attribute(node);
    }

    fn visit_item(&mut self, node: &'ast Item) {
        let attrs = match node {
            Item::Const(item) => &item.attrs,
            Item::Enum(item) => &item.attrs,
            Item::Fn(item) => &item.attrs,
            Item::Impl(item) => &item.attrs,
            Item::Static(item) => &item.attrs,
            Item::Struct(item) => &item.attrs,
            Item::Trait(item) => &item.attrs,
            Item::Type(item) => &item.attrs,
            Item::Union(item) => &item.attrs,
            Item::Verbatim(tokens) => {
                self.reject(
                    "unsupported-syntax",
                    "unclassified Rust item",
                    first_span(tokens),
                );
                return;
            }
            _ => {
                visit::visit_item(self, node);
                return;
            }
        };
        let generics = match node {
            Item::Enum(item) => Some(&item.generics),
            Item::Struct(item) => {
                self.observe(Site::Level(start(item.struct_token.span)), &[item]);
                Some(&item.generics)
            }
            _ => None,
        };
        let site = if let Some(generics) = generics {
            if let Err((span, message)) = super::metadata::validate(attrs, generics) {
                self.reject("proof-attribute", message, span);
            }
            AttrSite::Data
        } else if matches!(node, Item::Static(item) if matches!(item.mutability, syn::StaticMutability::None))
        {
            AttrSite::Static
        } else {
            AttrSite::Item
        };
        self.allow_attributes(attrs, site);
        visit::visit_item(self, node);
    }

    fn visit_item_mod(&mut self, node: &'ast ItemMod) {
        self.allow_attributes(&node.attrs, AttrSite::Module);
        visit::visit_item_mod(self, node);
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        self.observe(Site::Level(start(node.sig.fn_token.span)), &[node]);
        self.observe(
            Site::Function(
                start(node.sig.fn_token.span),
                start(node.block.brace_token.span.open()),
            ),
            &[&node.sig, &node.block],
        );
        visit::visit_item_fn(self, node);
    }

    fn visit_impl_item_fn(&mut self, node: &'ast ImplItemFn) {
        self.observe(Site::Level(start(node.sig.fn_token.span)), &[node]);
        self.allow_attributes(&node.attrs, AttrSite::Item);
        self.observe(
            Site::Function(
                start(node.sig.fn_token.span),
                start(node.block.brace_token.span.open()),
            ),
            &[&node.sig, &node.block],
        );
        visit::visit_impl_item_fn(self, node);
    }

    fn visit_trait_item_fn(&mut self, node: &'ast TraitItemFn) {
        self.observe(Site::Level(start(node.sig.fn_token.span)), &[node]);
        self.allow_attributes(&node.attrs, AttrSite::Item);
        let terminator = node
            .default
            .as_ref()
            .map(|body| body.brace_token.span.open())
            .or_else(|| node.semi_token.map(|semi| semi.span));
        if let Some(terminator) = terminator {
            self.observe(
                Site::Function(start(node.sig.fn_token.span), start(terminator)),
                &[&node.sig, &node.default],
            );
        }
        visit::visit_trait_item_fn(self, node);
    }

    fn visit_expr_async(&mut self, node: &'ast syn::ExprAsync) {
        self.observe(
            Site::AsyncBlock(
                start(node.async_token.span),
                start(node.block.brace_token.span.open()),
            ),
            &[node],
        );
        visit::visit_expr_async(self, node);
    }

    fn visit_expr_closure(&mut self, node: &'ast ExprClosure) {
        if let Expr::Block(body) = &*node.body {
            let site = Site::Closure(
                start(node.or1_token.span),
                start(body.block.brace_token.span.open()),
            );
            if self.guards.contains_key(&site)
                && let Some(asyncness) = node.asyncness
            {
                self.reject(
                    "closure-clause",
                    "Rattle's async closures have no supported contract clause syntax",
                    asyncness.span,
                );
            }
            self.observe(site, &[node]);
        }
        visit::visit_expr_closure(self, node);
    }

    fn visit_item_macro(&mut self, node: &'ast syn::ItemMacro) {
        self.import(&node.mac, &node.attrs);
        visit::visit_item_macro(self, node);
    }

    fn visit_field(&mut self, node: &'ast syn::Field) {
        if let Some(name) = &node.ident {
            let site = Site::GhostField(start(name.span()));
            if self.guards.contains_key(&site) {
                if let Visibility::Public(token) = &node.vis
                    && self.public_invariants.contains(&start(name.span()))
                    && node.attrs.is_empty()
                {
                    // This visibility belongs only to the ghost field.
                    let span = token.span.byte_range();
                    self.erasures
                        .push(erasure("ghost-field-visibility", span.start, span.end));
                } else if !node.attrs.is_empty() || !matches!(node.vis, Visibility::Inherited) {
                    self.reject(
                        "ghost-field",
                        "a projected invariant field cannot carry attributes or visibility",
                        name.span(),
                    );
                }
                self.seen.insert(site);
            }
        }
        visit::visit_field(self, node);
    }

    fn visit_variant(&mut self, node: &'ast syn::Variant) {
        if matches!(node.fields, syn::Fields::Unit) {
            self.allow_attributes(&node.attrs, AttrSite::UnitVariant);
        }
        visit::visit_variant(self, node);
    }

    fn visit_trait_item_macro(&mut self, node: &'ast syn::TraitItemMacro) {
        self.import(&node.mac, &node.attrs);
        if let Some(name) = node.mac.path.get_ident() {
            self.member(Site::GhostDeclaration(start(name.span())), &node.attrs);
        }
        visit::visit_trait_item_macro(self, node);
    }

    fn visit_impl_item_macro(&mut self, node: &'ast syn::ImplItemMacro) {
        self.import(&node.mac, &node.attrs);
        if let Some(name) = node.mac.path.get_ident() {
            self.member(Site::GhostDefinition(start(name.span())), &node.attrs);
        }
        visit::visit_impl_item_macro(self, node);
    }

    fn visit_stmt_macro(&mut self, node: &'ast StmtMacro) {
        self.import(&node.mac, &node.attrs);
        if let Some(ident) = node.mac.path.get_ident() {
            let site = Site::ProofStatement(start(ident.span()));
            if self.guards.contains_key(&site) {
                if !node.attrs.is_empty() {
                    self.reject(
                        "proof-statement",
                        "a projected proof statement cannot carry attributes",
                        ident.span(),
                    );
                }
                self.seen.insert(site);
            }
        }
        visit::visit_stmt_macro(self, node);
    }

    fn visit_signature(&mut self, node: &'ast Signature) {
        if let Some(unsafe_token) = node.unsafety {
            self.reject(
                "unsafe-runtime",
                "erasing proofs from unsafe executable code is unsupported",
                unsafe_token.span,
            );
        }
        visit::visit_signature(self, node);
    }

    fn visit_use_rename(&mut self, node: &'ast syn::UseRename) {
        if external_macro(&node.ident.to_string()) {
            self.reject(
                "external-macro",
                "file, environment, and assembly macro aliases cannot be projected",
                node.ident.span(),
            );
        }
    }

    fn visit_type_bare_fn(&mut self, node: &'ast syn::TypeBareFn) {
        if let Some(unsafe_token) = node.unsafety {
            self.reject(
                "unsafe-runtime",
                "unsafe function types cannot be projected",
                unsafe_token.span,
            );
        }
        visit::visit_type_bare_fn(self, node);
    }

    fn visit_expr_unsafe(&mut self, node: &'ast ExprUnsafe) {
        self.reject(
            "unsafe-runtime",
            "erasing proofs from unsafe executable code is unsupported",
            node.unsafe_token.span,
        );
    }

    fn visit_item_impl(&mut self, node: &'ast ItemImpl) {
        self.observe(Site::Level(start(node.impl_token.span)), &[node]);
        if let Some(unsafe_token) = node.unsafety {
            self.reject(
                "unsafe-runtime",
                "erasing proofs from unsafe implementations is unsupported",
                unsafe_token.span,
            );
        }
        visit::visit_item_impl(self, node);
    }

    fn visit_item_trait(&mut self, node: &'ast ItemTrait) {
        self.observe(Site::Level(start(node.trait_token.span)), &[node]);
        if let Some(unsafe_token) = node.unsafety {
            self.reject(
                "unsafe-runtime",
                "erasing proofs from unsafe traits is unsupported",
                unsafe_token.span,
            );
        }
        visit::visit_item_trait(self, node);
    }

    fn visit_item_foreign_mod(&mut self, node: &'ast ItemForeignMod) {
        self.reject(
            "foreign-runtime",
            "foreign declarations require an explicit Rust translation",
            node.abi.extern_token.span,
        );
    }

    fn visit_abi(&mut self, node: &'ast Abi) {
        if let Some(name) = &node.name
            && name.value() == "Rattle"
        {
            self.reject(
                "foreign-runtime",
                "the Rattle calling convention has no Rust projection",
                name.span(),
            );
        }
    }

    fn visit_impl_item(&mut self, node: &'ast ImplItem) {
        if let ImplItem::Verbatim(tokens) = node {
            let offset = start(first_span(tokens));
            if let Some(decl) = self.drops.declarations.get(&offset)
                && let Some(semi) = decl.semi_token
            {
                self.observe(Site::Function(offset, start(semi.span)), &[&decl.sig]);
                return;
            }
            self.reject(
                "unsupported-syntax",
                "unclassified Rust implementation member",
                first_span(tokens),
            );
        } else {
            visit::visit_impl_item(self, node);
        }
    }

    fn visit_trait_item(&mut self, node: &'ast TraitItem) {
        if let TraitItem::Verbatim(tokens) = node {
            self.reject(
                "unsupported-syntax",
                "unclassified Rust trait member",
                first_span(tokens),
            );
        } else {
            visit::visit_trait_item(self, node);
        }
    }

    fn visit_foreign_item(&mut self, node: &'ast ForeignItem) {
        if let ForeignItem::Verbatim(tokens) = node {
            self.reject(
                "foreign-runtime",
                "unclassified foreign declaration",
                first_span(tokens),
            );
        } else {
            visit::visit_foreign_item(self, node);
        }
    }

    fn visit_expr(&mut self, node: &'ast Expr) {
        if let Expr::Verbatim(tokens) = node
            && !tokens.is_empty()
        {
            self.reject(
                "unsupported-syntax",
                "unclassified Rust expression",
                first_span(tokens),
            );
        } else {
            visit::visit_expr(self, node);
        }
    }

    fn visit_type(&mut self, node: &'ast Type) {
        if let Type::Verbatim(tokens) = node {
            self.reject(
                "unsupported-syntax",
                "unclassified Rust type",
                first_span(tokens),
            );
        } else {
            visit::visit_type(self, node);
        }
    }
}

fn first_span(tokens: &TokenStream) -> Span {
    tokens
        .clone()
        .into_iter()
        .next()
        .map_or_else(Span::call_site, |token| token.span())
}

fn start(span: Span) -> usize {
    span.byte_range().start
}

fn bare_name(path: &Path) -> Option<String> {
    path.get_ident().map(ToString::to_string)
}

fn one_arg<T: syn::parse::Parse>(attribute: &Attribute) -> Option<T> {
    let parsed = attribute
        .parse_args_with(Punctuated::<T, Token![,]>::parse_terminated)
        .ok()?;
    if parsed.len() == 1 {
        parsed.into_iter().next()
    } else {
        None
    }
}

fn stable_derive(path: &Path) -> bool {
    matches!(
        bare_name(path).as_deref(),
        Some(
            "Clone"
                | "Copy"
                | "Debug"
                | "Default"
                | "Eq"
                | "Hash"
                | "Ord"
                | "PartialEq"
                | "PartialOrd"
        )
    )
}

fn stable_meta(meta: &Meta) -> std::result::Result<(), &'static str> {
    match bare_name(meta.path()).as_deref() {
        Some("cfg_attr") => {
            let Meta::List(list) = meta else {
                return Err("cfg_attr must have a condition and Rust attributes");
            };
            let args = list
                .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .map_err(|_| "invalid conditional attribute")?;
            if args.len() < 2 {
                return Err("cfg_attr must have a condition and Rust attributes");
            }
            args.iter().skip(1).try_for_each(stable_meta)
        }
        Some("derive") => {
            let Meta::List(list) = meta else {
                return Err("derive must have a list of Rust derive names");
            };
            let derives = list
                .parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)
                .map_err(|_| "invalid derive attribute")?;
            if derives.iter().all(stable_derive) {
                Ok(())
            } else {
                Err("Rattle-only or custom derives require explicit translation")
            }
        }
        Some(
            "allow"
            | "cfg"
            | "cold"
            | "deprecated"
            | "deny"
            | "doc"
            | "expect"
            | "forbid"
            | "ignore"
            | "inline"
            | "macro_export"
            | "macro_use"
            | "must_use"
            | "no_implicit_prelude"
            | "no_main"
            | "no_std"
            | "non_exhaustive"
            | "repr"
            | "should_panic"
            | "test"
            | "track_caller"
            | "warn",
        ) => Ok(()),
        _ if meta
            .path()
            .segments
            .first()
            .is_some_and(|segment| segment.ident == "clippy" || segment.ident == "rustfmt") =>
        {
            Ok(())
        }
        _ => Err("attribute is outside the supported Rattle and stable Rust subset"),
    }
}

fn named_token(tokens: TokenStream, names: &[String], erased_syntax: &[Erasure]) -> Option<Span> {
    let mut next = vec![tokens.into_iter()];
    while let Some(stream) = next.last_mut() {
        match stream.next() {
            Some(TokenTree::Group(group)) => next.push(group.stream().into_iter()),
            Some(TokenTree::Ident(ident)) => {
                let name = ident.to_string();
                let at = start(ident.span());
                if names
                    .iter()
                    .any(|ghost| ghost == name.trim_start_matches("r#"))
                    && !erased_syntax
                        .iter()
                        .any(|erasure| (erasure.start..erasure.end).contains(&at))
                {
                    return Some(ident.span());
                }
            }
            None => {
                next.pop();
            }
            _ => {}
        }
    }
    None
}
