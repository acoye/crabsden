//! Dependency-bearing parts of Rust's literal format grammar. The compiler
//! still checks argument counts, formatting traits and the types of counts.
use std::collections::BTreeSet;

use proc_macro2::Span;
use syn::{Expr, Lit, Macro, Token, punctuated::Punctuated, spanned::Spanned};

use super::name;

pub(crate) struct FormatArguments {
    pub captures: Vec<String>,
    pub expressions: Vec<Expr>,
    pub literal_span: Span,
}

pub(crate) fn format_arguments(mac: &Macro) -> syn::Result<Option<FormatArguments>> {
    let Some(segment) = mac.path.segments.last() else {
        return Ok(None);
    };
    let kind = name(&segment.ident);
    let prefix = match kind.as_str() {
        "assert" | "debug_assert" | "write" | "writeln" => 1,
        "assert_eq" | "assert_ne" => 2,
        "format" | "format_args" | "panic" | "todo" | "unreachable" | "unimplemented" | "print"
        | "println" | "eprint" | "eprintln" => 0,
        _ => return Ok(None),
    };
    let syntax = |span| syn::Error::new(span, "unsupported format arguments");
    let mut args = mac
        .parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)?
        .into_iter();
    if args.len() < prefix {
        return Err(syntax(mac.span()));
    }
    let mut parsed = FormatArguments {
        captures: Vec::new(),
        expressions: args.by_ref().take(prefix).collect(),
        literal_span: mac.span(),
    };
    let Some(format) = args.next() else {
        return match kind.as_str() {
            "format" | "format_args" | "write" | "print" | "eprint" => Err(syntax(mac.span())),
            _ => Ok(Some(parsed)),
        };
    };
    let Expr::Lit(literal) = &format else {
        return Err(syntax(format.span()));
    };
    let Lit::Str(value) = &literal.lit else {
        return Err(syntax(literal.span()));
    };
    if !literal.attrs.is_empty() {
        return Err(syntax(literal.span()));
    }
    parsed.literal_span = value.span();
    let mut named = BTreeSet::new();
    for arg in args {
        // A named format argument resembles an assignment. Its left side
        // defines a label, while its right side is a normal Rust expression.
        if let Expr::Assign(assign) = &arg
            && let Expr::Path(path) = assign.left.as_ref()
            && path.qself.is_none()
            && let Some(label) = path.path.get_ident()
        {
            if !assign.attrs.is_empty() || !path.attrs.is_empty() || !named.insert(name(label)) {
                return Err(syntax(arg.span()));
            }
            let Expr::Assign(assign) = arg else {
                unreachable!()
            };
            parsed.expressions.push(*assign.right);
        } else {
            parsed.expressions.push(arg);
        }
    }
    fields(&value.value(), &mut parsed.captures).ok_or_else(|| syntax(value.span()))?;
    parsed.captures.retain(|label| !named.contains(label));
    Ok(Some(parsed))
}

fn fields(mut text: &str, captures: &mut Vec<String>) -> Option<()> {
    while let Some(index) = text.find(['{', '}']) {
        text = &text[index..];
        if text.starts_with("{{") || text.starts_with("}}") {
            text = &text[2..];
            continue;
        }
        let (field, rest) = text.strip_prefix('{')?.split_once('}')?;
        text = rest;
        let field = field.trim_end();
        let (argument, spec) = field.split_once(':').unwrap_or((field, ""));
        if !argument.is_empty() {
            parameter(argument, captures)?;
        }
        specification(spec, captures)?;
    }
    Some(())
}

fn parameter(label: &str, captures: &mut Vec<String>) -> Option<()> {
    if !label.is_empty() && label.bytes().all(|byte| byte.is_ascii_digit()) {
        return Some(());
    }
    let mut chars = label.chars();
    let first = chars.next()?;
    if label == "_"
        || !(first == '_' || unicode_ident::is_xid_start(first))
        || !chars.all(unicode_ident::is_xid_continue)
    {
        return None;
    }
    captures.push(label.to_owned());
    Some(())
}

// A literal count is decimal. A positional or named dynamic count ends in '$'.
fn count<'a>(input: &'a str, captures: &mut Vec<String>) -> Option<&'a str> {
    let digits = input.trim_start_matches(|c: char| c.is_ascii_digit());
    if digits.len() != input.len() {
        return Some(digits.strip_prefix('$').unwrap_or(digits));
    }
    if let Some((label, rest)) = input.split_once('$')
        && !label.contains('.')
    {
        parameter(label, captures)?;
        return Some(rest);
    }
    Some(input)
}

fn specification(mut spec: &str, captures: &mut Vec<String>) -> Option<()> {
    // Parse fill and alignment before '$' counts, since '$' can itself be
    // the fill character. A zero followed by '$' is an argument index.
    let mut chars = spec.chars();
    if let Some(fill) = chars.next()
        && fill != '{'
        && chars.next().is_some_and(|c| matches!(c, '<' | '^' | '>'))
    {
        spec = chars.as_str();
    } else if let Some(rest) = spec.strip_prefix(['<', '^', '>']) {
        spec = rest;
    }
    spec = spec.strip_prefix(['+', '-']).unwrap_or(spec);
    spec = spec.strip_prefix('#').unwrap_or(spec);
    if !spec.starts_with("0$") {
        spec = spec.strip_prefix('0').unwrap_or(spec);
    }
    spec = count(spec, captures)?;
    if let Some(precision) = spec.strip_prefix('.') {
        if let Some(rest) = precision.strip_prefix('*') {
            spec = rest;
        } else {
            spec = count(precision, captures)?;
            if spec == precision {
                return None;
            }
        }
    }
    matches!(
        spec,
        "" | "?" | "x?" | "X?" | "o" | "x" | "X" | "p" | "b" | "e" | "E"
    )
    .then_some(())
}
