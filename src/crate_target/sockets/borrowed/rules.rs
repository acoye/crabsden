//! Analyse a single, nonrepeating arm with single-token arguments.
//! Expansion is for the flow check only. Rust still expands the original
//! definitions with its own hygiene, visibility and fragment semantics.
use crate::forward::name;
use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use std::collections::BTreeMap;
use syn::{
    Ident, ItemMacro, Macro, Token,
    parse::{Parse, ParseStream},
};

pub(super) struct Rule {
    args: Vec<(String, bool)>,
    template: TokenStream,
}

impl Parse for Rule {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let params;
        syn::parenthesized!(params in input);
        let mut args = Vec::new();
        loop {
            params.parse::<Token![$]>()?;
            let key = name(&params.parse::<Ident>()?);
            params.parse::<Token![:]>()?;
            let kind = params.parse::<Ident>()?;
            if (kind != "ident" && kind != "expr") || args.iter().any(|(id, _)| id == &key) {
                return Err(params.error("expected a distinct identifier or expression parameter"));
            }
            args.push((key, kind == "ident"));
            if params.is_empty() {
                break;
            }
            params.parse::<Token![,]>()?;
        }
        input.parse::<Token![=>]>()?;
        let body;
        syn::braced!(body in input);
        let template = body.parse()?;
        input.parse::<Option<Token![;]>>()?;
        Ok(Self { args, template })
    }
}

impl Rule {
    pub(super) fn definition(item: &ItemMacro) -> Option<(String, Self)> {
        if !item.attrs.is_empty() || !item.mac.path.is_ident("macro_rules") {
            return None;
        }
        let key = name(item.ident.as_ref()?);
        if matches!(
            key.as_str(),
            "print" | "println" | "eprint" | "eprintln" | "format" | "linux" | "std"
        ) {
            return None;
        }
        Some((key, item.mac.parse_body().ok()?))
    }

    pub(super) fn apply(&self, call: &Macro, budget: &mut usize) -> Option<TokenStream> {
        let mut remaining = call.tokens.clone().into_iter();
        let mut values = BTreeMap::new();
        for (i, (key, ident)) in self.args.iter().enumerate() {
            if i != 0 && !matches!(remaining.next()?, TokenTree::Punct(p) if p.as_char()==',') {
                return None;
            }
            let value = remaining.next()?;
            if !matches!(value, TokenTree::Ident(_))
                && (*ident || syn::parse2::<syn::LitInt>(TokenStream::from(value.clone())).is_err())
            {
                return None;
            }
            values.insert(key.as_str(), value);
        }
        if remaining.next().is_some() {
            return None;
        }
        substitute(self.template.clone(), &values, 0, budget)
    }
}

fn substitute(
    tokens: TokenStream,
    values: &BTreeMap<&str, TokenTree>,
    depth: usize,
    budget: &mut usize,
) -> Option<TokenStream> {
    if depth > 32 {
        return None;
    }
    let mut at = tokens.into_iter();
    let mut out = TokenStream::new();
    while let Some(t) = at.next() {
        *budget = budget.checked_sub(1)?;
        let replacement = match t {
            TokenTree::Punct(p) if p.as_char() == '$' => {
                let TokenTree::Ident(key) = at.next()? else {
                    return None;
                };
                values.get(name(&key).as_str())?.clone()
            }
            TokenTree::Group(g) if g.delimiter() != Delimiter::None => {
                TokenTree::Group(Group::new(
                    g.delimiter(),
                    substitute(g.stream(), values, depth + 1, budget)?,
                ))
            }
            x => x,
        };
        out.extend([replacement]);
    }
    Some(out)
}
