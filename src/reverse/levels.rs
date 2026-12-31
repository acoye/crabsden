//! Logic parameters precede ordinary types and consts. Callable levels have
//! distinct syntax, while turbofish arguments need a known local declaration.
use super::{Guard, Kind, Lexer, Plan, Result, Site, Token, erasure, fail, segment};
use crate::{Erasure, forward};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Expr, GenericArgument, Item, PathArguments, Type};

// Keep this evidence private to a single projection. Only a public, directly
// declared function in the validated dependency root can supply a signature.
#[derive(Default)]
pub(crate) struct LevelExports(
    BTreeMap<String, Signature>,
    pub(super) super::keyed::Exports,
    pub(crate) Option<crate::crate_target::memory::dyn_box::Export>,
);
pub(crate) type LevelImports<'a> = BTreeMap<&'a str, &'a LevelExports>;

#[derive(Clone, Copy)]
struct Signature {
    levels: usize,
    logic: Option<usize>,
    terms: usize,
}

#[derive(Default)]
pub(super) struct Markers {
    bindings: BTreeMap<usize, Binding>,
    pub(super) callable: BTreeMap<usize, String>,
}

struct Binding {
    is_impl: bool,
    is_struct: bool,
    is_trait: bool,
    names: Vec<String>,
    logic: Option<usize>,
}

// The source language allows at most 16 as a literal level or increment.
fn number(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit()) && text.parse::<u8>().is_ok_and(|n| n <= 16)
}

fn argument<'a>(lexer: &mut Lexer<'a>) -> Result<Option<&'a str>> {
    let Some(token) = lexer.next()? else {
        return Ok(None);
    };
    if token.kind == Kind::Word {
        return Ok(Some(token.text));
    }
    let count = lexer.source[token.start..]
        .bytes()
        .take_while(u8::is_ascii_digit)
        .count();
    let text = &lexer.source[token.start..token.start + count];
    if number(text) {
        lexer.pos = token.start + count;
        return Ok(Some(text));
    }
    Ok(None)
}

pub(super) fn callable(mut lexer: Lexer<'_>) -> Result<Option<(Range<usize>, String)>> {
    if let Some(open) = lexer.next()?.filter(|tok| tok.text == "<")
        && let Some(arg) = argument(&mut lexer)?
        && lexer.eat(">")?
        && lexer.at("(")?
    {
        return Ok(Some((open.start..lexer.pos, arg.to_owned())));
    }
    Ok(None)
}

// Ordinary type parameters can themselves be named `level` or `logic`.
// A Rust where clause also remains executable type syntax.
impl Markers {
    pub(super) fn clause(
        &self,
        item: usize,
        token: Token<'_>,
        mut lexer: Lexer<'_>,
    ) -> Result<bool> {
        Ok(match token.text {
            "logic" => lexer.peek()?.is_some_and(|tok| {
                self.bindings[&item]
                    .names
                    .iter()
                    .any(|name| tok.text == name)
            }),
            "where" => lexer.next()?.is_some_and(|tok| tok.kind == Kind::Word) && lexer.at(">")?,
            _ => false,
        })
    }
}

impl Plan<'_> {
    pub(super) fn binding(
        &mut self,
        item: Token<'_>,
        cursor: &mut Lexer<'_>,
    ) -> Result<Option<usize>> {
        let mut lexer = *cursor;
        let is_impl = item.text == "impl";
        if !is_impl {
            lexer.next()?; // declared name
        }
        let Some(open) = lexer.next()?.filter(|tok| tok.text == "<") else {
            return Ok(None);
        };
        let mut start = open.start;
        while lexer.peek()?.is_some_and(|tok| tok.text.starts_with('\'')) {
            lexer.next()?;
            let Some(comma) = lexer.next()?.filter(|tok| tok.text == ",") else {
                return Ok(None);
            };
            start = comma.start;
        }
        let Some(first) = lexer.next()?.filter(|tok| tok.text == "level") else {
            return Ok(None);
        };
        if !lexer.peek()?.is_some_and(|tok| tok.kind == Kind::Word) {
            return Ok(None);
        }
        let invalid = || {
            fail(
                self.source,
                "logic-level",
                "expected distinct logic level names before type and const parameters",
                first.start,
            )
        };
        let mut names = Vec::new();
        let range = loop {
            let name = lexer
                .next()?
                .filter(|tok| {
                    tok.kind == Kind::Word
                        && !tok.text.starts_with("r#")
                        && syn::parse_str::<syn::Ident>(tok.text).is_ok()
                })
                .ok_or_else(invalid)?;
            if names.len() == 8 || names.iter().any(|n| n == name.text) {
                return Err(invalid());
            }
            names.push(name.text.to_owned());
            let next = lexer.next()?.ok_or_else(invalid)?;
            if next.text == "," && !lexer.at(">")? {
                if !lexer.peek()?.is_some_and(|tok| tok.kind == Kind::Word) {
                    return Err(invalid());
                }
                if lexer.eat("level")? && lexer.peek()?.is_some_and(|tok| tok.kind == Kind::Word) {
                    continue;
                }
                // Keep the surrounding brackets and any lifetime separator.
                break first.start..next.end;
            }
            let close = if next.text == "," {
                lexer.next()?.ok_or_else(invalid)?
            } else {
                next
            };
            if close.text != ">" {
                return Err(invalid());
            }
            break start..if start == open.start {
                close.end
            } else {
                close.start
            };
        };
        cursor.pos = range.end;
        self.mask(range.clone());
        self.erasures.push(erasure("level", range.start, range.end));
        self.guards.push(Guard {
            site: Site::Level(item.start),
            offset: range.start,
            ghost_names: names.clone(),
        });
        self.levels.bindings.insert(
            item.start,
            Binding {
                is_impl,
                is_struct: item.text == "struct",
                is_trait: item.text == "trait",
                names,
                logic: None,
            },
        );
        Ok(Some(item.start))
    }

    pub(super) fn logic(
        &mut self,
        item: usize,
        first: Token<'_>,
        lexer: &mut Lexer<'_>,
    ) -> Result<()> {
        let invalid = || {
            fail(
                self.source,
                "logic-level",
                "expected a bound logic level with an optional natural-number or relative lower bound",
                first.start,
            )
        };
        let binding = self
            .levels
            .bindings
            .get_mut(&item)
            .expect("recorded level declaration");
        let index = |name: &str| {
            binding
                .names
                .iter()
                .position(|n| n == name)
                .ok_or_else(invalid)
        };
        let mut lower = None;
        if first.text == "where" {
            let name = lexer.next()?.ok_or_else(invalid)?;
            lower = Some(index(name.text)?);
            let ge = lexer
                .next()?
                .filter(|tok| tok.text == ">")
                .ok_or_else(invalid)?;
            if !self.source[ge.end..].starts_with('=') {
                return Err(invalid());
            }
            lexer.pos = ge.end + 1;
            let block = lexer.eat("{")?;
            let base = argument(lexer)?.ok_or_else(invalid)?;
            if !number(base)
                && (Some(index(base)?) == lower
                    || !lexer.eat("+")?
                    || !argument(lexer)?.is_some_and(number))
            {
                return Err(invalid());
            }
            if (block && !lexer.eat("}")?) || !lexer.eat(",")? || !lexer.eat("logic")? {
                return Err(invalid());
            }
        }
        let logic = index(lexer.next()?.ok_or_else(invalid)?.text)?;
        if lower.is_some_and(|bound| bound != logic) {
            return Err(invalid());
        }
        binding.logic = Some(logic);
        let head = segment(&self.preview, item..first.start);
        let valid = if binding.is_impl {
            lexer.at("{")? && syn::parse_str::<syn::ItemImpl>(&format!("{head} {{}}")).is_ok()
        } else if binding.is_struct {
            lexer.at("{")? && syn::parse_str::<syn::ItemStruct>(&format!("{head} {{}}")).is_ok()
        } else if binding.is_trait {
            lexer.at("{")? && syn::parse_str::<syn::ItemTrait>(&format!("{head} {{}}")).is_ok()
        } else {
            syn::parse_str::<syn::Signature>(head).is_ok()
        };
        if !valid {
            return Err(invalid());
        }
        self.mask(first.start..lexer.pos);
        self.erasures.push(erasure("logic", first.start, lexer.pos));
        Ok(())
    }
}

// A local item, pattern, import or macro can obscure the intended callee.
// Conservatively refuse conflicting names anywhere in the file.
#[derive(Default)]
struct Names {
    counts: HashMap<String, usize>,
    marker_mentions: usize,
    marker_opaque: bool,
    opaque: bool,
}

impl<'ast> Visit<'ast> for Names {
    fn visit_macro(&mut self, _: &'ast syn::Macro) {
        // Macro tokens can refer to an import without an ordinary AST path.
        self.marker_opaque = true;
    }

    fn visit_ident(&mut self, ident: &'ast syn::Ident) {
        if forward::name(ident) == "Unconditional" {
            self.marker_mentions += 1;
        }
    }

    fn visit_item(&mut self, item: &'ast Item) {
        for name in forward::defined_names(item) {
            *self.counts.entry(name).or_default() += 1;
        }
        self.opaque |= matches!(item, Item::Macro(_));
        visit::visit_item(self, item);
    }

    fn visit_generic_param(&mut self, param: &'ast syn::GenericParam) {
        let ident = match param {
            syn::GenericParam::Type(p) => &p.ident,
            syn::GenericParam::Const(p) => &p.ident,
            syn::GenericParam::Lifetime(_) => return,
        };
        *self.counts.entry(forward::name(ident)).or_default() += 1;
        visit::visit_generic_param(self, param);
    }

    fn visit_pat(&mut self, pat: &'ast syn::Pat) {
        if let syn::Pat::Ident(p) = pat {
            *self.counts.entry(forward::name(&p.ident)).or_default() += 1;
        }
        self.opaque |= matches!(pat, syn::Pat::Macro(_));
        visit::visit_pat(self, pat);
    }

    fn visit_stmt_macro(&mut self, _: &'ast syn::StmtMacro) {
        self.opaque = true;
    }

    fn visit_use_glob(&mut self, _: &'ast syn::UseGlob) {
        self.opaque = true;
    }

    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        self.opaque |=
            attr.path().is_ident("no_implicit_prelude") || attr.path().is_ident("cfg_attr");
    }
}

impl Markers {
    pub(super) fn validate(
        &mut self,
        source: &str,
        file: &syn::File,
        edits: &mut Vec<Erasure>,
        imports: &LevelImports<'_>,
    ) -> Result<LevelExports> {
        let mut exports = LevelExports::default();
        if self.bindings.is_empty()
            && self.callable.is_empty()
            && imports.values().all(|e| e.0.is_empty())
        {
            return Ok(exports);
        }
        let mut names = Names::default();
        names.visit_file(file);
        let mut targets = HashMap::new();
        let mut structures = HashMap::new();
        let mut traits = HashMap::new();
        let share = !file
            .attrs
            .iter()
            .any(|a| a.path().is_ident("dialect") || a.path().is_ident("cfg"));
        for item in &file.items {
            if let Item::Fn(f) = item
                && let Some(binding) = self.bindings.get(&f.sig.fn_token.span.byte_range().start)
                && f.sig
                    .generics
                    .params
                    .iter()
                    .all(|p| matches!(p, syn::GenericParam::Type(t) if t.attrs.is_empty() && t.default.is_none()))
                && !f.attrs.iter().any(|a| a.path().is_ident("cfg"))
            {
                let name = forward::name(&f.sig.ident);
                let signature = Signature {
                    logic: binding.logic,
                    levels: binding.names.len(),
                    terms: f.sig.generics.params.len(),
                };
                if share && !names.opaque && names.counts.get(&name) == Some(&1)
                    && matches!(f.vis, syn::Visibility::Public(_))
                    && !f.attrs.iter().any(|a| a.path().is_ident("test"))
                {
                    exports.0.insert(name.clone(), signature);
                }
                targets.insert(name, signature);
            } else if let Item::Struct(s) = item
                && let Some(binding) = self.bindings.get(&s.struct_token.span.byte_range().start)
                && s.generics.params.iter().all(|p| matches!(p, syn::GenericParam::Type(t) if t.attrs.is_empty() && t.default.is_none()))
                && !s.attrs.iter().any(|a| a.path().is_ident("cfg"))
            {
                structures.insert(forward::name(&s.ident), Signature {
                    logic: binding.logic,
                    levels: binding.names.len(),
                    terms: s.generics.params.len(),
                });
            } else if let Item::Trait(t) = item
                && let Some(binding) = self.bindings.get(&t.trait_token.span.byte_range().start)
                && t.generics.params.is_empty()
                && !t.attrs.iter().any(|a| a.path().is_ident("cfg"))
            {
                traits.insert(forward::name(&t.ident), Signature {
                    logic: binding.logic,
                    levels: binding.names.len(),
                    terms: 0,
                });
            } else if share && let Item::Use(import) = item {
                names.import(import, imports, &mut targets);
            }
        }
        let marker = if share
            && !names.marker_opaque
            && !names.opaque
            && !names.counts.contains_key("core")
            && names.counts.get("Unconditional") == Some(&1)
            && !file.items.iter().any(|i| matches!(i, Item::Mod(_)))
        {
            file.items.iter().find_map(|i| match i {
                Item::Use(u)
                    if *u
                        == syn::parse_quote!(
                            use core::marker::Unconditional;
                        ) =>
                {
                    Some(u.span().byte_range())
                }
                _ => None,
            })
        } else {
            None
        };
        let mut marker_edits = Vec::new();
        for item in &file.items {
            let at = match item {
                Item::Fn(f) => f.sig.fn_token.span.byte_range().start,
                Item::Struct(s) => s.struct_token.span.byte_range().start,
                Item::Trait(t) => t.trait_token.span.byte_range().start,
                Item::Impl(i) => i.impl_token.span.byte_range().start,
                _ => continue,
            };
            let mut check = Check {
                scope: self.bindings.get(&at),
                targets: &targets,
                structures: &structures,
                traits: &traits,
                marker_edits: &mut marker_edits,
                names: &names,
                remaining: &mut self.callable,
                edits,
                invalid: None,
            };
            visit::visit_item(&mut check, item);
            if let Some(at) = check.invalid {
                return Err(fail(
                    source,
                    "logic-level",
                    "ambiguous or invalid explicit level arguments",
                    at,
                ));
            }
        }
        if let Some(range) = marker
            && !marker_edits.is_empty()
        {
            if names.marker_mentions != marker_edits.len() + 1 {
                return Err(fail(
                    source,
                    "logic-level",
                    "unresolved use of the callable marker",
                    range.start,
                ));
            }
            edits.push(erasure("unconditional-import", range.start, range.end));
            edits.extend(marker_edits);
        }
        if let Some((&at, _)) = self.callable.first_key_value() {
            return Err(fail(
                source,
                "logic-level",
                "expected a scoped callable type with a single level",
                at,
            ));
        }
        Ok(exports)
    }
}

impl Names {
    fn import(
        &self,
        import: &syn::ItemUse,
        imports: &LevelImports<'_>,
        targets: &mut HashMap<String, Signature>,
    ) {
        use syn::UseTree;
        if import.leading_colon.is_some() || !import.attrs.is_empty() {
            return;
        }
        let UseTree::Path(path) = &import.tree else {
            return;
        };
        let dependency = forward::name(&path.ident);
        let Some(exports) = imports.get(dependency.as_str()) else {
            return;
        };
        if self.counts.contains_key(&dependency) {
            return;
        }
        // A glob, re-export through a submodule, or alias for the crate
        // itself cannot identify the original function declaration.
        let mut add = |tree: &UseTree| {
            let (source, local) = match tree {
                UseTree::Name(n) => (&n.ident, &n.ident),
                UseTree::Rename(r) if r.rename != "_" => (&r.ident, &r.rename),
                _ => return,
            };
            if let Some(signature) = exports.0.get(&forward::name(source)) {
                targets.insert(forward::name(local), *signature);
            }
        };
        match &*path.tree {
            UseTree::Group(list) => list.items.iter().for_each(add),
            tree => add(tree),
        }
    }
}

struct Check<'a> {
    scope: Option<&'a Binding>,
    targets: &'a HashMap<String, Signature>,
    structures: &'a HashMap<String, Signature>,
    traits: &'a HashMap<String, Signature>,
    marker_edits: &'a mut Vec<Erasure>,
    names: &'a Names,
    remaining: &'a mut BTreeMap<usize, String>,
    edits: &'a mut Vec<Erasure>,
    invalid: Option<usize>,
}

impl Check<'_> {
    fn bound(&self, name: &str, logic: bool) -> bool {
        if !logic && number(name) {
            return true;
        }
        self.scope.is_some_and(|b| {
            b.names
                .iter()
                .enumerate()
                .any(|(i, n)| n == name && (!logic || b.logic == Some(i)))
        })
    }

    fn callable(&mut self, at: usize) {
        if self.scope.is_some()
            && self
                .remaining
                .get(&at)
                .is_some_and(|n| self.bound(n, false))
        {
            self.remaining.remove(&at);
        }
    }

    // In a declared struct's level position, the braced maximum is a
    // universe expression. It must not be a call to an executable function.
    fn maximum(&self, block: &syn::ExprBlock) -> bool {
        let [syn::Stmt::Expr(Expr::Call(call), None)] = &block.block.stmts[..] else {
            return false;
        };
        let Expr::Path(path) = &*call.func else {
            return false;
        };
        if block.label.is_some()
            || !block.attrs.is_empty()
            || !call.attrs.is_empty()
            || !path.attrs.is_empty()
            || path.qself.is_some()
            || !path.path.is_ident("max")
            || self.names.counts.contains_key("max")
            || self.bound("max", false)
            || call.args.len() != 2
            || call.args.trailing_punct()
        {
            return false;
        }
        let mut scoped = false;
        for arg in &call.args {
            match arg {
                Expr::Path(p)
                    if p.qself.is_none()
                        && p.attrs.is_empty()
                        && p.path
                            .get_ident()
                            .is_some_and(|id| self.bound(&id.to_string(), false)) =>
                {
                    scoped = true;
                }
                Expr::Lit(l)
                    if l.attrs.is_empty()
                        && matches!(&l.lit, syn::Lit::Int(n) if number(&n.to_string())) => {}
                _ => return false,
            }
        }
        scoped
    }

    fn function_path(&mut self, p: &syn::ExprPath) {
        if p.qself.is_some() || p.path.leading_colon.is_some() || p.path.segments.len() != 1 {
            return;
        }
        let segment = &p.path.segments[0];
        let name = forward::name(&segment.ident);
        let Some(target) = self.targets.get(&name) else {
            return;
        };
        let PathArguments::AngleBracketed(args) = &segment.arguments else {
            return;
        };
        let Some(colons) = args.colon2_token else {
            return;
        };
        self.arguments(&name, *target, args, colons.spans[0].byte_range().start);
    }

    fn arguments(
        &mut self,
        name: &str,
        target: Signature,
        args: &syn::AngleBracketedGenericArguments,
        start: usize,
    ) {
        let (levels, terms) = (target.levels, target.terms);
        // Never reinterpret a Rust-only list or a partial application.
        if args.args.len() != levels + terms {
            return;
        }
        if self.names.opaque || self.names.counts.get(name) != Some(&1) {
            self.invalid = Some(start);
            return;
        }
        let mut end = args.gt_token.span.byte_range().end;
        for (i, pair) in args.args.pairs().take(levels).enumerate() {
            let value = pair.value();
            let valid = match value {
                GenericArgument::Type(Type::Path(ty)) if ty.qself.is_none() => ty
                    .path
                    .get_ident()
                    .is_some_and(|id| self.bound(&id.to_string(), target.logic == Some(i))),
                GenericArgument::Type(Type::Infer(_)) => true,
                GenericArgument::Const(Expr::Block(block))
                    if args.colon2_token.is_none() && target.logic != Some(i) =>
                {
                    self.maximum(block)
                }
                GenericArgument::Const(Expr::Lit(literal))
                    if literal.attrs.is_empty() && target.logic != Some(i) =>
                {
                    matches!(&literal.lit, syn::Lit::Int(n) if number(&n.to_string()))
                }
                _ => false,
            };
            if !valid {
                self.invalid = Some(value.span().byte_range().start);
                return;
            }
            if terms != 0
                && let Some(comma) = pair.punct()
            {
                end = comma.span.byte_range().end;
            }
        }
        let from = if terms == 0 {
            start
        } else {
            args.lt_token.span.byte_range().end
        };
        self.edits.push(erasure("level-argument", from, end));
    }
}

impl<'ast> Visit<'ast> for Check<'_> {
    // A block item starts a new scope and cannot capture the caller's levels.
    fn visit_item(&mut self, _: &'ast Item) {}

    fn visit_expr(&mut self, expr: &'ast Expr) {
        // A function item may be passed as a callback, stored, or called
        // directly. Its level arguments belong to the expression path in
        // each case. Avoid treating a pattern path as a function reference.
        if let Expr::Path(path) = expr {
            self.function_path(path);
        }
        visit::visit_expr(self, expr);
    }

    fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
        if ty.qself.is_none() && ty.path.leading_colon.is_none() && ty.path.segments.len() == 1 {
            let segment = &ty.path.segments[0];
            let name = forward::name(&segment.ident);
            if let Some(signature) = self.structures.get(&name)
                && let PathArguments::AngleBracketed(args) = &segment.arguments
                && args.colon2_token.is_none()
            {
                self.arguments(
                    &name,
                    *signature,
                    args,
                    args.lt_token.span.byte_range().start,
                );
            }
        }
        visit::visit_type_path(self, ty);
    }

    fn visit_type_trait_object(&mut self, ty: &'ast syn::TypeTraitObject) {
        // A trailing proof marker on a level-indexed Fn object has no
        // runtime methods. Keep the callable and any independent Drop edit.
        use syn::TypeParamBound::Trait;
        let n = ty.bounds.len();
        if ty.dyn_token.is_some()
            && (2..=3).contains(&n)
            && !ty.bounds.trailing_punct()
            && let Trait(first) = &ty.bounds[0]
            && first.path.segments.len() == 1
            && self
                .remaining
                .contains_key(&first.path.segments[0].ident.span().byte_range().start)
            && (n == 2
                || (!self.names.counts.contains_key("Drop")
                    && ty.bounds[1] == syn::parse_quote!(Drop)))
            && ty.bounds[n - 1] == syn::parse_quote!(Unconditional)
            && let Some(plus) = ty
                .bounds
                .pairs()
                .nth(n - 2)
                .and_then(|pair| pair.punct().copied())
        {
            self.marker_edits.push(erasure(
                "unconditional-bound",
                plus.span.byte_range().start,
                ty.bounds[n - 1].span().byte_range().end,
            ));
        }
        visit::visit_type_trait_object(self, ty);
    }

    fn visit_type_bare_fn(&mut self, ty: &'ast syn::TypeBareFn) {
        self.callable(ty.fn_token.span.byte_range().start);
        visit::visit_type_bare_fn(self, ty);
    }

    fn visit_trait_bound(&mut self, bound: &'ast syn::TraitBound) {
        // Only a local, level-only trait can lose its entire argument list.
        if bound.path.leading_colon.is_none() && bound.path.segments.len() == 1 {
            let segment = &bound.path.segments[0];
            let name = forward::name(&segment.ident);
            if let Some(signature) = self.traits.get(&name)
                && let PathArguments::AngleBracketed(args) = &segment.arguments
                && args.colon2_token.is_none()
            {
                self.arguments(
                    &name,
                    *signature,
                    args,
                    args.lt_token.span.byte_range().start,
                );
            }
        }
        if !self.names.opaque
            && bound.path.leading_colon.is_none()
            && bound.path.segments.len() == 1
        {
            let segment = &bound.path.segments[0];
            if matches!(segment.arguments, PathArguments::Parenthesized(_))
                && !self
                    .names
                    .counts
                    .contains_key(&forward::name(&segment.ident))
            {
                self.callable(segment.ident.span().byte_range().start);
            }
        }
        visit::visit_trait_bound(self, bound);
    }
}
