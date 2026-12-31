//! A private function may still be called by descendant modules. Check the
//! whole snapshot for references, accepting only bare, direct calls in the
//! declaring module. No inference through aliases or other parameters.
use super::{Module, Stream, name, start};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use syn::{
    Expr, FnArg, Item, Pat, Type,
    visit::{self, Visit},
};

struct Parameter {
    name: String,
    uses: Vec<usize>,
    shadowed: bool,
}

impl Visit<'_> for Parameter {
    fn visit_pat_ident(&mut self, pat: &syn::PatIdent) {
        self.shadowed |= name(&pat.ident) == self.name;
        visit::visit_pat_ident(self, pat);
    }

    fn visit_item(&mut self, _: &Item) {
        self.shadowed = true;
    }

    fn visit_expr_path(&mut self, p: &syn::ExprPath) {
        if p.qself.is_none() && p.path.get_ident().is_some_and(|id| name(id) == self.name) {
            self.uses.push(start(&p.path));
        }
        visit::visit_expr_path(self, p);
    }
}

struct Helper {
    definition: usize,
    arity: usize,
    uses: Vec<usize>,
    stream: Option<Stream>,
}

fn helper(item: &Item, module: &Module) -> Option<(String, Helper)> {
    let Item::Fn(f) = item else { return None };
    let sig = &f.sig;
    let key = name(&sig.ident);
    let FnArg::Typed(first) = sig.inputs.first()? else {
        return None;
    };
    let Pat::Ident(p) = &*first.pat else {
        return None;
    };
    if !matches!(f.vis, syn::Visibility::Inherited)
        || !module.visible(&key)
        || !sig.generics.params.is_empty()
        || sig.abi.is_some()
        || sig.unsafety.is_some()
        || sig.variadic.is_some()
        || p.by_ref.is_some()
        || p.mutability.is_some()
        || p.subpat.is_some()
        || !matches!(&*first.ty, Type::Path(ty) if ty.qself.is_none() && ty.path.is_ident("u32"))
    {
        return None;
    }
    let mut param = Parameter {
        name: name(&p.ident),
        uses: vec![],
        shadowed: false,
    };
    for arg in sig.inputs.iter().skip(1) {
        param.visit_fn_arg(arg);
    }
    param.visit_block(&f.block);
    if param.shadowed || param.uses.is_empty() {
        return None;
    }
    Some((
        key,
        Helper {
            definition: sig.ident.span().byte_range().start,
            arity: sig.inputs.len(),
            uses: param.uses,
            stream: None,
        },
    ))
}

struct Audit<'a> {
    module: &'a Module,
    helpers: BTreeMap<String, Helper>,
    local: bool,
}

impl Visit<'_> for Audit<'_> {
    fn visit_ident(&mut self, id: &syn::Ident) {
        let key = name(id);
        // Avoid Unicode normalization aliases, custom primitive types and
        // imports shadowing the sole permitted pattern macro below.
        if !key.is_ascii() || key == "matches" {
            self.helpers.clear();
        } else if let Some(h) = self.helpers.get(&key)
            && (!self.local || h.definition != id.span().byte_range().start)
        {
            self.helpers.remove(&key);
        }
    }

    fn visit_expr_call(&mut self, call: &syn::ExprCall) {
        if self.local
            && call.attrs.is_empty()
            && let Expr::Path(p) = &*call.func
            && p.qself.is_none()
            && p.attrs.is_empty()
            && let Some(id) = p.path.get_ident()
            && let Some(h) = self.helpers.get_mut(&name(id))
            && call.args.len() == h.arity
            && let Some(stream) = call
                .args
                .first()
                .and_then(|a| self.module.descriptor(a))
                .and_then(Stream::for_fd)
            && h.stream.is_none_or(|prior| prior == stream)
        {
            h.stream = Some(stream);
            // Only the callee identifier is accounted for. The arguments
            // can still contain an escape, shadow, or another call.
            for arg in &call.args {
                self.visit_expr(arg);
            }
            return;
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_item_mod(&mut self, item: &syn::ItemMod) {
        let previous = std::mem::replace(&mut self.local, false);
        visit::visit_item_mod(self, item);
        self.local = previous;
    }

    fn visit_use_glob(&mut self, _: &syn::UseGlob) {
        self.helpers.clear();
    }

    fn visit_attribute(&mut self, attr: &syn::Attribute) {
        if !attr.path().is_ident("doc")
            || !matches!(&attr.meta, syn::Meta::NameValue(n) if matches!(n.value, Expr::Lit(_)))
        {
            self.helpers.clear();
        }
    }

    fn visit_token_stream(&mut self, _: &proc_macro2::TokenStream) {
        self.helpers.clear();
    }

    fn visit_macro(&mut self, mac: &syn::Macro) {
        // A sibling parser can classify a byte with matches!(b, b'a' | b'b').
        // Require a plain name and literal alternatives. No nested expansions,
        // calls, aliases, pattern bindings or references to a helper.
        if !self.local && mac.path.is_ident("matches") {
            let mut tokens = mac.tokens.clone().into_iter();
            if let Some(proc_macro2::TokenTree::Ident(id)) = tokens.next()
                && matches!(tokens.next(), Some(proc_macro2::TokenTree::Punct(p)) if p.as_char() == ',')
                && tokens.all(|t| match t {
                    proc_macro2::TokenTree::Literal(_) => true,
                    proc_macro2::TokenTree::Punct(p) => p.as_char() == '|',
                    _ => false,
                })
            {
                self.visit_ident(&id);
                return;
            }
        }
        self.helpers.clear();
    }
}

pub(super) fn arguments(
    file: &syn::File,
    module: &Module,
    sources: &BTreeMap<PathBuf, String>,
    path: &Path,
) -> BTreeMap<usize, Stream> {
    if !sources.contains_key(path)
        || file
            .items
            .iter()
            .flat_map(crate::forward::defined_names)
            .any(|s| s == "u32")
    {
        return BTreeMap::new();
    }
    let mut audit = Audit {
        module,
        helpers: file
            .items
            .iter()
            .filter_map(|item| helper(item, module))
            .collect(),
        local: true,
    };
    audit.visit_file(file);
    audit.local = false;
    for (other, source) in sources {
        if audit.helpers.is_empty() {
            break;
        }
        if other != path {
            let Ok(sibling) = crate::forward::parse(source) else {
                return BTreeMap::new();
            };
            audit.visit_file(&sibling);
        }
    }
    let mut proven = BTreeMap::new();
    for h in audit.helpers.into_values() {
        if let Some(stream) = h.stream {
            proven.extend(h.uses.into_iter().map(|pos| (pos, stream)));
        }
    }
    proven
}
