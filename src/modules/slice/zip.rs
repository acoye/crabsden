//! A checked, borrowed archive interface. The reader and each entry stay
//! in the original expression and lexical scope, including early exits.
use super::super::{ErrorParameter, HostBinding};
use super::host_calls::{self, Adapter, direct};
use super::*;
use syn::{Expr, Ident, parse_quote};

mod dependencies;
mod package;
pub(crate) use package::contract;
mod protocol;
pub(super) use dependencies::reviewed;

pub(super) const INTERFACE: &str = include_str!("../../../runtime/zip/src/interface.rs");
pub(in crate::modules) fn invalid() -> Diagnostic {
    Diagnostic::new(
        "zip-host",
        "expected a checked zip 4.6.1 deflate reader, direct archive borrows and a verified ZipError conversion",
    )
}

pub(super) fn path(parts: &[String]) -> bool {
    parts == ["zip", "ZipArchive", "new"]
}

pub(super) fn prefix(parts: &[String]) -> bool {
    parts == ["zip"] || parts == ["zip", "ZipArchive"]
}

pub(super) fn payload(p: &ErrorParameter) -> Option<(Ident, Ident)> {
    std::iter::once((&p.argument, &p.parameter, &p.variant))
        .chain(
            p.additional
                .iter()
                .map(|a| (&a.argument, &a.parameter, &a.variant)),
        )
        .find(|(arg, _, _)| *arg == "zip::result::ZipError")
        .and_then(|(_, param, variant)| {
            Some((syn::parse_str(param).ok()?, syn::parse_str(variant).ok()?))
        })
}

struct Reader;
impl Adapter for Reader {
    const MODULE: &'static str = "zip";
    const ARGUMENT: &'static str = "__crabsden_zip";
    const INTERFACE: &'static str = self::INTERFACE;
    const BRIDGE: &'static str = include_str!("../../../runtime/zip/src/bridge.rs");

    fn error() -> Diagnostic {
        invalid()
    }

    fn parameter() -> syn::FnArg {
        parse_quote!(__crabsden_zip: impl crate::CrabsdenZip)
    }

    fn lower(&self, expr: &Expr, ops: &mut BTreeSet<String>) -> Result<Option<Expr>> {
        if let Expr::Call(call) = expr
            && let Some(path) = direct(call)
            && *path == parse_quote!(::zip::crabsden_checked_archive)
            && call.args.len() == 1
        {
            let input = &call.args[0];
            ops.insert("zip::ZipArchive::new".into());
            return Ok(Some(parse_quote!(__crabsden_zip.crabsden_zip_open(#input))));
        }
        Ok(None)
    }
}

pub(super) fn bind(index: &Index<'_>, closure: &mut Closure, selected: &Id) -> Result<HostBinding> {
    let [(_, error)] = closure.parameters.as_slice() else {
        return Err(invalid());
    };
    if closure.unwind
        || closure.shared_error.is_some()
        || closure.process
        || closure.compression
        || closure.png
        || closure.parser.is_some()
        || !closure.cargo.fields.is_empty()
        || closure.json
        || !closure.sha256.is_empty()
    {
        return Err(invalid());
    }
    let (param, _) = payload(error).ok_or_else(invalid)?;
    let operations = protocol::check(index, closure)?;
    let mut binding = host_calls::bind(&Reader, index, closure, selected)?;
    binding.operations.extend(operations);
    for item in closure.items.values_mut() {
        if let Item::Fn(f) = item
            && binding.functions.contains(&name(&f.sig.ident))
        {
            let arg = f.sig.inputs.last_mut().ok_or_else(invalid)?;
            if *arg != Reader::parameter() {
                return Err(invalid());
            }
            *arg = parse_quote!(__crabsden_zip: impl crate::CrabsdenZip<#param>);
        }
    }
    Ok(binding)
}
